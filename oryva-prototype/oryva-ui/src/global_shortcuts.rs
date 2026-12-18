use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use oryva_core::player_state::ShortcutBinding;
use slint::{ComponentHandle, Timer, TimerMode, platform::Key};

use crate::{App, Auth, MainWindow, Settings, ShortcutAction, State};

pub(super) fn install(ui: &MainWindow, state: Rc<RefCell<State>>) -> Option<Timer> {
    let settings = ui.global::<Settings>();
    settings.on_supported_global_key(|key, modifiers| {
        hotkey(&ShortcutBinding {
            key: key.to_string(),
            modifiers,
        })
        .is_some()
    });
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland")
    {
        settings.set_global_status("System-wide shortcuts require an X11 session on Linux.".into());
        return None;
    }

    let manager = GlobalHotKeyManager::new().ok()?;
    settings.set_global_available(true);
    settings.set_global_status("Enable to register shortcuts with your operating system.".into());

    let weak = ui.as_weak();
    let mut desired = Vec::new();
    let mut registered = Vec::new();
    let mut held = HashSet::new();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        let Some(ui) = weak.upgrade() else { return };
        let settings = ui.global::<Settings>();
        let unlocked = !ui.global::<Auth>().get_locked();
        let recording = settings.get_recording() != ShortcutAction::None;
        let wanted = if settings.get_global_enabled() && unlocked && !recording {
            let state = state.borrow();
            let prefs = &state.desktop.player.preferences;
            crate::settings::system_shortcuts(prefs)
                .into_iter()
                .filter(|(action, _)| {
                    *action != ShortcutAction::ToggleOverlay || prefs.overlay.enabled
                })
                .filter_map(|(action, binding)| hotkey(&binding).map(|key| (action, key)))
                .collect()
        } else {
            Vec::new()
        };

        if wanted != desired {
            desired = wanted;
            for (_, key) in registered.drain(..) {
                let _ = manager.unregister(key);
            }
            held.clear();
            for _ in GlobalHotKeyEvent::receiver().try_iter().take(32) {}
            for &(action, key) in &desired {
                if manager.register(key).is_ok() {
                    registered.push((action, key));
                }
            }
            let label = if desired.is_empty() {
                "Enable to register shortcuts with your operating system."
            } else if desired.len() != registered.len() {
                "Some shortcuts could not register. Choose a different key combination."
            } else {
                "Shortcuts are registered with your operating system."
            };
            settings.set_global_status(label.into());
        }

        for event in GlobalHotKeyEvent::receiver().try_iter().take(32) {
            match event.state {
                HotKeyState::Released => {
                    held.remove(&event.id);
                }
                HotKeyState::Pressed if held.insert(event.id) => {
                    let Some(&(action, _)) =
                        registered.iter().find(|(_, key)| key.id() == event.id)
                    else {
                        continue;
                    };
                    let app = ui.global::<App>();
                    match action {
                        ShortcutAction::ToggleOverlay => settings.invoke_show_overlay(),
                        ShortcutAction::QuickLike
                            if app.get_now_index() >= 0
                                && app.get_likes_ready()
                                && !ui.global::<Auth>().get_busy() =>
                        {
                            app.invoke_toggle_like(app.get_now_index());
                        }
                        _ => {}
                    }
                }
                HotKeyState::Pressed => {}
            }
        }
    });
    Some(timer)
}

fn hotkey(binding: &ShortcutBinding) -> Option<HotKey> {
    let key = binding
        .key
        .chars()
        .next()
        .filter(|_| binding.key.chars().count() == 1)?;
    let function_key = (char::from(Key::F1)..=char::from(Key::F12)).contains(&key);
    if !(0..=15).contains(&binding.modifiers) || binding.modifiers == 0 && !function_key {
        return None;
    }
    let mut parts = Vec::new();
    for (flag, label) in [(1, "Control"), (2, "Alt"), (4, "Shift"), (8, "Super")] {
        if binding.modifiers & flag != 0 {
            parts.push(label);
        }
    }
    let key = match key {
        key if key.is_ascii_alphanumeric() => key.to_string(),
        ' ' => "Space".into(),
        key if key == char::from(Key::LeftArrow) => "ArrowLeft".into(),
        key if key == char::from(Key::RightArrow) => "ArrowRight".into(),
        key if key == char::from(Key::UpArrow) => "ArrowUp".into(),
        key if key == char::from(Key::DownArrow) => "ArrowDown".into(),
        key if function_key => {
            format!("F{}", u32::from(key) - u32::from(char::from(Key::F1)) + 1)
        }
        _ => return None,
    };
    parts.push(&key);
    parts.join("+").parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_global_modifiers_and_allows_unmodified_function_keys() {
        let prefs = oryva_core::player_state::Preferences::default();
        let keys = crate::settings::system_shortcuts(&prefs);
        assert_eq!(hotkey(&keys[0].1), "Alt+Shift+O".parse().ok());
        assert_eq!(hotkey(&keys[1].1), "Alt+Shift+L".parse().ok());
        assert_eq!(
            hotkey(&ShortcutBinding { key: char::from(Key::F8).to_string(), modifiers: 0 }),
            Some("F8".parse().expect("supported function key"))
        );
        assert!(
            hotkey(&ShortcutBinding {
                key: "l".into(),
                modifiers: 0
            })
            .is_none()
        );
    }
}
