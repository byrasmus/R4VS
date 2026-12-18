//! A package build in its own R process, like RStudio's Build pane. Output
//! passes through unchanged. Closing standard input stops the build and the
//! processes it started, such as R CMD check, make and compilers.
use std::io::{self, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;

// The fixed R call for each action, shown first in the log like RStudio does.
// Failures exit nonzero so the result is truthful.
pub(super) fn call(action: &str) -> Option<&'static str> {
    Some(match action {
        "test" => "devtools::test(stop_on_failure = TRUE)",
        "check" => "devtools::check(document = FALSE, error_on = \"warning\")",
        "document" => "devtools::document()",
        _ => return None,
    })
}

pub(super) fn program(call: &str) -> String {
    format!(
        r#"local({{
  if (!requireNamespace("devtools", quietly = TRUE))
    stop("Install devtools in the selected R library: install.packages(\"devtools\")", call. = FALSE)
  {call}
  invisible()
}})"#
    )
}

enum Event {
    Stop,
    Exit(io::Result<ExitStatus>),
    Drained(io::Result<()>),
}

// Returns the exit code, or None when the build was stopped or ended by a signal.
// The build runs until R has exited and its output has ended. A process R left
// behind can keep the output open, so Stop still ends the build after R exits.
pub(super) fn run(mut child: Child, mut output: io::PipeReader) -> io::Result<Option<i32>> {
    let pid = child.id();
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
    while !(status.is_some() && (drained || stopped)) {
        match event.recv().map_err(io::Error::other)? {
            Event::Stop if !stopped => {
                stopped = true;
                stop_tree(pid);
            }
            Event::Stop => {}
            Event::Exit(exit) => status = Some(exit?),
            Event::Drained(result) => {
                // The host stopped reading, so nobody can see or stop this build.
                if result.is_err() && status.is_none() {
                    stop_tree(pid);
                }
                result?;
                drained = true;
            }
        }
    }
    Ok(status.and_then(|status| status.code()).filter(|_| !stopped))
}

// End the R process and its descendants. A failure means they have already exited.
pub(crate) fn stop_tree(pid: u32) {
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("taskkill");
        command.args(["/PID", &pid.to_string(), "/T", "/F"]);
        command
    };
    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new("kill");
        command.args(["-s", "KILL", "--", &format!("-{pid}")]);
        command
    };
    let _ = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}
