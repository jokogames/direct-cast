//! The chat of the channel: Twitch tells what is said over a WebSocket (EventSub), and messages
//! are sent with an ordinary call.

use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::json;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use super::channel::succeeded;
use super::{HELIX, Session};

const SERVER: &str = "wss://eventsub.wss.twitch.tv/ws";
/// Twitch refuses longer messages.
pub const LONGEST_MESSAGE: usize = 500;
/// How often the wait for a message looks around: whether to stop, whether all is too quiet.
const GLANCE: Duration = Duration::from_millis(500);
const TIMEOUT: Duration = Duration::from_secs(10);
/// Twitch says how long it can stay silent; the network may add this.
const LATE: Duration = Duration::from_secs(5);
/// How long to wait before each new try, the last one for all that follow.
const RETRIES: [u64; 5] = [1, 2, 5, 15, 60];

const SAID: &str = "channel.chat.message";
const DELETED: &str = "channel.chat.message_delete";
const SILENCED: &str = "channel.chat.clear_user_messages";
const CLEARED: &str = "channel.chat.clear";

/// Someone's part in the channel, the highest one they have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Streamer,
    Moderator,
    Vip,
    Subscriber,
    Viewer,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub id: String,
    pub user: String,
    pub author: String,
    /// The color they chose for their name, if any.
    pub color: Option<[u8; 3]>,
    pub role: Role,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Connected,
    /// The connection ended, and why; another try follows.
    Lost(String),
    Said(Line),
    /// A moderator removed this message, everything from this user, or everything.
    Deleted(String),
    Silenced(String),
    Cleared,
}

/// Listens until dropped.
pub struct Chat {
    stop: Arc<AtomicBool>,
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Chat {
    pub fn listen(session: Arc<Session>, tell: impl Fn(Event) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let ear = stop.clone();
        std::thread::spawn(move || {
            let mut tries = 0;
            while !ear.load(Ordering::Relaxed) {
                let mut on_event = |event| {
                    if event == Event::Connected {
                        tries = 0;
                    }
                    if !ear.load(Ordering::Relaxed) {
                        tell(event);
                    }
                };
                let subscribe = |id: &str| session.follow_chat(id);
                if let Err(e) = converse(SERVER, &ear, &subscribe, &mut on_event) {
                    on_event(Event::Lost(format!("{e:#}")));
                    let wait = Duration::from_secs(RETRIES[tries.min(RETRIES.len() - 1)]);
                    tries += 1;
                    let start = Instant::now();
                    while start.elapsed() < wait && !ear.load(Ordering::Relaxed) {
                        std::thread::sleep(GLANCE);
                    }
                }
            }
        });
        Self { stop }
    }
}

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

/// Host and port of a WebSocket address.
fn host(url: &str) -> Option<(&str, u16)> {
    let (rest, port) = match url.strip_prefix("wss://") {
        Some(rest) => (rest, 443),
        None => (url.strip_prefix("ws://")?, 80),
    };
    let host = rest.split(['/', '?']).next()?;
    match host.split_once(':') {
        Some((host, port)) => Some((host, port.parse().ok()?)),
        None => (!host.is_empty()).then_some((host, port)),
    }
}

fn connect(url: &str) -> Result<Socket> {
    let mut last = None;
    for addr in host(url).context("adresse invalide")?.to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, TIMEOUT) {
            Ok(tcp) => {
                tcp.set_read_timeout(Some(TIMEOUT))?;
                tcp.set_write_timeout(Some(TIMEOUT))?;
                let glance = tcp.try_clone()?;
                let (socket, _) = tungstenite::client_tls(url, tcp)
                    .map_err(|e| anyhow::anyhow!("chat de Twitch injoignable : {e}"))?;
                // The same connection: only waiting for messages is cut in short waits.
                glance.set_read_timeout(Some(GLANCE))?;
                return Ok(socket);
            }
            Err(e) => last = Some(e),
        }
    }
    match last {
        Some(e) => Err(e).context("chat de Twitch injoignable"),
        None => bail!("chat de Twitch introuvable"),
    }
}

/// Follows the chat until told to stop (`Ok`) or until the connection ends (`Err`).
fn converse(
    server: &str,
    stop: &AtomicBool,
    subscribe: &dyn Fn(&str) -> Result<()>,
    tell: &mut dyn FnMut(Event),
) -> Result<()> {
    let mut socket = connect(server)?;
    let mut silence = TIMEOUT;
    let mut heard = Instant::now();
    // After being sent to another address, what we follow is already known there.
    let mut moved = false;
    while !stop.load(Ordering::Relaxed) {
        let text = match socket.read() {
            Ok(Message::Text(text)) => text,
            Ok(Message::Close(why)) => {
                let why = why.map(|w| w.to_string()).unwrap_or_default();
                bail!("connexion fermée par Twitch {why}");
            }
            // Pings are answered by the crate.
            Ok(_) => {
                heard = Instant::now();
                continue;
            }
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                ensure!(heard.elapsed() < silence, "Twitch ne répond plus");
                continue;
            }
            Err(e) => return Err(e).context("connexion au chat perdue"),
        };
        heard = Instant::now();
        match read(&text) {
            Some(Told::Welcome { id, keepalive }) => {
                silence = Duration::from_secs(keepalive) + LATE;
                if !moved {
                    subscribe(&id)?;
                    tell(Event::Connected);
                }
            }
            Some(Told::Move(url)) => {
                ensure!(trusted(&url, server), "adresse inattendue de Twitch");
                socket = connect(&url)?;
                heard = Instant::now();
                moved = true;
            }
            Some(Told::Revoked(why)) => bail!("Twitch a coupé le chat ({why})"),
            Some(Told::Event(event)) => tell(event),
            None => {}
        }
    }
    let _ = socket.close(None);
    let _ = socket.flush();
    Ok(())
}

