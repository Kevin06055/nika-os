use super::{FsBackend, Skip, Target};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Write};
use std::sync::Arc;

pub(crate) type Route = (String, Option<String>);

#[derive(Default)]
pub(super) struct Pool {
    reads: HashMap<String, Attribute>,
    writes: HashMap<String, Attribute>,
    epoch: u64,
    pub routes: HashMap<Target, Result<Arc<Route>, Skip>>,
    pub catalog: Option<Arc<super::FastCatalog>>,
}

struct Attribute {
    file: File,
    #[cfg(unix)]
    identity: (u64, u64),
    checked: u64,
    observed_len: Option<usize>,
}

impl Pool {
    pub fn begin(&mut self, catalog: Arc<super::FastCatalog>) {
        self.epoch += 1;
        self.routes.clear();
        self.catalog = Some(catalog);
    }

    pub fn end(&mut self) {
        self.invalidate();
        self.catalog = None;
    }

    pub fn invalidate(&mut self) {
        self.epoch += 1;
        self.routes.clear();
    }

    pub fn read<T>(
        &mut self,
        backend: &FsBackend,
        path: &str,
        run: impl FnOnce(&str) -> T,
    ) -> io::Result<T> {
        let (value, length) = self.with_file(backend, path, false, |file| {
            text(file, |text| (run(text), text.len()))
        })?;
        if let Some(entry) = self.reads.get_mut(path) {
            entry.observed_len = Some(length);
        }
        Ok(value)
    }

    pub fn write(&mut self, backend: &FsBackend, path: &str, bytes: &[u8]) -> io::Result<()> {
        let observed_len = self
            .reads
            .get(path)
            .filter(|entry| entry.checked == self.epoch)
            .and_then(|entry| entry.observed_len);
        self.with_file(backend, path, true, |file| {
            write(file, backend.is_live(), bytes, observed_len)
        })?;
        if let Some(entry) = self.reads.get_mut(path) {
            entry.observed_len = Some(bytes.len());
        }
        Ok(())
    }

    pub fn with_file<T>(
        &mut self,
        backend: &FsBackend,
        path: &str,
        write: bool,
        run: impl FnOnce(&File) -> io::Result<T>,
    ) -> io::Result<T> {
        let entries = if write {
            &mut self.writes
        } else {
            &mut self.reads
        };
        if let Some(entry) = entries.get_mut(path) {
            if entry.checked != self.epoch {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let actual = if backend.is_live() {
                        backend.open(path, false)?.metadata()?
                    } else {
                        std::fs::symlink_metadata(backend.root().join(path))?
                    };
                    if write && actual.permissions().readonly() {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    if (actual.dev(), actual.ino()) != entry.identity
                        || (!backend.is_live() && actual.nlink() != 1)
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "pooled target replaced",
                        ));
                    }
                }
                #[cfg(windows)]
                if write && entry.file.metadata()?.permissions().readonly() {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                // Windows fixture handles exclude delete sharing, which pins the
                // directory entry until the session releases the handle.
                entry.checked = self.epoch;
                entry.observed_len = None;
            }
            return run(&entry.file);
        }
        let file = backend.open(path, write)?;
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            let metadata = file.metadata()?;
            (metadata.dev(), metadata.ino())
        };
        let result = run(&file);
        if entries.len() < 4096 {
            entries.insert(
                path.to_owned(),
                Attribute {
                    file,
                    #[cfg(unix)]
                    identity,
                    checked: self.epoch,
                    observed_len: None,
                },
            );
        }
        result
    }
}

pub(super) fn text<T>(file: &File, run: impl FnOnce(&str) -> T) -> io::Result<T> {
    let mut inline = [0u8; 256];
    let size = read_at(file, &mut inline, 0)?;
    if size < inline.len() {
        return decode(&inline[..size], run);
    }
    let mut extended = vec![0; 8193];
    let size = read_at(file, &mut extended, 0)?;
    if size == extended.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized attribute",
        ));
    }
    decode(&extended[..size], run)
}

fn decode<T>(bytes: &[u8], run: impl FnOnce(&str) -> T) -> io::Result<T> {
    let data = std::str::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData)?;
    Ok(run(data))
}

#[cfg(unix)]
fn read_at(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(bytes, offset)
}

#[cfg(windows)]
fn read_at(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(bytes, offset)
}

#[cfg(unix)]
fn write_at(file: &File, bytes: &[u8]) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.write_at(bytes, 0)
}

#[cfg(windows)]
fn write_at(file: &File, bytes: &[u8]) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(bytes, 0)
}

pub(super) fn write(
    file: &File,
    live: bool,
    bytes: &[u8],
    observed_len: Option<usize>,
) -> io::Result<()> {
    let written = match write_at(file, bytes) {
        // A kernel endpoint may reject positioned I/O before invoking its store method.
        #[cfg(target_os = "linux")]
        Err(error)
            if live && error.raw_os_error() == Some(rustix::io::Errno::SPIPE.raw_os_error()) =>
        {
            use std::io::{Seek, SeekFrom};
            let mut file = file;
            file.seek(SeekFrom::Start(0))?;
            file.write(bytes)?
        }
        written => written?,
    };
    if written != bytes.len() {
        return Err(io::ErrorKind::WriteZero.into());
    }
    if !live {
        let has_tail = if let Some(observed_len) = observed_len {
            observed_len > written
        } else {
            file.metadata()?.len() > written as u64
        };
        if has_tail {
            file.set_len(written as u64)?;
        }
    }
    Ok(())
}

pub(super) fn selected<W: Write>(raw: &str, next: &str, mut out: W) -> io::Result<()> {
    for (index, token) in raw.split_whitespace().enumerate() {
        if index != 0 {
            out.write_all(b" ")?;
        }
        let name = token
            .strip_prefix('[')
            .and_then(|name| name.strip_suffix(']'))
            .unwrap_or(token);
        if name == next {
            write!(out, "[{name}]")?;
        } else {
            out.write_all(name.as_bytes())?;
        }
    }
    out.write_all(b"\n")
}
