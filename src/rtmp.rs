//! Sending a stream over RTMP: what Twitch receives.
//!
//! The protocol cuts messages into chunks, several streams of them sharing one connection.
//! Commands are messages holding AMF0 values; pictures and sound are messages laid out as in an
//! FLV file (see `h264`). Only what publishing needs is here.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::sync::lock;

const PORT: u16 = 1935;
/// Bigger chunks than the 128 bytes RTMP starts with: fewer headers.
const CHUNK: usize = 4096;
const TIMEOUT: Duration = Duration::from_secs(10);
/// No message of a server is near this; more means the reading went wrong.
const LONGEST: usize = 1 << 20;

/// Message types.
const SET_CHUNK_SIZE: u8 = 1;
const ACK: u8 = 3;
const USER_CONTROL: u8 = 4;
const WINDOW_SIZE: u8 = 5;
const AUDIO: u8 = 8;
const VIDEO: u8 = 9;
const DATA: u8 = 18;
const COMMAND: u8 = 20;

/// User control events.
const PING: u16 = 6;
const PONG: u16 = 7;

/// An AMF0 value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Number(f64),
    Bool(bool),
    Text(String),
    Object(Vec<(String, Value)>),
    Null,
}

impl Value {
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text(s.into())
    }

    fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Self::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s),
            _ => None,
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Number(n) => {
                out.push(0);
                out.extend(n.to_be_bytes());
            }
            Self::Bool(b) => out.extend([1, u8::from(*b)]),
            Self::Text(s) => {
                out.push(2);
                write_name(s, out);
            }
            Self::Object(fields) => {
                out.push(3);
                for (name, value) in fields {
                    write_name(name, out);
                    value.write(out);
                }
                out.extend([0, 0, 9]);
            }
            Self::Null => out.push(5),
        }
    }

    fn read(data: &mut &[u8]) -> Option<Self> {
        Some(match take(data, 1)?[0] {
            0 => Self::Number(f64::from_be_bytes(take(data, 8)?.try_into().ok()?)),
            1 => Self::Bool(take(data, 1)?[0] != 0),
            2 => Self::Text(read_name(data)?),
            3 => Self::Object(read_fields(data)?),
            5 | 6 => Self::Null,
            // An array with names, after a count that does not matter.
            8 => {
                take(data, 4)?;
                Self::Object(read_fields(data)?)
            }
            _ => return None,
        })
    }
}

fn take<'a>(data: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = data.split_at_checked(n)?;
    *data = rest;
    Some(head)
}

fn write_name(s: &str, out: &mut Vec<u8>) {
    // Nothing sent here is near the 64 kB a length holds.
    let len = u16::try_from(s.len()).unwrap_or(0);
    out.extend(len.to_be_bytes());
    out.extend(&s.as_bytes()[..usize::from(len)]);
}

fn read_name(data: &mut &[u8]) -> Option<String> {
    let len = u16::from_be_bytes(take(data, 2)?.try_into().ok()?);
    Some(String::from_utf8_lossy(take(data, len.into())?).into_owned())
}

fn read_fields(data: &mut &[u8]) -> Option<Vec<(String, Value)>> {
    let mut fields = Vec::new();
    loop {
        let name = read_name(data)?;
        if name.is_empty() && data.first() == Some(&9) {
            take(data, 1)?;
            return Some(fields);
        }
        fields.push((name, Value::read(data)?));
    }
}

fn values(mut data: &[u8]) -> Vec<Value> {
    std::iter::from_fn(|| Value::read(&mut data)).collect()
}

struct Message {
    kind: u8,
    /// Which stream of the connection it is about: 0 is the connection itself.
    stream: u32,
    time: u32,
    data: Vec<u8>,
}

/// Cuts a message into chunks, on the chunk stream `channel` (from 2 to 63).
fn chunks(channel: u8, m: &Message, size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(m.data.len() + m.data.len() / size + 16);
    // Times that do not fit in 3 bytes follow every header of the message.
    let long = (m.time >= 0xFF_FFFF).then(|| m.time.to_be_bytes());
    out.push(channel);
    out.extend(&m.time.min(0xFF_FFFF).to_be_bytes()[1..]);
    out.extend(&(m.data.len() as u32).to_be_bytes()[1..]);
    out.push(m.kind);
    out.extend(m.stream.to_le_bytes());
    out.extend(long.iter().flatten());
    for (i, part) in m.data.chunks(size).enumerate() {
        if i > 0 {
            out.push(0xC0 | channel);
            out.extend(long.iter().flatten());
        }
        out.extend(part);
    }
    out
}

