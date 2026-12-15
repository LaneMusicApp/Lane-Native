//! Lane Connect manual and account channels. Only ciphertext and a derived topic
//! reach the relay. The pairing secret lives for the current session only.
use base64::{Engine, engine::general_purpose::STANDARD};
use rand::{RngCore, rngs::OsRng};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};

const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
// Electron MAX_SEALED = 3600 base64 characters, including IV and GCM tag.
const MAX_PLAINTEXT: usize = 3600 / 4 * 3 - 12 - 16;

/// Fit the complete envelope, including UTF-8 device names and sender metadata.
/// A state already carries the current track; a takeover must retain it.
pub fn fit_message(value: &mut Value) -> bool {
    while !serde_json::to_vec(value).is_ok_and(|body| body.len() <= MAX_PLAINTEXT) {
        let (queue, minimum) = match value["t"].as_str() {
            Some("state") => (value["state"]["queue"].as_array_mut(), 0),
            Some("takeover") if value["index"] == 0 => (value["queue"].as_array_mut(), 1),
            Some("cmd") if value["action"]["type"] == "load" && value["action"]["index"] == 0 => {
                (value["action"]["queue"].as_array_mut(), 1)
            }
            _ => return false,
        };
        let Some(queue) = queue.filter(|q| q.len() > minimum) else {
            return false;
        };
        queue.pop();
    }
    true
}

pub fn code(input: &str) -> Option<String> {
    let bytes = if input == "+" {
        let mut bytes = [0; 16];
        OsRng.try_fill_bytes(&mut bytes).ok()?;
        bytes.map(|b| ALPHABET[b as usize % 32]).to_vec()
    } else {
        input
            .to_ascii_uppercase()
            .bytes()
            .filter(u8::is_ascii_alphanumeric)
            .collect()
    };
    if bytes.len() != 16 || !bytes.iter().all(|c| ALPHABET.contains(c)) {
        return None;
    }
    Some(
        bytes
            .chunks(4)
            .map(|p| std::str::from_utf8(p).unwrap())
            .collect::<Vec<_>>()
            .join("-"),
    )
}

struct Keys {
    topic: String,
    key: LessSafeKey,
}

impl Keys {
    fn new(code: &str) -> Self {
        Self::derive(&format!("lane-code:{code}"))
    }

    fn account(owner: &str) -> Option<Self> {
        let ("hyprr" | "liner", id) = owner.split_once(':')? else {
            return None;
        };
        // Electron uses user.id, not the backend-prefixed local storage key.
        if id.trim().is_empty() {
            return None;
        }
        Some(Self::derive(&format!("lane-account:{id}")))
    }

