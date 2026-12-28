//! The R installations the Console bar offers. Each names the executable R4VS starts, so a choice
//! becomes `r4vs.rPath` as it is.
use serde::Serialize;
use std::cmp::Ordering;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub(crate) const NAME: &str = if cfg!(windows) { "Rterm.exe" } else { "R" };

/// The R that starts when no explicit path is configured.
fn default_r() -> Option<PathBuf> {
    on_path().or_else(registered)
}

/// The R selected by command-line argument `arg_index`, then PATH, then the Windows registry.
pub(crate) fn selected(arg_index: usize) -> Option<PathBuf> {
    std::env::args_os()
        .nth(arg_index)
        .map(PathBuf::from)
        .or_else(default_r)
}

#[derive(Serialize, Debug, PartialEq)]
struct Install {
    /// Empty when R's own files are not beside the executable.
    version: String,
    path: PathBuf,
    /// The R that starts while `r4vs.rPath` is empty.
    default: bool,
    /// The R that `r4vs.rPath` selects, or the default without it.
    current: bool,
}

/// Prints the installations as one JSON array, the default first and then newest first.
/// `selected` is `r4vs.rPath`, listed even when no search finds it.
pub(crate) fn print(selected: Option<PathBuf>) -> io::Result<()> {
    let default = default_r();
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    let installs = listing(default, installed(), selected, same, |path| {
        path.is_file().then(|| version(path))
    });
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &installs)?;
    writeln!(out)
}

/// One entry per installation: the same R can appear under several names, for example through
/// PATH and the registry, or a setting spelled with other slashes.
fn listing(
    default: Option<PathBuf>,
    installed: Vec<PathBuf>,
    selected: Option<PathBuf>,
    same: impl Fn(&Path, &Path) -> bool,
    version: impl Fn(&Path) -> Option<String>,
) -> Vec<Install> {
    let mut installs: Vec<Install> = Vec::new();
    for path in default.iter().chain(&installed).chain(&selected) {
        if installs.iter().any(|other| same(&other.path, path)) {
            continue;
        }
        let Some(version) = version(path) else {
            continue;
        };
        let is = |other: &Option<PathBuf>| other.as_deref().is_some_and(|other| same(other, path));
        installs.push(Install {
            version,
            default: is(&default),
            current: if selected.is_some() {
                is(&selected)
            } else {
                is(&default)
            },
            path: path.clone(),
        });
    }
    let others = usize::from(installs.first().is_some_and(|install| install.default));
    installs[others..].sort_by(|a, b| newer(&b.version, &a.version));
    installs
}

/// The R a bare `Rterm.exe` or `R` starts. A relative entry would name another R in each folder.
fn on_path() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(NAME))
        .find(|path| {
            #[cfg(unix)]
            if nix::unistd::access(path.as_path(), nix::unistd::AccessFlags::X_OK).is_err() {
                return false;
            }
            path.is_file()
        })
}

/// Strips Windows `\\?\` verbatim prefixes from canonicalized paths because R's Windows C runtime
/// (`R_HOME` and DLL lookup) rejects extended-length `\\?\` paths.
#[cfg(windows)]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    use std::ffi::OsString;
    use std::path::{Component, Prefix};
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path;
    };
    let mut out = match prefix.kind() {
        Prefix::VerbatimDisk(drive) => PathBuf::from(format!("{}:", char::from(drive))),
        Prefix::VerbatimUNC(server, share) => {
            let mut s = OsString::from(r"\\");
            s.push(server);
            s.push(r"\");
            s.push(share);
            PathBuf::from(s)
        }
        _ => return path,
    };
    for component in components {
        out.push(component.as_os_str());
    }
    out
}

#[cfg(not(windows))]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    path
}

/// R's home directory beside `path`, located without starting R. R keeps its home in the folder
/// above `bin` on Windows and macOS, and in `lib/R` or `lib64/R` beside `bin` on Linux
/// (R Installation and Administration, 2.4).
fn home_of(canonical: &Path) -> Option<PathBuf> {
    canonical
        .ancestors()
        .skip(2)
        .take(2)
        .flat_map(|root| ["", "lib/R", "lib64/R"].map(|home| root.join(home)))
        .find(|home| home.join("library/base/DESCRIPTION").is_file())
}

fn r_version_from_home(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(home.join("library/base/DESCRIPTION")).ok()?;
    let version = text
        .lines()
        .find_map(|line| line.strip_prefix("Version:"))?;
    Some(version.trim().to_owned())
}