/// What is known of a chunk stream: headers only say what changed.
#[derive(Clone, Default)]
struct Channel {
    time: u32,
    delta: u32,
    long: bool,
    len: usize,
    kind: u8,
    stream: u32,
    data: Vec<u8>,
}

/// Puts messages back together from their chunks.
struct Reader<R> {
    input: R,
    chunk: usize,
    channels: HashMap<u32, Channel>,
    received: u32,
}

impl<R: Read> Reader<R> {
    fn new(input: R) -> Self {
        Self {
            input,
            chunk: 128,
            channels: HashMap::new(),
            received: 0,
        }
    }

    fn bytes<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut buf = [0; N];
        self.input.read_exact(&mut buf)?;
        self.received = self.received.wrapping_add(N as u32);
        Ok(buf)
    }

    fn u24(&mut self) -> io::Result<u32> {
        let [a, b, c] = self.bytes()?;
        Ok(u32::from_be_bytes([0, a, b, c]))
    }

    fn next(&mut self) -> io::Result<Message> {
        loop {
            if let Some(m) = self.chunk()? {
                if m.kind == SET_CHUNK_SIZE
                    && let Ok(size) = m.data[..].try_into().map(u32::from_be_bytes)
                {
                    self.chunk = (size as usize).clamp(1, LONGEST);
                    continue;
                }
                return Ok(m);
            }
        }
    }

    fn chunk(&mut self) -> io::Result<Option<Message>> {
        let [first] = self.bytes()?;
        let id = match first & 0x3F {
            0 => 64 + u32::from(self.bytes::<1>()?[0]),
            1 => 64 + u32::from(u16::from_le_bytes(self.bytes()?)),
            id => id.into(),
        };
        let mut c = self.channels.remove(&id).unwrap_or_default();
        let shape = first >> 6;
        let starts = c.data.is_empty();
        if shape < 3 {
            c.delta = self.u24()?;
            c.long = c.delta == 0xFF_FFFF;
        }
        if shape < 2 {
            c.len = self.u24()? as usize;
            [c.kind] = self.bytes()?;
        }
        if shape == 0 {
            c.stream = u32::from_le_bytes(self.bytes()?);
        }
        if c.long {
            c.delta = u32::from_be_bytes(self.bytes()?);
        }
        if starts {
            // A whole header gives the time, the others what to add to it.
            let base = if shape == 0 { 0 } else { c.time };
            c.time = base.wrapping_add(c.delta);
        }
        if c.len > LONGEST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "message too long",
            ));
        }
        let from = c.data.len();
        let part = c.len.saturating_sub(from).min(self.chunk);
        c.data.resize(from + part, 0);
        self.input.read_exact(&mut c.data[from..])?;
        self.received = self.received.wrapping_add(part as u32);
        let whole = (c.data.len() >= c.len).then(|| Message {
            kind: c.kind,
            stream: c.stream,
            time: c.time,
            data: std::mem::take(&mut c.data),
        });
        self.channels.insert(id, c);
        Ok(whole)
    }
}

/// Where an address leads: server, app and stream key.
#[derive(Debug, PartialEq)]
struct Target<'a> {
    host: &'a str,
    port: u16,
    app: &'a str,
    key: &'a str,
}

fn parse(url: &str) -> Option<Target<'_>> {
    let (server, path) = url.strip_prefix("rtmp://")?.split_once('/')?;
    let (app, key) = path.split_once('/')?;
    let (host, port) = match server.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (server, PORT),
    };
    let full = ![host, app, key].contains(&"");
    full.then_some(Target {
        host,
        port,
        app,
        key,
    })
}

/// A connection a stream is being sent over.
pub struct Publisher {
    out: Arc<Mutex<TcpStream>>,
    stream: u32,
    key: String,
    /// Why the server stopped listening.
    lost: Arc<Mutex<Option<String>>>,
    closing: Arc<AtomicBool>,
}

impl Publisher {
    /// Connects and asks to publish; back once the server accepts. Errors never hold the key.
    pub fn connect(url: &str) -> Result<Self> {
        let target = parse(url).context("adresse RTMP invalide")?;
        let mut tcp = open(&target)?;
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(TIMEOUT))?;
        tcp.set_write_timeout(Some(TIMEOUT))?;
        greet(&mut tcp).context("le serveur ne répond pas en RTMP")?;

        let out = Arc::new(Mutex::new(tcp.try_clone()?));
        let mut session = Session {
            input: Reader::new(tcp),
            out: out.clone(),
            window: u32::MAX,
            acked: 0,
        };
        let stream = session.publish(&target)?;
        session.input.input.set_read_timeout(None)?;

