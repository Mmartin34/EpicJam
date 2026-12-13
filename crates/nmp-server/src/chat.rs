//! Text chat and WebRTC signaling for the browsers' video wall.
//!
//! Video and the optional chat microphone travel **peer-to-peer between browsers**
//! (WebRTC mesh): the server only relays small signaling messages (SDP offers and
//! answers, ICE candidates) and the text chat. No media reaches this process, and
//! none of it touches the audio engine: everything here runs on the tokio side.
//!
//! Protocol (JSON over the `/api/chat` WebSocket, one object per message):
//!
//! | Direction | `type`    | Fields                                         |
//! |-----------|-----------|------------------------------------------------|
//! | S -> B    | `welcome` | `id`, `user`, `ice` (own STUN port/host, public STUN `urls`), `peers`, `history` |
//! | S -> B    | `join` / `leave` | `id`, `user`                            |
//! | B -> S    | `say`     | `text`                                         |
//! | S -> B    | `say`     | `user`, `text`, `ts` (Unix ms)                 |
//! | B -> S    | `media`   | `cam`, `mic` (what this browser sends)         |
//! | S -> B    | `media`   | `id`, `cam`, `mic`                             |
//! | B -> S    | `signal`  | `to`, `data` (opaque SDP / ICE candidate)      |
//! | S -> B    | `signal`  | `from`, `data`                                 |
//!
//! Everything from browsers is untrusted: text is length-limited and stripped of
//! control characters (pages insert it with `textContent`), signals only go to an
//! existing peer, and queues are bounded (a stuck browser loses messages instead of
//! growing memory).

use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

/// Messages kept for browsers that join later (memory only).
pub const HISTORY: usize = 200;
/// Longest chat message, in characters.
pub const MAX_TEXT: usize = 500;
/// Open chat sockets (a mesh is unusable far before that).
pub const MAX_PEERS: usize = 64;
/// Outgoing messages queued per browser before dropping.
const QUEUE: usize = 256;
/// Minimum spacing of chat messages from one browser.
const SAY_INTERVAL: Duration = Duration::from_millis(250);

/// Where browsers find STUN servers (see `stun`).
#[derive(Debug, Clone, Default)]
pub struct IceConfig {
    /// `None` = own STUN disabled.
    pub stun_port: Option<u16>,
    /// Host to use instead of the page's (host of `NMP_PUBLIC_AUDIO_ADDR`).
    pub stun_host: Option<String>,
    /// Public STUN servers (`NMP_STUN_URLS`, checked by [`parse_stun_urls`]): browsers
    /// query them themselves, so the server needs no extra port forwarded.
    pub public_urls: Vec<String>,
}

/// Public STUN servers announced to browsers at most.
pub const MAX_STUN_URLS: usize = 4;

/// Parses `NMP_STUN_URLS`: comma-separated `stun:host[:port]`, or `none`.
///
/// Strict on purpose: the list is sent to every browser and handed to WebRTC, so only
/// plain `stun:` URLs with a hostname or IP and a port are accepted. No `turn:` (it
/// would need credentials, which every logged-in browser would then see), no query,
/// user info, path or whitespace.
pub fn parse_stun_urls(list: &str) -> Result<Vec<String>, String> {
    let list = list.trim();
    if list.is_empty() || list.eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    let urls = list
        .split(',')
        .map(|u| parse_stun_url(u.trim()))
        .collect::<Result<Vec<_>, _>>()?;
    if urls.len() > MAX_STUN_URLS {
        return Err(format!("at most {MAX_STUN_URLS} STUN URLs"));
    }
    Ok(urls)
}

fn parse_stun_url(url: &str) -> Result<String, String> {
    let bad = |why: &str| Err(format!("invalid STUN URL '{url}': {why}"));
    let Some(rest) = url.strip_prefix("stun:") else {
        return bad("only stun:host[:port] is accepted (no turn:, no credentials)");
    };
    let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
        let Some((addr, tail)) = v6.split_once(']') else {
            return bad("unclosed [");
        };
        if addr.parse::<std::net::Ipv6Addr>().is_err() {
            return bad("bad IPv6 address");
        }
        (format!("[{addr}]"), tail.strip_prefix(':').unwrap_or(tail))
    } else {
        match rest.split_once(':') {
            Some((h, p)) => (h.to_owned(), p),
            None => (rest.to_owned(), ""),
        }
    };
    if !host.starts_with('[') && !valid_hostname(&host) {
        return bad("bad host name");
    }
    let port: u16 = match port {
        "" => 3478,
        p if p.bytes().all(|b| b.is_ascii_digit()) => match p.parse() {
            Ok(n) if n > 0 => n,
            _ => return bad("bad port"),
        },
        _ => return bad("bad port"),
    };
    Ok(format!("stun:{host}:{port}"))
}

