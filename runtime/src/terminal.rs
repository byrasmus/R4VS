use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::Deserialize;
use std::io::{self, BufRead, Read, Write};
use std::thread;

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Input {
    Keys { data: String },
    Resize { rows: u16, cols: u16 },
}

// PTY input frames are independent of approved R and model content.
const MAX_REQUEST: u64 = 64 * 1024;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

// One helper process per terminal. Only the PTY byte stream goes to stdout.
pub fn run() -> Result<()> {
    let pair = native_pty_system().openpty(PtySize::default())?;
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let mut shell = CommandBuilder::new_default_prog();
    shell.cwd(std::env::current_dir()?);
    shell.env("TERM", "xterm-256color");
    let mut child = pair.slave.spawn_command(shell)?;
    drop(pair.slave);
    let mut killer = child.clone_killer();
    let output = thread::spawn(move || {
        let mut out = io::stdout().lock();
        let mut buf = [0; 16384];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                return Ok::<_, io::Error>(());
            }
            out.write_all(&buf[..n])?;
            out.flush()?;
        }
    });
    let master = std::sync::Arc::new(std::sync::Mutex::new(pair.master));
    let resize = std::sync::Arc::downgrade(&master);
    // Waiting and reading must continue while the shell is idle or a write blocks.
    thread::spawn(move || {
        let mut input = || -> Result<()> {
            let mut stdin = io::stdin().lock();
            let mut line = Vec::new();
            loop {
                line.clear();
                if stdin
                    .by_ref()
                    .take(MAX_REQUEST)
                    .read_until(b'\n', &mut line)?
                    == 0
                {
                    return Ok(());
                }
                if line.last() != Some(&b'\n') {
                    return Err("Terminal input too large".into());
                }
                match serde_json::from_slice(&line)? {
                    Input::Keys { data } => writer.write_all(data.as_bytes())?,
                    Input::Resize { rows, cols }
                        if (1..=500).contains(&rows) && (2..=1000).contains(&cols) =>
                    {
                        let Some(pty) = resize.upgrade() else {
                            return Ok(());
                        };
                        pty.lock().map_err(|_| "Terminal closed")?.resize(PtySize {
                            rows,
                            cols,
                            ..Default::default()
                        })?;
                    }
                    _ => return Err("Invalid terminal dimensions".into()),
                }
            }
        };
        if let Err(error) = input() {
            eprintln!("{error}");
        }
        let _ = killer.kill();
    });
    let status = child.wait()?;
    // Close ConPTY before joining its reader so it can flush the last screen.
    drop(master);
    match output.join().map_err(|_| "Terminal reader failed")? {
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(5) => (), // PTY EOF on Linux
        #[cfg(windows)]
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => (),
        result => result?,
    }
    if !status.success() {
        return Err(status.to_string().into());
    }
    Ok(())
}