        let lost = Arc::new(Mutex::new(None));
        let closing = Arc::new(AtomicBool::new(false));
        {
            let (lost, closing) = (lost.clone(), closing.clone());
            // Ends when the connection does.
            std::thread::Builder::new()
                .name("rtmp".into())
                .spawn(move || {
                    let why = session.listen();
                    if !closing.load(Ordering::Relaxed) {
                        *lock(&lost) = Some(why);
                    }
                })?;
        }
        Ok(Self {
            out,
            stream,
            key: target.key.to_owned(),
            lost,
            closing,
        })
    }

    /// Says what the stream is: size, rate, codecs.
    pub fn metadata(&self, fields: Vec<(String, Value)>) -> Result<()> {
        let mut data = Vec::new();
        for value in [
            Value::text("@setDataFrame"),
            Value::text("onMetaData"),
            Value::Object(fields),
        ] {
            value.write(&mut data);
        }
        self.send(4, DATA, 0, data)
    }

    pub fn video(&self, time: u32, data: Vec<u8>) -> Result<()> {
        self.send(6, VIDEO, time, data)
    }

    pub fn audio(&self, time: u32, data: Vec<u8>) -> Result<()> {
        self.send(4, AUDIO, time, data)
    }

    fn send(&self, channel: u8, kind: u8, time: u32, data: Vec<u8>) -> Result<()> {
        if let Some(why) = &*lock(&self.lost) {
            bail!("connexion fermée par le serveur : {why}");
        }
        let m = Message {
            kind,
            stream: self.stream,
            time,
            data,
        };
        lock(&self.out)
            .write_all(&chunks(channel, &m, CHUNK))
            .context("connexion au serveur perdue")
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::Relaxed);
        let key = Value::text(&*self.key);
        let mut out = lock(&self.out);
        // The server also notices a connection that just ends, only later.
        let _ = command(&mut *out, "FCUnpublish", 6, vec![Value::Null, key]);
        let stream = Value::Number(self.stream.into());
        let _ = command(&mut *out, "deleteStream", 7, vec![Value::Null, stream]);
        let _ = out.shutdown(Shutdown::Both);
    }
}

fn open(target: &Target<'_>) -> Result<TcpStream> {
    let mut last = None;
    for addr in (target.host, target.port)
        .to_socket_addrs()
        .context("serveur introuvable")?
    {
        match TcpStream::connect_timeout(&addr, TIMEOUT) {
            Ok(tcp) => return Ok(tcp),
            Err(e) => last = Some(e),
        }
    }
    match last {
        Some(e) => Err(e).context("connexion au serveur impossible"),
        None => bail!("serveur introuvable"),
    }
}

/// The opening exchange: each side sends 1536 bytes and gets them back.
fn greet(tcp: &mut (impl Read + Write)) -> io::Result<()> {
    let mut hello = vec![3; 1 + 1536];
    hello[1..9].fill(0);
    // Meant to be random only to recognise one's own echo.
    for (i, b) in hello[9..].iter_mut().enumerate() {
        *b = (i * 31 % 251) as u8;
    }
    tcp.write_all(&hello)?;
    let mut theirs = vec![0; 1 + 1536];
    tcp.read_exact(&mut theirs)?;
    if theirs[0] != 3 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    tcp.write_all(&theirs[1..])?;
    tcp.read_exact(&mut theirs[1..])
}

fn command(out: &mut impl Write, name: &str, id: u32, args: Vec<Value>) -> io::Result<()> {
    command_on(out, 0, name, id, args)
}

fn command_on(
    out: &mut impl Write,
    stream: u32,
    name: &str,
    id: u32,
    args: Vec<Value>,
) -> io::Result<()> {
    let mut data = Vec::new();
    Value::text(name).write(&mut data);
    Value::Number(id.into()).write(&mut data);
    for arg in args {
        arg.write(&mut data);
    }
    let m = Message {
        kind: COMMAND,
        stream,
        time: 0,
        data,
    };
    out.write_all(&chunks(3, &m, CHUNK))
}

fn control(out: &mut impl Write, kind: u8, data: Vec<u8>) -> io::Result<()> {
    let m = Message {
        kind,
        stream: 0,
        time: 0,
        data,
    };
    out.write_all(&chunks(2, &m, CHUNK))
}

/// The listening side of a connection.
struct Session {
    input: Reader<TcpStream>,
    out: Arc<Mutex<TcpStream>>,
    /// The server wants to hear from us every this many bytes.
    window: u32,
    acked: u32,
}

