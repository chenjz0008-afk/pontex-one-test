//! 只连本机 `127.0.0.1` 的最小 WebSocket 客户端（RFC 6455），够和 Codex 的调试端口说话就行：
//! 发文本帧（客户端必须加掩码），收文本帧（含分片）、回 ping、认 close。不做扩展、不做 TLS。
//! 为了不给上游的 Cargo.toml 加依赖（加了要登记、跟上游时会冲突），没用现成的库。

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

/// 一条消息最大多少字节：CDP 的事件和结果都很小，过大说明对面不对，断开。
const MAX_MESSAGE: usize = 16 << 20;
const HANDSHAKE: Duration = Duration::from_secs(5);

pub struct Reader {
    inner: BufReader<OwnedReadHalf>,
}

pub struct Writer {
    inner: OwnedWriteHalf,
    seed: u32,
}

/// 连上 `ws://127.0.0.1:<port><path>`。
pub async fn connect(port: u16, path: &str) -> Result<(Reader, Writer), String> {
    if !path.starts_with('/') || path.contains(['\r', '\n', ' ']) {
        return Err("bad websocket path".into());
    }
    let stream = tokio::time::timeout(HANDSHAKE, TcpStream::connect(("127.0.0.1", port)))
        .await
        .map_err(|_| "websocket connect timeout".to_string())?
        .map_err(|e| e.to_string())?;
    let _ = stream.set_nodelay(true);
    let (read, mut write) = stream.into_split();
    let key = base64_key(seed());
    // 不带 Origin：Chromium 只拦带 Origin 的连接（网页里的脚本），本机程序照常能连。
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    write.write_all(request.as_bytes()).await.map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(read);
    let head = tokio::time::timeout(HANDSHAKE, read_head(&mut reader))
        .await
        .map_err(|_| "websocket handshake timeout".to_string())??;
    let status = head.lines().next().unwrap_or_default();
    if !status.starts_with("HTTP/1.1 101") {
        return Err(format!("websocket refused: {status}"));
    }
    Ok((Reader { inner: reader }, Writer { inner: write, seed: seed() }))
}

async fn read_head(reader: &mut BufReader<OwnedReadHalf>) -> Result<String, String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 * 1024 {
            return Err("websocket handshake too long".into());
        }
        let byte = reader.read_u8().await.map_err(|e| e.to_string())?;
        head.push(byte);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

fn seed() -> u32 {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(1);
    (nanos as u32) ^ ((nanos >> 32) as u32) ^ std::process::id().rotate_left(16) | 1
}

/// 握手用的随机键：16 个字节的 base64。只要每次不同，不要求密码学强度（只连本机）。
fn base64_key(mut x: u32) -> String {
    use base64::Engine;
    let mut bytes = [0u8; 16];
    for b in &mut bytes {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *b = x as u8;
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

impl Writer {
    pub async fn send_text(&mut self, text: &str) -> Result<(), String> {
        let frame = frame(0x1, text.as_bytes(), self.next_mask());
        self.inner.write_all(&frame).await.map_err(|e| e.to_string())
    }

    pub async fn pong(&mut self, payload: &[u8]) -> Result<(), String> {
        let frame = frame(0xA, payload, self.next_mask());
        self.inner.write_all(&frame).await.map_err(|e| e.to_string())
    }

    fn next_mask(&mut self) -> [u8; 4] {
        let mut x = self.seed;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.seed = x;
        x.to_be_bytes()
    }
}

/// 客户端发出的一帧：FIN + 操作码，加掩码。
fn frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        out.push(0x80 | len as u8);
    } else if len <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

/// 读到的一条完整消息。
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Ping(Vec<u8>),
    Close,
}

impl Reader {
    /// 下一条消息：分片拼好再给；二进制帧和 pong 跳过。
    pub async fn next(&mut self) -> Result<Message, String> {
        let mut text: Vec<u8> = Vec::new();
        let mut in_text = false;
        loop {
            let (fin, opcode, payload) = self.frame().await?;
            match opcode {
                0x1 => {
                    text = payload;
                    in_text = true;
                }
                0x0 if in_text => {
                    if text.len() + payload.len() > MAX_MESSAGE {
                        return Err("websocket message too large".into());
                    }
                    text.extend_from_slice(&payload);
                }
                0x8 => return Ok(Message::Close),
                0x9 => return Ok(Message::Ping(payload)),
                _ => continue,
            }
            if fin && in_text {
                return String::from_utf8(text).map(Message::Text).map_err(|_| "websocket text not utf-8".into());
            }
        }
    }

