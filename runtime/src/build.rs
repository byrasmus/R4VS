//! A package build in its own R process, like RStudio's Build pane. Output
//! passes through unchanged. Closing standard input stops the build and the
//! processes it started, such as R CMD check, make and compilers.
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;

use crate::publish;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Install,
    CleanInstall,
    SourcePackage,
    BinaryPackage,
    Test,
    Check,
    Document,
}

impl Action {
    pub(super) fn parse(action: &str) -> Option<Self> {
        Some(match action {
            "install" => Self::Install,
            "cleanInstall" => Self::CleanInstall,
            "sourcePackage" => Self::SourcePackage,
            "binaryPackage" => Self::BinaryPackage,
            "test" => Self::Test,
            "check" => Self::Check,
            "document" => Self::Document,
            _ => return None,
        })
    }

    // The fixed R call for devtools actions, shown first in the log like RStudio does.
    // Failures exit nonzero so the result is truthful.
    fn devtools_call(self) -> Option<&'static str> {
        Some(match self {
            Self::Test => "devtools::test(stop_on_failure = TRUE)",
            Self::Check => "devtools::check(document = FALSE, error_on = \"warning\")",
            Self::Document => "devtools::document()",
            _ => return None,
        })
    }

    fn package_kind(self) -> Option<&'static str> {
        match self {
            Self::SourcePackage => Some("Source"),
            Self::BinaryPackage => Some("Binary"),
            _ => None,
        }
    }
}

fn program(call: &str) -> String {
    format!(
        r#"local({{
  if (!requireNamespace("devtools", quietly = TRUE))
    stop("Install devtools in the selected R library: install.packages(\"devtools\")", call. = FALSE)
  {call}
  invisible()
}})"#
    )
}

// On Windows `R CMD` runs through `R.exe` beside `Rterm.exe`; on Unix `R` handles both.
fn r_cmd_executable(r: &Path) -> PathBuf {
    #[cfg(windows)]
    if r.file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("Rterm.exe"))
    {
        if r == Path::new("Rterm.exe") {
            return PathBuf::from("R.exe");
        }
        let candidate = r.with_file_name("R.exe");
        if candidate.is_file() {
            return candidate;
        }
    }
    r.to_path_buf()
}

// Parent folder and package folder name for R CMD, falling back to "." at a filesystem root.
fn package_target(package_dir: &Path) -> (PathBuf, OsString) {
    match (package_dir.parent(), package_dir.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
            (parent.to_path_buf(), name.to_os_string())
        }
        _ => (package_dir.to_path_buf(), OsString::from(".")),
    }
}

struct Prepared {
    header: String,
    command: Command,
    archive: Option<(PathBuf, PathBuf, &'static str)>,
}

fn prepare(
    action: Action,
    executable: &Path,
    package_dir: &Path,
    scratch: &Path,
    output: &io::PipeWriter,
) -> io::Result<Prepared> {
    let (parent_dir, target_arg) = package_target(package_dir);
    let target_label = target_arg.to_string_lossy();
    let mut archive = None;
    let (header, mut command) = if let Some(call) = action.devtools_call() {
        let mut command = Command::new(executable);
        command
            .current_dir(package_dir)
            .args(["--vanilla", "--slave", "-e", &program(call)]);
        (call.to_owned(), command)
    } else {
        let mut command = Command::new(r_cmd_executable(executable));
        match action {
            Action::Install => {
                command
                    .current_dir(&parent_dir)
                    .args(["CMD", "INSTALL", "--no-multiarch", "--with-keep.source"])
                    .arg(&target_arg);
                (
                    format!("R CMD INSTALL --no-multiarch --with-keep.source {target_label}"),
                    command,
                )
            }
            Action::CleanInstall => {
                command
                    .current_dir(&parent_dir)
                    .args([
                        "CMD",
                        "INSTALL",
                        "--preclean",
                        "--no-multiarch",
                        "--with-keep.source",
                    ])
                    .arg(&target_arg);
                (
                    format!(
                        "R CMD INSTALL --preclean --no-multiarch --with-keep.source {target_label}"
                    ),
                    command,
                )
            }
            Action::SourcePackage => {
                let out_dir = scratch.join("out");
                std::fs::create_dir(&out_dir)?;
                command
                    .current_dir(&out_dir)
                    .args(["CMD", "build"])
                    .arg(package_dir);
                archive = Some((out_dir, parent_dir, action.package_kind().unwrap()));
                (format!("R CMD build {target_label}"), command)
            }
            Action::BinaryPackage => {
                let out_dir = scratch.join("out");
                let lib_dir = scratch.join("lib");
                std::fs::create_dir(&out_dir)?;
                std::fs::create_dir(&lib_dir)?;
                command
                    .current_dir(&out_dir)
                    .args(["CMD", "INSTALL", "--build", "--preclean", "-l"])
                    .arg(&lib_dir)
                    .arg(package_dir);
                archive = Some((out_dir, parent_dir, action.package_kind().unwrap()));
                (
                    format!("R CMD INSTALL --build --preclean {target_label}"),
                    command,
                )
            }
            Action::Test | Action::Check | Action::Document => unreachable!(),
        }
    };
    crate::r_environment(&mut command, scratch);
    command
        .env("NOT_CRAN", "true")
        .env("R_BROWSER", "false")
        .env("R_PDFVIEWER", "false");
    // A build reads nothing. R, make and compilers share one pipe, so their
    // output keeps its order. Its own group lets Stop end every process it starts.
    command
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output.try_clone()?);
    Ok(Prepared {
        header,
        command,
        archive,
    })
}

