use crate::window::Window;
use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue};
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;

const VERSION: u8 = 2;
// One active read plus room for Help, Packages and a table window.
const READ_CAPACITY: usize = 4;

#[derive(Deserialize, Serialize)]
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
    },
    Wait {
        wait: bool,
    },
    #[serde(skip)]
    Console {
        frame: Vec<u8>,
        start: usize,
        owner: NonZeroU32,
        continuation: Option<u32>,
    },
    Cancel {
        owner: NonZeroU32,
        cancel: u32,
    },
    Respond(Response),
    Table {
        table: Window,
    },
    Query(Query),
}

// R answers these as they are.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Query {
    Packages {},
    Object {
        name: String,
        limit: Option<usize>,
    },
    Help {
        topic: String,
        package: Option<String>,
    },
}

// Internal requests to the R helper.
#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Ask<'a> {
    Table(&'a Window),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    v: u8,
    session: String,
    id: u32,
    origin: Origin,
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
}

#[derive(Deserialize, Serialize)]
struct Snapshot<'a> {
    #[serde(borrow, skip_serializing_if = "Option::is_none")]
    objects: Option<Vec<Object<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'a RawValue>,
    count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    attached: Option<Vec<EncodedText<'a>>>,
    error: Option<EncodedText<'a>>,
    plot: Option<EncodedText<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    packages: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    help: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    table: Option<&'a RawValue>,
}

#[derive(Serialize)]
struct Reply<'a> {
    v: u8,
    session: &'a str,
    id: u32,
    origin: Origin,
    output: &'a str,
    result: &'a Snapshot<'a>,
    #[serde(rename = "tableBytes", skip_serializing_if = "Option::is_none")]
    table_bytes: Option<usize>,
}