    fn derive(channel: &str) -> Self {
        let digest = |kind| Sha256::digest(format!("lane-connect-{kind}:{channel}"));
        let topic = format!("lane_{:.40}", format!("{:x}", digest("topic")));
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &digest("key")).unwrap());
        Self { topic, key }
    }

    fn seal(&self, value: &Value) -> Option<String> {
        let mut iv = [0u8; 12];
        OsRng.try_fill_bytes(&mut iv).ok()?;
        let mut body = serde_json::to_vec(value).ok()?;
        if body.len() > MAX_PLAINTEXT {
            return None;
        }
        self.key
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(iv), Aad::empty(), &mut body)
            .ok()?;
        Some(STANDARD.encode([iv.as_slice(), &body].concat()))
    }

    fn open(&self, text: &str) -> Option<Value> {
        if text.len() > 4096 {
            return None;
        }
        let mut bytes = STANDARD.decode(text.trim()).ok()?;
        let (iv, body) = bytes.split_at_mut_checked(12)?;
        let nonce = Nonce::try_assume_unique_for_key(iv).ok()?;
        let data = self.key.open_in_place(nonce, Aad::empty(), body).ok()?;
        serde_json::from_slice(data).ok()
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Each concurrent instance leases a separate stable slot. OS locks are
/// released on crash; neither the filename nor the wire id contains the owner.
pub struct Identity {
    pub id: String,
    _lease: File,
}

impl Identity {
    pub fn acquire(profile: &Path, owner: Option<&str>) -> io::Result<Self> {
        let dir = profile.join("connect-devices");
        fs::create_dir_all(&dir)?;
        let scope = Sha256::digest(owner.unwrap_or("guest").as_bytes());
        for slot in 0..32 {
            let mut file = File::options()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(dir.join(format!("{scope:x}-{slot}")))?;
            match file.try_lock() {
                Ok(()) => (),
                Err(std::fs::TryLockError::WouldBlock) => continue,
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
            let mut bytes = [0; 16];
            if file.metadata()?.len() == 16 {
                file.read_exact(&mut bytes)?;
            } else {
                OsRng
                    .try_fill_bytes(&mut bytes)
                    .map_err(|_| io::ErrorKind::Other)?;
                file.set_len(0)?;
                file.write_all(&bytes)?;
                file.sync_data()?;
            }
            return Ok(Self {
                id: format!("native-{:032x}", u128::from_be_bytes(bytes)),
                _lease: file,
            });
        }
        Err(io::ErrorKind::WouldBlock.into())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Health {
    #[default]
    Connecting,
    Connected,
    Offline,
    RateLimited,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum ResultCode {
    #[default]
    Pending,
    Ok,
    Timeout,
    Network,
    Http(u16),
    InvalidResponse,
}

#[derive(Default)]
struct Statuses([[ResultCode; 2]; 2]);

impl Statuses {
    fn health(&self) -> Health {
        if self.0.contains(&[ResultCode::Ok; 2]) {
            Health::Connected
        } else if self.0.iter().flatten().any(|v| *v == ResultCode::Http(429)) {
            Health::RateLimited
        } else if self
            .0
            .iter()
            .flatten()
            .any(|v| !matches!(v, ResultCode::Pending | ResultCode::Ok))
        {
            Health::Offline
        } else {
            Health::Connecting
        }
    }
}

pub enum Event {
    Status(Health),
    Incoming(Value),
}

fn response(
    result: reqwest::Result<reqwest::blocking::Response>,
) -> Result<reqwest::blocking::Response, (ResultCode, Duration)> {
    let delay = Duration::from_secs(5);
    let response = result.map_err(|e| {
        (
            if e.is_timeout() {
                ResultCode::Timeout
            } else {
                ResultCode::Network
            },
            delay,
        )
    })?;
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status().as_u16();
    let delay = if status == 429 {
        Duration::from_secs(
            response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(30)
                .clamp(30, 600),
        )
    } else {
        delay
    };
    Err((ResultCode::Http(status), delay))
}

pub struct Link {
    pub send: mpsc::SyncSender<Value>,
    pub events: mpsc::Receiver<Event>,
    closed: Arc<AtomicBool>,
}

impl Link {
    pub fn fixture(size: usize) -> (Self, mpsc::Receiver<Value>) {
        let (send, input) = mpsc::sync_channel(size);
        let (_, events) = mpsc::sync_channel(1);
        (
            Self {
                send,
                events,
                closed: Arc::default(),
            },
            input,
        )
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

struct Publication {
    text: String,
    bye: bool,
    closed: Arc<AtomicBool>,
}

const RELAYS: [&str; 2] = ["https://ntfy.sh", "https://ntfy.envs.net"];

fn relay_worker(
    relay: &str,
    keys: Arc<Keys>,
    index: usize,
    input: mpsc::Receiver<Arc<Publication>>,
    output: mpsc::SyncSender<Event>,
    online: Arc<Mutex<Statuses>>,
    seen: Arc<Mutex<VecDeque<String>>>,
) {
    let report = |direction: usize, code: ResultCode| {
        if let Ok(mut statuses) = online.lock() {
            let old = statuses.0[index][direction];
            if old == code {
                return;
            }
            let previous = statuses.health();
            let was_connected = statuses.0[index] == [ResultCode::Ok; 2];
            statuses.0[index][direction] = code;
            let current = statuses.health();
            eprintln!(
                "connect time_ms={} relay={index} {}={code:?} channel={current:?}",
                now(),
                ["GET", "POST"][direction]
            );
            // Rediscover peers when a second relay recovers too.
            if previous != current || (!was_connected && statuses.0[index] == [ResultCode::Ok; 2]) {
                let _ = output.send(Event::Status(current));
            }
        }
    };
    let builder = reqwest::blocking::Client::builder();
    #[cfg(test)]
    let builder = builder.no_proxy();
    let Ok(client) = builder
        .timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        report(0, ResultCode::Network);
        return;
    };
    let url = format!("{relay}/{}", keys.topic);
    let mut since = (now() / 1000).to_string();
    // Let the initial hello go first, so the first poll can deliver its replies.
    let mut poll = Instant::now() + Duration::from_millis(200);
    let mut limited = Instant::now();
    loop {
        match input.recv_timeout(poll.saturating_duration_since(Instant::now())) {
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Ok(message) if message.closed.load(Ordering::Acquire) && !message.bye => continue,
            Ok(message) if Instant::now() >= limited => {
                match response(client.post(&url).body(message.text.clone()).send()) {
                    Ok(_) => report(1, ResultCode::Ok),
                    Err((code, delay)) => {
                        limited = Instant::now() + delay;
                        report(1, code);
                    }
                }
            }
            _ => {}
        }
        if Instant::now() < poll {
            continue;
        }
        let mut body = String::new();
        let request = client
            .get(format!("{url}/json"))
            .query(&[("poll", "1"), ("since", &since)])
            .send();
        let rows = response(request).and_then(|r| {
            let invalid = (ResultCode::InvalidResponse, Duration::from_secs(5));
            r.take(256 * 1024)
                .read_to_string(&mut body)
                .map_err(|_| invalid)?;
            body.lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| {
                    let row = serde_json::from_str::<Value>(line).map_err(|_| invalid)?;
                    row["event"].is_string().then_some(row).ok_or(invalid)
                })
                .collect::<Result<Vec<_>, _>>()
        });
        let rows = match rows {
            Ok(rows) => rows,
            Err((code, delay)) => {
                report(0, code);
                poll = Instant::now() + delay;
                continue;
            }
        };
        report(0, ResultCode::Ok);
        poll = Instant::now() + Duration::from_millis(1500);
        // Keep the cursor behind replies that arrived before the first
        // successful publication. They can be delivered on the next poll.
        if !online.lock().is_ok_and(|s| s.health() == Health::Connected) {
            continue;
        }
        for row in rows {
            if row["event"]
                .as_str()
                .is_some_and(|event| event != "message")
            {
                continue;
            }
            if let Some(id) = row["id"].as_str().filter(|s| s.len() <= 64) {
                since = id.to_owned();
            }
            let Some(text) = row["message"].as_str() else {
                continue;
            };
            let Some(message) = keys.open(text) else {
                continue;
            };
            let Ok(mut recent) = seen.lock() else {
                continue;
            };
            if recent.iter().any(|previous| previous == text) {
                continue;
            }
            // Both relays carry the exact same ciphertext, as in Electron.
            // Only remember a message after the bounded UI queue accepts it.
            // Apply backpressure on this worker, never on the UI. Advancing
            // `since` and dropping a full-queue command loses it permanently.
            if output.send(Event::Incoming(message)).is_err() {
                return;
            }
            recent.push_back(text.to_owned());
            if recent.len() > 300 {
                recent.pop_front();
            }
        }
    }
}

pub fn start(code: &str) -> std::io::Result<Link> {
    start_link(Keys::new(code))
}

pub fn start_account(owner: &str) -> std::io::Result<Link> {
    let keys = Keys::account(owner).ok_or(std::io::ErrorKind::InvalidInput)?;
    start_link(keys)
}

fn start_link(keys: Keys) -> std::io::Result<Link> {
    let keys = Arc::new(keys);
    let (send, input) = mpsc::sync_channel::<Value>(6);
    let (output, events) = mpsc::sync_channel(32);
    let online = Arc::new(Mutex::new(Statuses::default()));
    let seen = Arc::new(Mutex::new(VecDeque::new()));
    let mut relays = Vec::new();
    for (index, relay) in RELAYS.into_iter().enumerate() {
        let (tx, rx) = mpsc::sync_channel(32);
        let (keys, output, online, seen) =
            (keys.clone(), output.clone(), online.clone(), seen.clone());
        std::thread::Builder::new()
            .name(format!("lane-connect-{index}"))
            .spawn(move || relay_worker(relay, keys, index, rx, output, online, seen))?;
        relays.push(tx);
    }
    let closed = Arc::new(AtomicBool::new(false));
    let stopping = closed.clone();
    std::thread::Builder::new()
        .name("lane-connect".into())
        .spawn(move || {
            while let Ok(value) = input.recv() {
                let bye = value["t"] == "bye";
                if stopping.load(Ordering::Acquire) && !bye {
                    continue;
                }
                if let Some(text) = keys.seal(&value) {
                    let text = Arc::new(Publication {
                        text,
                        bye,
                        closed: stopping.clone(),
                    });
                    // Fan out before waiting on a busy relay. Backpressure reaches the
                    // UI queue without silently dropping commands at the second hop.
                    let mut busy = Vec::new();
                    for relay in &relays {
                        if let Err(mpsc::TrySendError::Full(text)) = relay.try_send(text.clone()) {
                            busy.push((relay, text));
                        }
                    }
                    for (relay, text) in busy {
                        let _ = relay.send(text);
                    }
                }
            }
        })?;
    Ok(Link {
        send,
        events,
        closed,
    })
}

#[test]
fn identity_is_leased_per_installation_and_owner() {
    let profile = tempfile::tempdir().unwrap();
    let dir = profile.path();
    let first = Identity::acquire(&dir, Some("hyprr:synthetic")).unwrap();
    let second = Identity::acquire(&dir, Some("hyprr:synthetic")).unwrap();
    assert_ne!(first.id, second.id);
    let id = first.id.clone();
    drop(first);
    for owner in [Some("liner:synthetic"), Some("hyprr:other"), None] {
        assert_ne!(Identity::acquire(&dir, owner).unwrap().id, id);
    }
    assert_ne!(
        Identity::acquire(&dir.join("other"), Some("hyprr:synthetic"))
            .unwrap()
            .id,
        id
    );
    assert_eq!(
        Identity::acquire(&dir, Some("hyprr:synthetic")).unwrap().id,
        id
    );
    drop(second);
}

#[test]
fn both_directions_must_succeed_on_one_relay() {
    use ResultCode::{Http, Network, Ok, Timeout};
    let mut status = Statuses::default();
    assert_eq!(status.health(), Health::Connecting);
    status.0[0][0] = Timeout;
    assert_eq!(status.health(), Health::Offline);
    status.0 = [[Ok, Network], [Timeout, Ok]];
    assert_eq!(status.health(), Health::Offline);
    status.0[0][1] = Http(429);
    assert_eq!(status.health(), Health::RateLimited);
    status.0[1][0] = Ok;
    assert_eq!(status.health(), Health::Connected);
    status.0[1][0] = Http(429);
    assert_eq!(status.health(), Health::RateLimited);
    status.0[0][1] = Ok;
    assert_eq!(status.health(), Health::Connected);
}

#[test]
fn loopback_relay_reports_first_failure_and_rejects_html_polls() {
    use std::{net::TcpListener, thread};
    for (post, get, body, expected) in [
        (200, 200, "", Health::Connected),
        (200, 200, "<html>", Health::Offline),
        (200, 503, "", Health::Offline),
        (429, 200, "", Health::RateLimited),
        (200, 429, "", Health::RateLimited),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let relay = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut client, _) = listener.accept().unwrap();
                client
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    client.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let (status, data) = if request.starts_with(b"POST ") {
                    client.read_exact(&mut byte).unwrap();
                    (post, "")
                } else {
                    (get, body)
                };
                write!(client, "HTTP/1.1 {status} Fixture\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{data}",data.len()).unwrap();
            }
        });
        let (send, input) = mpsc::sync_channel(1);
        let (output, events) = mpsc::sync_channel(4);
        send.send(Arc::new(Publication {
            text: "x".into(),
            bye: false,
            closed: Arc::default(),
        }))
        .unwrap();
        let worker = thread::spawn(move || {
            relay_worker(
                &relay,
                Arc::new(Keys::new("fixture")),
                0,
                input,
                output,
                Arc::default(),
                Arc::default(),
            )
        });
        assert!(
            matches!(events.recv_timeout(Duration::from_secs(8)), Ok(Event::Status(h)) if h == expected)
        );
        server.join().unwrap();
        drop(send);
        worker.join().unwrap();
    }
}

#[test]
fn relay_limit_keeps_the_current_track_and_accounts_for_utf8() {
    let keys = Keys::new("synthetic");
    let track = serde_json::json!({"id":"first", "title":"🎵".repeat(160)});
    let mut message = serde_json::json!({"t":"takeover","index":0,
        "from":{"name":"🎵".repeat(40)}, "queue":vec![track.clone();8]});
    assert!(keys.seal(&message).is_none());
    assert!(fit_message(&mut message));
    assert_eq!(message["queue"][0], track);
    let sealed = keys.seal(&message).unwrap();
    assert!(sealed.len() <= 3600);
    assert_eq!(keys.open(&sealed), Some(message.clone()));
    message["queue"][0]["title"] = Value::String("x".repeat(3000));
    assert!(!fit_message(&mut message));
    assert_eq!(message["queue"].as_array().unwrap().len(), 1);
}

#[test]
fn electron_account_channel_is_separate_from_manual_pairing() {
    // Generated with deriveKeys + seal from Electron 97a0c0f, synthetic id only.
    let sealed =
        "tTDJuy8YUD9iHvqMGBrpNG12DKQVoOG/tOs9YKqYQO4JpyiT9lr8uw6bPwI6UdhCnW0/s4dUVjSYcK61pw==";
    let keys = Keys::account("hyprr:synthetic-p0").unwrap();
    assert_eq!(keys.topic, "lane_9b6a6744575c3cf9675f09f2a7d6ddc46cc18c9c");
    assert_eq!(
        keys.open(sealed),
        Some(serde_json::json!({"t":"hello","requestState":true}))
    );
    assert!(Keys::account("liner:other").unwrap().open(sealed).is_none());
    assert!(Keys::new("synthetic-p0").open(sealed).is_none());
    assert!(Keys::account("hyprr:").is_none());
    assert!(Keys::account("guest").is_none());
}

// Fixture generated by Node's AES-256-GCM using the original Electron
// connectService + connectCrypto derivation and a synthetic fixed nonce.
#[test]
fn electron_manual_pairing_wire_fixture() {
    let keys = Keys::new("ABCD-EFGH-JKLM-NPQR");
    assert_eq!(keys.topic, "lane_232ef9824317525b02d6478750c4f0ef71fe80ac");
    assert_eq!(
        keys.open(
            "AAECAwQFBgcICQoL8O8h4GTp+yiwrTuULuqfeKTTJ29zDZb5WJbw15kEIKHYlkoolcTbKzGjKTlfqiLiqw=="
        ),
        Some(serde_json::json!({"t":"hello","requestState":true}))
    );
}

#[test]
fn pairing_and_aead_reject_wrong_code_and_tampering() {
    let code1 = code("abcd efgh-jklm-npqr").unwrap();
    assert_eq!(code1, "ABCD-EFGH-JKLM-NPQR");
    assert_eq!(code("0000-0000-0000-0000"), None);
    let keys = Keys::new(&code1);
    let original = serde_json::json!({"t":"hello"});
    let sealed = keys.seal(&original).unwrap();
    assert_eq!(keys.open(&sealed), Some(original));
    assert!(Keys::new("other").open(&sealed).is_none());
    let mut bytes = STANDARD.decode(sealed).unwrap();
    bytes[12] ^= 1;
    assert!(keys.open(&STANDARD.encode(bytes)).is_none());
}
