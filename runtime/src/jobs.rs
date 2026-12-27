//! An isolated background R job, like RStudio's Background Jobs pane.
//! Runs a saved R script in its own R process with streamed output and optional
//! serialization of top-level results for explicit import into the live session.
//! Closing standard input stops the job and every process it started.
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const RUNNER: &str = include_str!("job.R");

pub(super) struct Spec {
    pub(super) script: PathBuf,
    pub(super) results: Option<(PathBuf, PathBuf)>,
}

impl Spec {
    // Expects: --job <script> <results_mode> [results_rds] [results_meta] [r_executable]
    // Validates arguments before the supervisor creates any temporary directory.
    pub(super) fn parse(args: &[std::ffi::OsString]) -> io::Result<(Self, usize)> {
        let script = args
            .get(2)
            .filter(|arg| !arg.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("Missing background job script path."))?;
        let mode_raw = args
            .get(3)
            .and_then(|arg| arg.to_str())
            .ok_or_else(|| io::Error::other("Missing background job results mode."))?;
        let results = match mode_raw {
            "none" => None,
            "global" | "env" => {
                let output = |index: usize, label: &str| {
                    args.get(index)
                        .filter(|arg| !arg.is_empty())
                        .map(PathBuf::from)
                        .ok_or_else(|| {
                            io::Error::other(format!("Missing background job {label} file path."))
                        })
                };
                Some((output(4, "results")?, output(5, "metadata")?))
            }
            _ => {
                return Err(io::Error::other(format!(
                    "Unknown job results mode: {mode_raw}"
                )));
            }
        };
        let r_index = if results.is_some() { 6 } else { 4 };
        Ok((Self { script, results }, r_index))
    }
}

pub(super) fn execute(spec: &Spec, executable: &Path, scratch: &Path) -> io::Result<Option<i32>> {
    if !spec.script.is_file() {
        return Err(io::Error::other(format!(
            "Background job script not found: {}",
            spec.script.display()
        )));
    }
    // Write the runner into the private scratch folder (like preview.rs) to avoid R's -e length limit.
    let runner = scratch.join("job.R");
    std::fs::write(&runner, RUNNER.replace('\r', ""))?;
    let mut file_arg = std::ffi::OsString::from("--file=");
    file_arg.push(&runner);
    let (reader, writer) = io::pipe()?;
    let mut command = Command::new(executable);
    command
        .args(["--vanilla", "--slave"])
        .arg(file_arg)
        .env("R4VS_JOB_SCRIPT", &spec.script)
        .env(
            "R4VS_LIBRARY",
            std::env::current_exe()?.with_file_name("r-library"),
        )
        .env("R_BROWSER", "false")
        .env("R_PDFVIEWER", "false");
    if let Some((rds, meta)) = &spec.results {
        command
            .env("R4VS_JOB_RESULTS", rds)
            .env("R4VS_JOB_META", meta);
    } else {
        command
            .env_remove("R4VS_JOB_RESULTS")
            .env_remove("R4VS_JOB_META");
    }
    crate::r_environment(&mut command, scratch);
    command
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "==> Background job: {}\n", spec.script.display())?;
        stdout.flush()?;
    }
    crate::build::run(command, reader)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_job_arguments_and_rejects_invalid_modes() {
        let (spec, r_idx) = Spec::parse(&os(&["r4vs", "--job", "run.R", "none"])).unwrap();
        assert_eq!(spec.script, PathBuf::from("run.R"));
        assert!(spec.results.is_none());
        assert_eq!(r_idx, 4);

        let (spec, r_idx) = Spec::parse(&os(&[
            "r4vs",
            "--job",
            "run.R",
            "global",
            "out.rds",
            "out.json",
            "Rterm.exe",
        ]))
        .unwrap();
        assert_eq!(
            spec.results,
            Some((PathBuf::from("out.rds"), PathBuf::from("out.json")))
        );
        assert_eq!(r_idx, 6);

        assert!(Spec::parse(&os(&["r4vs", "--job"])).is_err());
        assert!(Spec::parse(&os(&["r4vs", "--job", "run.R", "invalid"])).is_err());
        assert!(Spec::parse(&os(&["r4vs", "--job", "run.R", "env", "out.rds"])).is_err());
    }
}
