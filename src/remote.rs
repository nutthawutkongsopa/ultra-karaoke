//! Remote control over the local network, for the Android app (github.com/nutthawutkongsopa/ultra-karaoke-remote): one JSON object per line over TCP.
//! The first line must carry the PIN. A UDP broadcast of `ASK` finds the player. This file only carries
//! messages; `app/remote.rs` acts on them.
// shortcut: the PIN and commands travel unencrypted; fine on a home network, use TLS before opening this to others.

use crate::library::Song;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PORT: u16 = 47810;
const ASK: &[u8] = b"ultra-karaoke?";
const MAX_LINE: u64 = 64 * 1024;
const MAX_CONNS: usize = 16;

pub enum Event {
    Joined(Client),
    Left(u64),
    Msg(u64, Value),
    /// A YouTube search for a client ended: (client, its search number, songs).
    Found(u64, i64, Result<Vec<Song>, String>),
    /// The channel a client asked to add was looked up.
    Channel(u64, Result<crate::prefs::Channel, String>),
}

/// A connected phone that gave the right PIN. Dropping it hangs up.
/// Raise it, here and in the app's `Link.kt`, when one side no longer understands the other.
const PROTOCOL: u32 = 1;

pub struct Client {
    pub id: u64,
    pub name: String,
    /// Its last search (number, songs): it queues songs by their place in here, never by a path.
    pub results: (i64, Vec<Song>),
    /// The song it last took out of the queue, and from where.
    pub removed: Option<(usize, Song)>,
    /// It shows meters now.
    pub levels: bool,
    /// What it was last sent, per kind of message.
    sent: std::collections::HashMap<String, String>,
    out: Sender<String>,
    sock: TcpStream,
}

impl Client {
    pub fn send(&self, m: &Value) {
        let _ = self.out.send(m.to_string());
    }