/// DNS name or IPv4 address: letters, digits, `-` and `.` only (no `?`, `@`, `/`...).
fn valid_hostname(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Incoming {
    Say { text: String },
    Media { cam: bool, mic: bool },
    Signal { to: u64, data: Value },
}

struct Peer {
    user: String,
    tx: mpsc::Sender<String>,
    cam: bool,
    mic: bool,
    last_say: Option<Instant>,
}

#[derive(Default)]
struct Inner {
    next_id: u64,
    peers: BTreeMap<u64, Peer>,
    history: VecDeque<Value>,
}

impl Inner {
    fn send(&self, id: u64, msg: &Value) {
        if let Some(p) = self.peers.get(&id) {
            let _ = p.tx.try_send(msg.to_string());
        }
    }

    fn broadcast(&self, except: Option<u64>, msg: &Value) {
        let text = msg.to_string();
        for (id, p) in &self.peers {
            if Some(*id) != except {
                let _ = p.tx.try_send(text.clone());
            }
        }
    }
}

#[derive(Default)]
pub struct ChatHub {
    inner: Mutex<Inner>,
    ice: IceConfig,
}

impl ChatHub {
    pub fn new(ice: IceConfig) -> Self {
        Self {
            inner: Mutex::default(),
            ice,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Registers a browser of `user`: returns its peer id and its outgoing queue
    /// (starting with the `welcome`), or `None` when the hub is full.
    pub fn join(&self, user: &str) -> Option<(u64, mpsc::Receiver<String>)> {
        let mut inner = self.lock();
        if inner.peers.len() >= MAX_PEERS {
            return None;
        }
        inner.next_id += 1;
        let id = inner.next_id;
        let (tx, rx) = mpsc::channel(QUEUE);
        let peers: Vec<Value> = inner
            .peers
            .iter()
            .map(|(id, p)| json!({ "id": id, "user": p.user, "cam": p.cam, "mic": p.mic }))
            .collect();
        let welcome = json!({
            "type": "welcome",
            "id": id,
            "user": user,
            "ice": {
                "stun_port": self.ice.stun_port,
                "stun_host": self.ice.stun_host,
                "urls": self.ice.public_urls,
            },
            "peers": peers,
            "history": inner.history,
        });
        let _ = tx.try_send(welcome.to_string());
        inner.broadcast(None, &json!({ "type": "join", "id": id, "user": user }));
        inner.peers.insert(
            id,
            Peer {
                user: user.to_owned(),
                tx,
                cam: false,
                mic: false,
                last_say: None,
            },
        );
        Some((id, rx))
    }

    pub fn leave(&self, id: u64) {
        let mut inner = self.lock();
        if let Some(p) = inner.peers.remove(&id) {
            inner.broadcast(None, &json!({ "type": "leave", "id": id, "user": p.user }));
        }
    }

    /// Handles one message from browser `id`; invalid messages are ignored.
    pub fn handle(&self, id: u64, text: &str) {
        let Ok(msg) = serde_json::from_str::<Incoming>(text) else {
            return;
        };
        let mut inner = self.lock();
        let Some(peer) = inner.peers.get_mut(&id) else {
            return;
        };
        match msg {
            Incoming::Say { text } => {
                let now = Instant::now();
                if peer
                    .last_say
                    .is_some_and(|t| now.duration_since(t) < SAY_INTERVAL)
                {
                    return;
                }
                let text = clean(&text);
                if text.is_empty() {
                    return;
                }
                peer.last_say = Some(now);
                let msg =
                    json!({ "type": "say", "user": peer.user, "text": text, "ts": unix_ms() });
                if inner.history.len() >= HISTORY {
                    inner.history.pop_front();
                }
                inner.history.push_back(msg.clone());
                inner.broadcast(None, &msg);
            }
            Incoming::Media { cam, mic } => {
                (peer.cam, peer.mic) = (cam, mic);
                inner.broadcast(
                    Some(id),
                    &json!({ "type": "media", "id": id, "cam": cam, "mic": mic }),
                );
            }
            Incoming::Signal { to, data } => {
                if to != id {
                    inner.send(to, &json!({ "type": "signal", "from": id, "data": data }));
                }
            }
        }
    }

    /// Number of connected browsers.
    pub fn len(&self) -> usize {
        self.lock().peers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Trims, removes control characters and caps the length.
fn clean(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect()
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(rx: &mut mpsc::Receiver<String>) -> Value {
        serde_json::from_str(&rx.try_recv().expect("a message")).unwrap()
    }

    #[test]
    fn only_plain_stun_urls_are_announced() {
        assert_eq!(
            parse_stun_urls(" stun:stun.cloudflare.com:3478 , stun:1.2.3.4,stun:[::1]:19302"),
            Ok(vec![
                "stun:stun.cloudflare.com:3478".to_owned(),
                "stun:1.2.3.4:3478".to_owned(),
                "stun:[::1]:19302".to_owned(),
            ])
        );
        assert_eq!(parse_stun_urls("none"), Ok(vec![]));
        assert_eq!(parse_stun_urls(""), Ok(vec![]));
        for bad in [
            "turn:relay.example.com:3478",
            "turns:relay.example.com",
            "stun:user:pw@host:3478",
            "stun:host:3478?transport=tcp",
            "stun:host/path",
            "stun:ho st",
            "stun:host:0",
            "stun:host:70000",
            "stun:-host",
            "stun:[nope]:3478",
            "stun:",
            "http://host",
            "stun:a,stun:b,stun:c,stun:d,stun:e",
        ] {
            assert!(parse_stun_urls(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn welcome_join_say_and_leave_reach_the_right_browsers() {
        let hub = ChatHub::new(IceConfig {
            stun_port: Some(3478),
            stun_host: None,
            public_urls: vec!["stun:stun.example.net:3478".into()],
        });
        let (a, mut ra) = hub.join("alice").unwrap();
        assert_eq!(next(&mut ra)["type"], "welcome");
        let (b, mut rb) = hub.join("bob").unwrap();
        let w = next(&mut rb);
        assert_eq!(w["ice"]["stun_port"], 3478);
        assert_eq!(w["ice"]["urls"][0], "stun:stun.example.net:3478");
        assert_eq!(w["peers"][0]["user"], "alice");
        assert_eq!(next(&mut ra)["type"], "join");

        hub.handle(a, r#"{"type":"say","text":"  hi\u0007 <b>bob</b> "}"#);
        for rx in [&mut ra, &mut rb] {
            let m = next(rx);
            assert_eq!(
                (m["user"].as_str(), m["text"].as_str()),
                (Some("alice"), Some("hi <b>bob</b>"))
            );
        }
        hub.handle(a, r#"{"type":"say","text":"too fast"}"#);
        assert!(rb.try_recv().is_err(), "rate limited");

        hub.handle(
            b,
            &format!(r#"{{"type":"signal","to":{a},"data":{{"sdp":"x"}}}}"#),
        );
        assert!(ra.try_recv().is_ok_and(|m| m.contains(r#""from":2"#)));
        assert!(rb.try_recv().is_err(), "signals only go to their target");
        hub.handle(b, r#"{"type":"signal","to":99,"data":{}}"#);
        hub.handle(b, "not json");

        hub.leave(b);
        assert_eq!(next(&mut ra)["type"], "leave");
        let (_, mut rc) = hub.join("carol").unwrap();
        assert_eq!(next(&mut rc)["history"][0]["text"], "hi <b>bob</b>");
    }

    #[test]
    fn long_text_is_capped_and_history_is_bounded() {
        let hub = ChatHub::default();
        let (a, _ra) = hub.join("alice").unwrap();
        let long = "é".repeat(MAX_TEXT + 50);
        hub.handle(a, &json!({ "type": "say", "text": long }).to_string());
        {
            let inner = hub.lock();
            assert_eq!(
                inner.history[0]["text"].as_str().unwrap().chars().count(),
                MAX_TEXT
            );
        }
        for i in 0..HISTORY + 5 {
            hub.lock().peers.get_mut(&a).unwrap().last_say = None;
            hub.handle(
                a,
                &json!({ "type": "say", "text": i.to_string() }).to_string(),
            );
        }
        assert_eq!(hub.lock().history.len(), HISTORY);
    }
}
