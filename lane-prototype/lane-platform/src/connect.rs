//! Lane Connect manual-code protocol. Only ciphertext and a derived topic
//! reach the relay. The pairing secret lives for the current session only.
use base64::{Engine, engine::general_purpose::STANDARD};
use rand::{RngCore, rngs::OsRng};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    collections::VecDeque,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant, SystemTime},
};

const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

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
        let digest = |kind| Sha256::digest(format!("lane-connect-{kind}:lane-code:{code}"));
        let topic = format!("lane_{:.40}", format!("{:x}", digest("topic")));
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &digest("key")).unwrap());
        Self { topic, key }
    }

    fn seal(&self, value: &Value) -> Option<String> {
        let mut iv = [0u8; 12];
        OsRng.try_fill_bytes(&mut iv).ok()?;
        let mut body = serde_json::to_vec(value).ok()?;
        if body.len() > 3000 {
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

pub enum Event {
    Online(bool),
    Incoming(Value),
}

pub struct Link {
    pub send: mpsc::SyncSender<Value>,
    pub events: mpsc::Receiver<Event>,
}

const RELAYS: [&str; 2] = ["https://ntfy.sh", "https://ntfy.envs.net"];

fn relay_worker(
    relay: &str,
    code: &str,
    index: usize,
    input: mpsc::Receiver<String>,
    output: mpsc::SyncSender<Event>,
    online: Arc<Mutex<[bool; 2]>>,
    seen: Arc<Mutex<VecDeque<String>>>,
) {
    let keys = Keys::new(code);
    let Ok(client) = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else { return };
    let url = format!("{relay}/{}", keys.topic);
    let mut since = (now() / 1000).to_string();
    let mut poll = Instant::now();
    let mut limited = Instant::now();
    let report = |ok: bool| {
        if let Ok(mut statuses) = online.lock() {
            let previous = statuses.iter().any(|&v| v);
            statuses[index] = ok;
            let current = statuses.iter().any(|&v| v);
            if previous != current {
                let _ = output.try_send(Event::Online(current));
            }
        }
    };
    loop {
        match input.recv_timeout(poll.saturating_duration_since(Instant::now())) {
            Err(mpsc::RecvTimeoutError::Disconnected) => { report(false); return; }
            Ok(text) if Instant::now() >= limited => {
                match client.post(&url).body(text).send() {
                    Ok(response) if response.status().is_success() => {}
                    Ok(response) if response.status().as_u16() == 429 => {
                        let delay = response.headers().get("retry-after")
                            .and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok())
                            .unwrap_or(30).clamp(30, 600);
                        limited = Instant::now() + Duration::from_secs(delay);
                        report(false);
                    }
                    _ => {
                        limited = Instant::now() + Duration::from_secs(5);
                        report(false);
                    }
                }
            }
            _ => {}
        }
        if Instant::now() < poll { continue; }
        let mut body = String::new();
        let ok = client.get(format!("{url}/json"))
            .query(&[("poll", "1"), ("since", &since)])
            .send().is_ok_and(|r| {
                r.status().is_success() && r.take(256 * 1024).read_to_string(&mut body).is_ok()
            });
        report(ok && Instant::now() >= limited);
        poll = Instant::now() + Duration::from_millis(if ok { 1500 } else { 30000 });
        if !ok { continue; }
        for line in body.lines() {
            let Ok(row) = serde_json::from_str::<Value>(line) else { continue };
            if row["event"].as_str().is_some_and(|event| event != "message") { continue; }
            if let Some(id) = row["id"].as_str().filter(|s| s.len() <= 64) {
                since = id.to_owned();
            }
            let Some(text) = row["message"].as_str() else { continue };
            let Some(message) = keys.open(text) else { continue };
            let Ok(mut recent) = seen.lock() else { continue };
            if recent.iter().any(|previous| previous == text) { continue; }
            // Both relays carry the exact same ciphertext, as in Electron.
            // Only remember a message after the bounded UI queue accepts it.
            if output.try_send(Event::Incoming(message)).is_ok() {
                recent.push_back(text.to_owned());
                if recent.len() > 300 { recent.pop_front(); }
            }
        }
    }
}

pub fn start(code: &str) -> std::io::Result<Link> {
    let keys = Keys::new(code);
    let (send, input) = mpsc::sync_channel::<Value>(6);
    let (output, events) = mpsc::sync_channel(32);
    let online = Arc::new(Mutex::new([false; 2]));
    let seen = Arc::new(Mutex::new(VecDeque::new()));
    let mut relays = Vec::new();
    for (index, relay) in RELAYS.into_iter().enumerate() {
        let (tx, rx) = mpsc::sync_channel(6);
        let (code, output, online, seen) = (
            code.to_owned(), output.clone(), online.clone(), seen.clone(),
        );
        std::thread::Builder::new().name(format!("lane-connect-{index}"))
            .spawn(move || relay_worker(relay, &code, index, rx, output, online, seen))?;
        relays.push(tx);
    }
    std::thread::Builder::new().name("lane-connect".into()).spawn(move || {
        while let Ok(value) = input.recv() {
            if let Some(text) = keys.seal(&value) {
                for relay in &relays { let _ = relay.try_send(text.clone()); }
            }
        }
    })?;
    Ok(Link { send, events })
}

// Fixture generated by Node's AES-256-GCM using the original Electron
// connectService + connectCrypto derivation and a synthetic fixed nonce.
#[test]
fn electron_manual_pairing_wire_fixture() {
    let keys = Keys::new("ABCD-EFGH-JKLM-NPQR");
    assert_eq!(keys.topic, "lane_232ef9824317525b02d6478750c4f0ef71fe80ac");
    assert_eq!(keys.open("AAECAwQFBgcICQoL8O8h4GTp+yiwrTuULuqfeKTTJ29zDZb5WJbw15kEIKHYlkoolcTbKzGjKTlfqiLiqw=="),
        Some(serde_json::json!({"t":"hello","requestState":true})));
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
