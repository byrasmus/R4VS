//! Write beside the destination so a failed write or rename leaves the original intact.
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

pub(super) struct Pending {
    path: PathBuf,
    destination: PathBuf,
    original: Option<Destination>,
    published: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.published
            && let Err(error) = fs::remove_file(&self.path)
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!("Could not remove {}: {error}", self.path.display());
        }
    }
}

fn unique_name() -> io::Result<String> {
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|_| io::Error::other("Missing system randomness"))?;
    Ok(format!(".r4vs-{:032x}.tmp", u128::from_ne_bytes(nonce)))
}

#[derive(PartialEq, Eq)]
pub(super) struct Destination {
    handle: same_file::Handle,
    length: u64,
    modified: std::time::SystemTime,
}

pub(super) fn check_destination(dest: &Path) -> io::Result<Option<Destination>> {
    match fs::symlink_metadata(dest) {
        Ok(meta) if !meta.is_file() || meta.permissions().readonly() => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Choose a writable regular file.",
        )),
        Ok(_) => {
            // A writable parent alone must not grant permission to overwrite this file.
            let file = File::options().write(true).open(dest)?;
            let meta = file.metadata()?;
            Ok(Some(Destination {
                handle: same_file::Handle::from_file(file)?,
                length: meta.len(),
                modified: meta.modified()?,
            }))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl Pending {
    pub(super) fn create(dest: &Path) -> io::Result<(Self, File)> {
        let original = check_destination(dest)?;
        let path = dest.with_file_name(unique_name()?);
        let mut options = File::options();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.write(true).create_new(true).open(&path)?;
        Ok((
            Self {
                path,
                destination: dest.to_owned(),
                original,
                published: false,
            },
            file,
        ))
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn publish(mut self) -> io::Result<()> {
        // Keep the original open through comparison so its file ID cannot be reused.
        // The final check and rename are separate filesystem operations.
        if check_destination(&self.destination)? != self.original {
            return Err(io::Error::other(
                "Destination changed while writing. Review it and try again.",
            ));
        }
        drop(self.original.take());
        fs::rename(self.path(), &self.destination)?;
        self.published = true;
        Ok(())
    }
}

pub(super) fn write(dest: &Path, emit: impl FnOnce(File) -> io::Result<u64>) -> io::Result<u64> {
    let (pending, file) = Pending::create(dest)?;
    let bytes = emit(file)?;
    pending.publish()?;
    Ok(bytes)
}

#[cfg(test)]
pub(super) struct TestDir(pub(super) std::path::PathBuf);

#[cfg(test)]
impl TestDir {
    pub(super) fn new() -> Self {
        let dir = std::env::temp_dir().join(unique_name().unwrap());
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

#[cfg(test)]
impl Drop for TestDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
