//! Report the Phase 1 queue policy for comparison with the TypeScript client.
//! Inputs and outputs are JSON; this example is only used by the parity test.

use oryva_core::{models::RepeatMode, queue_policy as queue};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Case {
    Next {
        size: i32,
        current: i32,
        repeat: RepeatMode,
        radio: bool,
        auto_end: bool,
    },
    Previous {
        size: i32,
        current: i32,
        repeat: RepeatMode,
        radio: bool,
        position_ms: f64,
        force: bool,
    },
    Repeat {
        repeat: RepeatMode,
        radio: bool,
    },
    Refill {
        size: i32,
        current: i32,
        threshold: i32,
    },
    Move {
        size: i32,
        current: i32,
        from: i32,
        to: i32,
    },
}

impl Case {
    fn run(self) -> Value {
        match self {
            Self::Next {
                size,
                current,
                repeat,
                radio,
                auto_end,
            } => json!(queue::next_index(size, current, repeat, radio, auto_end)),
            Self::Previous {
                size,
                current,
                repeat,
                radio,
                position_ms,
                force,
            } => match queue::previous_index(size, current, repeat, radio, position_ms, force) {
                queue::Previous::NoTrack => Value::Null,
                queue::Previous::Restart => json!("restart"),
                queue::Previous::Track(index) => json!(index),
            },
            Self::Repeat { repeat, radio } => json!(queue::next_repeat_mode(repeat, radio)),
            Self::Refill {
                size,
                current,
                threshold,
            } => json!(queue::needs_radio_refill(size, current, threshold)),
            Self::Move {
                size,
                current,
                from,
                to,
            } => json!(queue::cursor_after_move(size, current, from, to)),
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cases: Vec<Case> = serde_json::from_reader(std::io::stdin().lock())?;
    let results: Vec<_> = cases.into_iter().map(Case::run).collect();
    serde_json::to_writer(std::io::stdout().lock(), &results)?;
    Ok(())
}
