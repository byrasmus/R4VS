#![forbid(unsafe_code)]

mod build;
mod file;
mod preview;
mod session;
mod shiny;
mod terminal;
mod window;

use std::io::{self, Write};
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
use std::process::{self, Child, Stdio};

const HELPER: &str = concat!(include_str!("reference.R"), "\n", include_str!("session.R"));

// What the R child runs. The argument after these flags may name the R executable.
enum Program {
    Session,
    Shiny,
    Build(String),
}

fn launch(
    executable: &Path,
    scratch: &Path,
    program: &Program,
    callbacks: Option<(io::PipeReader, &str)>,
    output: Option<&io::PipeWriter>,
) -> io::Result<Child> {
    // R cuts an argument at 10,000 bytes, so the helper follows on standard input.
    let start = match program {
        Program::Shiny => shiny::START.to_owned(),
        Program::Build(call) => call.clone(),
        Program::Session => format!(
            "local({{
  input <- file('stdin', 'r', encoding = 'UTF-8')
  eval(parse(text = readLines(input, n = {}L)))(input)
}}, envir = new.env(parent = baseenv()))",
            HELPER.lines().count()
        ),
    };
    let mut child = process::Command::new(executable);
    if let Some((pipe, prefix)) = callbacks {
        // The embedding probe takes a private read handle in slot 2 before
        // starting R. Ordinary R and Shiny always inherit standard error.
        child.stderr(pipe).env("R4VS_CALLBACK", prefix);
    }
    let library = std::env::current_exe()?.with_file_name(if cfg!(windows) {
        "r4vsview.dll"
    } else {
        "r4vsview.so"
    });
    child.env("R4VS_VIEW_LIBRARY", library);
    if matches!(program, Program::Session) {
        let endpoint = interrupt_endpoint(scratch);
        // The viewer library opens this FIFO. Windows has no FIFO, so there it creates a named pipe.
        #[cfg(unix)]
        if !process::Command::new("mkfifo")
            .args(["-m", "600"])
            .arg(&endpoint)
            .status()?
            .success()
        {
            return Err(io::Error::other("Could not create the R interrupt channel"));
        }
        child.env("R4VS_INTERRUPT", endpoint);
    }
    r_environment(&mut child, scratch);
    if let Some(output) = output {
        // A build reads nothing. R, make and compilers share one pipe, so their
        // output keeps its order. Its own group lets Stop end every process it starts.
        child
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output.try_clone()?);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut child, 0);
    } else {
        child.stdin(Stdio::piped()).stdout(Stdio::piped());
    }
    child.args(["--vanilla", "--slave", "-e", &start]).spawn()
}

// Where the viewer library in a session's R listens for interrupts. Both ends derive it
// from the private session directory, whose name holds the random session ID.
fn interrupt_endpoint(scratch: &Path) -> std::path::PathBuf {
    #[cfg(windows)]
    let endpoint = Path::new(r"\\.\pipe").join(scratch.file_name().unwrap_or_default());
    #[cfg(unix)]
    let endpoint = scratch.join("interrupt");
    endpoint
}

fn r_environment(child: &mut process::Command, scratch: &Path) {
    // R creates its tempdir before running the helper. Keep it under the
    // session's cleanup boundary even when the child is killed. R disallows spaces here.
    if !scratch.as_os_str().as_encoded_bytes().contains(&b' ') {
        child.env("TMPDIR", scratch);
    }
    // Windows R rejects the POSIX C.UTF-8 locale and then truncates UTF-8 stdin.
    // Let R use the Windows default for those entries only.
    #[cfg(windows)]
    for key in ["LC_ALL", "LC_CTYPE", "LANG"] {
        if std::env::var(key).is_ok_and(|value| value.eq_ignore_ascii_case("C.UTF-8")) {
            child.env_remove(key);
        }
    }
}

