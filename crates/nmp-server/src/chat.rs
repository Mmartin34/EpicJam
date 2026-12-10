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
//! | S -> B    | `welcome` | `id`, `user`, `ice` (STUN), `peers`, `history` |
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

/// Where browsers find the STUN server (see `stun`).
#[derive(Debug, Clone, Default)]
pub struct IceConfig {
    /// `None` = STUN disabled (peers then only connect on the same network).
    pub stun_port: Option<u16>,
    /// Host to use instead of the page's (host of `NMP_PUBLIC_AUDIO_ADDR`).
    pub stun_host: Option<String>,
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
            "ice": { "stun_port": self.ice.stun_port, "stun_host": self.ice.stun_host },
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
    fn welcome_join_say_and_leave_reach_the_right_browsers() {
        let hub = ChatHub::new(IceConfig {
            stun_port: Some(3478),
            stun_host: None,
        });
        let (a, mut ra) = hub.join("alice").unwrap();
        assert_eq!(next(&mut ra)["type"], "welcome");
        let (b, mut rb) = hub.join("bob").unwrap();
        let w = next(&mut rb);
        assert_eq!(w["ice"]["stun_port"], 3478);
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
