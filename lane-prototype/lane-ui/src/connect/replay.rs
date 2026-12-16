use serde_json::Value;
use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
};

/// Session-scoped: reconnecting clears visible peers and replaces the relay's
/// ciphertext cache, but must not reapply a skip or roll back playback.
#[derive(Default)]
pub(super) struct History {
    states: VecDeque<(String, u64, u64)>,
    controls: VecDeque<u64>,
}

impl History {
    pub(super) fn forget_state(&mut self, id: &str) {
        self.states.retain(|(peer, ..)| peer != id);
    }

    pub(super) fn accept(&mut self, id: &str, sent: u64, addressed: bool, frame: &Value) -> bool {
        match frame["t"].as_str() {
            Some("state") => {
                let state = &frame["state"];
                let seq = state["seq"].as_u64().unwrap_or_default();
                let at = state["at"].as_u64().unwrap_or(sent);
                if let Some((_, last_seq, last_at)) =
                    self.states.iter().find(|(peer, ..)| peer == id)
                {
                    if (*last_seq != 0 && seq <= *last_seq) || (seq == 0 && at <= *last_at) {
                        return false;
                    }
                    self.forget_state(id);
                }
                if self.states.len() == 64 {
                    self.states.pop_front();
                }
                self.states.push_back((id.to_owned(), seq, at));
            }
            Some("takeover" | "cmd") if addressed => {
                // Explicit play/pause are idempotent and need a state reply on retry.
                if frame["t"] == "cmd"
                    && matches!(frame["action"]["type"].as_str(), Some("play" | "pause"))
                {
                    return true;
                }
                let mut hash = DefaultHasher::new();
                frame.hash(&mut hash);
                let key = hash.finish();
                if self.controls.contains(&key) {
                    return false;
                }
                if self.controls.len() == 300 {
                    self.controls.pop_front();
                }
                self.controls.push_back(key);
            }
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reconnect_heartbeat_does_not_replace_state_watermark() {
        let mut history = History::default();
        let snapshot = |seq| json!({"t":"state","state":{"seq":seq}});
        assert!(history.accept("a", 100, false, &snapshot(5)));
        assert!(history.accept("a", 120, false, &json!({"t":"hello"})));
        assert!(!history.accept("a", 121, false, &snapshot(5)));
        assert!(history.accept("a", 110, false, &snapshot(6)));
        assert!(history.accept("b", 110, false, &snapshot(1)));
        history.forget_state("a");
        assert!(history.accept("a", 130, false, &snapshot(1)));
    }

    #[test]
    fn legacy_snapshot_uses_capture_time_not_delivery_order() {
        let mut history = History::default();
        let snapshot = |at| json!({"t":"state","state":{"at":at}});
        assert!(history.accept("a", 100, false, &snapshot(90)));
        assert!(!history.accept("a", 110, false, &snapshot(80)));
        assert!(history.accept("a", 120, false, &snapshot(115)));
    }

    #[test]
    fn replay_does_not_repeat_skip_or_takeover() {
        let mut history = History::default();
        for kind in ["cmd", "takeover"] {
            let frame =
                |at| json!({"t":kind,"from":{"id":"a","lastSeen":at},"action":{"type":"next"}});
            assert!(history.accept("a", 100, true, &frame(100)));
            assert!(!history.accept("a", 100, true, &frame(100)));
            assert!(history.accept("a", 101, true, &frame(101)));
        }
    }
}
