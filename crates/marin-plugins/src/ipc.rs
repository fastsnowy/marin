//! Local IPC for plugins (`Marin.ipcConnect`): a client of another app's Unix domain socket
//! (macOS: in the per-user temp or runtime folder) or named pipe (Windows: `\\.\pipe\<name>`), such
//! as Discord's `discord-ipc-0`. Reads and writes run on one shared tokio runtime.

use std::sync::OnceLock;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;

const READ_CHUNK: usize = 64 * 1024;

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("marin-plugin-ipc")
            .enable_io()
            .build()
            .expect("plugin IPC runtime")
    })
}

/// An open connection; dropping it closes it.
pub struct Conn {
    writes: UnboundedSender<Vec<u8>>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl Conn {
    /// Queues `data` to be written; an error once the connection closed.
    pub fn write(&self, data: Vec<u8>) -> Result<(), String> {
        self.writes.send(data).map_err(|_| "the connection is closed".to_owned())
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
    }
}

/// Whether `name` names a socket or pipe without leaving its folder: 1–100 of `A-Z a-z 0-9 . _ -`.
fn valid_name(name: &str) -> bool {
    (1..=100).contains(&name.len()) && name != "." && name != ".." && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Connects to the socket or pipe `name`. The receiver yields what it sends and ends when it
/// closes.
pub fn connect(name: &str) -> Result<(Conn, UnboundedReceiver<Vec<u8>>), String> {
    if !valid_name(name) {
        return Err(format!("`{name}` is not 1-100 of A-Z a-z 0-9 . _ -"));
    }
    let _entered = runtime().enter();
    let (read, write) = open(name)?;
    Ok(spawn(read, write))
}

#[cfg(unix)]
fn open(name: &str) -> Result<(impl AsyncRead + Send + Unpin + 'static, impl AsyncWrite + Send + Unpin + 'static), String> {
    let dirs = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .iter()
        .filter_map(std::env::var_os)
        .map(std::path::PathBuf::from)
        .chain([std::path::PathBuf::from("/tmp")]);
    let mut last = None;
    for dir in dirs {
        let path = dir.join(name);
        match std::os::unix::net::UnixStream::connect(&path) {
            Ok(stream) => {
                stream.set_nonblocking(true).map_err(|e| e.to_string())?;
                let stream = tokio::net::UnixStream::from_std(stream).map_err(|e| e.to_string())?;
                return Ok(stream.into_split());
            }
            Err(e) => last = Some(format!("{}: {e}", path.display())),
        }
    }
    Err(last.unwrap_or_else(|| format!("no socket {name}")))
}

#[cfg(windows)]
fn open(name: &str) -> Result<(impl AsyncRead + Send + Unpin + 'static, impl AsyncWrite + Send + Unpin + 'static), String> {
    let path = format!(r"\\.\pipe\{name}");
    let pipe = tokio::net::windows::named_pipe::ClientOptions::new().open(&path).map_err(|e| format!("{path}: {e}"))?;
    Ok(tokio::io::split(pipe))
}

fn spawn(
    mut read: impl AsyncRead + Send + Unpin + 'static,
    mut write: impl AsyncWrite + Send + Unpin + 'static,
) -> (Conn, UnboundedReceiver<Vec<u8>>) {
    let (data_tx, data_rx) = unbounded_channel();
    let (writes, mut write_rx) = unbounded_channel::<Vec<u8>>();
    let reader = runtime().spawn(async move {
        let mut buf = vec![0; READ_CHUNK];
        while let Ok(n @ 1..) = read.read(&mut buf).await {
            if data_tx.send(buf[..n].to_vec()).is_err() {
                return;
            }
        }
    });
    let writer = runtime().spawn(async move {
        while let Some(bytes) = write_rx.recv().await {
            if write.write_all(&bytes).await.is_err() || write.flush().await.is_err() {
                return;
            }
        }
    });
    (Conn { writes, reader, writer }, data_rx)
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn a_connection_reads_and_writes_a_unix_socket_in_the_temp_folder() {
        let name = format!("marin-ipc-test-{}", std::process::id());
        let dir = std::env::var_os("TMPDIR").map_or_else(|| std::path::PathBuf::from("/tmp"), std::path::PathBuf::from);
        let path = dir.join(&name);
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut got = [0; 4];
            s.read_exact(&mut got).unwrap();
            s.write_all(b"pong").unwrap();
            got
        });
        let (conn, mut data) = connect(&name).unwrap();
        conn.write(b"ping".to_vec()).unwrap();
        let mut answer = Vec::new();
        while answer.len() < 4 {
            answer.extend(data.recv().await.expect("an answer"));
        }
        assert_eq!(answer, b"pong");
        assert_eq!(&server.join().unwrap(), b"ping");
        assert!(data.recv().await.is_none(), "the server closed");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn names_stay_in_their_folder() {
        for bad in ["", ".", "..", "../x", "a/b", "a\\b", "x y"] {
            assert!(connect(bad).is_err(), "{bad:?}");
        }
    }
}
