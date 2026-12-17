//! A separate, explicitly launched Shiny process. Only the launch callback
//! may announce the loopback port. Ordinary app output is never a URL.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::mpsc;
use std::thread;

pub(super) const START: &str = r#"local({
  input <- file("stdin", "r")
  marker <- readLines(input, n = 1L)
  close(input)
  if (!requireNamespace("shiny", quietly = TRUE)) stop("Install shiny in the selected R library.")
  shiny::runApp("app.R", host = "127.0.0.1", port = NULL, quiet = TRUE,
    launch.browser = function(url) {
      cat("\n", marker, url, "\n", sep = "")
      flush(stdout())
    })
})"#;

pub(super) fn run(
    mut input: impl Write,
    output: impl Read + Send + 'static,
    marker: &str,
) -> io::Result<()> {
    writeln!(input, "{marker}")?;
    drop(input);
    let (done, stopped) = mpsc::channel();
    let stop = done.clone();
    thread::spawn(move || {
        let _ = stop.send(io::stdin().read(&mut [0]).map(|_| ()));
    });
    let prefix = format!("{marker}http://127.0.0.1:");
    thread::spawn(move || {
        let _ = done.send(serve(BufReader::new(output), prefix.as_bytes()));
    });
    stopped.recv().map_err(io::Error::other)?
}

fn serve(mut output: impl BufRead, prefix: &[u8]) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if output.read_until(b'\n', &mut line)? == 0 {
            return Err(io::Error::other("Shiny exited before startup"));
        }
        let Some(value) = line.strip_prefix(prefix) else {
            continue;
        };
        let port = std::str::from_utf8(value)
            .ok()
            .and_then(|s| s.trim_end().parse::<std::num::NonZeroU16>().ok())
            .filter(|_| value.ends_with(b"\n"))
            .ok_or_else(|| io::Error::other("Invalid Shiny port"))?;
        writeln!(io::stdout().lock(), "{port}")?;
        io::copy(&mut output, &mut io::sink())?;
        return Ok(());
    }
}
