//! My tracks: device-local import and playlist view. All disk copying and
//! metadata probing run off the UI thread.
use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::mpsc::{self, Receiver, TryRecvError}};
use lane_platform::local_media::{self, LocalRecord};
use slint::{ComponentHandle, ModelRc, VecModel};
use crate::{App, MainWindow, State, publish_player};

struct ResultSet {
    records: Vec<LocalRecord>,
    message: String,
}

#[derive(Default)]
pub struct View {
    pending: Option<Receiver<ResultSet>>,
    records: Vec<LocalRecord>,
    loaded: bool,
    failed: bool,
    was_visible: bool,
    pub indices: Vec<usize>,
}
impl View {
    pub fn invalidate(&mut self) { self.pending = None; self.loaded = false; self.failed = false; self.was_visible = false; self.indices.clear(); self.records.clear(); }
    pub(crate) fn start(&mut self, root: PathBuf, paths: Vec<PathBuf>) {
        if self.pending.is_some() { return; }
        let (sender, receiver) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let count = paths.len();
            let imported = paths.into_iter().filter(|path| local_media::import(&root, path).is_ok()).count();
            let message = if count == 0 { String::new() } else { format!("Imported {imported} of {count} files") };
            let _ = sender.send(ResultSet { records: local_media::records(&root), message });
        });
        self.pending = Some(receiver);
    }
}
pub fn root() -> Option<PathBuf> { crate::desktop::profile_dir().ok().map(|directory| directory.join("local-media")) }

pub fn tick(ui: &MainWindow, state: &mut State) {
    let app = ui.global::<App>();
    let visible = app.get_page() == 10;
    if visible && !state.local_media.was_visible && state.local_media.failed {
        state.local_media.loaded = false;
        state.local_media.failed = false;
    }
    state.local_media.was_visible = visible;
    let result = state.local_media.pending.as_ref().and_then(|pending| match pending.try_recv() {
        Ok(result) => Some(Ok(result)), Err(TryRecvError::Disconnected) => Some(Err(())), Err(TryRecvError::Empty) => None,
    });
    if let Some(result) = result {
        state.local_media.pending = None;
        app.set_local_busy(false);
        match result {
            Ok(result) => {
                state.local_media.records = result.records;
                publish(ui, state);
                app.set_local_status(result.message.into());
            }
            Err(_) => {
                state.local_media.loaded = true;
                state.local_media.failed = true;
                app.set_local_status("Local media worker stopped. Reopen My tracks to retry.".into());
            }
        }
    }
    if app.get_page() == 10 && !state.local_media.loaded && state.local_media.pending.is_none() {
        if let Some(root) = root() {
            state.local_media.start(root, Vec::new());
            app.set_local_busy(true);
            app.set_local_status("Loading this device…".into());
        } else {
            state.local_media.loaded = true;
            state.local_media.failed = true;
            app.set_local_busy(false);
            app.set_local_status("Device storage is unavailable".into());
        }
    }
}
fn publish(ui: &MainWindow, state: &mut State) {
    let tracks = std::mem::take(&mut state.local_media.records).into_iter().map(|record| record.track).collect();
    let indices = state.register_tracks(tracks);
    let rows = indices.iter().map(|&index| state.track_row(index)).collect::<Vec<_>>();
    state.local_media.indices = indices;
    state.local_media.loaded = true;
    state.local_media.failed = false;
    ui.global::<App>().set_local_tracks(ModelRc::new(VecModel::from(rows)));
}
pub fn install(ui: &MainWindow, state: Rc<RefCell<State>>) {
    let app = ui.global::<App>();
    app.on_import_local({
        let weak = ui.as_weak();
        let state = state.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let app = ui.global::<App>();
            if state.borrow().local_media.pending.is_some() { return; }
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            {
                let Some(root) = root() else { app.set_local_status("Device storage is unavailable".into()); return; };
                let Some(paths) = rfd::FileDialog::new().add_filter("Audio", local_media::EXTENSIONS).pick_files() else { return; };
                app.set_local_busy(true);
                app.set_local_status("Importing audio on this device…".into());
                state.borrow_mut().local_media.start(root, paths);
            }
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            app.set_local_status("File picker not implemented on this platform".into());
        }
    });
    app.on_play_local({
        let weak = ui.as_weak();
        let state = state.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut state = state.borrow_mut();
            let indices = state.local_media.indices.clone();
            if indices.is_empty() { return; }
            state.play_catalog(&indices, 0, "local");
            publish_player(&ui, &mut state);
        }
    });
}
