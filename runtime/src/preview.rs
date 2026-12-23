//! One document panel owns a worker. Headers contain only job, mode and UTF-8
//! byte count. The input thread can stop the active converter during a read.
use std::{
    io::{self, BufRead, Read, Write},
    ops::Range,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
};

#[derive(Default)]
struct Current {
    id: u64,
    child: Option<Child>,
}

impl Current {
    fn replace(&mut self, id: u64) -> io::Result<()> {
        self.id = id;
        if let Some(child) = &mut self.child {
            // A chunk can start processes that hold the output pipes, even after R exits,
            // so end the whole tree. Without taskkill or kill, still end the converter.
            crate::build::stop_tree(child.id());
            let _ = child.kill();
        }
        Ok(())
    }
}

struct Job {
    id: u64,
    mode: String,
    text: String,
}

struct Worker<'a> {
    scratch: &'a Path,
    marker: &'a str,
    current: Mutex<Current>,
}

impl Worker<'_> {
    // The output and the log of one converter.
    fn convert(&self, id: u64, mut command: Command, input: &str) -> io::Result<(String, String)> {
        let (mut stdin, mut stdout, mut stderr) = {
            let mut active = self.current.lock().unwrap();
            if active.id != id {
                return Err(io::Error::other("Cancelled"));
            }
            // Its own group lets Stop end every process a chunk starts.
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            let mut child = command
                .current_dir(self.scratch)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let pipes = (
                child.stdin.take().unwrap(),
                child.stdout.take().unwrap(),
                child.stderr.take().unwrap(),
            );
            active.child = Some(child);
            pipes
        };
        let mut out = Vec::new();
        let mut log = Vec::new();
        let (written, read, logged) = thread::scope(|s| {
            let writer = s.spawn(move || stdin.write_all(input.as_bytes()));
            let errors = s.spawn(|| stderr.read_to_end(&mut log));
            let read = stdout.read_to_end(&mut out);
            drop(stdout);
            (writer.join().unwrap(), read, errors.join().unwrap())
        });
        let status = self.current.lock().unwrap().child.take().unwrap().wait()?;
        let reason = String::from_utf8_lossy(&log).into_owned();
        if !status.success() {
            return Err(io::Error::other(if reason.trim().is_empty() {
                format!("Converter exited with {status}")
            } else {
                reason.trim().to_owned()
            }));
        }
        written?;
        read?;
        logged?;
        // A program a chunk starts can write in another encoding.
        let out = String::from_utf8(out)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        Ok((out, reason))
    }

    // Runs one of the bundled scripts in a clean process of the selected R.
    fn r(&self, id: u64, script: &str, input: &str) -> io::Result<String> {
        let mut cmd = Command::new(selected_r().unwrap_or_else(|| "R".into()));
        crate::r_environment(&mut cmd, self.scratch);
        cmd.env("R4VS_DOCUMENT_DIR", std::env::current_dir()?)
            .env("R4VS_MARKER", self.marker)
            .args(["--vanilla", "--slave", "-e", script]);
        self.convert(id, cmd, input).map(|(out, _)| out)
    }

    fn knit(&self, id: u64, doc: &Document<'_>) -> io::Result<String> {
        self.r(id, include_str!("preview.R"), &doc.marked(self.marker))
            .map_err(|e| doc.failure(&e.to_string(), self.marker))
    }

    // Writes the saved document as a file and returns the path. The tools read the document
    // themselves, so it must hold the approved text both before and after.
    fn produce(&self, id: u64, format: &str, request: &str) -> io::Result<String> {
        let mut parts = request.splitn(3, '\n');
        let mut part = || parts.next().unwrap_or_default();
        let (name, chosen, text) = (part(), part(), part());
        let folder = std::env::current_dir()?;
        let document = folder.join(name);
        unchanged(&document, text)?;
        self.declared(id, chosen, text)?;
        let result = self.write_file(id, format, &document, chosen, text);
        unchanged(&document, text)?;
        result
    }

    fn parameters(&self, id: u64, text: &str) -> io::Result<String> {
        self.r(id, include_str!("parameters.R"), text)
    }

    // Quarto would ignore a name the document does not declare.
    fn declared(&self, id: u64, chosen: &str, text: &str) -> io::Result<()> {
        #[derive(serde::Deserialize)]
        struct Field {
            name: String,
        }
        let chosen: serde_json::Map<String, serde_json::Value> = serde_json::from_str(chosen)?;
        if chosen.is_empty() {
            return Ok(());
        }
        let fields: Vec<Field> = serde_json::from_str(&self.parameters(id, text)?)?;
        let unknown = |name: &&String| !fields.iter().any(|field| field.name == **name);
        match chosen.keys().find(unknown) {
            Some(name) => Err(io::Error::other(format!(
                "The report declares no parameter named {name}."
            ))),
            None => Ok(()),
        }
    }

    // Quarto goes through its own command, like in RStudio. knit.R picks the tool for the rest.
    fn write_file(
        &self,
        id: u64,
        format: &str,
        document: &Path,
        chosen: &str,
        text: &str,
    ) -> io::Result<String> {
        let is = |name| {
            document
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(name))
        };
        let quarto = is("qmd");
        let latex = if is("tex") { text } else { "" };
        if !quarto {
            let input = format!("{}\n{format}_document\n{chosen}\n", document.display());
            // A run that quits early must not hand over the path of an earlier one.
            let written = self.scratch.join("knitted");
            let _ = std::fs::remove_file(&written);
            self.r(id, include_str!("knit.R"), &input)
                .map_err(|e| failed(&e.to_string(), format, latex))?;
            let path = std::fs::read_to_string(written)
                .map_err(|_| io::Error::other("R stopped before the file was written."))?;
            return Ok(path.trim_end().to_owned());
        }
        // JSON is also YAML. It can hold a password, so it is gone again after the run.
        let values = self.scratch.join("parameters.yml");
        if chosen != "{}" {
            std::fs::write(&values, chosen)?;
        }
        let mut result = Err(io::Error::from(io::ErrorKind::NotFound));
        for program in quarto_programs() {
            let mut command = Command::new(program);
            crate::r_environment(&mut command, self.scratch);
            if let Some(bin) = selected_r().as_deref().and_then(Path::parent) {
                command.env("QUARTO_R", bin);
            }
            command
                .arg("render")
                .arg(document)
                .args(["--to", if format == "word" { "docx" } else { format }]);
            if chosen != "{}" {
                command.arg("--execute-params").arg(&values);
            }
            result = self.convert(id, command, "");
            if !matches!(&result, Err(e) if e.kind() == io::ErrorKind::NotFound) {
                break;
            }
        }
        let _ = std::fs::remove_file(&values);
        let (_, log) = result.map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => {
                io::Error::other("Install Quarto on the workspace host, or set QUARTO_PATH to it.")
            }
            _ => failed(&e.to_string(), format, latex),
        })?;
        // Quarto names it from the document's folder, also inside a project.
        log.lines()
            .rev()
            .find_map(|line| line.trim().strip_prefix("Output created: "))
            .map(|created| document.with_file_name(created).display().to_string())
            .ok_or_else(|| io::Error::other("Quarto did not name the file it created."))
    }

    fn html(&self, id: u64, text: &str) -> io::Result<String> {
        let pandoc = ["QUARTO_PANDOC", "RSTUDIO_PANDOC"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|p| {
                p.join(if cfg!(windows) {
                    "pandoc.exe"
                } else {
                    "pandoc"
                })
            })
            .find(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("pandoc"));
        let mut cmd = Command::new(pandoc);
        cmd.args([
            "--sandbox",
            "--standalone",
            "--quiet",
            "--from=markdown-raw_html-raw_tex",
            "--to=html5",
            "--mathml",
            "--no-highlight",
            "--wrap=none",
        ]);
        let (mut page, _) = self.convert(id, cmd, text).map_err(|e| {
            io::Error::other(format!(
                "Pandoc preview failed. Check Pandoc on the workspace host. {e}"
            ))
        })?;
        let start = page
            .find("<body>")
            .ok_or_else(|| io::Error::other("Missing Pandoc body."))?;
        page.drain(..start + "<body>".len());
        let end = page
            .rfind("</body>")
            .ok_or_else(|| io::Error::other("Incomplete Pandoc body."))?;
        page.truncate(end);
        Ok(page)
    }

    fn render(&self, job: &Job, cache: &mut Option<Cache>) -> io::Result<(&'static str, String)> {
        if let Some(format) = ["html", "pdf", "word"].into_iter().find(|f| *f == job.mode) {
            return Ok((format, self.produce(job.id, format, &job.text)?));
        }
        if job.mode == "parameters" {
            return Ok(("parameters", self.parameters(job.id, &job.text)?));
        }
        let doc = Document::parse(&job.text);
        let mut next = None;
        let (kind, markdown) = if job.mode == "data" {
            if doc.incomplete {
                return Err(io::Error::other(
                    "Close the code fence before running the report.",
                ));
            }
            let knitted = self.knit(job.id, &doc)?;
            let outputs = doc.extract(&knitted, self.marker)?;
            let markdown = doc.combine(&outputs);
            next = Some(Cache {
                key: doc.key,
                outputs,
            });
            ("data", markdown)
        } else if job.mode == "reuse"
            && let Some(previous) = cache.as_ref()
            && previous.key == doc.key
            && !doc.incomplete
        {
            ("cached", doc.combine(&previous.outputs))
        } else {
            (
                if job.mode == "reuse" {
                    "changed"
                } else {
                    "draft"
                },
                doc.draft(),
            )
        };
        let html = self.html(job.id, &markdown)?;
        if let Some(cache_entry) = next
            && self.current.lock().unwrap().id == job.id
        {
            *cache = Some(cache_entry);
        }
        Ok((kind, html))
    }
}

