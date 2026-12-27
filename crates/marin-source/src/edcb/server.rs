//! One CtrlCmd request per TCP connection.

use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::{EdcbUrl, Timing, wire};
use crate::{Error, Result};

const MAX_RESPONSE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(super) struct Server {
    pub(super) url: EdcbUrl,
    pub(super) timing: Timing,
}

#[derive(Debug)]
pub(super) struct Reply {
    pub(super) code: i32,
    pub(super) body: Vec<u8>,
}

impl Server {
    pub(super) fn error(&self, reason: impl Into<String>) -> Error {
        Error::Edcb {
            url: self.url.to_string(),
            reason: reason.into(),
        }
    }

    pub(super) fn malformed(&self, _: wire::Malformed) -> Error {
        self.error("応答を解釈できません。接続先が EpgTimerSrv か確認してください")
    }

    pub(super) async fn connect(&self) -> Result<TcpStream> {
        const HINT: &str = "EpgTimerSrv の起動と、EpgTimerSrv 設定の「ネットワーク接続を許可する」を確認してください";
        let connecting = TcpStream::connect(self.url.address());
        let socket = tokio::time::timeout(self.timing.connect, connecting)
            .await
            .map_err(|_| self.error(format!("接続がタイムアウトしました。{HINT}")))?
            .map_err(|e| self.error(format!("接続できません（{e}）。{HINT}")))?;
        let keepalive = TcpKeepalive::new()
            .with_time(Duration::from_secs(30))
            .with_interval(Duration::from_secs(10));
        // Without it a server that vanished only looks idle; everything else works the same.
        let _ = SockRef::from(&socket).set_tcp_keepalive(&keepalive);
        Ok(socket)
    }

    /// Sends a request and reads the answer's header: result code and body length.
    pub(super) async fn send(
        &self,
        socket: &mut TcpStream,
        command: i32,
        body: &[u8],
    ) -> Result<(i32, i32)> {
        let len = i32::try_from(body.len()).expect("requests are short");
        let request = [&command.to_le_bytes(), &len.to_le_bytes(), body].concat();
        let exchange = async {
            socket.write_all(&request).await?;
            Ok((socket.read_i32_le().await?, socket.read_i32_le().await?))
        };
        // A client outside the server's access list is accepted and then closed without an answer.
        exchange.await.map_err(|e: std::io::Error| {
            self.error(format!(
                "応答がないまま接続が閉じられました（{e}）。EpgTimerSrv 設定の「ネットワーク接続を許可する」のアクセス制御に、この PC の IP アドレスが含まれているか確認してください"
            ))
        })
    }

    pub(super) async fn exchange(
        &self,
        mut socket: TcpStream,
        command: i32,
        body: &[u8],
        timeout: Duration,
    ) -> Result<Reply> {
        let answer = async {
            let (code, size) = self.send(&mut socket, command, body).await?;
            let size = u64::try_from(size)
                .ok()
                .filter(|&size| size <= MAX_RESPONSE_BYTES)
                .ok_or_else(|| self.malformed(wire::Malformed))?;
            let mut body = Vec::new();
            socket
                .take(size)
                .read_to_end(&mut body)
                .await
                .map_err(|e| self.error(format!("応答の受信に失敗しました（{e}）")))?;
            if body.len() as u64 != size {
                return Err(self.error("応答の途中で接続が閉じられました"));
            }
            Ok(Reply { code, body })
        };
        tokio::time::timeout(timeout, answer)
            .await
            .unwrap_or_else(|_| {
                Err(self.error(format!("{} 秒以内に応答がありません", timeout.as_secs())))
            })
    }

    pub(super) async fn request(
        &self,
        command: i32,
        body: &[u8],
        timeout: Duration,
    ) -> Result<Reply> {
        let socket = self.connect().await?;
        self.exchange(socket, command, body, timeout).await
    }
}