impl Session {
    /// Asks for everything needed to publish; gives the stream to publish on.
    fn publish(&mut self, target: &Target<'_>) -> Result<u32> {
        let key = || Value::text(target.key);
        {
            let mut out = lock(&self.out);
            control(
                &mut *out,
                SET_CHUNK_SIZE,
                (CHUNK as u32).to_be_bytes().into(),
            )?;
            let url = format!("rtmp://{}:{}/{}", target.host, target.port, target.app);
            let about = [
                ("app", Value::text(target.app)),
                ("type", Value::text("nonprivate")),
                (
                    "flashVer",
                    Value::text("FMLE/3.0 (compatible; Direct Cast)"),
                ),
                ("tcUrl", Value::text(url)),
            ];
            let about = about.map(|(k, v)| (k.to_owned(), v)).into();
            command(&mut *out, "connect", 1, vec![Value::Object(about)])?;
        }
        self.answer(1)?;
        {
            let mut out = lock(&self.out);
            command(&mut *out, "releaseStream", 2, vec![Value::Null, key()])?;
            command(&mut *out, "FCPublish", 3, vec![Value::Null, key()])?;
            command(&mut *out, "createStream", 4, vec![Value::Null])?;
        }
        let answer = self.answer(4)?;
        let Some(Value::Number(stream)) = answer.get(3) else {
            bail!("réponse inattendue du serveur");
        };
        let stream = *stream as u32;
        let args = vec![Value::Null, key(), Value::text("live")];
        command_on(&mut *lock(&self.out), stream, "publish", 5, args)?;
        loop {
            let said = self.command()?;
            if let Some(status) = status(&said) {
                let (code, refused) = status;
                ensure!(!refused, "diffusion refusée par le serveur : {code}");
                if code == "NetStream.Publish.Start" {
                    return Ok(stream);
                }
            }
        }
    }

    /// The answer to the command `id`: its name, `id`, and what follows.
    fn answer(&mut self, id: u32) -> Result<Vec<Value>> {
        loop {
            let said = self.command()?;
            if said.get(1) != Some(&Value::Number(id.into())) {
                continue;
            }
            match said[0].as_text() {
                Some("_result") => return Ok(said),
                Some("_error") => {
                    let why = said.get(3).and_then(|v| v.get("description"));
                    let why = why.and_then(Value::as_text).unwrap_or("sans explication");
                    bail!("refusé par le serveur : {why}");
                }
                _ => {}
            }
        }
    }

    /// The next command of the server.
    fn command(&mut self) -> Result<Vec<Value>> {
        loop {
            let m = self.message().context("le serveur ne répond plus")?;
            if m.kind == COMMAND {
                return Ok(values(&m.data));
            }
        }
    }

    /// The next message, after doing what keeps the connection open.
    fn message(&mut self) -> io::Result<Message> {
        let m = self.input.next()?;
        match (m.kind, &m.data[..]) {
            (WINDOW_SIZE, &[a, b, c, d]) => self.window = u32::from_be_bytes([a, b, c, d]).max(1),
            (USER_CONTROL, [a, b, rest @ ..]) if u16::from_be_bytes([*a, *b]) == PING => {
                let pong = [&PONG.to_be_bytes(), rest].concat();
                control(&mut *lock(&self.out), USER_CONTROL, pong)?;
            }
            _ => {}
        }
        let received = self.input.received;
        if received.wrapping_sub(self.acked) >= self.window / 2 {
            self.acked = received;
            control(&mut *lock(&self.out), ACK, received.to_be_bytes().into())?;
        }
        Ok(m)
    }

    /// Listens until the connection ends, and says why it did.
    fn listen(&mut self) -> String {
        loop {
            match self.message() {
                Ok(m) if m.kind == COMMAND => {
                    if let Some((code, true)) = status(&values(&m.data)) {
                        return code;
                    }
                }
                Ok(_) => {}
                Err(e) => return e.to_string(),
            }
        }
    }
}

