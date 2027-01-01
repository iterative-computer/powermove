//! The line's socket, where the system has none (RFC 6455): `reqwest` opens
//! it, through the system's proxy and with its certificates, and hands over
//! the connection. Nothing is asked for beyond the plain protocol.
use super::Said;
use base64::Engine as _;
use reqwest::{StatusCode, Upgraded, header};
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _, ReadHalf, WriteHalf},
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
};

/// The longest the cloud says at once.
const LONGEST: usize = 64 * 1024;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;
const GOING_AWAY: u16 = 1001;

type Tell = Arc<dyn Fn(Said) + Send + Sync>;
/// What kind of frame, and what is in it.
type Frame = (u8, Vec<u8>);

/// Closed when dropped.
pub struct Socket {
    out: UnboundedSender<Frame>,
    line: tokio::task::AbortHandle,
}
impl Socket {
    /// `None` where `address` is none. What becomes of it is told.
    pub fn open(address: &str, headers: &[(&str, &str)], tell: impl Fn(Said) + Send + Sync + 'static) -> Option<Self> {
        let url = url::Url::parse(&address.replacen("ws", "http", 1)).ok()?;
        let key = base64::engine::general_purpose::STANDARD.encode(random::<16>()?);
        let mut request = crate::net::line(&url)?
            .get(url)
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_VERSION, "13")
            .header(header::SEC_WEBSOCKET_KEY, &key);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let tell: Tell = Arc::new(tell);
        let (out, going) = unbounded_channel();
        let answers = out.clone();
        let line = crate::net::runtime().ok()?.spawn(async move {
            let (status, wait) = match opened(request, &key).await {
                Ok(connection) => {
                    let (from, to) = tokio::io::split(connection);
                    // Ends once the line has: nobody says anything then.
                    tokio::spawn(write(to, going));
                    tell(Said::Open);
                    if let Some(code) = read(from, &tell, &answers).await {
                        return tell(Said::Closed(code));
                    }
                    (Some(StatusCode::SWITCHING_PROTOCOLS.as_u16()), None)
                }
                Err(over) => over,
            };
            tell(Said::Over(status, wait));
        });
        Some(Self { out, line: line.abort_handle() })
    }
    pub fn ping(&self) {
        let _ = self.out.send((PING, vec![]));
    }
}
impl Drop for Socket {
    fn drop(&mut self) {
        let _ = self.out.send((CLOSE, GOING_AWAY.to_be_bytes().into()));
        self.line.abort();
    }
}

fn random<const N: usize>() -> Option<[u8; N]> {
    let mut any = [0; N];
    // SAFETY: the system fills at most the `N` bytes given.
    let got = unsafe { libc::getrandom(any.as_mut_ptr().cast(), N, 0) };
    (got == N as isize).then_some(any)
}

/// The connection, or with what status something else answered and how many
/// seconds it asks to wait.
async fn opened(request: reqwest::RequestBuilder, key: &str) -> Result<Upgraded, (Option<u16>, Option<u64>)> {
    use sha1::Digest as _;
    let response = request.send().await.map_err(|_| (None, None))?;
    let (status, headers) = (response.status(), response.headers());
    let field = |name| headers.get(name).and_then(|value| value.to_str().ok()).map(str::trim);
    let answer = sha1::Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"));
    let answer = base64::engine::general_purpose::STANDARD.encode(answer);
    if status != StatusCode::SWITCHING_PROTOCOLS || field(header::SEC_WEBSOCKET_ACCEPT) != Some(&answer) {
        return Err((Some(status.as_u16()), field(header::RETRY_AFTER).and_then(|wait| wait.parse().ok())));
    }
    response.upgrade().await.map_err(|_| (None, None))
}

/// Tells what is said until the line is closed (with what code), or broken.
async fn read(mut from: ReadHalf<Upgraded>, tell: &Tell, answers: &UnboundedSender<Frame>) -> Option<i64> {
    let (mut said, mut text) = (vec![], false);
    loop {
        let mut head = [0; 2];
        from.read_exact(&mut head).await.ok()?;
        let (last, kind) = (head[0] & 0x80 != 0, head[0] & 0x0f);
        let length = match head[1] {
            126 => u64::from(from.read_u16().await.ok()?),
            127 => from.read_u64().await.ok()?,
            length => length.into(),
        };
        // No extension was asked for, a cloud's frames aren't masked, and one
        // that steers the line is short.
        let odd = head[0] & 0x70 != 0 || head[1] & 0x80 != 0 || (kind >= CLOSE && (!last || length > 125));
        if odd || length > LONGEST as u64 {
            return None;
        }
        let mut body = vec![0; length as usize];
        from.read_exact(&mut body).await.ok()?;
        match kind {
            0..=2 => {
                if kind != 0 {
                    (said, text) = (vec![], kind == 1);
                }
                said.append(&mut body);
                if said.len() > LONGEST {
                    return None;
                }
                if last && text {
                    tell(Said::Text(String::from_utf8(std::mem::take(&mut said)).ok()?));
                }
            }
            CLOSE => {
                let code = body.first_chunk().map_or(1005, |code| u16::from_be_bytes(*code));
                let _ = answers.send((CLOSE, body));
                return Some(code.into());
            }
            PING => drop(answers.send((PONG, body))),
            PONG => tell(Said::Pong),
            _ => return None,
        }
    }
}

/// Sends what there is to send, up to the close.
async fn write(mut to: WriteHalf<Upgraded>, mut going: UnboundedReceiver<Frame>) {
    while let Some((kind, body)) = going.recv().await {
        let Some(mask) = random::<4>() else { break };
        // Only pings, their answers and the close are sent: 125 at most.
        let mut frame = vec![0x80 | kind, 0x80 | body.len() as u8];
        frame.extend(mask);
        frame.extend(body.iter().zip(mask.iter().cycle()).map(|(byte, mask)| byte ^ mask));
        if to.write_all(&frame).await.is_err() || to.flush().await.is_err() || kind == CLOSE {
            break;
        }
    }
    let _ = to.shutdown().await;
}