/// Whether Twitch may send us there: one of its own addresses, as safe as the first one.
fn trusted(url: &str, server: &str) -> bool {
    let twitch = |h: &str| h == "twitch.tv" || h.ends_with(".twitch.tv");
    match (host(url), host(server)) {
        (Some((to, _)), Some((from, _))) if twitch(from) => url.starts_with("wss://") && twitch(to),
        (Some((to, _)), Some((from, _))) => to == from,
        _ => false,
    }
}

/// What a message of the server means.
#[derive(Debug, PartialEq)]
enum Told {
    Welcome { id: String, keepalive: u64 },
    Move(String),
    Revoked(String),
    Event(Event),
}

#[derive(Deserialize)]
struct Envelope {
    metadata: Metadata,
    #[serde(default)]
    payload: Payload,
}

#[derive(Deserialize)]
struct Metadata {
    message_type: String,
    #[serde(default)]
    subscription_type: String,
}

#[derive(Default, Deserialize)]
struct Payload {
    session: Option<Welcome>,
    subscription: Option<Subscription>,
    event: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Welcome {
    id: String,
    keepalive_timeout_seconds: Option<u64>,
    reconnect_url: Option<String>,
}

#[derive(Deserialize)]
struct Subscription {
    #[serde(default)]
    status: String,
}

#[derive(Deserialize)]
struct Said {
    message_id: String,
    chatter_user_id: String,
    chatter_user_name: String,
    #[serde(default)]
    color: String,
    #[serde(default)]
    badges: Vec<Badge>,
    message: Text,
}

#[derive(Deserialize)]
struct Badge {
    set_id: String,
}

#[derive(Deserialize)]
struct Text {
    text: String,
}

#[derive(Deserialize)]
struct Deleted {
    message_id: String,
}

#[derive(Deserialize)]
struct Silenced {
    target_user_id: String,
}

/// None for what does not matter here, and for what is not understood.
fn read(text: &str) -> Option<Told> {
    let Envelope { metadata, payload } = serde_json::from_str(text).ok()?;
    match metadata.message_type.as_str() {
        "session_welcome" => payload.session.map(|s| Told::Welcome {
            id: s.id,
            keepalive: s.keepalive_timeout_seconds.unwrap_or(10),
        }),
        "session_reconnect" => payload.session?.reconnect_url.map(Told::Move),
        "revocation" => Some(Told::Revoked(payload.subscription?.status)),
        "notification" => {
            let event = payload.event?;
            let event = match metadata.subscription_type.as_str() {
                SAID => Event::Said(serde_json::from_value::<Said>(event).ok()?.into()),
                DELETED => {
                    Event::Deleted(serde_json::from_value::<Deleted>(event).ok()?.message_id)
                }
                SILENCED => {
                    let who = serde_json::from_value::<Silenced>(event).ok()?;
                    Event::Silenced(who.target_user_id)
                }
                CLEARED => Event::Cleared,
                _ => return None,
            };
            Some(Told::Event(event))
        }
        _ => None,
    }
}

impl From<Said> for Line {
    fn from(said: Said) -> Self {
        let has = |set: &str| said.badges.iter().any(|b| b.set_id == set);
        let role = match () {
            () if has("broadcaster") => Role::Streamer,
            () if has("moderator") || has("lead_moderator") => Role::Moderator,
            () if has("vip") => Role::Vip,
            () if has("subscriber") || has("founder") => Role::Subscriber,
            () => Role::Viewer,
        };
        Self {
            color: color(&said.color),
            role,
            id: said.message_id,
            user: said.chatter_user_id,
            author: said.chatter_user_name,
            text: said.message.text,
        }
    }
}

/// `#RRGGBB`, or nothing for who never chose.
fn color(hex: &str) -> Option<[u8; 3]> {
    let n = u32::from_str_radix(hex.strip_prefix('#')?, 16).ok()?;
    let [_, r, g, b] = n.to_be_bytes();
    (hex.len() == 7).then_some([r, g, b])
}

#[derive(Deserialize)]
struct Sent {
    is_sent: bool,
    drop_reason: Option<Dropped>,
}

#[derive(Deserialize)]
struct Dropped {
    message: String,
}

impl Session {
    /// Asks Twitch to tell the connection `id` what happens in the chat.
    fn follow_chat(&self, id: &str) -> Result<()> {
        let user = &self.account.user_id;
        for kind in [SAID, DELETED, SILENCED, CLEARED] {
            let body = json!({
                "type": kind,
                "version": "1",
                "condition": { "broadcaster_user_id": user, "user_id": user },
                "transport": { "method": "websocket", "session_id": id },
            });
            let done = self.send(|http| {
                http.post(format!("{HELIX}/eventsub/subscriptions"))
                    .json(&body)
            })?;
            succeeded(done)?;
        }
        Ok(())
    }