// The R a script in this worker runs in: the selected one, then PATH, then on Windows the
// registered one. Without any of them the tool looks for itself.
fn selected_r() -> Option<PathBuf> {
    let default = if cfg!(windows) { "Rterm.exe" } else { "R" };
    std::env::args_os()
        .nth(2)
        .map(PathBuf::from)
        .or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|folder| folder.join(default))
                .find(|path| path.is_file())
        })
        .or_else(crate::versions::registered)
}

// Quarto from its own setting, from PATH, or the one RStudio brings.
fn quarto_programs() -> impl Iterator<Item = PathBuf> {
    let bundled = if cfg!(windows) {
        std::env::var_os("ProgramFiles").map(|folder| {
            Path::new(&folder).join("RStudio/resources/app/bin/quarto/bin/quarto.exe")
        })
    } else if cfg!(target_os = "macos") {
        Some("/Applications/RStudio.app/Contents/Resources/app/quarto/bin/quarto".into())
    } else {
        Some("/usr/lib/rstudio/resources/app/bin/quarto/bin/quarto".into())
    };
    std::env::var_os("QUARTO_PATH")
        .map(PathBuf::from)
        .into_iter()
        .chain([PathBuf::from("quarto")])
        .chain(bundled)
}

// VS Code keeps one kind of line break and no byte order mark.
fn unchanged(document: &Path, text: &str) -> io::Result<()> {
    let disk = std::fs::read(document)?;
    let disk = disk.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&disk);
    let bytes = |text: &[u8]| {
        text.iter()
            .copied()
            .filter(|b| *b != b'\r')
            .collect::<Vec<_>>()
    };
    if bytes(disk) == bytes(text.as_bytes()) {
        return Ok(());
    }
    Err(io::Error::other(
        "The document on disk is not the version that was started. Save it as UTF-8 and try again.",
    ))
}