// Moves the archive file R wrote into `out_dir` to `dest_dir`, falling back to
// copy when temporary storage lives on another filesystem or drive.
fn deliver_archive(out_dir: &Path, dest_dir: &Path) -> io::Result<PathBuf> {
    let mut produced = None;
    for entry in std::fs::read_dir(out_dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            if produced.is_some() {
                return Err(io::Error::other(
                    "R produced more than one package archive.",
                ));
            }
            produced = Some(entry.path());
        }
    }
    let src = produced.ok_or_else(|| io::Error::other("R did not produce a package archive."))?;
    let name = src
        .file_name()
        .ok_or_else(|| io::Error::other("Invalid package archive name."))?;
    let dest = dest_dir.join(name);
    publish::check_destination(&dest)?;
    if let Err(error) = std::fs::rename(&src, &dest) {
        if error.kind() != io::ErrorKind::CrossesDevices {
            return Err(error);
        }
        // The build's scratch directory owns the original and removes it on exit.
        publish::write(&dest, |mut out| {
            let mut input = std::fs::File::open(src)?;
            io::copy(&mut input, &mut out)
        })?;
    }
    Ok(dest)
}

pub(super) fn execute(
    action: Action,
    executable: &Path,
    scratch: &Path,
) -> io::Result<Option<i32>> {
    let package_dir = std::env::current_dir()?;
    let (reader, writer) = io::pipe()?;
    let Prepared {
        header,
        command,
        archive,
    } = prepare(action, executable, &package_dir, scratch, &writer)?;
    {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "==> {header}\n")?;
        stdout.flush()?;
    }
    // Only the spawned process tree may keep a writer alive.
    drop(writer);
    let code = run(command, reader)?;
    if code == Some(0)
        && let Some((out_dir, dest_dir, kind)) = archive
    {
        let dest = deliver_archive(&out_dir, &dest_dir)?;
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "\n{kind} package written to {}", dest.display())?;
        stdout.flush()?;
    }
    Ok(code)
}

enum Event {
    Stop,
    Exit(io::Result<ExitStatus>),
    Drained(io::Result<()>),
}

// Returns the exit code, or None when the build was stopped or ended by a signal.
// The build runs until R has exited and its output has ended. A process R left
// behind can keep the output open, so Stop still ends the build after R exits.
pub(crate) fn run(command: Command, mut output: io::PipeReader) -> io::Result<Option<i32>> {
    let (mut child, tree) = spawn_tree(command)?;
    let (events, event) = mpsc::channel();
    let stop = events.clone();
    thread::spawn(move || {
        let _ = io::stdin().read(&mut [0]);
        let _ = stop.send(Event::Stop);
    });
    let exit = events.clone();
    thread::spawn(move || {
        let _ = exit.send(Event::Exit(child.wait()));
    });
    // Forward each chunk at once. Progress output often has no newline.
    thread::spawn(move || {
        let mut copy = || -> io::Result<()> {
            let mut buffer = [0; 8192];
            let mut stdout = io::stdout().lock();
            loop {
                let n = output.read(&mut buffer)?;
                if n == 0 {
                    return Ok(());
                }
                stdout.write_all(&buffer[..n])?;
                stdout.flush()?;
            }
        };
        let _ = events.send(Event::Drained(copy()));
    });
    let (mut status, mut drained, mut stopped) = (None, false, false);
    // A Unix descendant can leave the group and keep its pipe open. Do not
    // wait for its EOF after Stop. Windows waits for the entire job to exit.
    while status.is_none() || !(drained || cfg!(unix) && stopped) {
        match event.recv().map_err(io::Error::other)? {
            Event::Stop if !stopped => {
                stopped = true;
                stop_tree(&tree)?;
            }
            Event::Stop => {}
            Event::Exit(exit) => status = Some(exit?),
            Event::Drained(result) => {
                // The host stopped reading, so nobody can see or stop this build.
                if result.is_err() && !stopped {
                    stop_tree(&tree)?;
                }
                result?;
                drained = true;
            }
        }
    }
    Ok(status.and_then(|status| status.code()).filter(|_| !stopped))
}

