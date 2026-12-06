//! `marin.ipc`: local sockets (Unix) and named pipes (Windows) a plugin opens by target name,
//! such as `discord-ipc` for Discord Rich Presence. The manifest's `permissions.ipc` decides
//! which names a plugin may use; this module only finds and drives the endpoints.
//!
//! A target resolves, in order, to:
//! 1. `HostConfig::ipc_overrides[target]`,
//! 2. the path in `MARIN_IPC_OVERRIDE_<TARGET>` (upper case, `-` and `.` as `_`),
//! 3. a well-known endpoint: `discord-ipc` tries `discord-ipc-0` to `-9`, `discord-ipc-N`
//!    only that one.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

use crate::types::IpcError;

/// Most connections one plugin instance may hold open.
pub const MAX_CONNECTIONS: usize = 8;
/// Largest single read.
pub const MAX_READ: usize = 1 << 20;

/// One plugin instance's open IPC connections. Dropping it closes them all.
pub struct IpcPool {
    overrides: BTreeMap<String, PathBuf>,
    conns: BTreeMap<u32, Conn>,
    next: u32,
}

impl IpcPool {
    pub fn new(overrides: BTreeMap<String, PathBuf>) -> Self {
        IpcPool {
            overrides,
            conns: BTreeMap::new(),
            next: 1,
        }
    }

    /// Opens `target` and returns its handle. The caller has checked the permission.
    pub fn connect(&mut self, target: &str, timeout: Duration) -> Result<u32, IpcError> {
        if !crate::manifest::valid_ipc_target(target) {
            return Err(IpcError::Invalid(format!(
                "target {target:?} must be 1-64 of a-z 0-9 . _ -"
            )));
        }
        if self.conns.len() >= MAX_CONNECTIONS {
            return Err(IpcError::TooMany);
        }
        let candidates = self.candidates(target);
        if candidates.is_empty() {
            return Err(IpcError::NotFound(target.to_string()));
        }
        let mut last = None;
        for path in candidates {
            match Conn::open(&path, timeout) {
                Ok(conn) => {
                    let handle = self.next;
                    self.next = self.next.wrapping_add(1).max(1);
                    self.conns.insert(handle, conn);
                    return Ok(handle);
                }
                Err(e) => last = Some(e),
            }
        }
        Err(match last {
            Some(e) if e.kind() != std::io::ErrorKind::NotFound => {
                IpcError::Io(format!("{target}: {e}"))
            }
            _ => IpcError::NotFound(target.to_string()),
        })
    }

    /// Writes all of `data`; returns its length.
    pub fn write(&mut self, handle: u32, data: &[u8]) -> Result<usize, IpcError> {
        let conn = self
            .conns
            .get_mut(&handle)
            .ok_or(IpcError::BadHandle(handle))?;
        match conn.write_all(data) {
            Ok(()) => Ok(data.len()),
            Err(e) => {
                self.conns.remove(&handle);
                Err(io_error(e))
            }
        }
    }

    /// Up to `max_bytes` that arrived within `timeout`; `Ok(None)` when nothing did. The end
    /// of the stream closes the handle and is an error.
    pub fn read(
        &mut self,
        handle: u32,
        max_bytes: usize,
        timeout: Duration,
    ) -> Result<Option<Vec<u8>>, IpcError> {
        let conn = self
            .conns
            .get_mut(&handle)
            .ok_or(IpcError::BadHandle(handle))?;
        let max = max_bytes.clamp(1, MAX_READ);
        match conn.read(max, timeout) {
            Ok(Some(bytes)) if bytes.is_empty() => {
                self.conns.remove(&handle);
                Err(IpcError::Closed)
            }
            Ok(other) => Ok(other),
            Err(e) => {
                self.conns.remove(&handle);
                Err(io_error(e))
            }
        }
    }

    pub fn close(&mut self, handle: u32) -> bool {
        self.conns.remove(&handle).is_some()
    }