// `r4vs-embed` uses `RSTART_VERSION == 1` (`R_DefParamsEx`), introduced in R 4.2.0.
// Require R 4.x >= 4.2 so older/newer major ABIs fall back cleanly to the configured executable.
fn supports_embedded_abi(version: &str) -> bool {
    let mut parts = version.split('.');
    parts.next() == Some("4")
        && parts
            .next()
            .and_then(|part| part.parse::<u32>().ok())
            .is_some_and(|minor| minor >= 2)
}

// A configured wrapper or a missing executable must never select a nearby R
// installation by accident. Resolve links before choosing both home and libraries.
pub(crate) fn embedded_r(executable: &Path) -> Option<(PathBuf, PathBuf)> {
    if !executable.is_file() {
        return None;
    }
    let name = executable.file_name()?.to_str()?;
    let name_matches = if cfg!(windows) {
        name.eq_ignore_ascii_case(NAME)
    } else {
        name == NAME
    };
    if !name_matches {
        return None;
    }
    let canonical = strip_verbatim(executable.canonicalize().ok()?);
    let home = home_of(&canonical)?;
    #[cfg(unix)]
    if canonical.file_name()? != NAME
        || canonical.parent()?.file_name()? != "bin"
        || !home.starts_with(canonical.parent()?.parent()?)
    {
        return None;
    }
    let ver = r_version_from_home(&home)?;
    if !supports_embedded_abi(&ver) {
        return None;
    }
    #[cfg(windows)]
    let dir = {
        let bin = home.join("bin");
        let parent = canonical.parent()?;
        // If the executable lives in a bin/<arch>/ subdirectory (e.g. bin/i386/Rterm.exe),
        // require that exact architecture subdir to match R_ARCH instead of silently switching.
        let arch = bin.join(R_ARCH);
        let candidates = if parent == bin {
            [Some(arch), Some(bin)]
        } else if parent.parent() == Some(bin.as_path())
            && parent.file_name()?.to_str()?.eq_ignore_ascii_case(R_ARCH)
        {
            [Some(parent.to_path_buf()), None]
        } else {
            return None;
        };
        candidates
            .into_iter()
            .flatten()
            .find(|dir| dir.join("R.dll").is_file() && dir.join("Rgraphapp.dll").is_file())?
    };
    #[cfg(unix)]
    let dir = {
        let lib = home.join("lib");
        lib.join(std::env::consts::DLL_PREFIX.to_owned() + "R" + std::env::consts::DLL_SUFFIX)
            .is_file()
            .then_some(lib)?
    };
    Some((home, dir))
}

/// The version R's own base package states, read without starting R.
fn version(path: &Path) -> String {
    path.canonicalize()
        .ok()
        .and_then(|path| home_of(&path))
        .and_then(|home| r_version_from_home(&home))
        .unwrap_or_default()
}

/// Orders `4.10.0` after `4.9.1` by comparing the numbers in the label.
fn newer(a: &str, b: &str) -> Ordering {
    let numbers = |label: &str| -> Vec<u32> {
        label
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|part| part.parse().ok())
            .collect()
    };
    numbers(a).cmp(&numbers(b))
}

// The Windows installer registers R without adding it to PATH. The user's own installation
// comes before the machine's, like R's own launchers. Native Unicode registry calls avoid
// reg.exe's OEM code page, which corrupts non-ASCII user profile paths.
#[cfg(windows)]
fn registered() -> Option<PathBuf> {
    install_paths(false).into_iter().find_map(rterm)
}

#[cfg(not(windows))]
fn registered() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn installed() -> Vec<PathBuf> {
    install_paths(true).into_iter().filter_map(rterm).collect()
}

#[cfg(target_os = "macos")]
fn installed() -> Vec<PathBuf> {
    subfolders("/Library/Frameworks/R.framework/Versions")
        .filter(|folder| !folder.ends_with("Current"))
        .map(|folder| folder.join("Resources/bin/R"))
        .collect()
}

// rig and Posit's builds install each version under /opt/R.
#[cfg(all(unix, not(target_os = "macos")))]
fn installed() -> Vec<PathBuf> {
    subfolders("/opt/R")
        .map(|folder| folder.join("bin/R"))
        .collect()
}

#[cfg(unix)]
fn subfolders(root: &str) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
}