// The Windows installer registers R without adding it to PATH.
#[cfg(windows)]
fn registered_r() -> Option<PathBuf> {
    ["HKCU", "HKLM"].iter().find_map(|hive| {
        let key = format!(r"{hive}\SOFTWARE\R-core\R");
        let query = process::Command::new("reg")
            .args(["query", &key, "/v", "InstallPath"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&query.stdout);
        let root = text.split("REG_SZ").nth(1)?.trim();
        let arch = if cfg!(target_arch = "aarch64") {
            "aarch64"
        } else {
            "x64"
        };
        let bin = Path::new(root).join("bin");
        [bin.join(arch).join("Rterm.exe"), bin.join("Rterm.exe")]
            .into_iter()
            .find(|path| path.is_file())
    })
}

fn start_r(
    scratch: &Path,
    program: &Program,
    output: Option<&io::PipeWriter>,
) -> io::Result<Child> {
    let position = match program {
        Program::Session => 1,
        Program::Shiny => 2,
        Program::Build(_) => 3,
    };
    if let Some(selected) = std::env::args_os().nth(position) {
        return launch(Path::new(&selected), scratch, program, None, output);
    }
    let name = if cfg!(windows) { "Rterm.exe" } else { "R" };
    let result = launch(Path::new(name), scratch, program, None, output);
    #[cfg(windows)]
    if matches!(&result, Err(error) if error.kind() == io::ErrorKind::NotFound)
        && let Some(path) = registered_r()
    {
        return launch(&path, scratch, program, None, output);
    }
    result
}

fn main() -> io::Result<()> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--terminal")
    {
        return terminal::run().map_err(|error| io::Error::other(error.to_string()));
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--file")
    {
        // The host shows this line to the user as it is.
        if let Err(error) = file::run() {
            eprintln!("{error}");
            process::exit(1);
        }
        return Ok(());
    }
    // A build refuses an unknown action before it creates anything.
    let build_call = match std::env::args_os().nth(1) {
        Some(arg) if arg == "--build" => {
            let action = std::env::args().nth(2).unwrap_or_default();
            Some(build::call(&action).ok_or_else(|| io::Error::other("Unknown build action"))?)
        }
        _ => None,
    };
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).map_err(|_| io::Error::other("Missing system randomness"))?;
    let token: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let (session, marker) = token.split_at(32);
    let scratch = std::env::temp_dir().join(format!("r4vs-{session}"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(&scratch)?;
    }
    #[cfg(windows)]
    std::fs::create_dir(&scratch)?;
    // A build reports the exit code of R. Stopped builds report failure.
    if let Some(call) = build_call {
        writeln!(io::stdout().lock(), "==> {call}\n")?;
        let (reader, writer) = io::pipe()?;
        let child = start_r(
            &scratch,
            &Program::Build(build::program(call)),
            Some(&writer),
        );
        // Only R and its descendants may hold the writer, so the output ends with them.
        drop(writer);
        let code = child.and_then(|child| build::run(child, reader));
        // A stopped R cannot remove its temporary files, and a process it left behind may
        // still use them. Report the folder instead of changing the result of the build.
        if let Err(error) = std::fs::remove_dir_all(&scratch) {
            eprintln!("Could not remove {}: {error}", scratch.display());
        }
        process::exit(code?.unwrap_or(1));
    }
    let result = if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--preview")
    {
        preview::run(&scratch, marker)
    } else {
        run_session(session, marker, &scratch)
    };
    std::fs::remove_dir_all(scratch)?;
    result
}

fn run_session(session: &str, marker: &str, scratch: &Path) -> io::Result<()> {
    let app = std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--shiny");
    let (mut child, callbacks) = if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--callback-test")
    {
        let host = std::env::args_os()
            .nth(2)
            .ok_or_else(|| io::Error::other("Missing embedding probe"))?;
        let (reader, writer) = io::pipe()?;
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| io::Error::other("Missing system randomness"))?;
        let prefix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let child = launch(
            Path::new(&host),
            scratch,
            &Program::Session,
            Some((reader, &prefix)),
            None,
        )?;
        (child, Some((writer, prefix)))
    } else {
        let program = if app {
            Program::Shiny
        } else {
            Program::Session
        };
        (start_r(scratch, &program, None)?, None)
    };
    let input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    let result = if app {
        shiny::run(input, output, marker)
    } else {
        session::run(
            input,
            output,
            session,
            marker,
            callbacks,
            &interrupt_endpoint(scratch),
        )
    };
    let _ = child.kill();
    child.wait()?;
    result
}