enum Event {
    Request(Vec<u8>),
    Callback(Callback, String),
    Reply {
        bytes: Vec<u8>,
        output: usize,
        body: usize,
    },
    Failed(io::Error),
    Closed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    owner: NonZeroU32,
    execution: u32,
    prompt: Option<u32>,
    answer: Option<String>,
    interrupt: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Callback {
    epoch: NonZeroU32,
    size: usize,
    capacity: u32,
    code: bool,
}

struct Execution {
    id: u32,
    owner: NonZeroU32,
    epoch: NonZeroU32,
    last_prompt: u32,
    capacity: Option<u32>,
    stopping: bool,
}

impl Execution {
    fn respond(
        &mut self,
        pipe: &mut io::PipeWriter,
        reply: Response,
    ) -> io::Result<Result<(), &'static str>> {
        if self.stopping
            || self.id != reply.execution
            || self.owner != reply.owner
            || reply.prompt != self.capacity.map(|_| self.last_prompt)
        {
            return Ok(Err("Stale or foreign R input request"));
        }
        let length = match (&reply.answer, reply.interrupt) {
            (None, Some(true)) => {
                self.stopping = true;
                0
            }
            (Some(answer), None) => {
                let Some(capacity) = self.capacity else {
                    return Ok(Err("R is not waiting for input"));
                };
                // R needs both a newline and a terminating NUL in its own buffer.
                if answer.contains(['\n', '\r', '\0']) || answer.len() > (capacity - 2) as usize {
                    return Ok(Err("Enter one line that fits the current R input buffer"));
                }
                answer.len() as u32 + 1
            }
            _ => return Ok(Err("Expected one answer or interrupt")),
        };
        pipe.write_all(&self.epoch.get().to_le_bytes())?;
        pipe.write_all(&length.to_le_bytes())?;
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
            let mut question = String::new();
            if start == 0
                || !header.ends_with(b"\n")
                || reader
                    .by_ref()
                    .take(event.size as u64)
                    .read_to_string(&mut question)?
                    != event.size
            {
                return Err(io::Error::other("Incomplete R callback"));
            }
            // Drop only the probe's framing LF. Keep all preceding output.
            bytes.truncate(start - 1);
            if tx.send(Event::Callback(event, question)).is_err() {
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
        if tx
            .send(Event::Reply {
                bytes: std::mem::take(&mut bytes),
                output,
                body,
            })
            .is_err()
        {
            return Ok(());
        }
    }
}

struct Session<'a, W> {
    input: W,
    callbacks: Option<io::PipeWriter>,
    frame: Vec<u8>,
    events: Receiver<Event>,
    id: &'a str,
    last_request: u32,
    reading: bool,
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
fn control(record: serde_json::Value) -> io::Result<()> {
    writeln!(io::stdout().lock(), "{record}")
}

impl<W: Write> Session<'_, W> {
    fn reject(&self, request: u32, reason: &str) -> io::Result<()> {
        control(json!({"v":VERSION,"session":self.id,"id":request,"rejected":reason}))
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
        // Keep escaped source in the original input allocation. Only validated
        // string or Console frames can reach the execution path unchanged.
        if !(raw.starts_with('"') || raw.starts_with('{')) || !valid_r_text(raw) {
            self.reject(id, "Invalid command or unsupported R string")?;
            return Ok(None);
        }
        let command = if raw.starts_with('"') {
            let start = raw.as_ptr() as usize - frame.as_ptr() as usize;
            frame.truncate(start + raw.len());
            Command::Code { frame, start }
        } else if let Ok(Console {
            console: EncodedText(text),
            owner,
            continuation,
        }) = serde_json::from_str(raw)
        {
            // Only the escaped source reaches R. Routing metadata stays here.
            let start = text.get().as_ptr() as usize - frame.as_ptr() as usize;
            frame.truncate(start + text.get().len());
            Command::Console {
                frame,
                start,
                owner,
                continuation,
            }
        } else if let Ok(command) = serde_json::from_str(raw) {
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
                Ok(Event::Reply { .. } | Event::Callback(..)) => {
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
    ) -> io::Result<Option<(T, &'a [u8])>> {
        let mut active: Option<Execution> = None;
        loop {
            match self.events.recv() {
                Ok(Event::Callback(event, question)) => {
                    let Some((id, owner)) = target else {
                        return Err(io::Error::other("Unexpected R callback"));
                    };
                    if event.capacity == 0 && active.is_none() {
                        active = Some(Execution {
                            id,
                            owner,
                            epoch: event.epoch,
                            last_prompt: 0,
                            capacity: None,
                            stopping: false,
                        });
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
                    if exec.stopping {
                        continue;
                    }
                    exec.last_prompt = exec
                        .last_prompt
                        .checked_add(1)
                        .ok_or_else(|| io::Error::other("R prompt counter exhausted"))?;
                    exec.capacity = Some(event.capacity);
                    control(
                        json!({"v":VERSION,"session":self.id,"id":id,"owner":owner,"prompt":exec.last_prompt,
                        "kind":if event.code {"code"} else {"input"}, "question":question}),
                    )?;
                }
                Ok(Event::Request(request)) => {
                    let Some((id, origin, command)) = self.accept(request)? else {
                        continue;
                    };
                    if let Command::Respond(reply) = command {
                        if let (Origin::User, Some(exec), Some(pipe)) =
                            (origin, &mut active, &mut self.callbacks)
                        {
                            match exec.respond(pipe, reply)? {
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
                    let room = match command {
                        Command::Wait { wait: true } => true,
                        Command::Query(_) | Command::Table { .. } => {
                            self.waiting.len() < READ_CAPACITY - 1
                        }
                        _ => false,
                    };
                    if self.reading
                        && matches!(origin, Origin::User)
                        && room
                        && !matches!(self.waiting.back(), Some((_, _, Command::Wait { .. })))
                    {
                        self.waiting.push_back((id, origin, command));
                    } else {
                        self.reject(id, "R is busy")?;
                    }
                }
                Ok(Event::Reply {
                    bytes,
                    output,
                    body,
                }) => {
                    if active.is_some_and(|exec| exec.capacity.is_some()) {
                        return Err(io::Error::other("R replied during an unanswered prompt"));
                    }
                    self.frame = bytes;
                    return Ok(Some((
                        serde_json::from_slice(&self.frame[body..])?,
                        &self.frame[..output],
                    )));
                }
                Ok(Event::Failed(error)) => return Err(error),
                Ok(Event::Closed) | Err(_) => return Ok(None),
            }
        }
    }

    fn ask(&mut self, command: &impl Serialize) -> io::Result<Option<(Snapshot<'_>, &[u8])>> {
        serde_json::to_writer(&mut self.input, command)?;
        self.flush_request()?;
        self.wait(None)
    }

    fn flush_request(&mut self) -> io::Result<()> {
        writeln!(self.input)?;
        self.input.flush()
    }
}

fn supervise(
    input: impl Write,
    events: Receiver<Event>,
    id: &str,
    plots: &Path,
    callbacks: Option<io::PipeWriter>,
) -> io::Result<()> {
    let mut session = Session {
        callbacks,
        input: BufWriter::new(input),
        frame: Vec::new(),
        events,
        id,
        last_request: 0,
        reading: false,
        waiting: VecDeque::new(),
    };
    let Some((mut info, _)) = session.wait::<serde_json::Map<String, serde_json::Value>>(None)?
    else {
        return Ok(());
    };
    info.insert("plots".into(), serde_json::to_value(plots)?);
    control(json!({"v":VERSION,"session":id,"ready":info,"readCapacity":READ_CAPACITY}))?;

    let mut prompt = None;
    while let Some((request_id, origin, command)) = session.next()? {
        session.reading = matches!(command, Command::Query(_) | Command::Table { .. });
        let reply = match &command {
            Command::Console {
                frame,
                start,
                owner,
                continuation,
            } => {
                if !matches!(origin, Origin::User)
                    || continuation.map(|token| (*owner, token)) != prompt
                {
                    session.reject(request_id, "Stale or foreign Console prompt")?;
                    continue;
                }
                session.input.write_all(br#"{"console":"#)?;
                session.input.write_all(&frame[*start..])?;
                session.input.write_all(b"}")?;
                session.flush_request()?;
                let Some((more, _)) = session.wait::<Option<bool>>(None)? else {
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
                session.wait(Some((request_id, *owner)))?
            }
            Command::Respond(_) => {
                session.reject(request_id, "No matching manual R execution")?;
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
            Command::Code { frame, start } => {
                session.input.write_all(&frame[*start..])?;
                session.flush_request()?;
                session.wait(None)?
            }
            Command::Query(query) => session.ask(query)?,
            Command::Table { table } => session.ask(&Ask::Table(table))?,
        };
        let Some((mut result, output)) = reply else {
            break;
        };
        {
            // A full read is already model text. Keep it separate from host-only
            // metadata without decoding cells or constructing a second document.
            let table = match &command {
                Command::Table { table } if table.full && result.error.is_none() => {
                    result.table.take().map(RawValue::get)
                }
                _ => None,
            };
            let mut stdout = BufWriter::new(io::stdout().lock());
            serde_json::to_writer(
                &mut stdout,
                &Reply {
                    v: VERSION,
                    session: id,
                    id: request_id,
                    origin,
                    output: &String::from_utf8_lossy(output),
                    result: &result,
                    table_bytes: table.map(str::len),
                },
            )?;
            if let Some(text) = table {
                // An unescaped record separator cannot occur inside valid JSON.
                stdout.write_all(b"\x1e")?;
                stdout.write_all(text.as_bytes())?;
            }
            writeln!(stdout)?;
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
    plots: &Path,
    callbacks: Option<(io::PipeWriter, String)>,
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
        .and_then(|_| supervise(input, rx, session, plots, writer))
}

#[test]
fn escaped_commands_keep_the_original_request_allocation() {
    let mut session = Session {
        callbacks: None,
        input: io::sink(),
        events: sync_channel(1).1,
        frame: Vec::new(),
        id: "s",
        last_request: 0,
        reading: false,
        waiting: VecDeque::new(),
    };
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
        let (Command::Code { frame, start } | Command::Console { frame, start, .. }) = accepted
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
        "attached":["stats"],"error":"bad\n\u00e6","detail":{"fields":[]},"plot":"png\nbytes","packages":[],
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
        result.packages.unwrap(),
        result.help.unwrap(),
        table,
    ] {
        assert!(frame.as_ptr_range().contains(&field.get().as_ptr()));
    }
    assert!(serde_json::from_str::<Snapshot>(r#"{"count":0,"plot":{}}"#).is_err());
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
    } = rx.try_recv().unwrap()
    else {
        panic!("missing reply")
    };
    assert_eq!(&bytes[..length], output.as_bytes());
    assert_eq!(&bytes[body..], b"{}\r\n");
    assert!(rx.try_recv().is_err());
}

#[test]
fn read_queue_is_bounded_and_never_queues_code_or_agent_work() {
    let (tx, rx) = sync_channel(16);
    let reply = |body: &[u8]| {
        tx.send(Event::Reply {
            bytes: body.to_vec(),
            output: 0,
            body: 0,
        })
        .unwrap();
    };
    reply(br#"{"pid":1}"#);
    for (index, topic) in [
        "active", "first", "agent", "second", "third", "overflow", "code", "turn", "late",
    ]
    .iter()
    .enumerate()
    {
        let command = match *topic {
            "code" => json!("stop('must not run')"),
            "turn" => json!({"wait":true}),
            _ => json!({"help":{"topic":topic}}),
        };
        let origin = if *topic == "agent" { "agent" } else { "user" };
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
    supervise(&mut pipe, rx, "a", Path::new("."), None).unwrap();
    let topics: Vec<_> = pipe
        .lines()
        .map(|line| {
            let query: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
            query["help"]["topic"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(topics, ["active", "first", "second", "third"]);
}

#[test]
fn busy_session_never_writes_a_second_command_to_r() {
    let (tx, rx) = sync_channel(4);
    tx.send(Event::Reply {
        bytes: br#"{"pid":1}"#.to_vec(),
        output: 0,
        body: 0,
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
    supervise(&mut pipe, rx, "a", Path::new("."), None).unwrap();
    assert_eq!(pipe, b"\"1\"\n");
}
