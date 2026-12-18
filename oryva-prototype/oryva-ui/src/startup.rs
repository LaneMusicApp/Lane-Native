//! Let the actual Home view request its artwork behind the splash. Never wait
//! for the entire (potentially very large) library, or block the event loop.
use crate::{App, Auth, MainWindow, State, poll_catalog};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{cell::RefCell, rc::Rc, time::{Duration, Instant}};

const LIMIT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Progress {
    percent: i32,
    quiet: Option<(usize, Instant)>,
}

impl Progress {
    fn update(&mut self, now: Instant, stage: Option<(i32, &'static str)>,
              (total, pending): (usize, usize)) -> (i32, &'static str, bool) {
        let (percent, label) = if let Some(stage) = stage {
            self.quiet = None;
            stage
        } else if pending != 0 {
            self.quiet = None;
            (80 + (18 * total.saturating_sub(pending) / total.max(1)) as i32, "Loading artwork…")
        } else {
            // A newly published model can enqueue images only on the next paint.
            if self.quiet.is_none_or(|(count, _)| count != total) {
                self.quiet = Some((total, now));
            }
            if self.quiet.is_some_and(|(_, since)| now.duration_since(since) >= Duration::from_millis(64)) {
                return (100, "Ready", true);
            }
            (98, "Preparing player…")
        };
        self.percent = self.percent.max(percent);
        (self.percent, label, false)
    }
}

pub(super) fn install(ui: &MainWindow, state: &Rc<RefCell<State>>) {
    let timer = Rc::new(Timer::default());
    state.borrow_mut().startup = Some(timer.clone());
    let weak = ui.as_weak();
    let state = Rc::downgrade(state);
    ui.on_start_loading(move || {
        let Some(ui) = weak.upgrade() else { return };
        let weak = ui.as_weak();
        let state = state.clone();
        let started = Instant::now();
        let mut progress = Progress::default();
        let mut finished = false;
        ui.set_loading(true);
        ui.set_load_percent(5);
        ui.set_load_label("Starting Oryva…".into());
        timer.start(TimerMode::Repeated, Duration::from_millis(32), move || {
            let (Some(ui), Some(state)) = (weak.upgrade(), state.upgrade()) else { return };
            let mut state = state.borrow_mut();
            let auth = ui.global::<Auth>();
            // Secondary sync, charts and offscreen covers must not block navigation.
            if finished || started.elapsed() >= LIMIT || (auth.get_locked() && !auth.get_busy()) {
                ui.set_loading(false);
                state.startup.as_ref().unwrap().stop();
                return;
            }
            poll_catalog(&ui, &mut state);
            let app = ui.global::<App>();
            if !auth.get_locked() && app.get_likes_ready() {
                ui.set_load_percent(100);
                ui.set_load_label("Ready".into());
                finished = true;
                return;
            }
            let stage = if auth.get_locked() {
                Some((10, "Restoring session…"))
            } else if auth.get_busy() && !app.get_likes_ready() && app.get_likes_error().is_empty() {
                Some((24, "Loading liked songs…"))
            } else if auth.get_busy() {
                Some((46, "Syncing library and profile…"))
            } else if state.home_pending != 0 || app.get_trends_loading() {
                Some((62, "Loading charts…"))
            } else if app.get_page() == 0 && app.get_vibe_image().size().width == 0 {
                Some((78, "Preparing My Vibe…"))
            } else {
                None
            };
            let (percent, label, done) = progress.update(Instant::now(), stage, state.covers.progress());
            ui.set_load_percent(percent);
            ui.set_load_label(label.into());
            finished = done;
        });
    });
    ui.invoke_start_loading();
}

pub(super) fn begin(ui: &MainWindow, state: &Rc<RefCell<State>>) {
    if let Ok(state) = state.try_borrow() {
        if state.startup.is_some() && !ui.get_loading() {
            ui.invoke_start_loading();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_artwork_restarts_quiet_period_without_reversing_progress() {
        let mut p = Progress::default();
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        assert_eq!(p.update(t, Some((46, "sync")), (0, 0)).0, 46);
        assert_eq!(p.update(at(50), None, (5, 1)).0, 94);
        assert!(!p.update(at(80), None, (5, 0)).2);
        assert_eq!(p.update(at(110), None, (12, 7)).0, 98);
        assert!(!p.update(at(180), None, (12, 0)).2);
        assert!(!p.update(at(250), None, (13, 0)).2);
        assert!(p.update(at(320), None, (13, 0)).2);
    }
}
