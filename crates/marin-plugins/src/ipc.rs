//! Local IPC for plugins (`Marin.ipcConnect`): a client of another app's Unix domain socket
//! (macOS: in the per-user temp or runtime folder) or named pipe (Windows: `\\.\pipe\<name>`), such
//! as Discord's `discord-ipc-0`. Reads and writes run on one shared tokio runtime.

use std::sync::OnceLock;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::task::JoinHandle;

const READ_CHUNK: usize = 64 * 1024;
/// Maximum open IPC connections per plugin engine.
pub const MAX_CONNECTIONS: usize = 8;
/// Maximum queued messages in each direction on an IPC connection.
pub const IPC_QUEUE: usize = 256;
/// Maximum time `connect` waits for a socket or pipe to accept.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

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
    writes: Sender<Vec<u8>>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl Conn {
    /// Queues `data` to be written; an error once the connection closed or its write queue is full.
    pub fn write(&self, data: Vec<u8>) -> Result<(), String> {
        self.writes.try_send(data).map_err(|e| match e {
            TrySendError::Full(_) => "IPC write queue is full".to_owned(),
            TrySendError::Closed(_) => "the connection is closed".to_owned(),
        })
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
pub fn connect(name: &str) -> Result<(Conn, Receiver<Vec<u8>>), String> {
    if !valid_name(name) {
        return Err(format!("`{name}` is not 1-100 of A-Z a-z 0-9 . _ -"));
    }
    let owned = name.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    let task = runtime().spawn(async move {
        let result = open(&owned).await.map(|(read, write)| spawn(read, write));
        let _ = tx.send(result);
    });
    match rx.recv_timeout(CONNECT_TIMEOUT) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            task.abort();
            Err(format!("ipc `{name}` timed out connecting"))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(format!("ipc `{name}` connect task failed")),
    }
}

#[cfg(unix)]
async fn open(name: &str) -> Result<(impl AsyncRead + Send + Unpin + 'static, impl AsyncWrite + Send + Unpin + 'static), String> {
    let dirs = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .iter()
        .filter_map(std::env::var_os)
        .map(std::path::PathBuf::from)
        .chain([std::path::PathBuf::from("/tmp")]);
    let mut last = None;
    for dir in dirs {
        let path = dir.join(name);
        match tokio::net::UnixStream::connect(&path).await {
            Ok(stream) => return Ok(stream.into_split()),
            Err(e) => last = Some(format!("{}: {e}", path.display())),
        }
    }
    Err(last.unwrap_or_else(|| format!("no socket {name}")))
}

#[cfg(windows)]
async fn open(name: &str) -> Result<(impl AsyncRead + Send + Unpin + 'static, impl AsyncWrite + Send + Unpin + 'static), String> {
    let path = format!(r"\\.\pipe\{name}");
    let pipe = tokio::net::windows::named_pipe::ClientOptions::new().open(&path).map_err(|e| format!("{path}: {e}"))?;
    Ok(tokio::io::split(pipe))
}

fn spawn(
    mut read: impl AsyncRead + Send + Unpin + 'static,
    mut write: impl AsyncWrite + Send + Unpin + 'static,
) -> (Conn, Receiver<Vec<u8>>) {
    let (data_tx, data_rx) = channel(IPC_QUEUE);
    let (writes, mut write_rx) = channel::<Vec<u8>>(IPC_QUEUE);
    let reader = runtime().spawn(async move {
        let mut buf = vec![0; READ_CHUNK];
        while let Ok(n @ 1..) = read.read(&mut buf).await {
            if data_tx.send(buf[..n].to_vec()).await.is_err() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn a_connection_reads_and_writes_a_unix_socket_in_the_temp_folder() {
        use std::io::{Read, Write};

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

    #[test]
    fn write_queue_rejects_when_full() {
        let (writes, _rx) = channel(IPC_QUEUE);
        let conn = Conn {
            writes,
            reader: runtime().spawn(async {}),
            writer: runtime().spawn(async {}),
        };
        for _ in 0..IPC_QUEUE {
            conn.write(vec![1]).unwrap();
        }
        let err = conn.write(vec![1]).unwrap_err();
        assert!(err.contains("full"), "{err}");
    }
}