// knitr names the lines of the chunk that failed, as "report.Rmd:6-8 [label]" or, before
// version 1.45, "lines 6-8 [label] (report.Rmd)". A child document comes before its parent.
fn failed(reason: &str, format: &str, latex: &str) -> io::Error {
    // TeX gives the number and start of a line but not its file, which can be an included one.
    // Only trust it when the document has that text on that line.
    let in_tex = || {
        let mut lines = reason.lines().filter_map(|line| line.strip_prefix("l."));
        lines.find_map(|line| {
            let (number, shown) = line.split_once(' ')?;
            let number = number.parse::<usize>().ok()?;
            let own = latex.lines().nth(number.checked_sub(1)?)?;
            let shown = shown.trim();
            let found = match shown.strip_prefix("...") {
                Some(end) => !end.is_empty() && own.contains(end),
                None => own.trim_start().starts_with(shown),
            };
            (found && !shown.is_empty()).then_some(number)
        })
    };
    let line = reason
        .lines()
        .rev()
        .filter_map(|line| line.trim().strip_prefix("Quitting from "))
        .find_map(|place| {
            let place = place.strip_prefix("lines ").unwrap_or_else(|| {
                let label = place.find(" [").unwrap_or(place.len());
                place[..label].rsplit(':').next().unwrap_or_default()
            });
            place.split('-').next()?.trim().parse::<usize>().ok()
        })
        .or_else(in_tex);
    let reason = reason.replace("\r\n", "\n");
    // Quarto, tinytex and a shell each say it their own way.
    let no_tex = [
        "No TeX installation",
        "No LaTeX installation",
        "latex\"' not found",
        "latex: not found",
    ];
    io::Error::other(match line {
        Some(line) => format!("Line {line} · Render failed\n{reason}"),
        None if format == "pdf" && no_tex.iter().any(|text| reason.contains(text)) => {
            format!("PDF needs TeX. Run tinytex::install_tinytex() in R to install it.\n{reason}")
        }
        None => format!("Render failed\n{reason}"),
    })
}