#[cfg(windows)]
fn install_paths(every_version: bool) -> Vec<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};

    let mut paths = Vec::new();
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let Ok(root) = RegKey::predef(hive).open_subkey_with_flags(r"SOFTWARE\R-core\R", KEY_READ)
        else {
            continue;
        };
        if let Ok(path) = root.get_value::<std::ffi::OsString, _>("InstallPath") {
            let path = PathBuf::from(path);
            if path.is_absolute() {
                paths.push(path);
            }
        }
        if !every_version {
            continue;
        }
        for name in root.enum_keys().flatten() {
            if let Ok(sub) = root.open_subkey_with_flags(name, KEY_READ)
                && let Ok(path) = sub.get_value::<std::ffi::OsString, _>("InstallPath")
            {
                let path = PathBuf::from(path);
                if path.is_absolute() {
                    paths.push(path);
                }
            }
        }
    }
    paths
}

#[cfg(windows)]
const R_ARCH: &str = if cfg!(target_arch = "aarch64") {
    "aarch64"
} else {
    "x64"
};

#[cfg(windows)]
fn rterm(root: PathBuf) -> Option<PathBuf> {
    let bin = root.join("bin");
    [bin.join(R_ARCH).join(NAME), bin.join(NAME)]
        .into_iter()
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_come_from_r_itself_wherever_it_is_installed() {
        let root =
            std::env::temp_dir().join(format!("r4vs-versions-{:016x}", getrandom::u64().unwrap()));
        // The folder names lie on purpose. The last R has none of its files beside it.
        let cases = [
            ("R-9.9.9/bin/x64/Rterm.exe", "R-9.9.9", "4.4.2"),
            ("current/bin/Rterm.exe", "current", "4.6.2"),
            (
                "Versions/4.5-arm64/Resources/bin/R",
                "Versions/4.5-arm64/Resources",
                "4.5.1",
            ),
            ("opt/4.3/bin/R", "opt/4.3/lib/R", "4.3.3"),
            ("usr/bin/R", "usr/lib64/R", "4.1.0"),
            ("wrapper/4.4.2/bin/R", "", ""),
        ];
        let mut found = Vec::new();
        for (path, home, version) in cases {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            if !home.is_empty() {
                let base = root.join(home).join("library/base");
                std::fs::create_dir_all(&base).unwrap();
                let text = format!("Package: base\nVersion: {version}\nPriority: base\n");
                std::fs::write(base.join("DESCRIPTION"), text).unwrap();
            }
            found.push(super::version(&path));
        }
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found, cases.map(|(_, _, version)| version));
        assert_eq!(newer("4.10.0", "4.9.1"), Ordering::Greater);
    }

    #[test]
    fn embedded_r_requires_the_selected_executable_and_its_libraries() {
        let root =
            std::env::temp_dir().join(format!("r4vs-embed-{:016x}", getrandom::u64().unwrap()));
        let base = root.join("library/base");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("DESCRIPTION"), "Package: base\nVersion: 4.4.2\n").unwrap();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join(NAME);
        std::fs::write(&exe, "").unwrap();
        let missing_lib = embedded_r(&exe);
        #[cfg(windows)]
        let lib = bin.join(R_ARCH);
        #[cfg(unix)]
        let lib = root.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        #[cfg(windows)]
        std::fs::write(lib.join("Rgraphapp.dll"), "").unwrap();
        std::fs::write(
            lib.join(std::env::consts::DLL_PREFIX.to_owned() + "R" + std::env::consts::DLL_SUFFIX),
            "",
        )
        .unwrap();
        let found = embedded_r(&exe);
        let expected = (
            strip_verbatim(root.canonicalize().unwrap()),
            strip_verbatim(lib.canonicalize().unwrap()),
        );
        #[cfg(windows)]
        {
            // Case-insensitive Rterm.exe on Windows must still resolve embedded mode.
            let lower = lib.join("rterm.exe");
            std::fs::write(&lower, "").unwrap();
            assert_eq!(embedded_r(&lower), Some(expected.clone()));
            // 32-bit bin/i386/Rterm.exe must never silently resolve to bin/x64/R.dll.
            let i386 = bin.join("i386");
            std::fs::create_dir_all(&i386).unwrap();
            let exe32 = i386.join(NAME);
            std::fs::write(&exe32, "").unwrap();
            assert!(embedded_r(&exe32).is_none());
        }
        #[cfg(unix)]
        {
            let nested = root.join("local/bin/R");
            std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
            std::fs::write(&nested, "").unwrap();
            assert!(embedded_r(&nested).is_none());
            let other = bin.join("other");
            std::fs::write(&other, "").unwrap();
            std::fs::remove_file(&nested).unwrap();
            std::os::unix::fs::symlink(other, &nested).unwrap();
            assert!(embedded_r(&nested).is_none());
        }
        // R < 4.2 or R 5.x must not launch the R 4.x RSTART_VERSION=1 host.
        std::fs::write(base.join("DESCRIPTION"), "Package: base\nVersion: 4.1.3\n").unwrap();
        assert!(embedded_r(&exe).is_none());
        std::fs::write(base.join("DESCRIPTION"), "Package: base\nVersion: 5.0.0\n").unwrap();
        assert!(embedded_r(&exe).is_none());
        std::fs::write(base.join("DESCRIPTION"), "Package: base\nVersion: 4.4.2\n").unwrap();
        let wrapper = bin.join("wrapper");
        std::fs::rename(&exe, &wrapper).unwrap();
        let missing_exe = embedded_r(&exe);
        let wrapped = embedded_r(&wrapper);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found, Some(expected));
        #[cfg(windows)]
        if let Some((ref h, ref l)) = found {
            assert!(!h.to_string_lossy().starts_with(r"\\?\"));
            assert!(!l.to_string_lossy().starts_with(r"\\?\"));
        }
        assert!(missing_lib.is_none() && missing_exe.is_none() && wrapped.is_none());
    }

    #[test]
    fn embedded_r_matches_live_r_home_and_arch() {
        let Some(exe) = default_r() else {
            return;
        };
        let Some((home, lib)) = embedded_r(&exe) else {
            panic!("default R {} should resolve embedded_r", exe.display());
        };
        let rscript = exe.with_file_name(if cfg!(windows) {
            "Rscript.exe"
        } else {
            "Rscript"
        });
        let output = std::process::Command::new(&rscript)
            .args([
                "--vanilla",
                "-e",
                "cat(normalizePath(R.home(), winslash = '/'), .Platform$r_arch, sep = '\\n')",
            ])
            .output()
            .expect("Rscript probe");
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        let mut lines = text.lines();
        let live_home = PathBuf::from(lines.next().unwrap().trim());
        let live_arch = lines.next().unwrap_or("").trim();
        assert_eq!(
            home.canonicalize().unwrap(),
            live_home.canonicalize().unwrap()
        );
        #[cfg(windows)]
        if !live_arch.is_empty() {
            assert_eq!(
                lib.canonicalize().unwrap(),
                live_home
                    .join("bin")
                    .join(live_arch)
                    .canonicalize()
                    .unwrap()
            );
        }
        #[cfg(unix)]
        {
            let _ = live_arch;
            assert_eq!(
                lib.canonicalize().unwrap(),
                live_home.join("lib").canonicalize().unwrap()
            );
        }
    }

    #[test]
    fn the_default_comes_first_then_newest_and_each_r_once() {
        let path = |p: &str| PathBuf::from(p);
        // Case and slashes differ the way a hand-written setting can.
        let same = |a: &Path, b: &Path| {
            a.to_string_lossy().to_lowercase().replace('\\', "/")
                == b.to_string_lossy().to_lowercase().replace('\\', "/")
        };
        let listed = listing(
            Some(path("/usr/bin/R")),
            [
                "/opt/R/4.4.2/bin/R",
                "/opt/R/4.10.0/bin/R",
                "/opt/R/gone/bin/R",
                "/opt/R/4.6.2/bin/R",
            ]
            .map(path)
            .to_vec(),
            Some(path("/OPT/R/4.4.2/bin/R")),
            same,
            |p| {
                let folder = p.parent()?.parent()?.file_name()?.to_str()?;
                (folder != "gone").then(|| folder.replace("usr", ""))
            },
        );
        let summary: Vec<_> = listed
            .iter()
            .map(|i| (i.version.as_str(), i.default, i.current))
            .collect();
        assert_eq!(
            summary,
            [
                ("", true, false),
                ("4.10.0", false, false),
                ("4.6.2", false, false),
                ("4.4.2", false, true)
            ]
        );
        // A selected R that no search finds is listed and current. Without one, the default is.
        let own = listing(None, vec![], Some(path("/home/ana/r/bin/R")), same, |_| {
            Some(String::new())
        });
        assert!(own[0].current && !own[0].default);
        let plain = listing(Some(path("/usr/bin/R")), vec![], None, same, |_| {
            Some(String::new())
        });
        assert!(plain[0].current && plain[0].default);
    }
}
