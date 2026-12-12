//! Lane Connect manual-code protocol. Only ciphertext and a derived topic
//! reach the relay. The pairing secret lives for the current session only.
use base64::{Engine, engine::general_purpose::STANDARD};
use rand::{RngCore, rngs::OsRng};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    sync::mpsc,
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

pub fn start(code: &str) -> std::io::Result<Link> {
    let keys = Keys::new(code);
    let (send, input) = mpsc::sync_channel::<Value>(6);
    let (output, events) = mpsc::sync_channel(32);
    std::thread::Builder::new()
        .name("lane-connect".into())
        .spawn(move || {
            let Ok(client) = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(6))
                .redirect(reqwest::redirect::Policy::none())
                .build()
            else {
                return;
            };
            let url = format!("https://ntfy.sh/{}", keys.topic);
            let mut since = (now() / 1000).to_string();
            let mut poll = Instant::now();
            let mut limited = Instant::now();
            loop {
                match input.recv_timeout(poll.saturating_duration_since(Instant::now())) {
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Ok(value) if Instant::now() >= limited => {
                        if let Some(text) = keys.seal(&value) {
                            match client.post(&url).body(text).send() {
                                Ok(response) if response.status().is_success() => {}
                                _ => {
                                    limited = Instant::now() + Duration::from_secs(30);
                                    let _ = output.try_send(Event::Online(false));
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if Instant::now() < poll {
                    continue;
                }
                let mut body = String::new();
                let online = client
                    .get(format!("{url}/json"))
                    .query(&[("poll", "1"), ("since", &since)])
                    .send()
                    .is_ok_and(|r| {
                        r.status().is_success()
                            && r.take(256 * 1024).read_to_string(&mut body).is_ok()
                    });
                let _ = output.try_send(Event::Online(online && Instant::now() >= limited));
                poll = Instant::now() + Duration::from_millis(if online { 1500 } else { 30000 });
                if !online {
                    continue;
                }
                for line in body.lines() {
                    let Ok(row) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    if let Some(id) = row["id"].as_str().filter(|s| s.len() <= 64) {
                        since = id.to_owned();
                    }
                    if let Some(message) = row["message"].as_str().and_then(|s| keys.open(s)) {
                        let _ = output.try_send(Event::Incoming(message));
                    }
                }
            }
        })?;
    Ok(Link { send, events })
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
