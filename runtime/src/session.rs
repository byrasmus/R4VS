use crate::window::Window;
use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::num::NonZeroU32;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;

const VERSION: u8 = 2;
// One active read plus room for Help, Packages and a table window.
const READ_CAPACITY: usize = 4;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Origin {
    User,
    Agent,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Command {
    #[serde(skip)]
    Code {
        frame: Vec<u8>,
        start: usize,
        pane: Option<Pane>,
    },
    Wait {
        wait: bool,
    },
    #[serde(skip)]
    Console {
        frame: Vec<u8>,
        start: usize,
        pane: Option<Pane>,
        owner: NonZeroU32,
        continuation: Option<u32>,
        source_line: Option<NonZeroU32>,
        source_path: Option<String>,
    },
    Cancel {
        owner: NonZeroU32,
        cancel: u32,
    },
    Respond(Response),
    HostReply {
        #[serde(rename = "hostReply")]
        host_reply: HostReplyMsg,
    },
    Interrupt {
        interrupt: u32,
    },
    Table {
        table: Window,
    },
    Query(Query),
}

impl Command {
    fn is_read(&self) -> bool {
        match self {
            Self::Query(
                Query::Forget(_)
                | Query::Export { .. }
                | Query::Parameters(_)
                | Query::Profile { .. }
                | Query::Breakpoints { .. }
                | Query::Connections { .. },
            ) => false,
            Self::Table { table } => table.export.is_none(),
            Self::Query(_) => true,
            _ => false,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ImportScope {
    Plan,
    Preview,
    All,
}

#[derive(Deserialize, Serialize)]
struct ProjectFile {
    path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

// R answers these as they are.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Query {
    Packages {},
    Description {
        text: String,
    },
    Project {
        files: Vec<ProjectFile>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        symbol: Option<String>,
    },
    #[serde(rename = "packageNames")]
    PackageNames(Vec<String>),
    Breakpoints {
        path: String,
        lines: Vec<NonZeroU32>,
    },
    Outdated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repos: Option<String>,
    },
    Reference {
        package: String,
        topic: String,
    },
    Object {
        name: String,
        limit: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<String>,
    },
    Env {
        name: String,
    },
    #[serde(rename = "importPreview")]
    ImportPreview {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<ImportScope>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        header: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skip: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sheet: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<bool>,
        #[serde(default, rename = "colTypes", skip_serializing_if = "Option::is_none")]
        col_types: Option<std::collections::BTreeMap<String, String>>,
    },
    Connections {
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        table: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        driver: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, rename = "codeOnly", skip_serializing_if = "Option::is_none")]
        code_only: Option<bool>,
    },
    Help {
        #[serde(default)]
        topic: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        package: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        search: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vignette: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        text: bool,
    },
    // Replay a recorded plot in R memory at the requested pixel size. Only the
    // pane's size becomes the size of the next new plot.
    Render {
        plot: String,
        width: u32,
        height: u32,
        scale: f64,
        #[serde(default)]
        pane: bool,
        // The view's editor background and foreground as 0xRRGGBB. Absent keeps the plot's colours.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        colors: Option<[u32; 2]>,
    },
    // Rust chooses the temporary device path. The caller supplies only the destination.
    Export {
        plot: String,
        format: ImageFormat,
        width: u32,
        height: u32,
        scale: f64,
        path: String,
        #[serde(skip_deserializing)]
        staging: String,
    },
    Forget(PlotRemoval),
    Profile {
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval: Option<f64>,
    },
    Format {
        code: String,
        mode: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        indent: Option<u8>,
        #[serde(
            default,
            rename = "baseIndent",
            skip_serializing_if = "Option::is_none"
        )]
        base_indent: Option<String>,
        #[serde(default, rename = "firstLine", skip_serializing_if = "Option::is_none")]
        first_line: Option<usize>,
        #[serde(default, rename = "lastLine", skip_serializing_if = "Option::is_none")]
        last_line: Option<usize>,
    },
    #[serde(rename = "renvStatus")]
    RenvStatus {
        project: String,
        #[serde(default, rename = "resolveOnly")]
        resolve_only: bool,
    },
    Diagnostics {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        packages: Vec<String>,
    },
    // The front matter of a report, whose params R defines before code from the report runs.
    Parameters(String),
}

#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
enum PlotRemoval {
    Selected { plot: String },
    History { plots: Vec<String> },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ImageFormat {
    Png,
    Jpeg,
    Tiff,
    Svg,
    Pdf,
}

// Internal requests to the R helper.
#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Ask<'a> {
    Table(&'a Window),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pane {
    width: u32,
    height: u32,
    scale: f64,
    colors: Option<[u32; 2]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    v: u8,
    session: String,
    id: u32,
    origin: Origin,
    #[serde(borrow)]
    pane: Option<&'a RawValue>,
    #[serde(borrow)]
    command: &'a RawValue,
}

// RawValue validates the JSON syntax. Check the wire type without unescaping it.
#[derive(Serialize)]
struct EncodedText<'a>(&'a RawValue);

impl<'de: 'a, 'a> Deserialize<'de> for EncodedText<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(source: D) -> Result<Self, D::Error> {
        let value = <&RawValue>::deserialize(source)?;
        if !value.get().starts_with('"') {
            return Err(serde::de::Error::custom("Expected a JSON string"));
        }
        Ok(Self(value))
    }
}

// Keep absent preview fields out of the host protocol, including R's nulls.
#[derive(Deserialize, Serialize)]
struct Object<'a> {
    #[serde(borrow)]
    name: EncodedText<'a>,
    // The name as R code, only when R does not read it bare.
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<EncodedText<'a>>,
    #[serde(borrow)]
    kind: EncodedText<'a>,
    rows: Option<usize>,
    cols: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview: Option<EncodedText<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sample: Option<EncodedText<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    s4: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dbi: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<bool>,
}

