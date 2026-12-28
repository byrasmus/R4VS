#![forbid(unsafe_code)]

mod build;
mod jobs;
mod preview;
mod publish;
mod session;
mod shiny;
mod terminal;
mod versions;
mod window;

use std::io;
use std::path::Path;
use std::process::{self, Child, Stdio};

const HELPER: &str = concat!(
    include_str!("reference.R"),
    "\n",
    include_str!("profile.R"),
    "\n",
    include_str!("session.R")
);

// What the R child runs. The argument after these flags may name the R executable.
enum Program {
    Session,
    Shiny,
    Plumber(String),
}

fn launch(
    executable: &Path,
    scratch: &Path,
    program: &Program,
    callbacks: Option<(io::PipeReader, &str, &Path, &Path)>,
) -> io::Result<Child> {
    // R cuts an argument at 10,000 bytes, so the helper follows on standard input.
    let start = match program {
        Program::Shiny => shiny::START.to_owned(),
        Program::Plumber(_) => shiny::PLUMBER_START.to_owned(),
        Program::Session => format!(
            "local({{
  input <- file('stdin', 'r', encoding = 'UTF-8')
  eval(parse(text = readLines(input, n = {}L)))(input)
}}, envir = new.env(parent = baseenv()))",
            HELPER.lines().count()
        ),
    };
    let mut child = process::Command::new(executable);
    if let Some((pipe, prefix, r_home, lib_dir)) = callbacks {
        // The embedded R front-end takes a private read handle in slot 2 before
        // starting R. Ordinary R, Shiny and Plumber always inherit standard error.
        child
            .stderr(pipe)
            .env("R4VS_CALLBACK", prefix)
            .env("R_HOME", r_home);
        let path_key = if cfg!(windows) {
            "PATH"
        } else if cfg!(target_os = "macos") {
            "DYLD_LIBRARY_PATH"
        } else {
            "LD_LIBRARY_PATH"
        };
        let mut entries = vec![lib_dir.to_path_buf()];
        if let Some(existing) = std::env::var_os(path_key) {
            entries.extend(std::env::split_paths(&existing));
        }
        let joined = std::env::join_paths(entries).map_err(io::Error::other)?;
        child.env(path_key, joined);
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
        nix::unistd::mkfifo(
            &endpoint,
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .map_err(|error| {
            io::Error::other(format!("Could not create the R interrupt channel: {error}"))
        })?;
        child.env("R4VS_INTERRUPT", endpoint);
    }
    r_environment(&mut child, scratch);
    child.stdin(Stdio::piped()).stdout(Stdio::piped());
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

// The extension shows the error to the user, so it is written as text, not in Rust's debug form.
fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--terminal")
    {
        return terminal::run().map_err(|error| io::Error::other(error.to_string()));
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--find-r")
    {
        return versions::print(std::env::args_os().nth(2).map(std::path::PathBuf::from));
    }
    // A build or background job refuses invalid arguments before creating anything.
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let build_action = match args.get(1) {
        Some(arg) if arg == "--build" => {
            let action = args.get(2).and_then(|arg| arg.to_str()).unwrap_or_default();
            Some(
                build::Action::parse(action)
                    .ok_or_else(|| io::Error::other("Unknown build action"))?,
            )
        }
        _ => None,
    };
    let job_spec = match args.get(1) {
        Some(arg) if arg == "--job" => Some(jobs::Spec::parse(&args)?),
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
    if let Some(action) = build_action {
        let executable =
            versions::selected(3).unwrap_or_else(|| std::path::PathBuf::from(versions::NAME));
        let code = build::execute(action, &executable, &scratch);
        // A stopped R cannot remove its temporary files, and a process it left behind may
        // still use them. Report the folder instead of changing the result of the build.
        if let Err(error) = std::fs::remove_dir_all(&scratch) {
            eprintln!("Could not remove {}: {error}", scratch.display());
        }
        process::exit(code?.unwrap_or(1));
    }
    if let Some((spec, r_index)) = job_spec {
        let executable =
            versions::selected(r_index).unwrap_or_else(|| std::path::PathBuf::from(versions::NAME));
        let code = jobs::execute(&spec, &executable, &scratch);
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
    match (result, std::fs::remove_dir_all(&scratch)) {
        (Err(error), Err(cleanup)) => {
            eprintln!("Could not remove {}: {cleanup}", scratch.display());
            Err(error)
        }
        (result, cleanup) => result.and(cleanup),
    }
}

fn run_session(session: &str, marker: &str, scratch: &Path) -> io::Result<()> {
    let (program, position) = match std::env::args_os()
        .nth(1)
        .as_deref()
        .and_then(|arg| arg.to_str())
    {
        Some("--shiny") => (Program::Shiny, 2),
        Some("--plumber") => {
            let file = std::env::args_os()
                .nth(2)
                .and_then(|arg| arg.into_string().ok())
                .filter(|file| !file.is_empty() && !file.contains(['\n', '\r']))
                .ok_or_else(|| io::Error::other("Missing Plumber script path"))?;
            (Program::Plumber(file), 3)
        }
        _ => (Program::Session, 1),
    };
    let executable = versions::selected(position).unwrap_or_else(|| versions::NAME.into());
    let embed = std::env::current_exe()?
        .with_file_name(format!("r4vs-embed{}", std::env::consts::EXE_SUFFIX));
    let (mut child, callbacks) = if matches!(program, Program::Session)
        && embed.is_file()
        && let Some((home, lib_dir)) = versions::embedded_r(&executable)
    {
        let (reader, writer) = io::pipe()?;
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| io::Error::other("Missing system randomness"))?;
        let prefix = format!("{:032x}", u128::from_ne_bytes(bytes));
        let child = launch(
            &embed,
            scratch,
            &program,
            Some((reader, &prefix, &home, &lib_dir)),
        )?;
        (child, Some((writer, prefix)))
    } else {
        (launch(&executable, scratch, &program, None)?, None)
    };
    let input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    let result = match program {
        Program::Shiny => shiny::run(input, output, marker),
        Program::Plumber(file) => shiny::run_plumber(input, output, marker, &file),
        Program::Session => session::run(
            input,
            output,
            session,
            marker,
            callbacks,
            &interrupt_endpoint(scratch),
        ),
    };
    let _ = child.kill();
    child.wait()?;
    result
}
