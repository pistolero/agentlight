//! Which threads Codex's shared app-server has open. Codex terminals run
//! their threads through one app-server, so nothing on disk says which
//! threads are open; the app-server answers `thread/loaded/list` on its local
//! control socket, a WebSocket over a Unix socket.
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Answers are reused this long, so the app-server sees one short connection
/// every few seconds at most, and only while Codex terminals run.
const REUSE: Duration = Duration::from_secs(10);
const TIMEOUT: Duration = Duration::from_secs(1);
const DEADLINE: Duration = Duration::from_secs(3);

/// IDs of the threads the app-server has loaded, or None if it can't be
/// reached or answers something unexpected.
pub(crate) fn loaded_threads() -> Option<Vec<String>> {
    static CACHE: Mutex<Option<(Instant, Option<Vec<String>>)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap();
    if let Some((_, threads)) = cache.as_ref().filter(|(at, _)| at.elapsed() < REUSE) {
        return threads.clone();
    }
    let root = crate::env_path("CODEX_HOME", crate::home().join(".codex"));
    let threads = query(root.join("app-server-control/app-server-control.sock"));
    *cache = Some((Instant::now(), threads.clone()));
    threads
}

fn query(socket: PathBuf) -> Option<Vec<String>> {
    let mut ws = Socket::connect(&socket)?;
    // A generic client name: the app-server may report it in its analytics.
    ws.request(
        1,
        "initialize",
        json!({"clientInfo": {"name": "local-monitor", "title": "Local monitor", "version": "1.0.0"}}),
    )?;
    ws.send(&json!({"method": "initialized"}))?;
    let mut threads = vec![];
    let mut cursor = Value::Null;
    for id in 2..20 {
        let params = if cursor.is_null() {
            json!({})
        } else {
            json!({"cursor": cursor})
        };
        let result = ws.request(id, "thread/loaded/list", params)?;
        threads.extend(
            result["data"]
                .as_array()?
                .iter()
                .filter_map(|t| t.as_str().map(str::to_owned)),
        );
        cursor = result["nextCursor"].clone();
        if cursor.is_null() {
            ws.close();
            return Some(threads);
        }
    }
    None
}

struct Socket {
    stream: UnixStream,
    buffer: Vec<u8>,
    deadline: Instant,
}

impl Socket {
    fn connect(path: &PathBuf) -> Option<Self> {
        let stream = UnixStream::connect(path).ok()?;
        stream.set_read_timeout(Some(TIMEOUT)).ok()?;
        stream.set_write_timeout(Some(TIMEOUT)).ok()?;
        let mut socket = Socket {
            stream,
            buffer: vec![],
            deadline: Instant::now() + DEADLINE,
        };
        let key = base64(&rand::random::<[u8; 16]>());
        let upgrade = format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        socket.stream.write_all(upgrade.as_bytes()).ok()?;
        let end = loop {
            if let Some(end) = socket.buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
            socket.fill()?;
        };
        if !socket.buffer.starts_with(b"HTTP/1.1 101") {
            return None;
        }
        socket.buffer.drain(..end);
        Some(socket)
    }

    fn fill(&mut self) -> Option<()> {
        if Instant::now() > self.deadline || self.buffer.len() > 32 << 20 {
            return None;
        }
        let mut chunk = [0u8; 16384];
        let n = self.stream.read(&mut chunk).ok()?;
        (n > 0).then(|| self.buffer.extend_from_slice(&chunk[..n]))
    }

    /// Send one masked text frame, as a client must.
    fn send(&mut self, message: &Value) -> Option<()> {
        self.stream
            .write_all(&frame(0x1, message.to_string().as_bytes()))
            .ok()
    }

    /// The result of a request, skipping the notifications sent meanwhile.
    fn request(&mut self, id: u64, method: &str, params: Value) -> Option<Value> {
        self.send(&json!({"id": id, "method": method, "params": params}))?;
        loop {
            let message: Value = serde_json::from_slice(&self.receive()?).ok()?;
            if message["id"] == id {
                return message.get("result").cloned();
            }
        }
    }