#[derive(Deserialize, Serialize)]
struct Snapshot<'a> {
    #[serde(borrow, skip_serializing_if = "Option::is_none")]
    objects: Option<Vec<Object<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'a RawValue>,
    count: usize,
    #[serde(rename = "cpuMs", skip_serializing_if = "Option::is_none")]
    cpu_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attached: Option<Vec<EncodedText<'a>>>,
    #[serde(rename = "searchPath", skip_serializing_if = "Option::is_none")]
    search_path: Option<Vec<EncodedText<'a>>>,
    #[serde(borrow, skip_serializing_if = "Option::is_none")]
    layers: Option<Vec<EncodedText<'a>>>,
    error: Option<EncodedText<'a>>,
    plot: Option<EncodedText<'a>>,
    // Earlier pages of the same run. R records them, but only `plot` has an image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pages: Option<Vec<EncodedText<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    packages: Option<&'a RawValue>,
    #[serde(rename = "packageName", skip_serializing_if = "Option::is_none")]
    package_name: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    breakpoints: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outdated: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    env: Option<&'a RawValue>,
    #[serde(rename = "importPreview", skip_serializing_if = "Option::is_none")]
    import_preview: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reference: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    help: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    table: Option<&'a RawValue>,
    // Length of the PNG that follows the reply line.
    #[serde(skip_serializing)]
    image: Option<usize>,
    // Pixel size of that PNG.
    #[serde(skip_serializing_if = "Option::is_none")]
    render: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exported: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    formatted: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<&'a RawValue>,
    #[serde(rename = "renvStatus", skip_serializing_if = "Option::is_none")]
    renv_status: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connections: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<&'a RawValue>,
    // R's working directory after code ran. Empty when R could not read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    wd: Option<EncodedText<'a>>,
}

#[derive(Serialize)]
struct Reply<'a> {
    v: u8,
    session: &'a str,
    id: u32,
    origin: Origin,
    output: &'a str,
    #[serde(skip_serializing_if = "<[Mark]>::is_empty")]
    marks: &'a [Mark],
    result: &'a Snapshot<'a>,
    #[serde(rename = "tableBytes", skip_serializing_if = "Option::is_none")]
    table_bytes: Option<usize>,
    #[serde(rename = "imageBytes", skip_serializing_if = "Option::is_none")]
    image_bytes: Option<usize>,
}

// Start and end in UTF-16 units, as both the host and the view count, and 1 for a warning.
type Mark = (usize, usize, u8);

// Takes out the marks that session.R puts around messages and warnings.
fn unmark<'a>(text: Cow<'a, str>, marker: &str) -> (Cow<'a, str>, Vec<Mark>) {
    let token = format!("\u{1}{marker}");
    if !text.contains(&token) {
        return (text, Vec::new());
    }
    let mut parts = text.split(&token);
    let mut plain = parts.next().unwrap_or_default().to_owned();
    let mut at = plain.encode_utf16().count();
    let mut marks: Vec<Mark> = Vec::new();
    for part in parts {
        let mut rest = part.chars();
        let kind = rest.next();
        let start = at;
        at += rest.as_str().encode_utf16().count();
        plain.push_str(rest.as_str());
        let kind = match kind {
            Some('m') => 0,
            Some('w') => 1,
            _ => continue,
        };
        match marks.last_mut() {
            Some(last) if last.1 == start && last.2 == kind => last.1 = at,
            _ => marks.push((start, at, kind)),
        }
    }
    (Cow::Owned(plain), marks)
}

