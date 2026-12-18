#![forbid(unsafe_code)]

mod preview;
mod session;
mod shiny;
mod terminal;
mod window;

use std::io;
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
use std::process::{self, Child, Stdio};

const HELPER: &str = concat!(include_str!("reference.R"), "\n", include_str!("session.R"));

fn launch(
    executable: &Path,
    scratch: &Path,
    app: bool,
    callbacks: Option<(io::PipeReader, &str)>,
) -> io::Result<Child> {
    // R cuts an argument at 10,000 bytes, so the helper follows on standard input.
    let start = if app {
        shiny::START.to_owned()
    } else {
        format!(
            "local({{
  input <- file('stdin', 'r', encoding = 'UTF-8')
  eval(parse(text = readLines(input, n = {}L)))(input)
}}, envir = new.env(parent = baseenv()))",
            HELPER.lines().count()
        )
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
    r_environment(&mut child, scratch);
    child
        .args(["--vanilla", "--slave", "-e", &start])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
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

fn start_r(scratch: &Path, app: bool) -> io::Result<Child> {
    if let Some(selected) = std::env::args_os().nth(if app { 2 } else { 1 }) {
        return launch(Path::new(&selected), scratch, app, None);
    }
    let name = if cfg!(windows) { "Rterm.exe" } else { "R" };
    let result = launch(Path::new(name), scratch, app, None);
    #[cfg(windows)]
    if matches!(&result, Err(error) if error.kind() == io::ErrorKind::NotFound)
        && let Some(path) = registered_r()
    {
        return launch(&path, scratch, app, None);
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
        let child = launch(Path::new(&host), scratch, false, Some((reader, &prefix)))?;
        (child, Some((writer, prefix)))
    } else {
        (start_r(scratch, app)?, None)
    };
    let input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    let result = if app {
        shiny::run(input, output, marker)
    } else {
        session::run(input, output, session, marker, callbacks)
    };
    let _ = child.kill();
    child.wait()?;
    result
}