struct Cache {
    key: Vec<String>,
    outputs: Vec<String>,
}

/// The fence and info string of a line that opens a fenced code block.
fn fence(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    let mark = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let info = trimmed.trim_start_matches(mark);
    let fence = &trimmed[..trimmed.len() - info.len()];
    (fence.len() >= 3).then_some((fence, info.trim()))
}

struct Document<'a> {
    text: &'a str,
    regions: Vec<Range<usize>>,
    key: Vec<String>,
    incomplete: bool,
}

impl<'a> Document<'a> {
    fn parse(text: &'a str) -> Self {
        let mut regions = Vec::new();
        let mut start = None;
        let mut at = 0;
        let mut yaml = None;
        let mut whole = false;
        // As in preview.R, blank lines can stand before the front matter.
        let mut blank = true;
        for line in text.split_inclusive('\n') {
            let trimmed = line.trim();
            let end = at + line.len();
            if blank && trimmed == "---" {
                yaml = Some(text.len());
            } else if yaml == Some(text.len()) && matches!(trimmed, "---" | "...") {
                yaml = Some(end);
            }
            blank &= trimmed.is_empty();
            if let Some((pos, fence, execute)) = start {
                if trimmed == fence {
                    if execute {
                        regions.push(pos..end);
                    }
                    start = None;
                }
            } else if let Some((fence, info)) = fence(line) {
                start = Some((at, fence, info.starts_with('{') && !info.starts_with("{.")));
            } else if trimmed.contains("`r ") || trimmed.contains("`{") {
                whole = true;
            }
            at = end;
        }
        if whole {
            regions.clear();
            regions.push(0..text.len());
        }
        let mut key = vec![text[..yaml.unwrap_or(0)].to_owned()];
        key.extend(regions.iter().map(|r| text[r.clone()].to_owned()));
        Self {
            text,
            regions,
            key,
            incomplete: start.is_some(),
        }
    }

    fn failure(&self, reason: &str, marker: &str) -> io::Error {
        // knitr echoes the wrapped document on failure. Translate the fence
        // location back to the original source before showing the condition.
        let location = reason
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix("Quitting from :"));
        let mut label = String::from("Clean R render failed");
        if let Some(loc) = location
            && let Some(n) = loc.split('-').next().and_then(|v| v.parse::<usize>().ok())
        {
            for (i, r) in self.regions.iter().enumerate() {
                let first = self.text[..r.start].lines().count() + 1;
                let Some(line) = n.checked_sub(4 + i * 8) else {
                    continue;
                };
                if (first..first + self.text[r.clone()].lines().count()).contains(&line) {
                    label = format!("Line {line} · {label}");
                    if let Some((_, chunk)) = loc.split_once(' ') {
                        label.push(' ');
                        label.push_str(chunk);
                    }
                    break;
                }
            }
        }
        let detail = reason
            .split(marker)
            .next()
            .unwrap_or_default()
            .replace("\r\n", "\n");
        let mut detail = detail.trim_end();
        if let Some(first) = self.regions.first() {
            detail = detail
                .strip_suffix(self.text[..first.start].replace("\r\n", "\n").trim_end())
                .unwrap_or(detail)
                .trim_end();
        }
        io::Error::other(format!("{label}\n{detail}"))
    }

    fn marked(&self, marker: &str) -> String {
        let parts: Vec<_> = self
            .regions
            .iter()
            .map(|r| format!("\n\n{marker}\n\n{}\n\n{marker}\n\n", &self.text[r.clone()]))
            .collect();
        self.combine(&parts)
    }

    fn extract(&self, knitted: &str, marker: &str) -> io::Result<Vec<String>> {
        let mut parts = knitted.split(marker);
        let mut result = Vec::new();
        for _ in &self.regions {
            parts.next();
            let output = parts
                .next()
                .ok_or_else(|| io::Error::other("Cannot match the rendered chunks."))?;
            result.push(format!("\n\n{}\n\n", output.trim_matches(['\n', '\r'])));
        }
        if parts.count() != 1 {
            return Err(io::Error::other("Unexpected chunk boundaries."));
        }
        Ok(result)
    }

    fn combine(&self, parts: &[String]) -> String {
        let mut result = String::new();
        let mut at = 0;
        for (r, part) in self.regions.iter().zip(parts) {
            result.push_str(&self.text[at..r.start]);
            result.push_str(part);
            at = r.end;
        }
        result.push_str(&self.text[at..]);
        result
    }

    fn draft(&self) -> String {
        let mut out = String::new();
        for line in self.text.split_inclusive('\n') {
            if let Some((fence, info)) = fence(line)
                && let Some(info) = info.strip_prefix('{')
            {
                let language = info.split([',', ' ', '}']).next().unwrap_or_default();
                if !language.is_empty() && language.chars().all(|c| c.is_ascii_alphanumeric()) {
                    out.push_str(fence);
                    out.push_str(language);
                    out.push('\n');
                    continue;
                }
            }
            out.push_str(line);
        }
        out
    }
}