    pub fn is_open(&self, handle: u32) -> bool {
        self.conns.contains_key(&handle)
    }

    pub fn open_count(&self) -> usize {
        self.conns.len()
    }

    pub fn close_all(&mut self) {
        self.conns.clear();
    }

    fn candidates(&self, target: &str) -> Vec<PathBuf> {
        if let Some(path) = self.overrides.get(target) {
            return vec![path.clone()];
        }
        let var = format!(
            "MARIN_IPC_OVERRIDE_{}",
            target.to_ascii_uppercase().replace(['-', '.'], "_")
        );
        if let Some(path) = std::env::var_os(var).filter(|p| !p.is_empty()) {
            return vec![PathBuf::from(path)];
        }
        let indices: Vec<u8> = match target {
            "discord-ipc" => (0..10).collect(),
            t => match t
                .strip_prefix("discord-ipc-")
                .and_then(|n| n.parse::<u8>().ok())
            {
                Some(n) if n < 10 => vec![n],
                _ => return Vec::new(),
            },
        };
        discord_paths(&indices)
    }
}

impl Drop for IpcPool {
    fn drop(&mut self) {
        self.close_all();
    }
}

fn io_error(e: std::io::Error) -> IpcError {
    use std::io::ErrorKind::*;
    match e.kind() {
        BrokenPipe | ConnectionReset | ConnectionAborted | UnexpectedEof => IpcError::Closed,
        _ => IpcError::Io(e.to_string()),
    }
}

#[cfg(unix)]
fn discord_paths(indices: &[u8]) -> Vec<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(xdg) = env("XDG_RUNTIME_DIR") {
        dirs.push(xdg.join("app/com.discordapp.Discord"));
        dirs.push(xdg.join("snap.discord"));
        dirs.push(xdg);
    }
    dirs.extend(["TMPDIR", "TMP", "TEMP"].into_iter().filter_map(env));
    dirs.push(PathBuf::from("/tmp"));
    let mut out = Vec::new();
    for i in indices {
        for dir in &dirs {
            let path = dir.join(format!("discord-ipc-{i}"));
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out
}

#[cfg(windows)]
fn discord_paths(indices: &[u8]) -> Vec<PathBuf> {
    indices
        .iter()
        .map(|i| PathBuf::from(format!(r"\\.\pipe\discord-ipc-{i}")))
        .collect()
}

#[cfg(not(any(unix, windows)))]
fn discord_paths(_indices: &[u8]) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(unix)]
struct Conn(std::os::unix::net::UnixStream);