enum Event {
    Request(Vec<u8>),
    Callback(Callback, String, Vec<u8>),
    HostCall(Vec<u8>),
    Reply {
        bytes: Vec<u8>,
        output: usize,
        body: usize,
        // Start of a binary payload after the JSON line, or bytes.len().
        image: usize,
    },
    Failed(io::Error),
    Closed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostReplyMsg {
    call: u32,
    ok: bool,
    #[serde(default)]
    value: Option<serde_json::Value>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    owner: NonZeroU32,
    execution: u32,
    prompt: Option<u32>,
    answer: Option<String>,
    frame: Option<NonZeroU32>,
    interrupt: Option<bool>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DebugScope {
    frame: NonZeroU32,
    frames: Vec<Box<RawValue>>,
    // The selected function's own text, which tells whether the editor still holds it.
    here: Option<Box<RawValue>>,
    objects: Box<RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Callback {
    epoch: NonZeroU32,
    size: usize,
    capacity: u32,
    kind: PromptKind,
    scope: Option<DebugScope>,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum PromptKind {
    Input,
    Code,
    Debug,
}

struct Execution {
    id: u32,
    owner: NonZeroU32,
    epoch: NonZeroU32,
    last_prompt: u32,
    capacity: Option<u32>,
    debugging: bool,
    frames: usize,
    caller: bool,
    stopping: bool,
}

impl Execution {
    fn respond(
        &mut self,
        pipe: &mut io::PipeWriter,
        reply: Response,
        origin: Origin,
    ) -> io::Result<Result<(), &'static str>> {
        if self.stopping
            || self.id != reply.execution
            || self.owner != reply.owner
            || reply.prompt != self.capacity.map(|_| self.last_prompt)
        {
            return Ok(Err("Stale or foreign R input request"));
        }
        let length = match (&reply.answer, reply.interrupt, reply.frame) {
            (None, Some(true), None) if matches!(origin, Origin::User) => {
                self.stopping = true;
                0
            }
            (None, None, Some(frame)) if self.capacity.is_some() && self.debugging => {
                if frame.get() as usize > self.frames {
                    return Ok(Err("Frame is not in this call stack"));
                }
                u32::MAX
            }
            (Some(answer), None, None) => {
                let Some(capacity) = self.capacity else {
                    return Ok(Err("R is not waiting for input"));
                };
                if self.caller {
                    return Ok(Err("Select the innermost frame to evaluate or step"));
                }
                if matches!(origin, Origin::Agent)
                    && !(self.debugging && matches!(answer.as_str(), "c" | "n" | "s" | "f"))
                {
                    return Ok(Err(
                        "Expected an approved debugger command at a browser stop",
                    ));
                }
                // R needs both a newline and a terminating NUL in its own buffer.
                if answer.contains(['\n', '\r', '\0']) || answer.len() > (capacity - 2) as usize {
                    return Ok(Err("Enter one line that fits the current R input buffer"));
                }
                answer.len() as u32 + 1
            }
            _ => {
                return Ok(Err(
                    "Expected one answer, frame selection or manual interrupt",
                ));
            }
        };
        pipe.write_all(&self.epoch.get().to_le_bytes())?;
        pipe.write_all(&length.to_le_bytes())?;
        if let Some(frame) = reply.frame {
            pipe.write_all(&frame.get().to_le_bytes())?;
        }
        if let Some(answer) = reply.answer {
            writeln!(pipe, "{answer}")?;
        }
        self.capacity = None;
        Ok(Ok(()))
    }
}

fn requests(tx: &SyncSender<Event>) -> io::Result<()> {
    let mut input = io::stdin().lock();
    loop {
        let mut line = Vec::new();
        input.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            return Ok(());
        }
        if tx.send(Event::Request(line)).is_err() {
            return Ok(());
        }
    }
}

// The image writer starts its JSON with the payload length.
fn image_size(body: &[u8]) -> Option<usize> {
    let digits = body.strip_prefix(br#"{"image":"#)?;
    let end = digits.iter().position(|b| !b.is_ascii_digit())?;
    if end == 0 || digits[end] != b',' {
        return None;
    }
    std::str::from_utf8(&digits[..end]).ok()?.parse().ok()
}

// R can print arbitrary text, including partial lines. Only the per-process
// delimiter separates a reply. This is framing, never an R security boundary.
fn replies(
    pipe: impl Read,
    marker: &[u8],
    callback: Option<&str>,
    tx: &SyncSender<Event>,
) -> io::Result<()> {
    let mut reader = BufReader::new(pipe);
    // One allocation holds both console output and the borrowed control frame.
    let mut bytes = Vec::new();
    loop {
        let start = bytes.len();
        if reader.read_until(b'\n', &mut bytes)? == 0 {
            return Err(io::Error::other("R closed its reply stream"));
        }
        if let Some(header) =
            callback.and_then(|prefix| bytes[start..].strip_prefix(prefix.as_bytes()))
        {
            let event: Callback = serde_json::from_slice(header)?;
            let mut raw = Vec::new();
            if start == 0
                || !header.ends_with(b"\n")
                || reader
                    .by_ref()
                    .take(event.size as u64)
                    .read_to_end(&mut raw)?
                    != event.size
            {
                return Err(io::Error::other("Incomplete R callback"));
            }
            let question = String::from_utf8(raw)
                .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
            // Drop only the probe's framing LF. Keep all preceding output.
            bytes.truncate(start - 1);
            // Move each completed segment once. The host retains it for the final Console entry.
            let output = if event.kind == PromptKind::Debug {
                std::mem::take(&mut bytes)
            } else {
                Vec::new()
            };
            if tx.send(Event::Callback(event, question, output)).is_err() {
                return Ok(());
            }
            continue;
        }
        if bytes[start..].starts_with(marker) && bytes.get(start + marker.len()) == Some(&b'H') {
            if bytes.last() != Some(&b'\n') {
                return Err(io::Error::other("Incomplete R hostCall frame"));
            }
            let payload_start = start + marker.len() + 1;
            let ending = if bytes.ends_with(b"\r\n") {
                &b"\r\n"[..]
            } else {
                &b"\n"[..]
            };
            let payload = bytes[payload_start..bytes.len() - ending.len()].to_vec();
            let keep = bytes[..start]
                .strip_suffix(ending)
                .unwrap_or(&bytes[..start])
                .len();
            bytes.truncate(keep);
            if tx.send(Event::HostCall(payload)).is_err() {
                return Ok(());
            }
            continue;
        }
        if !bytes[start..].starts_with(marker) {
            continue;
        }
        if bytes.last() != Some(&b'\n') {
            return Err(io::Error::other("Incomplete R frame"));
        }
        let body = start + marker.len();
        // The helper writes the same line ending before and after the JSON.
        let ending = if bytes.ends_with(b"\r\n") {
            &b"\r\n"[..]
        } else {
            &b"\n"[..]
        };
        let output = bytes[..start]
            .strip_suffix(ending)
            .unwrap_or(&bytes[..start])
            .len();
        let image = bytes.len();
        if let Some(size) = image_size(&bytes[body..]) {
            // Only the Rust image writer emits this prefix and length.
            if reader.by_ref().take(size as u64).read_to_end(&mut bytes)? != size {
                return Err(io::Error::other("Incomplete R image"));
            }
        }
        if tx
            .send(Event::Reply {
                bytes: std::mem::take(&mut bytes),
                output,
                body,
                image,
            })
            .is_err()
        {
            return Ok(());
        }
    }
}

// The request R is evaluating and whether an interrupt was already sent for it.
struct Flight {
    request: u32,
    origin: Origin,
    interrupted: bool,
    host_calls: bool,
}

struct Session<'a, W> {
    input: W,
    callbacks: Option<io::PipeWriter>,
    // Where the viewer library in R listens for interrupts, or why it cannot.
    interrupts: Result<std::fs::File, String>,
    // Lines written to R. The viewer library counts the same lines.
    lines: u32,
    flight: Option<Flight>,
    frame: Vec<u8>,
    // Start of the binary payload in frame.
    image: usize,
    events: Receiver<Event>,
    id: &'a str,
    marker: &'a str,
    last_request: u32,
    reading: bool,
    host_call_seq: u32,
    pending_host_call: Option<u32>,
    waiting: VecDeque<(u32, Origin, Command)>,
}

// RawValue checks JSON syntax but permits isolated UTF-16 surrogates.
// jsonlite can replace them or silently stop at NUL. Never run a prefix.
fn valid_r_text(raw: &str) -> bool {
    let mut bytes = raw.bytes();
    let mut high = false;
    while let Some(byte) = bytes.next() {
        if byte == b'\\' && bytes.next() == Some(b'u') {
            let code = bytes.by_ref().take(4).fold(0, |n, digit| {
                n * 16 + (digit as char).to_digit(16).unwrap_or_default()
            });
            if code == 0 || high != (0xdc00..=0xdfff).contains(&code) {
                return false;
            }
            high = (0xd800..=0xdbff).contains(&code);
        } else if high {
            return false;
        }
    }
    !high
}

// A disconnected host must still reach child and directory cleanup in main.
fn control(record: impl Serialize) -> io::Result<()> {
    let mut stdout = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut stdout, &record)?;
    writeln!(stdout)?;
    stdout.flush()
}

impl<W: Write> Session<'_, W> {
    fn reject(&self, request: u32, reason: &str) -> io::Result<()> {
        control(json!({"v":VERSION,"session":self.id,"id":request,"rejected":reason}))
    }