pub fn run(scratch: &Path, marker: &str) -> io::Result<()> {
    let worker = Worker {
        scratch,
        marker,
        current: Mutex::default(),
    };
    let (tx, rx) = mpsc::channel::<Job>();
    thread::scope(|scope| {
        let worker = &worker;
        let renderer = scope.spawn(move || {
            let mut cache = None;
            while let Ok(job) = rx.recv() {
                if worker.current.lock().unwrap().id != job.id {
                    continue;
                }
                let (kind, body) = worker
                    .render(&job, &mut cache)
                    .unwrap_or_else(|e| ("error", e.to_string()));
                if worker.current.lock().unwrap().id == job.id {
                    let mut out = io::stdout().lock();
                    if body.contains('\0') {
                        write!(out, "{} error\nInvalid NUL in preview response.\0", job.id)?;
                    } else {
                        write!(out, "{} {kind}\n{body}\0", job.id)?;
                    }
                    out.flush()?;
                }
            }
            Ok::<_, io::Error>(())
        });
        let mut input = io::stdin().lock();
        let result = (|| {
            let mut header = String::new();
            while input.read_line(&mut header)? > 0 {
                let mut fields = header.split_whitespace();
                let invalid = || io::Error::other("Invalid preview request");
                let id = fields
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(invalid)?;
                let mode = fields.next().ok_or_else(invalid)?;
                let len = fields
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(invalid)?;
                worker.current.lock().unwrap().replace(id)?;
                if mode != "stop" {
                    let mut text = String::new();
                    if input.by_ref().take(len).read_to_string(&mut text)? as u64 != len {
                        return Err(invalid());
                    }
                    tx.send(Job {
                        id,
                        mode: mode.into(),
                        text,
                    })
                    .map_err(|_| invalid())?;
                }
                header.clear();
            }
            Ok(())
        })();
        worker.current.lock().unwrap().replace(0)?;
        drop(tx);
        renderer.join().unwrap()?;
        result
    })
}

#[cfg(test)]
mod tests {
    use super::{Document, failed};

    #[test]
    fn a_failed_chunk_is_found_in_both_knitr_wordings() {
        for (log, line) in [
            (
                "x\nQuitting from 2026-12 æ.Rmd:6-8 [a]\nError: no",
                "Line 6 · ",
            ),
            (
                "Quitting from C:/r:1/b.qmd:12-14 [unnamed-chunk-1]\n",
                "Line 12 · ",
            ),
            ("Quitting from lines 9-10 [a-1] (b.Rmd) \n", "Line 9 · "),
            (
                "Quitting from kid.Rmd:5-7 [k]\nQuitting from b.Rmd:1-2 [p]\n",
                "Line 1 · ",
            ),
            ("pandoc missing", "Render failed\npandoc missing"),
        ] {
            let text = failed(log, "html", "").to_string();
            assert!(text.starts_with(line), "{text}");
        }
        for log in [
            "No TeX installation was detected.",
            "'\"pdflatex\"' not found",
        ] {
            let text = failed(log, "pdf", "").to_string();
            assert!(text.starts_with("PDF needs TeX."), "{text}");
        }
        for (shown, latex, start) in [
            ("l.2 \\fejl", "a\n  \\fejl her\n", "Line 2 · "),
            (
                "l.2 ...æ \\fejl",
                "a\nen lang linje æ \\fejl her\n",
                "Line 2 · ",
            ),
            // The same number in an included file, and in the .tex Sweave wrote.
            ("l.2 \\fejl", "a\nb\n", "Render failed"),
            ("l.2 \\fejl", "", "Render failed"),
        ] {
            let log = format!("LaTeX errors:\n! Undefined control sequence.\n{shown}\n");
            let text = failed(&log, "pdf", latex).to_string();
            assert!(text.starts_with(start), "{text}");
        }
    }