#[cfg(unix)]
impl Conn {
    fn open(path: &std::path::Path, timeout: Duration) -> std::io::Result<Conn> {
        let stream = std::os::unix::net::UnixStream::connect(path)?;
        stream.set_write_timeout(Some(timeout.max(Duration::from_millis(1))))?;
        Ok(Conn(stream))
    }

    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.0.write_all(data)?;
        self.0.flush()
    }

    /// `Ok(Some(empty))` at the end of the stream.
    fn read(&mut self, max: usize, timeout: Duration) -> std::io::Result<Option<Vec<u8>>> {
        if let Err(e) = self
            .0
            .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))
        {
            // macOS refuses socket options once the peer has shut the socket down.
            if e.kind() == std::io::ErrorKind::InvalidInput {
                return Ok(Some(Vec::new()));
            }
            return Err(e);
        }
        let mut buf = vec![0; max];
        match self.0.read(&mut buf) {
            Ok(n) => {
                buf.truncate(n);
                Ok(Some(buf))
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(unix)]
impl Drop for Conn {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

/// A named pipe. Synchronous pipe reads cannot time out, so a thread reads into a channel and
/// `read` waits on the channel.
#[cfg(windows)]
struct Conn {
    file: std::fs::File,
    rx: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
    pending: Vec<u8>,
    eof: bool,
}

#[cfg(windows)]
impl Conn {
    fn open(path: &std::path::Path, _timeout: Duration) -> std::io::Result<Conn> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?;
        let mut reader = file.try_clone()?;
        let (tx, rx) = std::sync::mpsc::sync_channel(16);
        std::thread::Builder::new()
            .name("marin-plugin-ipc".into())
            .spawn(move || {
                let mut buf = vec![0; 64 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(n) => {
                            if tx.send(Ok(buf[..n].to_vec())).is_err() || n == 0 {
                                return;
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            return;
                        }
                    }
                }
            })?;
        Ok(Conn {
            file,
            rx,
            pending: Vec::new(),
            eof: false,
        })
    }

    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.file.write_all(data)?;
        self.file.flush()
    }

    fn read(&mut self, max: usize, timeout: Duration) -> std::io::Result<Option<Vec<u8>>> {
        use std::sync::mpsc::RecvTimeoutError;
        if self.pending.is_empty() && !self.eof {
            match self.rx.recv_timeout(timeout) {
                Ok(Ok(bytes)) if bytes.is_empty() => self.eof = true,
                Ok(Ok(bytes)) => self.pending = bytes,
                Ok(Err(e)) => return Err(e),
                Err(RecvTimeoutError::Timeout) => return Ok(None),
                Err(RecvTimeoutError::Disconnected) => self.eof = true,
            }
        }
        if self.pending.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let n = max.min(self.pending.len());
        Ok(Some(self.pending.drain(..n).collect()))
    }
}

#[cfg(not(any(unix, windows)))]
struct Conn;

#[cfg(not(any(unix, windows)))]
impl Conn {
    fn open(_path: &std::path::Path, _timeout: Duration) -> std::io::Result<Conn> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    fn write_all(&mut self, _data: &[u8]) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    fn read(&mut self, _max: usize, _timeout: Duration) -> std::io::Result<Option<Vec<u8>>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn an_override_connects_reads_writes_and_closes() {
        let dir = std::env::temp_dir().join(format!("marin-ipc-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("echo.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0; 5];
            s.read_exact(&mut buf).unwrap();
            s.write_all(&buf).unwrap();
        });
        let mut pool = IpcPool::new(BTreeMap::from([("echo".to_string(), sock)]));
        let h = pool.connect("echo", Duration::from_secs(1)).unwrap();
        assert!(pool.is_open(h));
        assert_eq!(pool.write(h, b"hello").unwrap(), 5);
        let got = pool.read(h, 64, Duration::from_secs(2)).unwrap();
        assert_eq!(got.as_deref(), Some(&b"hello"[..]));
        // The server is gone now: the end of the stream closes the handle.
        let end = loop {
            match pool.read(h, 64, Duration::from_millis(500)) {
                Ok(None) => continue,
                other => break other,
            }
        };
        assert_eq!(end, Err(IpcError::Closed));
        assert!(!pool.is_open(h));
        assert_eq!(pool.write(h, b"x"), Err(IpcError::BadHandle(h)));
        assert!(matches!(
            pool.connect("missing-target", Duration::from_secs(1)),
            Err(IpcError::NotFound(_))
        ));
        assert!(matches!(
            pool.connect("Bad/Target", Duration::from_secs(1)),
            Err(IpcError::Invalid(_))
        ));
    }

    #[test]
    fn discord_targets_expand_to_numbered_sockets() {
        let pool = IpcPool::new(BTreeMap::new());
        let all = pool.candidates("discord-ipc");
        assert!(all.iter().any(|p| p.ends_with("discord-ipc-0")));
        assert!(all.iter().any(|p| p.ends_with("discord-ipc-9")));
        let one = pool.candidates("discord-ipc-3");
        assert!(!one.is_empty() && one.iter().all(|p| p.ends_with("discord-ipc-3")));
        assert!(pool.candidates("discord-ipc-12").is_empty());
    }
}