    // A user may stop any request R is evaluating. Copilot may stop only its own.
    fn interrupt(&mut self, id: u32, origin: Origin, target: u32) -> io::Result<()> {
        let refusal = match &self.flight {
            Some(flight) if flight.request == target => (matches!(origin, Origin::Agent)
                && matches!(flight.origin, Origin::User))
            .then_some("Copilot can only interrupt its own request"),
            _ => Some("That request is no longer running"),
        };
        if let Some(reason) = refusal {
            return self.reject(id, reason);
        }
        let pipe = match &mut self.interrupts {
            Ok(pipe) => pipe,
            Err(reason) => {
                let reason = reason.clone();
                return self.reject(id, &reason);
            }
        };
        let flight = self.flight.as_mut().expect("checked above");
        if !flight.interrupted {
            let mut frame = [0; 8];
            frame[..4].copy_from_slice(&self.lines.to_le_bytes());
            if pipe.write_all(&frame).and_then(|_| pipe.flush()).is_err() {
                return self.reject(id, "R4VS lost its interrupt channel to R");
            }
            flight.interrupted = true;
        }
        control(json!({"v":VERSION,"session":self.id,"id":id,"interrupting":target}))
    }

    // Prompt tokens are request IDs. Even a refused busy request cannot be replayed.
    fn accept(&mut self, mut frame: Vec<u8>) -> io::Result<Option<(u32, Origin, Command)>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Console<'a> {
            #[serde(borrow)]
            console: EncodedText<'a>,
            owner: NonZeroU32,
            continuation: Option<u32>,
            #[serde(rename = "sourceLine")]
            source_line: Option<NonZeroU32>,
            #[serde(rename = "sourcePath")]
            source_path: Option<String>,
        }
        let request: Request = serde_json::from_slice(&frame)?;
        if request.v != VERSION || request.session != self.id || request.id <= self.last_request {
            self.reject(request.id, "Invalid session, protocol or request sequence")?;
            return Ok(None);
        }
        self.last_request = request.id;
        let id = request.id;
        let origin = request.origin;
        let raw = request.command.get();
        let pane = match request.pane.map(|p| serde_json::from_str::<Pane>(p.get())) {
            None => None,
            Some(Ok(p))
                if (1..=100_000).contains(&p.width)
                    && (1..=100_000).contains(&p.height)
                    && p.scale > 0.0
                    && p.scale <= 16.0
                    && p.colors
                        .is_none_or(|colors| colors.iter().all(|&c| c <= 0xffffff)) =>
            {
                Some(p)
            }
            _ => {
                self.reject(id, "Invalid plot pane")?;
                return Ok(None);
            }
        };
        // Keep escaped source in the original input allocation. Only validated
        // string or Console frames can reach the execution path unchanged.
        if !(raw.starts_with('"') || raw.starts_with('{')) || !valid_r_text(raw) {
            self.reject(id, "Invalid command or unsupported R string")?;
            return Ok(None);
        }
        let command = if raw.starts_with('"') {
            let start = raw.as_ptr() as usize - frame.as_ptr() as usize;
            frame.truncate(start + raw.len());
            Command::Code { frame, start, pane }
        } else if let Ok(Console {
            console: EncodedText(text),
            owner,
            continuation,
            source_line,
            source_path,
        }) = serde_json::from_str(raw)
        {
            // The original escaped code and its starting line reach R. Routing stays here.
            let start = text.get().as_ptr() as usize - frame.as_ptr() as usize;
            frame.truncate(start + text.get().len());
            Command::Console {
                frame,
                start,
                pane,
                owner,
                continuation,
                source_line,
                source_path,
            }
        } else if pane.is_none()
            && let Ok(command) = serde_json::from_str(raw)
        {
            command
        } else {
            self.reject(id, "Invalid query")?;
            return Ok(None);
        };
        Ok(Some((id, origin, command)))
    }

    fn next(&mut self) -> io::Result<Option<(u32, Origin, Command)>> {
        if let Some(request) = self.waiting.pop_front() {
            return Ok(Some(request));
        }
        loop {
            match self.events.recv() {
                Ok(Event::Request(request)) => {
                    if let Some(request) = self.accept(request)? {
                        return Ok(Some(request));
                    }
                }
                Ok(Event::Reply { .. } | Event::Callback(..) | Event::HostCall(_)) => {
                    return Err(io::Error::other("Unsolicited R reply"));
                }
                Ok(Event::Failed(error)) => return Err(error),
                Ok(Event::Closed) | Err(_) => return Ok(None),
            }
        }
    }

    fn wait<'a, T: Deserialize<'a>>(
        &'a mut self,
        target: Option<(u32, NonZeroU32)>,
    ) -> io::Result<Option<(T, &'a [u8], bool)>> {
        let mut active: Option<Execution> = None;
        let mut interrupted_output = Vec::new();
        loop {
            match self.events.recv() {
                Ok(Event::Callback(event, question, output)) => {
                    let Some((id, owner)) = target else {
                        return Err(io::Error::other("Unexpected R callback"));
                    };
                    if event.capacity == 0 {
                        if let Some(exec) = &mut active {
                            if !exec.stopping || exec.epoch != event.epoch {
                                return Err(io::Error::other("Unexpected R execution resume"));
                            }
                            exec.stopping = false;
                        } else {
                            active = Some(Execution {
                                id,
                                owner,
                                epoch: event.epoch,
                                last_prompt: 0,
                                capacity: None,
                                debugging: false,
                                frames: 0,
                                caller: false,
                                stopping: false,
                            });
                        }
                        control(
                            json!({"v":VERSION,"session":self.id,"id":id,"owner":owner,"running":true}),
                        )?;
                        continue;
                    }
                    let Some(exec) = &mut active else {
                        return Err(io::Error::other("Missing R execution"));
                    };
                    if exec.epoch != event.epoch || exec.capacity.is_some() || event.capacity < 2 {
                        return Err(io::Error::other("Invalid R callback"));
                    }
                    let output =
                        if event.kind == PromptKind::Debug && !interrupted_output.is_empty() {
                            interrupted_output.extend(output);
                            std::mem::take(&mut interrupted_output)
                        } else {
                            output
                        };
                    if exec.stopping {
                        // Interrupt crossed a stop before it could be displayed.
                        // Its output still belongs to the final Console entry.
                        if event.kind == PromptKind::Debug {
                            interrupted_output = output;
                        }
                        continue;
                    }
                    exec.last_prompt = exec
                        .last_prompt
                        .checked_add(1)
                        .ok_or_else(|| io::Error::other("R prompt counter exhausted"))?;
                    exec.capacity = Some(event.capacity);
                    exec.debugging = event.kind == PromptKind::Debug;
                    exec.frames = event.scope.as_ref().map_or(0, |scope| scope.frames.len());
                    exec.caller = event
                        .scope
                        .as_ref()
                        .is_some_and(|scope| scope.frame.get() > 1);
                    if let Some(scope) = &event.scope
                        && (!exec.debugging || scope.frame.get() as usize > exec.frames)
                    {
                        return Err(io::Error::other("Invalid R frame selection"));
                    }
                    #[derive(Serialize)]
                    struct Prompt<'a> {
                        v: u8,
                        session: &'a str,
                        id: u32,
                        owner: NonZeroU32,
                        prompt: u32,
                        kind: PromptKind,
                        question: &'a str,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        segment: Option<&'a str>,
                        #[serde(skip_serializing_if = "<[Mark]>::is_empty")]
                        marks: &'a [Mark],
                        #[serde(skip_serializing_if = "Option::is_none")]
                        scope: Option<DebugScope>,
                    }
                    let (text, marks) = unmark(String::from_utf8_lossy(&output), self.marker);
                    control(Prompt {
                        v: VERSION,
                        session: self.id,
                        id,
                        owner,
                        prompt: exec.last_prompt,
                        kind: event.kind,
                        question: &question,
                        segment: exec.debugging.then_some(&text),
                        marks: &marks,
                        scope: event.scope,
                    })?;
                }
                Ok(Event::HostCall(payload)) => {
                    let Some(flight) = self.flight.as_ref().filter(|flight| flight.host_calls)
                    else {
                        // A plot replay or DBI method can invoke rstudioapi. R is
                        // waiting for an RPC reply, even for an unapproved query.
                        serde_json::to_writer(
                            &mut self.input,
                            &json!({
                                "ok": false, "error": "rstudioapi is unavailable during an R query."
                            }),
                        )?;
                        writeln!(self.input)?;
                        self.input.flush()?;
                        continue;
                    };
                    if self.pending_host_call.is_some() {
                        return Err(io::Error::other("Unexpected R hostCall"));
                    }
                    let raw: Box<RawValue> = serde_json::from_slice(&payload)?;
                    self.host_call_seq = self
                        .host_call_seq
                        .checked_add(1)
                        .ok_or_else(|| io::Error::other("R hostCall counter exhausted"))?;
                    let call_id = self.host_call_seq;
                    self.pending_host_call = Some(call_id);
                    #[derive(Serialize)]
                    struct HostCallOut<'a> {
                        v: u8,
                        session: &'a str,
                        id: u32,
                        origin: Origin,
                        #[serde(rename = "hostCall")]
                        host_call: u32,
                        payload: &'a RawValue,
                    }
                    control(HostCallOut {
                        v: VERSION,
                        session: self.id,
                        id: flight.request,
                        origin: flight.origin,
                        host_call: call_id,
                        payload: raw.as_ref(),
                    })?;
                }
                Ok(Event::Request(request)) => {
                    let Some((id, origin, command)) = self.accept(request)? else {
                        continue;
                    };
                    if let Command::Interrupt { interrupt } = command {
                        self.interrupt(id, origin, interrupt)?;
                        continue;
                    }
                    if let Command::HostReply { host_reply } = command {
                        if self.pending_host_call != Some(host_reply.call) {
                            self.reject(id, "Stale or unexpected hostReply")?;
                            continue;
                        }
                        self.pending_host_call = None;
                        #[derive(Serialize)]
                        struct WireHostReply<'a> {
                            ok: bool,
                            #[serde(skip_serializing_if = "Option::is_none")]
                            value: Option<&'a serde_json::Value>,
                            #[serde(skip_serializing_if = "Option::is_none")]
                            error: Option<&'a str>,
                        }
                        serde_json::to_writer(
                            &mut self.input,
                            &WireHostReply {
                                ok: host_reply.ok,
                                value: host_reply.value.as_ref(),
                                error: host_reply.error.as_deref(),
                            },
                        )?;
                        // Do not increment self.lines: session.R only advances its interrupt counter
                        // at the top-level command loop, not inside host_rpc's readLines().
                        writeln!(self.input)?;
                        self.input.flush()?;
                        control(json!({"v":VERSION,"session":self.id,"id":id,"accepted":true}))?;
                        continue;
                    }
                    if let Command::Respond(reply) = command {
                        if let (Some(exec), Some(pipe)) = (&mut active, &mut self.callbacks) {
                            match exec.respond(pipe, reply, origin)? {
                                Ok(()) => control(
                                    json!({"v":VERSION,"session":self.id,"id":id,"accepted":true}),
                                )?,
                                Err(reason) => self.reject(id, reason)?,
                            }
                        } else {
                            self.reject(id, "No matching manual R execution")?;
                        }
                        continue;
                    }
                    // A turn holds no code and closes admission until prior reads finish.
                    // Either origin may wait behind a read, such as a plot redraw. Only a user
                    // submission waits for a turn. Code never queues.
                    let room = match command {
                        Command::Wait { wait: true } => matches!(origin, Origin::User),
                        _ if command.is_read() => self.waiting.len() < READ_CAPACITY - 1,
                        _ => false,
                    };
                    if self.reading
                        && room
                        && !matches!(self.waiting.back(), Some((_, _, Command::Wait { .. })))
                    {
                        self.waiting.push_back((id, origin, command));
                    } else {
                        control(json!({
                            "v":VERSION,"session":self.id,"id":id,"rejected":"R is busy","busy":true
                        }))?;
                    }
                }
                Ok(Event::Reply {
                    bytes,
                    output,
                    body,
                    image,
                }) => {
                    if active.is_some_and(|exec| exec.capacity.is_some())
                        || self.pending_host_call.is_some()
                    {
                        return Err(io::Error::other("R replied during an unanswered prompt"));
                    }
                    let prefix = interrupted_output.len();
                    self.frame = if prefix == 0 {
                        bytes
                    } else {
                        interrupted_output.extend(bytes);
                        interrupted_output
                    };
                    self.image = prefix + image;
                    return Ok(Some((
                        serde_json::from_slice(&self.frame[prefix + body..self.image])?,
                        &self.frame[..prefix + output],
                        self.flight
                            .as_ref()
                            .is_some_and(|flight| flight.interrupted),
                    )));
                }
                Ok(Event::Failed(error)) => return Err(error),
                Ok(Event::Closed) | Err(_) => return Ok(None),
            }
        }
    }

    fn ask(&mut self, command: &impl Serialize) -> io::Result<Option<(Snapshot<'_>, &[u8], bool)>> {
        serde_json::to_writer(&mut self.input, command)?;
        self.flush_request()?;
        self.wait(None)
    }

    fn flush_request(&mut self) -> io::Result<()> {
        writeln!(self.input)?;
        self.lines = self.lines.checked_add(1).unwrap_or(1);
        self.input.flush()
    }
}