    async fn frame(&mut self) -> Result<(bool, u8, Vec<u8>), String> {
        let io = |e: std::io::Error| e.to_string();
        // Codex 退出时直接断开、不发 close 帧：在一帧开头断开就当正常关闭。
        let b0 = match self.inner.read_u8().await {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok((true, 0x8, Vec::new())),
            Err(e) => return Err(e.to_string()),
        };
        let b1 = self.inner.read_u8().await.map_err(io)?;
        let mut len = (b1 & 0x7F) as u64;
        if len == 126 {
            len = self.inner.read_u16().await.map_err(io)? as u64;
        } else if len == 127 {
            len = self.inner.read_u64().await.map_err(io)?;
        }
        if len as usize > MAX_MESSAGE {
            return Err("websocket frame too large".into());
        }
        // 服务端发来的帧不该带掩码；带了也照样解开。
        let mask = if b1 & 0x80 != 0 {
            let mut m = [0u8; 4];
            self.inner.read_exact(&mut m).await.map_err(io)?;
            Some(m)
        } else {
            None
        };
        let mut payload = vec![0u8; len as usize];
        self.inner.read_exact(&mut payload).await.map_err(io)?;
        if let Some(m) = mask {
            payload.iter_mut().enumerate().for_each(|(i, b)| *b ^= m[i % 4]);
        }
        Ok((b0 & 0x80 != 0, b0 & 0x0F, payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    fn unmask(frame: &[u8]) -> (u8, Vec<u8>) {
        let mut i = 2;
        let mut len = (frame[1] & 0x7F) as usize;
        if len == 126 {
            len = u16::from_be_bytes([frame[2], frame[3]]) as usize;
            i = 4;
        } else if len == 127 {
            len = u64::from_be_bytes(frame[2..10].try_into().unwrap()) as usize;
            i = 10;
        }
        assert!(frame[1] & 0x80 != 0, "client frames must be masked");
        let mask = [frame[i], frame[i + 1], frame[i + 2], frame[i + 3]];
        let body = frame[i + 4..i + 4 + len].iter().enumerate().map(|(k, b)| b ^ mask[k % 4]).collect();
        (frame[0] & 0x0F, body)
    }

    #[test]
    fn client_frames_are_masked_for_every_length_form() {
        for len in [0usize, 5, 125, 126, 300, 70_000] {
            let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let out = frame(0x1, &payload, [1, 2, 3, 4]);
            let (op, body) = unmask(&out);
            assert_eq!(op, 1);
            assert_eq!(body, payload, "len {len}");
        }
    }

    /// 一个假的服务端：回 101，发一个分成两片的文本、一个 ping、一个二进制帧、再一个文本、最后 close。
    #[tokio::test]
    async fn reads_fragmented_text_answers_ping_and_sees_close() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req.starts_with("GET /devtools/browser/x HTTP/1.1\r\n"));
            assert!(!req.to_lowercase().contains("origin:"), "no Origin header: Chromium would reject it");
            sock.write_all(b"HTTP/1.1 101 WebSocket Protocol Handshake\r\nUpgrade: WebSocket\r\nConnection: Upgrade\r\n\r\n").await.unwrap();
            sock.write_all(&[0x01, 3]).await.unwrap();
            sock.write_all(b"{\"a").await.unwrap();
            sock.write_all(&[0x80, 4]).await.unwrap();
            sock.write_all(b"\":1}").await.unwrap();
            sock.write_all(&[0x89, 2, b'h', b'i']).await.unwrap();
            sock.write_all(&[0x82, 1, 7]).await.unwrap();
            let long = "x".repeat(300);
            sock.write_all(&[0x81, 126, 1, 44]).await.unwrap();
            sock.write_all(long.as_bytes()).await.unwrap();
            // 客户端回的 pong
            let mut head = [0u8; 2];
            sock.read_exact(&mut head).await.unwrap();
            assert_eq!(head[0], 0x8A);
            let mut rest = vec![0u8; 4 + (head[1] & 0x7F) as usize];
            sock.read_exact(&mut rest).await.unwrap();
            sock.write_all(&[0x88, 0]).await.unwrap();
        });
        let (mut reader, mut writer) = connect(port, "/devtools/browser/x").await.unwrap();
        assert_eq!(reader.next().await.unwrap(), Message::Text("{\"a\":1}".into()));
        assert_eq!(reader.next().await.unwrap(), Message::Ping(b"hi".to_vec()));
        writer.pong(b"hi").await.unwrap();
        assert_eq!(reader.next().await.unwrap(), Message::Text("x".repeat(300)));
        assert_eq!(reader.next().await.unwrap(), Message::Close);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_refused_upgrade_is_an_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            sock.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await.unwrap();
        });
        let refused = connect(port, "/devtools/browser/x").await.err().unwrap_or_default();
        assert!(refused.contains("403"), "{refused}");
    }
}
