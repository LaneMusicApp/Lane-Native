//! JSON test driver: each input script runs on a fresh Rust queue.
use oryva_core::{
    client_track::Track,
    models::RepeatMode,
    playback_queue::{ContextUpdate, PlayOptions, PlaybackAction, PlaybackQueue, SavedQueue},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Step {
    Restore {
        state: SavedQueue,
    },
    Play {
        track: Track,
        queue: Vec<Track>,
        index: Option<i32>,
        context: Option<String>,
    },
    Shuffled {
        queue: Vec<Track>,
        index: Option<usize>,
    },
    Shuffle {
        enabled: bool,
    },
    Repeat {
        mode: RepeatMode,
    },
    Add {
        track: Track,
    },
    PlayNext {
        track: Track,
    },
    Move {
        from: i32,
        to: i32,
    },
    Previous {
        position: f64,
        force: bool,
    },
    Next {
        auto: bool,
    },
    Advance {
        id: String,
    },
    Radio {
        seed: Track,
        items: Vec<Track>,
    },
    RefillNext {
        items: Vec<Track>,
    },
    Clear,
    Reset,
}

fn run(steps: Vec<Step>) -> Vec<Value> {
    let mut queue = PlaybackQueue::default();
    steps
        .into_iter()
        .map(|step| {
            let mut restarted = false;
            match step {
                Step::Restore { state } => queue = PlaybackQueue::restore(state),
                Step::Play {
                    track,
                    queue: entries,
                    index,
                    context,
                } => queue.play_track(
                    track,
                    entries,
                    PlayOptions {
                        index,
                        context: ContextUpdate {
                            context: context.map(Some),
                            cover: None,
                        },
                        ..PlayOptions::default()
                    },
                    |_| 0,
                ),
                Step::Shuffled {
                    queue: entries,
                    index,
                } => {
                    queue.play_shuffled(entries, index, ContextUpdate::default(), |_| 0);
                }
                Step::Shuffle { enabled } => queue.set_shuffle(enabled, |_| 0),
                Step::Repeat { mode } => queue.set_repeat(mode),
                Step::Add { track } => queue.add_to_queue(track),
                Step::PlayNext { track } => {
                    let _ = queue.play_next(track);
                }
                Step::Move { from, to } => {
                    queue.reorder(from, to);
                }
                Step::Previous { position, force } => {
                    restarted = queue.skip_previous(position, force) == PlaybackAction::Restart;
                }
                Step::Next { auto } => {
                    let _ = queue.skip_next(auto, false);
                }
                Step::Advance { id } => {
                    queue.acknowledge_advance(&id);
                }
                Step::Radio { seed, items } => {
                    queue.start_radio(seed.clone());
                    queue.finish_radio(queue.session(), seed, items, |_| true, |_| 0);
                }
                Step::RefillNext { items } => {
                    if queue.skip_next(false, true) == PlaybackAction::RefillRadio {
                        let request = queue.refill_request(true).unwrap();
                        queue.finish_refill(request, items, true, |_| true);
                        let _ = queue.skip_next(false, false);
                    }
                }
                Step::Clear => queue.clear(),
                Step::Reset => queue.reset(),
            }
            let mut state = serde_json::to_value(queue.snapshot()).unwrap();
            state["restarted"] = json!(restarted);
            state
        })
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let scripts: Vec<Vec<Step>> = serde_json::from_reader(std::io::stdin().lock())?;
    let results: Vec<_> = scripts.into_iter().map(run).collect();
    serde_json::to_writer(std::io::stdout().lock(), &results)?;
    Ok(())
}
