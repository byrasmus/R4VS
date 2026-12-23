//! The R installations the Console bar offers. Each names the executable R4VS starts, so a choice
//! becomes `r4vs.rPath` as it is.
use serde::Serialize;
use std::cmp::Ordering;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const NAME: &str = if cfg!(windows) { "Rterm.exe" } else { "R" };

#[derive(Serialize, Debug, PartialEq)]
struct Install {
    /// Empty when the folder does not name a version, as for an R found only through PATH.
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
    let default = on_path().or_else(registered);
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    let installs = listing(default, installed(), selected, same, |path| path.is_file());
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
    exists: impl Fn(&Path) -> bool,
) -> Vec<Install> {
    let mut installs: Vec<Install> = Vec::new();
    for path in default.iter().chain(&installed).chain(&selected) {
        if !exists(path) || installs.iter().any(|other| same(&other.path, path)) {
            continue;
        }
        let is = |other: &Option<PathBuf>| other.as_deref().is_some_and(|other| same(other, path));
        installs.push(Install {
            version: version(path),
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

/// The R a bare `Rterm.exe` or `R` starts.
fn on_path() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|folder| folder.join(NAME))
        .find(|path| path.is_file())
}

/// The version an installation folder names: `R-4.6.2` on Windows, `Versions/4.4-arm64` on
/// macOS and `/opt/R/4.4.2` on Linux. An R found only through PATH may not name one.
fn version(path: &Path) -> String {
    path.ancestors()
        .filter_map(|folder| folder.file_name()?.to_str())
        .map(|name| name.strip_prefix("R-").unwrap_or(name))
        .find(|name| name.starts_with(|c: char| c.is_ascii_digit()) && name.contains('.'))
        // macOS names the architecture after the version, which R itself does not report.
        .map(|name| name.split('-').next().unwrap_or(name))
        .unwrap_or_default()
        .to_owned()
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
// comes before the machine's, like R's own launchers.
#[cfg(windows)]
pub(crate) fn registered() -> Option<PathBuf> {
    ["HKCU", "HKLM"].iter().find_map(|hive| {
        let text = reg(&format!(r"{hive}\SOFTWARE\R-core\R"), false)?;
        install_paths(&text).into_iter().next().and_then(rterm)
    })
}

#[cfg(not(windows))]
pub(crate) fn registered() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn installed() -> Vec<PathBuf> {
    ["HKCU", "HKLM"]
        .iter()
        .filter_map(|hive| reg(&format!(r"{hive}\SOFTWARE\R-core\R"), true))
        .flat_map(|text| install_paths(&text))
        .filter_map(rterm)
        .collect()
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
fn reg(key: &str, every_version: bool) -> Option<String> {
    let mut args = vec!["query", key, "/v", "InstallPath"];
    if every_version {
        args.push("/s");
    }
    let output = std::process::Command::new("reg").args(args).output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The `InstallPath` values in `reg query` output, in order.
#[cfg(any(windows, test))]
fn install_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| {
            let (name, value) = line.split_once("REG_SZ")?;
            (name.trim() == "InstallPath").then(|| PathBuf::from(value.trim()))
        })
        .collect()
}

#[cfg(windows)]
fn rterm(root: PathBuf) -> Option<PathBuf> {
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x64"
    };
    let bin = root.join("bin");
    [bin.join(arch).join(NAME), bin.join(NAME)]
        .into_iter()
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_come_from_the_installation_folder() {
        let cases = [
            (r"C:\Program Files\R\R-4.4.2\bin\x64\Rterm.exe", "4.4.2"),
            (
                "/Library/Frameworks/R.framework/Versions/4.5-arm64/Resources/bin/R",
                "4.5",
            ),
            ("/opt/R/4.6.2/bin/R", "4.6.2"),
            ("/usr/bin/R", ""),
        ];
        for (path, expected) in cases {
            assert_eq!(version(Path::new(path)), expected, "{path}");
        }
        assert_eq!(newer("4.10.0", "4.9.1"), Ordering::Greater);
        assert_eq!(newer("4.5-arm64", "4.4.2"), Ordering::Greater);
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
            |p| !p.starts_with("/opt/R/gone"),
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
            true
        });
        assert!(own[0].current && !own[0].default);
        let plain = listing(Some(path("/usr/bin/R")), vec![], None, same, |_| true);
        assert!(plain[0].current && plain[0].default);
    }

    #[test]
    fn reg_output_lists_each_install_path() {
        let text = "\r\nHKEY_CURRENT_USER\\SOFTWARE\\R-core\\R\r\n    InstallPath    REG_SZ    C:\\Users\\Ana\\R\\R-4.6.2\r\n    Current Version    REG_SZ    4.6.2\r\n\r\nHKEY_CURRENT_USER\\SOFTWARE\\R-core\\R\\4.6.2\r\n    InstallPath    REG_SZ    C:\\Users\\Ana\\R\\R-4.6.2\r\n\r\nEnd of search: 2 match(es) found.\r\n";
        assert_eq!(
            install_paths(text),
            [r"C:\Users\Ana\R\R-4.6.2", r"C:\Users\Ana\R\R-4.6.2"].map(PathBuf::from)
        );
    }
}