    /// Writes in the chat. The message comes back like everyone's.
    pub fn say(&self, text: &str) -> Result<()> {
        let user = &self.account.user_id;
        let body = json!({ "broadcaster_id": user, "sender_id": user, "message": text });
        let sent = self.send(|http| http.post(format!("{HELIX}/chat/messages")).json(&body))?;
        let sent: Vec<Sent> = super::channel::data(sent)?;
        let sent = sent.into_iter().next().context("réponse vide de Twitch")?;
        if !sent.is_sent {
            let why = sent.drop_reason.map(|d| d.message).unwrap_or_default();
            bail!("message refusé par Twitch : {why}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Mutex;

    fn told(kind: &str, about: &str, payload: serde_json::Value) -> String {
        json!({
            "metadata": { "message_type": kind, "subscription_type": about },
            "payload": payload,
        })
        .to_string()
    }

    fn welcome(id: &str) -> String {
        let session = json!({ "id": id, "keepalive_timeout_seconds": 10, "reconnect_url": null });
        told("session_welcome", "", json!({ "session": session }))
    }

    fn said(id: &str, badges: &[&str]) -> String {
        let badges: Vec<_> = badges.iter().map(|b| json!({ "set_id": b })).collect();
        let event = json!({
            "message_id": id, "chatter_user_id": "7", "chatter_user_name": "Ada",
            "chatter_user_login": "ada", "color": "#1E90FF", "badges": badges,
            "message": { "text": "salut", "fragments": [] },
        });
        told("notification", SAID, json!({ "event": event }))
    }

    #[test]
    fn a_message_is_read() {
        let Some(Told::Event(Event::Said(line))) = read(&said("m1", &["subscriber", "vip"])) else {
            panic!("not a message");
        };
        assert_eq!(
            (&*line.id, &*line.author, &*line.text),
            ("m1", "Ada", "salut")
        );
        assert_eq!(line.color, Some([0x1E, 0x90, 0xFF]));
        assert_eq!(line.role, Role::Vip);
        assert_eq!(color(""), None);
        assert_eq!(color("#12"), None);
    }

    #[test]
    fn moderation_is_read() {
        let event = json!({ "event": { "message_id": "m1", "target_user_id": "7" } });
        let read = |about| read(&told("notification", about, event.clone()));
        let is = |event| Some(Told::Event(event));
        assert_eq!(read(DELETED), is(Event::Deleted("m1".into())));
        assert_eq!(read(SILENCED), is(Event::Silenced("7".into())));
        assert_eq!(read(CLEARED), is(Event::Cleared));
        assert_eq!(read("channel.follow"), None);
        assert_eq!(super::read("not json"), None);
        assert_eq!(super::read(&told("session_keepalive", "", json!({}))), None);
    }

    #[test]
    fn only_twitch_can_send_us_elsewhere() {
        assert!(trusted(
            "wss://cell-a.eventsub.wss.twitch.tv/ws?id=1",
            SERVER
        ));
        for bad in [
            "ws://eventsub.wss.twitch.tv/ws",
            "wss://eviltwitch.tv/ws",
            "x",
        ] {
            assert!(!trusted(bad, SERVER), "{bad}");
        }
    }

    /// Follows a server that says these things to its first visitor, then these to the second.
    #[test]
    fn a_conversation_goes_on_elsewhere() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let session = json!({ "id": "one", "reconnect_url": url });
        let first = vec![
            welcome("one"),
            said("m1", &[]),
            told("session_reconnect", "", json!({ "session": session })),
        ];
        let served = std::thread::spawn(move || {
            let mut open = Vec::new();
            for say in [first, vec![welcome("two"), said("m2", &[])]] {
                let (tcp, _) = listener.accept().unwrap();
                tcp.set_read_timeout(Some(TIMEOUT)).unwrap();
                let mut socket = tungstenite::accept(tcp).unwrap();
                for text in say {
                    socket.send(Message::text(text)).unwrap();
                }
                open.push(socket);
            }
            let _ = open[1].close(None);
            while open[1].read().is_ok() {}
        });
        let asked = Mutex::new(Vec::new());
        let subscribe = |id: &str| {
            asked.lock().unwrap().push(id.to_owned());
            Ok(())
        };
        let mut got = Vec::new();
        let stop = AtomicBool::new(false);
        let end = converse(&url, &stop, &subscribe, &mut |e| {
            got.push(match e {
                Event::Said(line) => line.id,
                e => format!("{e:?}"),
            });
        });
        assert!(end.is_err(), "the server closed");
        served.join().unwrap();
        assert_eq!(got, ["Connected", "m1", "m2"]);
        assert_eq!(*asked.lock().unwrap(), ["one"], "followed once only");
    }
}