    const REPORT: &str = "---\ntitle: \"Opgørelse\"\n---\n\nTekst æøå\n\n```{r sample}\nprint(6*7)\n```\n\n```r\nnot run\n```\n\n~~~{.python}\nnot run\n~~~\n\n````{r}\n```\ninside\n````\n";

    #[test]
    fn parse_finds_only_executable_chunks() {
        let doc = Document::parse(REPORT);
        let chunks: Vec<_> = doc.regions.iter().map(|r| &REPORT[r.clone()]).collect();
        assert_eq!(
            chunks,
            [
                "```{r sample}\nprint(6*7)\n```\n",
                "````{r}\n```\ninside\n````\n"
            ]
        );
        assert_eq!(doc.key[0], "---\ntitle: \"Opgørelse\"\n---\n");
        assert_eq!(&doc.key[1..], chunks);
        assert!(!doc.incomplete);
        let later = format!("\n{REPORT}");
        assert_eq!(
            Document::parse(&later).key[0],
            format!("\n{}", doc.key[0]),
            "a changed parameter must not reuse old output"
        );
        assert!(Document::parse("```{r}\nx\n").incomplete);
    }

    #[test]
    fn inline_r_makes_the_whole_document_one_region() {
        let text = "Mean is `r mean(1:3)`.\n\n```{r}\nx\n```\n";
        assert_eq!(Document::parse(text).regions, vec![0..text.len()]);
    }

    #[test]
    fn marked_output_is_extracted_and_combined_in_place() {
        let doc = Document::parse(REPORT);
        let knitted = doc
            .marked("MARK")
            .replace("print(6*7)\n```", "print(6*7)\n## [1] 42\n```")
            .replace("```\ninside\n````", "out");
        let parts = doc.extract(&knitted, "MARK").unwrap();
        let html = doc.combine(&parts);
        assert!(html.contains(
            "Tekst æøå\n\n\n\n```{r sample}\nprint(6*7)\n## [1] 42\n```\n\n\n```r\nnot run"
        ));
        assert!(html.ends_with("~~~\n\n\n\n````{r}\nout\n\n"));
        assert!(doc.extract("no markers", "MARK").is_err());
        assert!(doc.extract(&format!("{knitted}MARK"), "MARK").is_err());
    }

    #[test]
    fn failure_points_at_the_source_line() {
        // What knitr reports when the line containing `needle` fails in the marked document.
        let quitting = |doc: &Document<'_>, needle: &str, chunk: &str| {
            let marked = doc.marked("MARK");
            let line = marked.lines().position(|l| l.contains(needle)).unwrap() + 1;
            format!("Error in eval: boom\nMARK\nQuitting from :{line}-{line} {chunk}")
        };
        let text = "Intro\n\n```{r one}\nx <- 1\n```\n\n```{r two}\ny <- 2\nstop(\"boom\")\n```\n";
        for text in [text.to_owned(), text.replace('\n', "\r\n")] {
            let doc = Document::parse(&text);
            assert_eq!(doc.regions.len(), 2);
            let error = doc.failure(&quitting(&doc, "x <- 1", "[one]"), "MARK");
            assert_eq!(
                error.to_string(),
                "Line 4 · Clean R render failed [one]\nError in eval: boom"
            );
            let error = doc.failure(&quitting(&doc, "stop(", "[two]"), "MARK");
            assert_eq!(
                error.to_string(),
                "Line 9 · Clean R render failed [two]\nError in eval: boom"
            );
        }
        let doc = Document::parse(text);
        let error = doc.failure("plain failure", "MARK").to_string();
        assert_eq!(error, "Clean R render failed\nplain failure");
    }

    #[test]
    fn draft_shows_code_without_running_it() {
        let draft = Document::parse(REPORT).draft();
        assert!(draft.contains("```r\nprint(6*7)\n```"));
        assert!(draft.contains("~~~{.python}\nnot run"));
        assert!(draft.contains("````r\n```\ninside\n````"));
        let tilde = Document::parse("~~~{r, echo=FALSE}\nx\n~~~\n").draft();
        assert_eq!(tilde, "~~~r\nx\n~~~\n");
    }
}