// The control thread retains the tree while the worker waits. A process ID
// alone cannot identify or stop Windows descendants after their parent exits.
#[cfg(windows)]
pub(crate) type ProcessTree = process_wrap::std::JobObjectHandle;

#[cfg(windows)]
pub(crate) fn spawn_tree(
    command: Command,
) -> io::Result<(Box<dyn process_wrap::std::ChildWrapper>, ProcessTree)> {
    use process_wrap::std::{CommandWrap, JobObject, JobObjectChild, KillOnDrop};

    // Assign the suspended process before it can start children. Closing the
    // supervisor also closes the job, including on an unexpected disconnect.
    let child = CommandWrap::from(command)
        .wrap(JobObject)
        .wrap(KillOnDrop)
        .spawn()?;
    let job = (child.inner() as &dyn std::any::Any)
        .downcast_ref::<JobObjectChild>()
        .ok_or_else(|| io::Error::other("Missing Windows job for R worker"))?;
    let tree = job.job_handle().clone();
    Ok((child, tree))
}

#[cfg(windows)]
pub(crate) fn stop_tree(tree: &ProcessTree) -> io::Result<()> {
    tree.terminate(1)
}

#[cfg(unix)]
pub(crate) type ProcessTree = nix::unistd::Pid;

#[cfg(unix)]
pub(crate) fn spawn_tree(mut command: Command) -> io::Result<(std::process::Child, ProcessTree)> {
    use std::os::unix::process::CommandExt;
    let child = command.process_group(0).spawn()?;
    let group = i32::try_from(child.id()).map_err(io::Error::other)?;
    Ok((child, ProcessTree::from_raw(group)))
}

#[cfg(unix)]
pub(crate) fn stop_tree(tree: &ProcessTree) -> io::Result<()> {
    use nix::sys::signal::{Signal, killpg};
    if tree.as_raw() <= 0 {
        return Err(io::Error::other("Invalid worker process group"));
    }
    match killpg(*tree, Signal::SIGKILL) {
        Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_actions_only() {
        assert_eq!(Action::parse("install"), Some(Action::Install));
        assert_eq!(Action::parse("cleanInstall"), Some(Action::CleanInstall));
        assert_eq!(Action::parse("sourcePackage"), Some(Action::SourcePackage));
        assert_eq!(Action::parse("binaryPackage"), Some(Action::BinaryPackage));
        assert_eq!(Action::parse("test"), Some(Action::Test));
        assert_eq!(Action::parse("check"), Some(Action::Check));
        assert_eq!(Action::parse("document"), Some(Action::Document));
        assert_eq!(Action::parse("unknown"), None);
    }

    #[test]
    fn resolves_parent_and_target_for_package_directory() {
        let dir = Path::new("projects").join("my pkg");
        let (parent, target) = package_target(&dir);
        assert_eq!(parent, Path::new("projects"));
        assert_eq!(target, OsString::from("my pkg"));

        let single = Path::new("addr");
        let (parent, target) = package_target(single);
        assert_eq!(parent, single);
        assert_eq!(target, OsString::from("."));
    }

    #[test]
    fn delivers_single_archive_and_rejects_empty_or_multiple() {
        let root = publish::TestDir::new();
        let out = root.0.join("out");
        let dest = root.0.join("dest");
        std::fs::create_dir(&out).unwrap();
        std::fs::create_dir(&dest).unwrap();

        assert!(deliver_archive(&out, &dest).is_err());

        std::fs::write(out.join("addr_0.1.0.tar.gz"), b"archive").unwrap();
        let moved = deliver_archive(&out, &dest).unwrap();
        assert_eq!(moved, dest.join("addr_0.1.0.tar.gz"));
        assert_eq!(std::fs::read(&moved).unwrap(), b"archive");

        let replacement = out.join("addr_0.1.0.tar.gz");
        std::fs::write(&replacement, b"replacement").unwrap();
        let original = std::fs::metadata(&moved).unwrap().permissions();
        let mut locked = original.clone();
        locked.set_readonly(true);
        std::fs::set_permissions(&moved, locked).unwrap();
        let result = deliver_archive(&out, &dest);
        std::fs::set_permissions(&moved, original).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read(&moved).unwrap(), b"archive");
        assert_eq!(deliver_archive(&out, &dest).unwrap(), moved);
        assert_eq!(std::fs::read(&moved).unwrap(), b"replacement");

        std::fs::write(out.join("a.tar.gz"), b"a").unwrap();
        std::fs::write(out.join("b.tar.gz"), b"b").unwrap();
        assert!(deliver_archive(&out, &dest).is_err());
    }
}