    /// Send only when it differs from the last one of its kind (`t`).
    pub fn update(&mut self, kind: &str, text: &str) {
        if self.sent.get(kind).is_none_or(|s| s != text) {
            self.sent.insert(kind.into(), text.into());
            let _ = self.out.send(text.into());
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.sock.shutdown(Shutdown::Both);
    }
}

type Wake = Arc<dyn Fn() + Send + Sync>;

pub struct Server {
    pub rx: Receiver<Event>,
    tx: Sender<Event>,
    wake: Wake,
    stop: Arc<AtomicBool>,
    #[cfg(test)]
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Server {
    /// `wake` is called after every event, so that the app looks at `rx`.
    pub fn start(port: u16, pin: String, wake: Wake) -> std::io::Result<Self> {
        let tcp = TcpListener::bind(("0.0.0.0", port))?;
        let port = tcp.local_addr()?.port();
        let udp = UdpSocket::bind(("0.0.0.0", port))?;
        tcp.set_nonblocking(true)?;
        udp.set_nonblocking(true)?;
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let server = Server {
            rx,
            tx: tx.clone(),
            wake: wake.clone(),
            stop: stop.clone(),
            #[cfg(test)]
            port,
        };
        std::thread::spawn(move || {
            let hello = json!({"app": "ultra-karaoke", "name": host_name(), "port": port}).to_string();
            let pin = Arc::new(Mutex::new(pin));
            let mut last_id = 0;
            while !stop.load(Ordering::Relaxed) {
                let mut buf = [0; 64];
                if let Ok((n, from)) = udp.recv_from(&mut buf)
                    && &buf[..n] == ASK
                {
                    let _ = udp.send_to(hello.as_bytes(), from);
                }
                // each connection holds a copy of `pin`
                if let Ok((sock, _)) = tcp.accept()
                    && Arc::strong_count(&pin) <= MAX_CONNS
                {
                    last_id += 1;
                    let (id, pin, tx, wake) = (last_id, pin.clone(), tx.clone(), wake.clone());
                    std::thread::spawn(move || serve(sock, id, &pin, &tx, &wake));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        Ok(server)
    }

    /// Run `f` in the background; its event arrives through `rx`.
    pub fn later(&self, f: impl FnOnce() -> Event + Send + 'static) {
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f());
            wake();
        });
    }
}

/// The next message; `None` when the connection ended, was silent too long, or sent something else.
fn read(r: &mut BufReader<TcpStream>) -> Option<Value> {
    let mut line = String::new();
    r.by_ref().take(MAX_LINE).read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

fn serve(sock: TcpStream, id: u64, pin: &Mutex<String>, tx: &Sender<Event>, wake: &Wake) -> Option<()> {
    sock.set_nonblocking(false).ok()?; // Windows hands down the listener's mode
    sock.set_nodelay(true).ok()?;
    sock.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
    sock.set_write_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut w = sock.try_clone().ok()?;
    let mut r = BufReader::new(sock.try_clone().ok()?);
    let hello = read(&mut r)?;
    {
        // one guess a second for everyone together: six digits would take days
        let pin = pin.lock().unwrap();
        if hello["pin"].as_str() != Some(pin.as_str()) {
            std::thread::sleep(Duration::from_secs(1));
            let _ = w.write_all(b"{\"t\":\"denied\"}\n");
            return None;
        }
    }
    let (out, lines) = channel::<String>();
    std::thread::spawn(move || {
        for l in lines {
            if w.write_all((l + "\n").as_bytes()).is_err() {
                break;
            }
        }
        let _ = w.shutdown(Shutdown::Both);
    });
    let _ = out.send(json!({"t": "hello", "name": host_name(), "version": env!("CARGO_PKG_VERSION"), "protocol": PROTOCOL}).to_string());
    sock.set_read_timeout(Some(Duration::from_secs(20))).ok()?; // the phone pings every 5 s
    let name = hello["name"].as_str().unwrap_or("Android").chars().take(40).collect();
    tx.send(Event::Joined(Client { id, name, results: Default::default(), removed: None, levels: false, sent: Default::default(), out: out.clone(), sock })).ok()?;
    wake();
    while let Some(m) = read(&mut r) {
        if m["cmd"] == "ping" {
            let _ = out.send("{\"t\":\"pong\"}".into()); // from here: the app's window may be busy
        } else if tx.send(Event::Msg(id, m)).is_ok() {
            wake();
        } else {
            return None;
        }
    }
    let _ = tx.send(Event::Left(id));
    wake();
    None
}

fn host_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or("Ultra Karaoke".into())
}

/// This computer's address on the network, to type on the phone when it does not find the player.
pub fn local_ip() -> Option<String> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.168.255.254:9").ok()?; // sends nothing, only picks the network card
    s.local_addr().ok().map(|a| a.ip().to_string())
}

pub fn new_pin() -> String {
    use std::hash::{BuildHasher, Hasher};
    // std's hash keys are seeded from the system's random source
    format!("{:06}", std::hash::RandomState::new().build_hasher().finish() % 1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dial(s: &Server, first: &str) -> BufReader<TcpStream> {
        let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
        c.write_all(first.as_bytes()).unwrap();
        BufReader::new(c)
    }

    #[test]
    fn needs_the_pin() {
        let s = Server::start(0, "012345".into(), Arc::new(|| {})).unwrap();
        for bad in ["{\"pin\":\"999999\"}\n", "{\"pin\":12345}\n", "{}\n"] {
            assert_eq!(read(&mut dial(&s, bad)).unwrap()["t"], "denied");
        }
        assert!(read(&mut dial(&s, "GET / HTTP/1.1\r\n")).is_none());
        assert!(s.rx.try_recv().is_err(), "nobody joined");

        let mut c = dial(&s, "{\"pin\":\"012345\",\"name\":\"phone\"}\n{\"cmd\":\"ping\"}\n{\"cmd\":\"next\"}\n");
        assert_eq!(read(&mut c).unwrap()["t"], "hello");
        assert_eq!(read(&mut c).unwrap()["t"], "pong");
        let wait = || s.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let Event::Joined(mut client) = wait() else { panic!() };
        assert_eq!(client.name, "phone");
        assert!(matches!(wait(), Event::Msg(id, m) if id == client.id && m["cmd"] == "next"));
        for text in ["{\"n\":1}", "{\"n\":1}", "{\"n\":2}"] {
            client.update("state", text);
        }
        assert_eq!((read(&mut c).unwrap()["n"].as_i64(), read(&mut c).unwrap()["n"].as_i64()), (Some(1), Some(2)));
        drop(client);
        assert!(read(&mut c).is_none(), "hung up");
    }

    #[test]
    fn answers_a_broadcast() {
        let s = Server::start(0, new_pin(), Arc::new(|| {})).unwrap();
        let u = UdpSocket::bind("127.0.0.1:0").unwrap();
        u.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        u.send_to(ASK, ("127.0.0.1", s.port)).unwrap();
        let mut buf = [0; 256];
        let n = u.recv(&mut buf).unwrap();
        let v: Value = serde_json::from_slice(&buf[..n]).unwrap();
        assert_eq!((v["app"].as_str(), v["port"].as_u64()), (Some("ultra-karaoke"), Some(s.port.into())));
    }

    #[test]
    fn pins_have_six_digits() {
        assert!((0..100).map(|_| new_pin()).all(|p| p.len() == 6 && p.bytes().all(|b| b.is_ascii_digit())));
    }
}