    /// The next text message.
    fn receive(&mut self) -> Option<Vec<u8>> {
        loop {
            while self.buffer.len() < 2 {
                self.fill()?;
            }
            let opcode = self.buffer[0] & 0x0f;
            let masked = self.buffer[1] & 0x80 != 0;
            let (len, mut start) = match self.buffer[1] & 0x7f {
                126 => {
                    while self.buffer.len() < 4 {
                        self.fill()?;
                    }
                    (
                        u16::from_be_bytes([self.buffer[2], self.buffer[3]]) as usize,
                        4,
                    )
                }
                127 => {
                    while self.buffer.len() < 10 {
                        self.fill()?;
                    }
                    let bytes: [u8; 8] = self.buffer[2..10].try_into().ok()?;
                    (usize::try_from(u64::from_be_bytes(bytes)).ok()?, 10)
                }
                n => (n as usize, 2),
            };
            if masked {
                start += 4;
            }
            while self.buffer.len() < start + len {
                self.fill()?;
            }
            let mut payload: Vec<u8> = self.buffer[start..start + len].to_vec();
            if masked {
                let mask: [u8; 4] = self.buffer[start - 4..start].try_into().ok()?;
                payload
                    .iter_mut()
                    .enumerate()
                    .for_each(|(i, b)| *b ^= mask[i % 4]);
            }
            self.buffer.drain(..start + len);
            match opcode {
                0x1 => return Some(payload),
                0x8 => return None,
                0x9 => {
                    let _ = self.stream.write_all(&frame(0xA, &payload));
                }
                _ => {}
            }
        }
    }

    fn close(mut self) {
        let _ = self.stream.write_all(&frame(0x8, &1000u16.to_be_bytes()));
    }
}

/// A final, masked client frame.
fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0x80 | opcode];
    match payload.len() {
        n if n < 126 => out.push(0x80 | n as u8),
        n if n <= u16::MAX as usize => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    let mask: [u8; 4] = rand::random();
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                ABC[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::net::UnixListener, thread};

    #[test]
    fn encodes_keys_and_frames() {
        assert_eq!(base64(b"hello world!"), "aGVsbG8gd29ybGQh");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(&[0; 16]).len(), 24);
        let f = frame(0x1, b"hi");
        assert_eq!(&f[..2], &[0x81, 0x82]);
        assert_eq!([f[6] ^ f[2], f[7] ^ f[3]], *b"hi");
        assert_eq!(&frame(0x1, &[0; 300])[..4], &[0x81, 0x80 | 126, 1, 44]);
    }

    /// A stand-in app-server: answers the upgrade, then each request.
    #[test]
    fn lists_loaded_threads_across_pages() {
        let path =
            std::env::temp_dir().join(format!("agentlight-codex-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut peer = Socket {
                stream,
                buffer: vec![],
                deadline: Instant::now() + Duration::from_secs(5),
            };
            while !peer.buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                peer.fill().unwrap();
            }
            peer.buffer.clear();
            peer.stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\n\r\n")
                .unwrap();
            // Server frames aren't masked.
            let reply = |peer: &mut Socket, v: Value| {
                let body = v.to_string();
                let mut f = vec![0x81, body.len() as u8];
                f.extend_from_slice(body.as_bytes());
                peer.stream.write_all(&f).unwrap();
            };
            while let Some(message) = peer.receive() {
                let m: Value = serde_json::from_slice(&message).unwrap();
                match m["method"].as_str() {
                    Some("initialize") => {
                        reply(&mut peer, json!({"method": "noise"}));
                        reply(&mut peer, json!({"id": m["id"], "result": {}}));
                    }
                    Some("thread/loaded/list") if m["params"]["cursor"].is_null() => reply(
                        &mut peer,
                        json!({"id": m["id"], "result": {"data": ["a"], "nextCursor": "x"}}),
                    ),
                    Some("thread/loaded/list") => reply(
                        &mut peer,
                        json!({"id": m["id"], "result": {"data": ["b"], "nextCursor": null}}),
                    ),
                    _ => {}
                }
            }
        });
        assert_eq!(query(path.clone()), Some(vec!["a".into(), "b".into()]));
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(query(path), None);
    }
}