/// The code of an `onStatus`, and whether it is bad news.
fn status(said: &[Value]) -> Option<(String, bool)> {
    if said.first()?.as_text()? != "onStatus" {
        return None;
    }
    let info = said.get(3)?;
    let code = info.get("code")?.as_text()?.to_owned();
    let bad = info.get("level").and_then(Value::as_text) == Some("error")
        || code == "NetStream.Unpublish.Success";
    Some((code, bad))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn message(time: u32, len: usize) -> Message {
        Message {
            kind: VIDEO,
            stream: 1,
            time,
            data: (0..len).map(|i| i as u8).collect(),
        }
    }

    #[test]
    fn addresses_are_split() {
        let target = |host, port| Target {
            host,
            port,
            app: "app",
            key: "live_1",
        };
        assert_eq!(parse("rtmp://a.tv/app/live_1"), Some(target("a.tv", 1935)));
        assert_eq!(parse("rtmp://a.tv:19/app/live_1"), Some(target("a.tv", 19)));
        for bad in ["http://a.tv/app/k", "rtmp://a.tv/app", "rtmp://a.tv/app/"] {
            assert_eq!(parse(bad), None);
        }
    }

    #[test]
    fn values_come_back() {
        let fields = vec![
            ("a".to_owned(), Value::Number(1.5)),
            ("b".into(), Value::Null),
        ];
        let all = vec![Value::text("é"), Value::Bool(true), Value::Object(fields)];
        let mut data = Vec::new();
        all.iter().for_each(|v| v.write(&mut data));
        assert_eq!(values(&data), all);
        assert_eq!(values(&data[..data.len() - 1]).len(), 2);
    }

    #[test]
    fn chunks_come_back_as_messages() {
        for (time, len) in [(0, 0), (40, 128), (40, 1000), (0x0100_0000, 300)] {
            let sent = message(time, len);
            let data = chunks(6, &sent, 128);
            let got = Reader::new(&data[..]).next().unwrap();
            assert_eq!((got.time, got.stream, got.kind), (time, 1, VIDEO));
            assert_eq!(got.data, sent.data);
        }
    }

    #[test]
    fn short_headers_repeat_the_last_ones() {
        let mut data = chunks(5, &message(100, 3), 128);
        data.extend([0x85, 0, 0, 20, 7, 8, 9]); // 20 ms later, same length and kind
        data.extend([0xC5, 1, 2, 3]); // again
        let mut reader = Reader::new(&data[..]);
        let times: Vec<_> = (0..3).map(|_| reader.next().unwrap().time).collect();
        assert_eq!(times, [100, 120, 140]);
    }

    /// A server that accepts everyone, or refuses everyone.
    fn server(accepts: bool) -> (String, std::thread::JoinHandle<Vec<Message>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("rtmp://{}/app/secret", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().unwrap();
            // Blocked for good once in hundreds of runs: a lost end must fail, not hang.
            tcp.set_read_timeout(Some(TIMEOUT)).unwrap();
            greet(&mut tcp).unwrap();
            let mut input = Reader::new(tcp.try_clone().unwrap());
            let mut got = Vec::new();
            control(&mut tcp, USER_CONTROL, vec![0, 6, 1, 2, 3, 4]).unwrap();
            while let Ok(m) = input.next() {
                let said = if m.kind == COMMAND {
                    values(&m.data)
                } else {
                    vec![]
                };
                let info = |code: &str, level: &str| {
                    let fields = [("code", code), ("level", level)];
                    Value::Object(fields.map(|(k, v)| (k.into(), Value::text(v))).into())
                };
                match said.first().and_then(Value::as_text) {
                    Some("connect") => {
                        let args =
                            vec![Value::Null, info("NetConnection.Connect.Success", "status")];
                        command(&mut tcp, "_result", 1, args).unwrap();
                    }
                    Some("createStream") => {
                        let args = vec![Value::Null, Value::Number(1.0)];
                        command(&mut tcp, "_result", 4, args).unwrap();
                    }
                    Some("publish") => {
                        let info = match accepts {
                            true => info("NetStream.Publish.Start", "status"),
                            false => info("NetStream.Publish.BadName", "error"),
                        };
                        command(&mut tcp, "onStatus", 0, vec![Value::Null, info]).unwrap();
                    }
                    _ => {}
                }
                got.push(m);
            }
            got
        });
        (url, served)
    }

    #[test]
    fn a_stream_reaches_the_server() {
        let (url, served) = server(true);
        let publisher = Publisher::connect(&url).unwrap();
        publisher.metadata(vec![]).unwrap();
        publisher.video(33, vec![5; 10_000]).unwrap();
        publisher.audio(40, vec![6; 20]).unwrap();
        drop(publisher);
        let got = served.join().unwrap();
        let media: Vec<_> = got
            .iter()
            .filter(|m| m.kind == AUDIO || m.kind == VIDEO)
            .map(|m| (m.time, m.data.len()))
            .collect();
        assert_eq!(media, [(33, 10_000), (40, 20)]);
        let pong = got.iter().find(|m| m.kind == USER_CONTROL).unwrap();
        assert_eq!(pong.data, [0, 7, 1, 2, 3, 4]);
    }

    #[test]
    fn a_refusal_is_told_without_the_key() {
        let (url, _served) = server(false);
        let error = Publisher::connect(&url).err().unwrap();
        let error = format!("{error:#}");
        assert!(
            error.contains("BadName") && !error.contains("secret"),
            "{error}"
        );
    }
}