fn supervise(
    input: impl Write,
    events: Receiver<Event>,
    id: &str,
    marker: &str,
    callbacks: Option<io::PipeWriter>,
    interrupts: &std::path::Path,
) -> io::Result<()> {
    let mut session = Session {
        callbacks,
        interrupts: Err(String::new()),
        lines: 0,
        flight: None,
        input: BufWriter::new(input),
        frame: Vec::new(),
        image: 0,
        events,
        id,
        marker,
        last_request: 0,
        reading: false,
        host_call_seq: 0,
        pending_host_call: None,
        waiting: VecDeque::new(),
    };
    let Some((mut info, _, _)) =
        session.wait::<serde_json::Map<String, serde_json::Value>>(None)?
    else {
        return Ok(());
    };
    // The viewer library made its end of the channel before R reported ready.
    session.interrupts = match info.get("interrupt").and_then(|v| v.as_str()) {
        Some("") => std::fs::OpenOptions::new()
            .write(true)
            .open(interrupts)
            .map_err(|error| format!("R4VS could not open its interrupt channel: {error}")),
        Some(problem) => Err(problem.to_owned()),
        None => Err("R did not report an interrupt channel".to_owned()),
    };
    if session.callbacks.is_some() {
        info.insert("embedded".to_owned(), serde_json::Value::Bool(true));
    }
    control(json!({"v":VERSION,"session":id,"ready":info,"readCapacity":READ_CAPACITY}))?;

    let mut prompt = None;
    while let Some((request_id, origin, mut command)) = session.next()? {
        let mut export = None;
        session.reading = command.is_read();
        let host_calls = matches!(command, Command::Code { .. } | Command::Console { .. });
        let flight = || Flight {
            request: request_id,
            origin,
            interrupted: false,
            host_calls,
        };
        // A Console line must first receive its boolean parse reply. An interrupt
        // snapshot in place of that reply would break the session protocol.
        // A confirmed removal cannot be interrupted between releasing pages and acknowledgement.
        session.flight = (session.reading
            || matches!(
                command,
                Command::Code { .. } | Command::Query(Query::Parameters(_) | Query::Export { .. })
            ))
        .then(flight);
        let reply = match &mut command {
            Command::Console {
                frame,
                start,
                pane,
                owner,
                continuation,
                source_line,
                source_path,
            } => {
                if !matches!(origin, Origin::User)
                    || (source_line.is_some()
                        && (continuation.is_some() || session.callbacks.is_none()))
                    || continuation.map(|token| (*owner, token)) != prompt
                {
                    session.reject(request_id, "Stale or foreign Console prompt")?;
                    continue;
                }
                if let Some(line) = source_line {
                    write!(session.input, r#"{{"sourceLine":{line},"sourcePath":"#)?;
                    serde_json::to_writer(&mut session.input, source_path)?;
                    session.input.write_all(br#","source":"#)?;
                } else {
                    session.input.write_all(br#"{"console":"#)?;
                }
                session.input.write_all(&frame[*start..])?;
                if let Some(size) = pane {
                    session.input.write_all(br#","pane":"#)?;
                    serde_json::to_writer(&mut session.input, size)?;
                }
                session.input.write_all(b"}")?;
                session.flush_request()?;
                let Some((more, _, _)) = session.wait::<Option<bool>>(None)? else {
                    break;
                };
                let Some(more) = more else {
                    session.reject(
                        request_id,
                        "Cannot check Console input. Check the matching R4VS native library.",
                    )?;
                    continue;
                };
                prompt = more.then_some((*owner, request_id));
                control(json!({"v":VERSION,"session":id,"id":request_id,"continuation":more}))?;
                if more {
                    continue;
                }
                session.flight = Some(flight());
                session.wait(Some((request_id, *owner)))?
            }
            Command::Respond(_) => {
                session.reject(request_id, "No matching manual R execution")?;
                continue;
            }
            Command::HostReply { .. } => {
                session.reject(request_id, "No active hostCall")?;
                continue;
            }
            Command::Interrupt { .. } => {
                session.reject(request_id, "Nothing is running")?;
                continue;
            }
            Command::Cancel { owner, cancel } => {
                if !matches!(origin, Origin::User) || Some((*owner, *cancel)) != prompt {
                    session.reject(request_id, "Stale or foreign Console prompt")?;
                    continue;
                }
                prompt = None;
                control(json!({"v":VERSION,"session":id,"id":request_id,"cancelled":true}))?;
                continue;
            }
            _ if prompt.is_some() => {
                session.reject(request_id, "Finish or cancel the Console expression first")?;
                continue;
            }
            Command::Wait { wait } => {
                if *wait && matches!(origin, Origin::User) {
                    control(json!({"v":VERSION,"session":id,"id":request_id,"turn":true}))?;
                } else {
                    session.reject(request_id, "Only manual submissions can wait for a turn")?;
                }
                continue;
            }
            Command::Code { frame, start, pane } => {
                if let Some(size) = pane {
                    session.input.write_all(br#"{"pane":"#)?;
                    serde_json::to_writer(&mut session.input, size)?;
                    session.input.write_all(br#","code":"#)?;
                }
                session.input.write_all(&frame[*start..])?;
                if pane.is_some() {
                    session.input.write_all(b"}")?;
                }
                session.flush_request()?;
                session.wait(None)?
            }
            Command::Query(query) => {
                if let Query::Export { path, staging, .. } = query {
                    let destination = std::path::Path::new(path);
                    if !destination.is_absolute() {
                        session.reject(request_id, "Choose an absolute path for plot export.")?;
                        continue;
                    }
                    let (pending, file) = match crate::publish::Pending::create(destination) {
                        Ok(pair) => pair,
                        Err(error) => {
                            session.reject(request_id, &error.to_string())?;
                            continue;
                        }
                    };
                    drop(file);
                    *staging = pending.path().to_string_lossy().into_owned();
                    export = Some(pending);
                }
                session.ask(query)?
            }
            Command::Table { table } => session.ask(&Ask::Table(table))?,
        };
        let Some((mut result, output, interrupted)) = reply else {
            break;
        };
        if export.is_some() && interrupted {
            result.exported = None;
            result.error = Some(serde_json::from_str(r#""Interrupted""#)?);
        }
        if let Some(pending) = export
            && result.error.is_none()
            && result.exported.is_some()
            && let Err(error) = pending.publish()
        {
            session.reject(request_id, &error.to_string())?;
            continue;
        }
        let image = result.image;
        {
            // A full read is already model text. Keep it separate from host-only
            // metadata without decoding cells or constructing a second document.
            let table = match &command {
                Command::Table { table } if table.full && result.error.is_none() => {
                    result.table.take().map(RawValue::get)
                }
                _ => None,
            };
            let (output, marks) = unmark(String::from_utf8_lossy(output), marker);
            let mut stdout = BufWriter::new(io::stdout().lock());
            serde_json::to_writer(
                &mut stdout,
                &Reply {
                    v: VERSION,
                    session: id,
                    id: request_id,
                    origin,
                    output: &output,
                    marks: &marks,
                    result: &result,
                    table_bytes: table.map(str::len),
                    image_bytes: image,
                },
            )?;
            if let Some(text) = table {
                // An unescaped record separator cannot occur inside valid JSON.
                stdout.write_all(b"\x1e")?;
                stdout.write_all(text.as_bytes())?;
            }
            writeln!(stdout)?;
            if let Some(size) = image {
                // Forward the PNG from the receive frame without decoding it.
                let payload = &session.frame[session.image..];
                if payload.len() != size {
                    return Err(io::Error::other("R image length changed"));
                }
                stdout.write_all(payload)?;
            }
            stdout.flush()?;
        }
        session.frame = Vec::new();
    }
    Ok(())
}

pub(super) fn run(
    mut input: impl Write,
    output: impl Read + Send + 'static,
    session: &str,
    marker: &str,
    callbacks: Option<(io::PipeWriter, String)>,
    interrupts: &std::path::Path,
) -> io::Result<()> {
    let (tx, rx) = sync_channel(2);
    let host = tx.clone();
    thread::spawn(move || {
        let result = requests(&host);
        let _ = host.send(result.err().map_or(Event::Closed, Event::Failed));
    });
    let prefix = marker.to_owned();
    let (writer, callback) = callbacks.unzip();
    thread::spawn(move || {
        if let Err(error) = replies(output, prefix.as_bytes(), callback.as_deref(), &tx) {
            let _ = tx.send(Event::Failed(error));
        }
    });
    writeln!(input, "{}\n{marker}", crate::HELPER.trim_end())
        .and_then(|_| supervise(input, rx, session, marker, writer, interrupts))
}

#[cfg(test)]
fn test_session(events: Receiver<Event>) -> Session<'static, io::Sink> {
    Session {
        callbacks: None,
        interrupts: Err(String::new()),
        lines: 0,
        flight: None,
        input: io::sink(),
        events,
        frame: Vec::new(),
        image: 0,
        id: "s",
        marker: "marker",
        last_request: 0,
        reading: false,
        host_call_seq: 0,
        pending_host_call: None,
        waiting: VecDeque::new(),
    }
}

#[test]
fn file_exports_never_queue_as_reads() {
    for request in [
        r#"{"table":{"row":0,"col":0,"down":false,"search":"","filters":[],"export":{"path":"data.csv","format":"csv"}}}"#,
        r#"{"export":{"plot":"p1","format":"png","width":800,"height":600,"scale":1,"path":"plot.png"}}"#,
    ] {
        let command = serde_json::from_str::<Command>(request).unwrap();
        assert!(!command.is_read());
    }
}

#[test]
fn interrupted_stop_keeps_undisplayed_output_and_final_reply() {
    let (tx, rx) = sync_channel(7);
    let mut session = test_session(rx);
    let (_reader, writer) = io::pipe().unwrap();
    session.callbacks = Some(writer);
    let start = b"\ncb{\"epoch\":1,\"capacity\":0,\"size\":0,\"kind\":\"input\"}\n";
    // R catches the first interrupt. Both interrupts cross an undisplayed stop.
    for (id, text) in [(2, "before"), (3, "between")] {
        assert!(replies(&start[..], b"end", Some("cb"), &tx).is_err());
        tx.send(Event::Request(
            serde_json::to_vec(&json!({
                "v":2,"id":id,"session":"s","origin":"user",
                "command":{"owner":1,"execution":1,"interrupt":true}
            }))
            .unwrap(),
        ))
        .unwrap();
        let stop =
            format!("{text}\ncb{{\"epoch\":1,\"capacity\":32,\"size\":0,\"kind\":\"debug\"}}\n");
        assert!(replies(stop.as_bytes(), b"end", Some("cb"), &tx).is_err());
    }
    assert!(replies(&b"after\nend42\n"[..], b"end", Some("cb"), &tx).is_err());
    let (result, output, _) = session
        .wait::<u32>(Some((1, NonZeroU32::MIN)))
        .unwrap()
        .unwrap();
    assert_eq!(output, b"beforebetweenafter");
    assert_eq!(result, 42);
}

#[test]
fn escaped_commands_keep_the_original_request_allocation() {
    let mut session = test_session(sync_channel(1).1);
    for (id, command, source) in [
        (1, r#""a\n\\u0000""#, r#""a\n\\u0000""#),
        (
            2,
            r#"{"console":"\ud83d\ude00","owner":1}"#,
            r#""\ud83d\ude00""#,
        ),
    ] {
        let wire = format!(
            r#"{{"v":{VERSION},"id":{id},"session":"s","origin":"user","command":{command}}}"#
        )
        .into_bytes();
        let pointer = wire.as_ptr();
        let (_, _, accepted) = session.accept(wire).unwrap().unwrap();
        let (Command::Code { frame, start, .. } | Command::Console { frame, start, .. }) = accepted
        else {
            panic!("expected executable input");
        };
        assert_eq!(frame.as_ptr(), pointer);
        assert_eq!(&frame[start..], source.as_bytes());
    }
}

#[test]
fn display_payloads_borrow_the_frame_even_with_json_escapes() {
    let frame = br#"{"count":1,"objects":[{"name":"x","kind":"character","sample":"a\nb"}],
        "attached":["stats"],"error":"bad\n\u00e6","detail":{"fields":[]},"plot":"png\nbytes","pages":["p1"],"packages":[],
        "help":{"html":"\u00e6"},"table":{"open":true,"automatic":true,"title":"df",
        "total":1,"rows":1,"cols":1,"row":0,"col":0,"names":["1"],"columns":[{"cells":["\t"]}]}}"#;
    let result: Snapshot = serde_json::from_slice(frame).unwrap();
    let table = result.table.unwrap();
    for field in [
        result.objects.unwrap()[0].sample.as_ref().unwrap().0,
        result.attached.unwrap()[0].0,
        result.error.unwrap().0,
        result.detail.unwrap(),
        result.plot.unwrap().0,
        result.pages.unwrap()[0].0,
        result.packages.unwrap(),
        result.help.unwrap(),
        table,
    ] {
        assert!(frame.as_ptr_range().contains(&field.get().as_ptr()));
    }
    assert!(serde_json::from_str::<Snapshot>(r#"{"count":0,"plot":{}}"#).is_err());
    assert!(serde_json::from_str::<Snapshot>(r#"{"count":0,"pages":[1]}"#).is_err());
}

#[test]
fn console_and_control_share_storage_and_reject_an_incomplete_reply() {
    let (tx, rx) = sync_channel(1);
    let output = "ø\n".repeat(40000);
    let wire = format!("{output}\r\nmarker{{}}\r\nmarker{{");
    assert!(replies(wire.as_bytes(), b"marker", None, &tx).is_err());
    let Event::Reply {
        bytes,
        body,
        output: length,
        ..
    } = rx.try_recv().unwrap()
    else {
        panic!("missing reply")
    };
    assert_eq!(&bytes[..length], output.as_bytes());
    assert_eq!(&bytes[body..], b"{}\r\n");
    assert!(rx.try_recv().is_err());
}

#[test]
fn read_queue_is_bounded_and_never_queues_mutations() {
    let (tx, rx) = sync_channel(17);
    let reply = |body: &[u8]| {
        tx.send(Event::Reply {
            bytes: body.to_vec(),
            output: 0,
            body: 0,
            image: body.len(),
        })
        .unwrap();
    };
    reply(br#"{"pid":1}"#);
    for (index, topic) in [
        "active",
        "forget",
        "first",
        "agent turn",
        "agent",
        "second",
        "third",
        "overflow",
        "code",
        "turn",
        "late",
    ]
    .iter()
    .enumerate()
    {
        let command = match *topic {
            "forget" => json!({"forget":{"plots":["p1","p2"]}}),
            "code" => json!("stop('must not run')"),
            "turn" | "agent turn" => json!({"wait":true}),
            _ => json!({"help":{"topic":topic}}),
        };
        let origin = if topic.starts_with("agent") {
            "agent"
        } else {
            "user"
        };
        tx.send(Event::Request(
            serde_json::to_vec(&json!({
                "v":VERSION, "id":index+1, "session":"a", "origin":origin, "command":command
            }))
            .unwrap(),
        ))
        .unwrap();
    }
    for _ in 0..4 {
        reply(br#"{"count":0}"#);
    }
    tx.send(Event::Closed).unwrap();
    let mut pipe = vec![];
    supervise(&mut pipe, rx, "a", "marker", None, std::path::Path::new("")).unwrap();
    let topics: Vec<_> = pipe
        .lines()
        .map(|line| {
            let query: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
            query["help"]["topic"].as_str().unwrap().to_owned()
        })
        .collect();
    // An agent read waits like a user read. An agent turn, code and reads beyond capacity
    // are refused. An admitted agent turn would have closed admission for the reads after it.
    assert_eq!(topics, ["active", "first", "agent", "second"]);
}

#[test]
fn busy_session_never_writes_a_second_command_to_r() {
    let (tx, rx) = sync_channel(4);
    tx.send(Event::Reply {
        bytes: br#"{"pid":1}"#.to_vec(),
        output: 0,
        body: 0,
        image: 9,
    })
    .unwrap();
    for (id, origin) in [(1, Origin::User), (2, Origin::Agent)] {
        tx.send(Event::Request(
            serde_json::to_vec(&json!({
                "v":VERSION,"id":id,"session":"a","origin":origin,"command":id.to_string()
            }))
            .unwrap(),
        ))
        .unwrap();
    }
    tx.send(Event::Closed).unwrap();
    let mut pipe = vec![];
    supervise(&mut pipe, rx, "a", "marker", None, std::path::Path::new("")).unwrap();
    assert_eq!(pipe, b"\"1\"\n");
}

#[test]
fn image_payload_follows_its_line_and_may_contain_line_breaks() {
    let (tx, rx) = sync_channel(2);
    let png = b"\x89PNG\r\n\x1a\nmarker{\n";
    let mut wire = format!("out\nmarker{{\"image\":{},\"count\":0}}\n", png.len()).into_bytes();
    wire.extend_from_slice(png);
    wire.extend_from_slice(b"\nmarker{\"image\":9,\"count\":0}\nshort");
    assert!(replies(&wire[..], b"marker", None, &tx).is_err());
    let Event::Reply {
        bytes, body, image, ..
    } = rx.try_recv().unwrap()
    else {
        panic!("missing reply")
    };
    assert_eq!(&bytes[image..], png);
    let line = format!("{{\"image\":{},\"count\":0}}\n", png.len());
    assert_eq!(&bytes[body..image], line.as_bytes());
    assert!(rx.try_recv().is_err());
    assert_eq!(image_size(br#"{"image":,"count":0}"#), None);
    assert_eq!(image_size(br#"{"image":12}"#), None);
}

#[test]
fn marks_leave_the_output_and_count_utf16() {
    let wire = "ø😀\u{1}Kmbesked\n\u{1}K)[1] 1\n\u{1}Kwa\u{1}K)\u{1}Kwb\u{1}K)";
    let (text, marks) = unmark(wire.into(), "K");
    assert_eq!(text, "ø😀besked\n[1] 1\nab");
    assert_eq!(marks, [(3, 10, 0), (16, 18, 1)]);
    // Stop can end a message before its closing mark.
    assert_eq!(unmark("\u{1}Kmhalv".into(), "K").1, [(0, 4, 0)]);
    assert!(matches!(unmark("plain".into(), "K").0, Cow::Borrowed(_)));
}

#[test]
fn non_utf8_callback_prompt_does_not_terminate_the_session() {
    let (tx, rx) = sync_channel(2);
    let mut wire = b"\ncb{\"epoch\":1,\"capacity\":32,\"size\":4,\"kind\":\"input\"}\n".to_vec();
    wire.extend_from_slice(b"V\xe6lg");
    wire.extend_from_slice(b"\nend{\"count\":0}\n");
    assert!(replies(&wire[..], b"end", Some("cb"), &tx).is_err());
    let Event::Callback(_, question, _) = rx.try_recv().unwrap() else {
        panic!("missing callback");
    };
    assert_eq!(question, "V\u{fffd}lg");
    assert!(matches!(rx.try_recv().unwrap(), Event::Reply { .. }));
}
