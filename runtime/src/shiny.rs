//! Isolated app launches. Only a marked startup callback may announce a loopback target.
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

pub(super) const PLUMBER_START: &str = r#"local({
  input <- file("stdin", "r", encoding = "UTF-8")
  lines <- readLines(input, n = 2L)
  close(input)
  marker <- lines[1L]
  api_file <- lines[2L]
  if (!requireNamespace("plumber", quietly = TRUE))
    stop('Install plumber with install.packages("plumber") to run Plumber APIs.', call. = FALSE)
  router <- plumber::pr(api_file)
  host <- "127.0.0.1"
  docs <- NULL
  plumber::pr_set_docs_callback(router, function(url) docs <<- url)
  # Plumber mounts docs before bind. httpuv registers the server only after a
  # successful bind and then services the later queue, also when docs are off.
  before <- length(httpuv::listServers())
  later::later(function() {
    servers <- httpuv::listServers()
    if (length(servers) != before + 1L) stop("Cannot identify the Plumber listener.")
    server <- servers[[before + 1L]]
    origin <- paste0("http://", host, ":", server$getPort(), "/")
    if (!identical(server$getHost(), host) || !is.character(docs) || length(docs) != 1L ||
        is.na(docs) || !startsWith(docs, origin) || any(utf8ToInt(docs) < 32L)) {
      cat("\n", marker, "no-docs\n", sep = "")
    } else {
      cat("\n", marker, enc2utf8(docs), "\n", sep = "")
    }
    flush(stdout())
  })
  plumber::pr_run(router, host = host, quiet = TRUE)
})"#;

pub(super) fn run(
    mut input: impl Write,
    output: impl Read + Send + 'static,
    marker: &str,
) -> io::Result<()> {
    writeln!(input, "{marker}")?;
    drop(input);
    wait_loopback(output, marker, "Shiny")
}

pub(super) fn run_plumber(
    mut input: impl Write,
    output: impl Read + Send + 'static,
    marker: &str,
    file: &str,
) -> io::Result<()> {
    writeln!(input, "{marker}")?;
    writeln!(input, "{file}")?;
    drop(input);
    wait_loopback(output, marker, "Plumber")
}

fn wait_loopback(
    output: impl Read + Send + 'static,
    marker: &str,
    name: &'static str,
) -> io::Result<()> {
    let (done, stopped) = mpsc::channel();
    let stop = done.clone();
    thread::spawn(move || {
        let _ = stop.send(io::stdin().read(&mut [0]).map(|_| ()));
    });
    let prefix = marker.to_owned();
    thread::spawn(move || {
        let _ = done.send(serve(BufReader::new(output), prefix.as_bytes(), name));
    });
    stopped.recv().map_err(io::Error::other)?
}

fn serve(mut output: impl BufRead, prefix: &[u8], name: &str) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if output.read_until(b'\n', &mut line)? == 0 {
            return Err(io::Error::other(format!("{name} exited before startup")));
        }
        let Some(value) = line.strip_prefix(prefix) else {
            continue;
        };
        let value = std::str::from_utf8(value)
            .ok()
            .and_then(|s| s.strip_suffix('\n'))
            .map(|s| s.trim_end_matches('\r'))
            .ok_or_else(|| io::Error::other(format!("Invalid {name} startup message")))?;
        if name == "Plumber" && value == "no-docs" {
            writeln!(io::stdout().lock(), "no-docs")?;
            return Err(io::Error::other("Plumber has no local documentation URL"));
        }
        let target = value
            .strip_prefix("http://127.0.0.1:")
            .ok_or_else(|| io::Error::other(format!("Invalid {name} address")))?;
        if name == "Plumber" {
            let (port, _) = target
                .split_once('/')
                .ok_or_else(|| io::Error::other("Missing Plumber documentation path"))?;
            port.parse::<std::num::NonZeroU16>()
                .map_err(io::Error::other)?;
            writeln!(io::stdout().lock(), "{value}")?;
        } else {
            let port = target
                .parse::<std::num::NonZeroU16>()
                .map_err(io::Error::other)?;
            writeln!(io::stdout().lock(), "{port}")?;
        }
        io::copy(&mut output, &mut io::sink())?;
        return Err(io::Error::other(format!("{name} exited")));
    }
}
