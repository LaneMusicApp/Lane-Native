use std::{
    cell::RefCell,
    rc::Rc,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

use lane_core::player_state::{AudioQuality, DefaultPlaybackContext, Preferences, ShortcutBinding};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel, platform::Key};

use crate::{
    App, MainWindow, SettingEntry, SettingId, Settings, SettingsGroup, SettingsPage, SettingsTab,
    ShortcutAction, ShortcutEntry, ShortcutScope, State, Theme,
};

const GROUPS: &[(&str, &[SettingsPage])] = &[
    (
        "Player",
        &[
            SettingsPage::Playback,
            SettingsPage::Audio,
            SettingsPage::Shortcuts,
        ],
    ),
    (
        "Interface",
        &[SettingsPage::Appearance, SettingsPage::Overlay],
    ),
    (
        "Integrations",
        &[
            SettingsPage::Youtube,
            SettingsPage::Yandex,
            SettingsPage::Spotify,
            SettingsPage::Connect,
            SettingsPage::Discord,
        ],
    ),
    (
        "Application",
        &[
            SettingsPage::Profile,
            SettingsPage::Storage,
            SettingsPage::About,
        ],
    ),
];

const THEMES: &[(&str, &str)] = &[
    ("amoled", "AMOLED"),
    ("dark", "Dark"),
    ("violet", "Violet"),
    ("ocean", "Ocean"),
    ("ruby", "Ruby"),
    ("amber", "Amber"),
    ("coffee", "Coffee"),
    ("spotify", "Spotify"),
    ("light", "Light"),
    ("system", "System"),
    ("custom", "Custom"),
];

type Entry = (SettingId, &'static str, &'static str, &'static str);

const PLAYBACK: &[Entry] = &[
    (
        SettingId::Autoplay,
        "Autoplay similar tracks",
        "Automatically add similar songs when your queue ends.",
        "автовоспроизведение похожие треки",
    ),
    (
        SettingId::TrackClick,
        "Double-click on track",
        "Choose what happens when you double-click a song card.",
        "двойной клик play instantly add to queue",
    ),
    (
        SettingId::Resume,
        "Default playback context",
        "Restore your last queue on startup or start empty.",
        "очередь resume last queue start empty",
    ),
    (
        SettingId::PauseOnDeviceChange,
        "Pause on device change",
        "Automatically pause playback when your default audio output changes.",
        "пауза смена устройства",
    ),
];

const APPEARANCE: &[Entry] = &[
    (
        SettingId::Theme,
        "Theme",
        "Choose the overall appearance of the app.",
        "тема оформление color palette",
    ),
    (
        SettingId::CustomColor,
        "Custom color",
        "Set the color used by the Custom theme.",
        "hex цвет",
    ),
    (
        SettingId::Sidebar,
        "Expanded sidebar",
        "Show labels next to the sidebar icons.",
        "боковая панель",
    ),
    (
        SettingId::Liked,
        "Liked Songs",
        "",
        "любимые треки нравится",
    ),
    (
        SettingId::Local,
        "On this device",
        "",
        "на этом устройстве my tracks",
    ),
    (
        SettingId::RememberCategory,
        "Remember library category",
        "Keep the selected category when you leave and return to Library.",
        "запоминать раздел медиатека",
    ),
    (
        SettingId::RememberLayout,
        "Remember grid or list layout",
        "Keep tiles or list view when you leave and return to Library.",
        "запоминать вид медиатека",
    ),
];

const OVERLAY: &[Entry] = &[
    (
        SettingId::OverlayEnabled,
        "Enable overlay",
        "Use a floating desktop mini-player.",
        "показать оверлей",
    ),
    (
        SettingId::OverlayPosition,
        "Position",
        "Choose where the overlay starts on supported window managers.",
        "позиция left center right",
    ),
    (
        SettingId::OverlayGlobal,
        "Global shortcut",
        "Configure the overlay shortcut with the other system-wide shortcuts.",
        "горячая клавиша",
    ),
    (
        SettingId::OverlayAutoShow,
        "Auto-show on minimize",
        "Show the overlay when you minimize Lane.",
        "свернуть",
    ),
    (
        SettingId::OverlayTopmost,
        "Always on top",
        "Keep the overlay above other windows where supported.",
        "поверх окон",
    ),
];

const STORAGE: &[Entry] = &[
    (
        SettingId::LocalFiles,
        "My tracks",
        "Browse music imported on this device.",
        "локальная музыка",
    ),
    (
        SettingId::AudioCache,
        "Audio cache",
        "Cached streams can be replayed without downloading again.",
        "cached offline кэш",
    ),
    (
        SettingId::CacheLimit,
        "Cache limit",
        "Older cached files are removed first.",
        "лимит хранилища",
    ),
];

struct Shortcut {
    action: ShortcutAction,
    id: &'static str,
    title: &'static str,
    description: &'static str,
    key: DefaultKey,
    modifiers: i32,
}

use ShortcutAction as Action;
const CONTROL: i32 = 1;
const ALT: i32 = 2;
const SHIFT: i32 = 4;
const META: i32 = 8;
const SEARCH_MODIFIER: i32 = if cfg!(target_os = "macos") {
    META
} else {
    CONTROL
};

enum DefaultKey {
    Text(char),
    Special(Key),
}

use DefaultKey::{Special, Text};

const fn shortcut(
    action: Action,
    id: &'static str,
    title: &'static str,
    description: &'static str,
    key: DefaultKey,
    modifiers: i32,
) -> Shortcut {
    Shortcut {
        action,
        id,
        title,
        description,
        key,
        modifiers,
    }
}

const PLAY_PAUSE: Shortcut = shortcut(
    Action::PlayPause,
    "playPause",
    "Play / Pause",
    "Toggle audio playback.",
    Text(' '),
    0,
);
const SEEK_FORWARD: Shortcut = shortcut(
    Action::SeekForward,
    "seekForward",
    "Seek forward (+5s)",
    "Move playback five seconds forward.",
    Special(Key::RightArrow),
    0,
);
const SEEK_BACKWARD: Shortcut = shortcut(
    Action::SeekBackward,
    "seekBackward",
    "Seek backward (−5s)",
    "Move playback five seconds backward.",
    Special(Key::LeftArrow),
    0,
);
const VOLUME_UP: Shortcut = shortcut(
    Action::VolumeUp,
    "volumeUp",
    "Volume up",
    "Increase playback volume.",
    Special(Key::UpArrow),
    0,
);
const VOLUME_DOWN: Shortcut = shortcut(
    Action::VolumeDown,
    "volumeDown",
    "Volume down",
    "Decrease playback volume.",
    Special(Key::DownArrow),
    0,
);

const SHORTCUTS: &[Shortcut] = &[
    PLAY_PAUSE,
    shortcut(
        Action::Next,
        "nextTrack",
        "Next track",
        "Skip to the next song in the queue.",
        Special(Key::RightArrow),
        CONTROL,
    ),
    shortcut(
        Action::Previous,
        "prevTrack",
        "Previous track",
        "Return to the previous track or the track start.",
        Special(Key::LeftArrow),
        CONTROL,
    ),
    SEEK_FORWARD,
    SEEK_BACKWARD,
    VOLUME_UP,
    VOLUME_DOWN,
    shortcut(
        Action::Mute,
        "toggleMute",
        "Mute / Unmute",
        "Toggle audio mute.",
        Text('m'),
        0,
    ),
    shortcut(
        Action::Search,
        "search",
        "Search music",
        "Open music search.",
        Text('k'),
        SEARCH_MODIFIER,
    ),
    shortcut(
        Action::Queue,
        "toggleQueue",
        "Queue",
        "Open or close the playback queue.",
        Text('q'),
        0,
    ),
    shortcut(
        Action::Lyrics,
        "toggleLyrics",
        "Lyrics",
        "Open or close synchronized lyrics.",
        Text('l'),
        0,
    ),
    shortcut(
        Action::Fullscreen,
        "toggleFullscreen",
        "Fullscreen / Player view",
        "Toggle the fullscreen player.",
        Text('f'),
        0,
    ),
    shortcut(
        Action::Back,
        "back",
        "Close panel / Go back",
        "Close the active panel or return to the previous page.",
        Special(Key::Escape),
        0,
    ),
];

const SYSTEM_SHORTCUTS: &[Shortcut] = &[
    shortcut(
        Action::ToggleOverlay,
        "toggleOverlay",
        "Toggle miniplayer overlay",
        "Show or hide the floating overlay from anywhere in the OS.",
        Text('o'),
        ALT | SHIFT,
    ),
    shortcut(
        Action::QuickLike,
        "quickLikeSong",
        "Quick like current song",
        "Like or unlike the current track without focusing Lane.",
        Text('l'),
        ALT | SHIFT,
    ),
];

const OVERLAY_SHORTCUTS: &[Shortcut] = &[
    PLAY_PAUSE,
    shortcut(
        Action::Next,
        "nextTrack",
        "Next track",
        "Skip to the next song.",
        Text(']'),
        0,
    ),
    shortcut(
        Action::Previous,
        "prevTrack",
        "Previous track",
        "Return to the previous song.",
        Text('['),
        0,
    ),
    shortcut(
        Action::Like,
        "likeTrack",
        "Like / Unlike",
        "Toggle the current track's like.",
        Text('l'),
        0,
    ),
    SEEK_FORWARD,
    SEEK_BACKWARD,
    VOLUME_UP,
    VOLUME_DOWN,
    shortcut(
        Action::FocusMain,
        "focusMainWindow",
        "Show main window",
        "Return to the main Lane window.",
        Text('f'),
        0,
    ),
];

impl Shortcut {
    fn default_binding(&self) -> ShortcutBinding {
        let key = match self.key {
            Text(key) => key,
            Special(key) => char::from(key),
        };
        ShortcutBinding {
            key: key.to_string(),
            modifiers: self.modifiers,
        }
    }

    fn effective_binding(&self, scope: ShortcutScope, prefs: &Preferences) -> ShortcutBinding {
        scope
            .bindings(prefs)
            .get(self.id)
            .cloned()
            .unwrap_or_else(|| self.default_binding())
    }
}

impl ShortcutScope {
    fn definitions(self) -> &'static [Shortcut] {
        match self {
            Self::Main => SHORTCUTS,
            Self::Overlay => OVERLAY_SHORTCUTS,
            Self::System => SYSTEM_SHORTCUTS,
        }
    }

    fn bindings(self, prefs: &Preferences) -> &std::collections::BTreeMap<String, ShortcutBinding> {
        match self {
            Self::Main => &prefs.main_shortcuts,
            Self::Overlay => &prefs.overlay_shortcuts,
            Self::System => &prefs.global_shortcuts,
        }
    }

    fn bindings_mut(
        self,
        prefs: &mut Preferences,
    ) -> &mut std::collections::BTreeMap<String, ShortcutBinding> {
        match self {
            Self::Main => &mut prefs.main_shortcuts,
            Self::Overlay => &mut prefs.overlay_shortcuts,
            Self::System => &mut prefs.global_shortcuts,
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(super) fn system_shortcuts(prefs: &Preferences) -> Vec<(Action, ShortcutBinding)> {
    SYSTEM_SHORTCUTS
        .iter()
        .map(|shortcut| {
            (
                shortcut.action,
                shortcut.effective_binding(ShortcutScope::System, prefs),
            )
        })
        .collect()
}

fn key_label(key: &str) -> String {
    match key.chars().next() {
        Some(' ') => "Space".into(),
        Some(c) if c == char::from(Key::LeftArrow) => "←".into(),
        Some(c) if c == char::from(Key::RightArrow) => "→".into(),
        Some(c) if c == char::from(Key::UpArrow) => "↑".into(),
        Some(c) if c == char::from(Key::DownArrow) => "↓".into(),
        Some(c) if c == char::from(Key::Escape) => "Esc".into(),
        Some(c) if function_keys().contains(&c) => {
            format!("F{}", u32::from(c) - u32::from(char::from(Key::F1)) + 1)
        }
        _ => key.to_uppercase(),
    }
}

fn function_keys() -> std::ops::RangeInclusive<char> {
    char::from(Key::F1)..=char::from(Key::F12)
}

fn format_binding(binding: &ShortcutBinding) -> String {
    let mut keys = Vec::new();
    let meta = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Super"
    };
    for (mask, name) in [
        (CONTROL, "Ctrl"),
        (ALT, "Alt"),
        (SHIFT, "Shift"),
        (META, meta),
    ] {
        if binding.modifiers & mask != 0 {
            keys.push(name);
        }
    }
    let key = key_label(&binding.key);
    keys.push(&key);
    keys.join(" + ")
}

fn search_alias(binding: &ShortcutBinding, prefs: &Preferences) -> bool {
    // Explicit bindings have precedence over the alternate search accelerator.
    !prefs.main_shortcuts.contains_key("search")
        && (binding.modifiers == SEARCH_MODIFIER
            || cfg!(target_os = "macos") && binding.modifiers == CONTROL)
        && matches!(binding.key.as_str(), "k" | "l")
}

fn find_shortcut(scope: ShortcutScope, binding: &ShortcutBinding, prefs: &Preferences) -> Action {
    scope
        .definitions()
        .iter()
        .find(|shortcut| shortcut.effective_binding(scope, prefs) == *binding)
        .map_or_else(
            || {
                if scope == ShortcutScope::Main && search_alias(binding, prefs) {
                    Action::Search
                } else {
                    Action::None
                }
            },
            |shortcut| shortcut.action,
        )
}

fn shortcut_entries(scope: ShortcutScope, prefs: &Preferences, query: &str) -> Vec<ShortcutEntry> {
    let matches_overlay = scope == ShortcutScope::Overlay
        && matches(query, &["Miniplayer", "Overlay shortcuts", "Мини-плеер"]);
    scope
        .definitions()
        .iter()
        .filter_map(|shortcut| {
            let binding = shortcut.effective_binding(scope, prefs);
            let mut keys = format_binding(&binding);
            if shortcut.action == Action::Search {
                let alias = ShortcutBinding {
                    key: "l".into(),
                    modifiers: SEARCH_MODIFIER,
                };
                if find_shortcut(scope, &alias, prefs) == Action::Search && binding != alias {
                    keys.push_str(" / ");
                    keys.push_str(&format_binding(&alias));
                }
            }
            (matches_overlay || matches(query, &[shortcut.title, &keys, shortcut.description]))
                .then(|| ShortcutEntry {
                    action: shortcut.action,
                    title: shortcut.title.into(),
                    keys: keys.into(),
                    customized: scope.bindings(prefs).contains_key(shortcut.id),
                })
        })
        .collect()
}

const VOLUME_KEYS: &[&str] = &[
    "Volume keys",
    "Volume step",
    "When holding a key",
    "шаг громкости",
    "при удержании",
];

const QUALITY_LABELS: &[(AudioQuality, &str)] = &[
    (AudioQuality::Low, "Low (Data Saver)"),
    (AudioQuality::Standard, "Standard (AAC)"),
    (AudioQuality::High, "High (AAC, when available)"),
];

const QUALITY_SEARCH: &[&str] = &[
    "Streaming Quality",
    "Choose the preferred quality for YouTube playback.",
    "качество AAC data saver",
];
const AUDIO_VOLUME: &[&str] = &["Volume", "громкость"];
const AUDIO_EFFECTS: &[&str] = &[
    "Equalizer",
    "Presets",
    "Reverb",
    "эквалайзер",
    "реверберация",
];
const AUDIO_DIAGNOSTICS: &[&str] = &[
    "Connectivity checks",
    "Export diagnostics",
    "network connection связь сеть диагностика",
];

fn matches(query: &str, texts: &[&str]) -> bool {
    texts.iter().any(|text| text.to_lowercase().contains(query))
}

fn matching_entries(entries: &[Entry], query: &str) -> Vec<SettingEntry> {
    entries
        .iter()
        .filter(|&&(_, title, description, keywords)| {
            matches(query, &[title, description, keywords])
        })
        .map(|&(id, title, description, _)| SettingEntry {
            id,
            title: title.into(),
            description: description.into(),
        })
        .collect()
}

fn tab(page: SettingsPage) -> (&'static str, &'static str, &'static str) {
    match page {
        SettingsPage::Playback => (
            "Playback",
            "Queue behavior, click actions and audio output.",
            "воспроизведение",
        ),
        SettingsPage::Audio => (
            "Audio",
            "Manage sound and audio effects.",
            "audio sound звук",
        ),
        SettingsPage::Shortcuts => (
            "Shortcuts",
            "Keyboard shortcuts for Lane and the miniplayer.",
            "keyboard hotkeys search play pause escape горячие клавиши",
        ),
        SettingsPage::Appearance => (
            "Appearance",
            "Choose the overall appearance of the app.",
            "",
        ),
        SettingsPage::Overlay => (
            "Overlay",
            "Desktop overlay behavior, global shortcut and position settings.",
            "mini player always on top minimize overlay оверлей",
        ),
        SettingsPage::Youtube => (
            "YouTube",
            "YouTube account and library synchronization.",
            "sign in google import playback видео",
        ),
        SettingsPage::Yandex => (
            "Yandex Music",
            "Yandex Music account and playlist import.",
            "яндекс музыка импорт",
        ),
        SettingsPage::Spotify => (
            "Spotify",
            "Spotify account and playlist import.",
            "спотифай импорт",
        ),
        SettingsPage::Connect => (
            "Lane Connect",
            "Sync playback and themes across devices.",
            "devices sync remote устройства",
        ),
        SettingsPage::Discord => (
            "Discord RPC",
            "Show your listening activity in Discord.",
            "rich presence artwork timeline дискорд",
        ),
        SettingsPage::Profile => (
            "Profile",
            "Manage your Lane account and privacy.",
            "avatar name email biography statistics public sign out privacy sync профиль приватность аккаунт",
        ),
        SettingsPage::Storage => (
            "Cache & Storage",
            "Manage local music, downloads and cache.",
            "disk folder files offline cache storage хранилище кэш загрузки",
        ),
        SettingsPage::About => (
            "About",
            "Version and information about Lane.",
            "updates version Telegram support GitHub о приложении обновления поддержка",
        ),
    }
}

fn groups(query: &str, has_shortcuts: bool) -> Vec<SettingsGroup> {
    let query = query.trim().to_lowercase();
    GROUPS
        .iter()
        .filter_map(|(group, pages)| {
            let tabs: Vec<_> = pages
                .iter()
                .copied()
                .filter_map(|page| {
                    let (title, description, keywords) = tab(page);
                    let entries = match page {
                        SettingsPage::Playback => PLAYBACK,
                        SettingsPage::Appearance => APPEARANCE,
                        SettingsPage::Overlay => OVERLAY,
                        SettingsPage::Storage => STORAGE,
                        _ => &[],
                    };
                    (matches(&query, &[title, description, keywords])
                        || entries.iter().any(|&(_, title, description, keywords)| {
                            matches(&query, &[title, description, keywords])
                        })
                        || page == SettingsPage::Shortcuts
                            && (matches(&query, VOLUME_KEYS) || has_shortcuts)
                        || page == SettingsPage::Audio
                            && [
                                QUALITY_SEARCH,
                                AUDIO_VOLUME,
                                AUDIO_EFFECTS,
                                AUDIO_DIAGNOSTICS,
                            ]
                            .iter()
                            .any(|terms| matches(&query, terms)))
                    .then(|| SettingsTab {
                        page,
                        title: title.into(),
                    })
                })
                .collect();
            (!tabs.is_empty()).then(|| SettingsGroup {
                title: (*group).into(),
                tabs: model(tabs),
            })
        })
        .collect()
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

fn search(settings: &Settings, prefs: &Preferences, text: &str) {
    let query = text.trim().to_lowercase();
    let shortcuts = shortcut_entries(ShortcutScope::Main, prefs, &query);
    let overlay = shortcut_entries(ShortcutScope::Overlay, prefs, &query);
    let system = shortcut_entries(ShortcutScope::System, prefs, &query);
    let show_system = matches(
        &query,
        &["Global shortcuts", "System-wide", "Глобальные клавиши"],
    ) || !system.is_empty();
    let groups = groups(
        text,
        !shortcuts.is_empty() || !overlay.is_empty() || show_system,
    );
    settings.set_query(text.into());
    settings.set_playback_entries(model(matching_entries(PLAYBACK, &query)));
    settings.set_overlay_entries(model(matching_entries(OVERLAY, &query)));
    settings.set_storage_entries(model(matching_entries(STORAGE, &query)));
    let appearance = matching_entries(APPEARANCE, &query);
    settings.set_theme_entries(model(
        appearance
            .iter()
            .filter(|row| matches!(row.id, SettingId::Theme | SettingId::Sidebar))
            .cloned()
            .collect(),
    ));
    settings.set_show_custom_color(
        appearance
            .iter()
            .any(|row| row.id == SettingId::CustomColor),
    );
    settings.set_library_entries(model(
        appearance
            .into_iter()
            .filter(|row| {
                !matches!(
                    row.id,
                    SettingId::Theme | SettingId::Sidebar | SettingId::CustomColor
                )
            })
            .collect(),
    ));
    settings.set_shortcut_entries(model(shortcuts));
    settings.set_overlay_keys(model(overlay));
    settings.set_global_entries(model(system));
    settings.set_show_global_keys(show_system);
    settings.set_show_volume_keys(matches(&query, VOLUME_KEYS));
    let all_audio = matches(&query, &["Audio", "Sound", "Звук"]);
    settings.set_show_quality(all_audio || matches(&query, QUALITY_SEARCH));
    settings.set_show_audio_volume(all_audio || matches(&query, AUDIO_VOLUME));
    settings.set_show_audio_effects(all_audio || matches(&query, AUDIO_EFFECTS));
    settings.set_show_diagnostics(all_audio || matches(&query, AUDIO_DIAGNOSTICS));
    settings.set_searching(!query.is_empty());
    if let Some(first) = groups.first().and_then(|group| group.tabs.row_data(0)) {
        let selected = settings.get_page();
        if !groups
            .iter()
            .any(|group| group.tabs.iter().any(|tab| tab.page == selected))
        {
            settings.invoke_select_page(first.page);
        }
    }
    settings.set_groups(model(groups));
}

pub(super) fn publish(ui: &MainWindow, prefs: &Preferences) {
    let settings = ui.global::<Settings>();
    settings.set_autoplay(prefs.autoplay_similar);
    settings.set_resume(prefs.default_playback_context == DefaultPlaybackContext::Resume);
    settings.set_pause_on_device_change(prefs.pause_on_device_change);
    settings.set_quality(
        QUALITY_LABELS
            .iter()
            .position(|(quality, _)| *quality == prefs.audio_quality)
            .unwrap_or(2) as i32,
    );
    settings.set_show_liked(prefs.show_liked_collection);
    settings.set_show_local(prefs.show_local_collection);
    settings.set_remember_category(prefs.remember_library_category);
    settings.set_remember_layout(prefs.remember_library_layout);
    settings.set_volume_step(match prefs.volume_shortcut_step {
        step @ (1 | 2 | 5 | 10) => i32::from(step),
        _ => 5,
    });
    settings.set_volume_repeats(prefs.volume_shortcut_repeats);
    let theme = THEMES
        .iter()
        .position(|&(id, _)| id == prefs.theme_preset)
        .unwrap_or(0) as i32;
    ui.global::<Theme>().set_preset(theme);
    let color = parse_color(&prefs.custom_color).unwrap_or(0x9288ad);
    ui.global::<Theme>()
        .set_custom_seed(slint::Color::from_rgb_u8(
            (color >> 16) as u8,
            (color >> 8) as u8,
            color as u8,
        ));
    settings.set_custom_color(format!("#{color:06X}").into());
    settings.set_overlay_enabled(prefs.overlay.enabled);
    settings.set_overlay_position(prefs.overlay.position.clamp(0, 2));
    settings.set_overlay_topmost(prefs.overlay.topmost);
    settings.set_overlay_auto_show(prefs.overlay.auto_show);
    settings.set_cache_limit(
        (crate::desktop::cache_limit_bytes(prefs.audio_cache_limit_gb) >> 30) as i32,
    );
    settings.set_theme(theme);
    settings.set_recording(Action::None);
    settings.set_shortcut_message("".into());
    settings.set_global_enabled(prefs.global_shortcuts_enabled);
    let query = settings.get_query().trim().to_lowercase();
    settings.set_shortcut_entries(model(shortcut_entries(ShortcutScope::Main, prefs, &query)));
    settings.set_overlay_keys(model(shortcut_entries(
        ShortcutScope::Overlay,
        prefs,
        &query,
    )));
    settings.set_global_entries(model(shortcut_entries(
        ShortcutScope::System,
        prefs,
        &query,
    )));
}

#[derive(Clone, Copy)]
enum StorageAction {
    Refresh,
    Clear,
    Limit(u8),
}

struct StorageUsage {
    local: (usize, u64),
    cache: Option<(usize, u64)>,
}

struct StorageJob {
    owner: Option<String>,
    result: Receiver<std::io::Result<StorageUsage>>,
}

pub(super) fn install_storage(ui: &MainWindow, state: Rc<RefCell<State>>) -> Timer {
    let task = Rc::new(RefCell::new(None::<StorageJob>));
    let settings = ui.global::<Settings>();
    settings.on_clear_cache({
        let weak = ui.as_weak();
        let state = state.clone();
        let task = task.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                start_storage_job(
                    &ui.global::<Settings>(),
                    &mut state.borrow_mut(),
                    &mut task.borrow_mut(),
                    StorageAction::Clear,
                );
            }
        }
    });
    settings.on_set_cache_limit({
        let weak = ui.as_weak();
        let state = state.clone();
        let task = task.clone();
        move |limit| {
            if let Some(ui) = weak.upgrade()
                && matches!(limit, 0 | 1 | 3 | 10)
            {
                start_storage_job(
                    &ui.global::<Settings>(),
                    &mut state.borrow_mut(),
                    &mut task.borrow_mut(),
                    StorageAction::Limit(limit as u8),
                );
            }
        }
    });

    let weak = ui.as_weak();
    let mut last_update = None;
    let mut displayed_owner = None;
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(300), move || {
        let Some(ui) = weak.upgrade() else { return };
        let settings = ui.global::<Settings>();
        let mut state = state.borrow_mut();
        let owner = state.desktop.account_owner();
        let mut task = task.borrow_mut();
        if displayed_owner.as_deref() != owner {
            displayed_owner = owner.map(str::to_owned);
            settings.set_cache_usage("".into());
            settings.set_cache_has_files(false);
            last_update = None;
        }
        settings.set_cache_available(state.desktop.audio_cache.is_some());
        if let Some(job) = task.as_ref() {
            let result = match job.result.try_recv() {
                Ok(result) => result.ok(),
                Err(TryRecvError::Disconnected) => None,
                Err(TryRecvError::Empty) => return,
            };
            if job.owner.as_deref() == owner {
                if let Some(usage) = result {
                    settings.set_local_usage(
                        format!("{} tracks · {}", usage.local.0, format_bytes(usage.local.1))
                            .into(),
                    );
                    settings.set_cache_usage(
                        usage
                            .cache
                            .map_or_else(String::new, |(count, bytes)| {
                                format!("{count} cached files · {}", format_bytes(bytes))
                            })
                            .into(),
                    );
                    settings.set_cache_has_files(usage.cache.is_some_and(|(count, _)| count > 0));
                } else {
                    settings.set_cache_usage("Could not read or update the audio cache.".into());
                    settings.set_cache_has_files(false);
                }
                last_update = Some(Instant::now());
            }
            *task = None;
            settings.set_cache_busy(false);
        }
        if ui.global::<crate::Shell>().get_settings_open()
            && settings.get_page() == SettingsPage::Storage
        {
            if last_update.is_none_or(|last| last.elapsed() >= Duration::from_secs(10)) {
                start_storage_job(&settings, &mut state, &mut task, StorageAction::Refresh);
            }
        } else {
            last_update = None;
        }
    });
    timer
}

fn start_storage_job(
    settings: &Settings,
    state: &mut State,
    task: &mut Option<StorageJob>,
    action: StorageAction,
) {
    if task.is_some() {
        return;
    }
    let cache = state.desktop.audio_cache.clone();
    if !matches!(action, StorageAction::Refresh) && cache.is_none() {
        return;
    }
    let owner = state.desktop.account_owner().map(str::to_owned);
    let (send, result) = mpsc::sync_channel(1);
    let worker = std::thread::Builder::new()
        .name("lane-storage-settings".into())
        .spawn(move || {
            let usage = (|| {
                let cache = if let Some(cache) = cache {
                    match action {
                        StorageAction::Refresh => {}
                        StorageAction::Clear => cache.clear()?,
                        StorageAction::Limit(limit) => {
                            cache.set_limit(crate::desktop::cache_limit_bytes(limit));
                            cache.enforce_limit()?;
                        }
                    }
                    Some(cache.usage()?)
                } else {
                    None
                };
                let local = crate::local_media::root()
                    .map_or_else(Vec::new, |root| lane_platform::local_media::records(&root));
                Ok(StorageUsage {
                    local: (local.len(), local.iter().map(|record| record.size).sum()),
                    cache,
                })
            })();
            let _ = send.send(usage);
        });
    if worker.is_err() {
        return;
    }
    if let StorageAction::Limit(limit) = action {
        state.desktop.player.preferences.audio_cache_limit_gb = limit;
        settings.set_cache_limit(i32::from(limit));
    }
    settings.set_cache_busy(true);
    *task = Some(StorageJob { owner, result });
}

fn format_bytes(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;
    if bytes >= MIB * 1024 {
        format!("{:.1} GB", bytes as f64 / (MIB * 1024) as f64)
    } else if bytes >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB as f64)
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn parse_color(value: &str) -> Option<u32> {
    let color = value.trim().strip_prefix('#')?;
    (color.len() == 6 && color.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(color, 16).ok())
        .flatten()
}

pub(super) fn restore_library(ui: &MainWindow, state: &State) {
    let prefs = &state.desktop.player.preferences;
    let app = ui.global::<App>();
    app.set_library_tab(if prefs.remember_library_category {
        prefs.library_category.clamp(0, 3)
    } else {
        0
    });
    app.set_library_list(prefs.remember_library_layout && prefs.library_list_layout);
    crate::collections::library_rows(ui, state);
}

pub(super) fn install(ui: &MainWindow, state: Rc<RefCell<State>>) {
    let settings = ui.global::<Settings>();
    settings.set_macos(cfg!(target_os = "macos"));
    settings.set_themes(model(
        THEMES.iter().map(|&(_, label)| label.into()).collect(),
    ));
    settings.set_quality_modes(model(
        QUALITY_LABELS
            .iter()
            .map(|&(_, label)| label.into())
            .collect(),
    ));
    settings.set_version(
        if env!("CARGO_PKG_VERSION") == "0.0.0" {
            "Development build"
        } else {
            concat!("Lane Native · ", env!("CARGO_PKG_VERSION"))
        }
        .into(),
    );
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    {
        settings.set_about_links_available(true);
        settings.on_open_about_link({
            let weak = ui.as_weak();
            move |link| {
                let url = match link {
                    0 => "https://t.me/therikky_ls",
                    1 => "https://discord.gg/D5saRWxcUx",
                    2 => "https://github.com/therikky-lk/lanes-app",
                    _ => return,
                };
                let weak = weak.clone();
                let _ = std::thread::Builder::new().name("lane-about-link".into()).spawn(move || {
                    if webbrowser::open(url).is_err() {
                        let _ = weak.upgrade_in_event_loop(|ui| {
                            ui.global::<Settings>().set_about_message("Could not open the link.".into());
                        });
                    }
                });
            }
        });
    }
    settings.on_select_page({
        let weak = ui.as_weak();
        move |page| {
            if let Some(ui) = weak.upgrade() {
                let settings = ui.global::<Settings>();
                settings.set_recording(Action::None);
                settings.set_shortcut_message("".into());
                let (title, description, _) = tab(page);
                settings.set_title(title.into());
                settings.set_description(description.into());
                settings.set_page(page);
            }
        }
    });
    settings.on_search({
        let weak = ui.as_weak();
        let state = state.clone();
        move |text| {
            if let Some(ui) = weak.upgrade() {
                let settings = ui.global::<Settings>();
                settings.set_recording(Action::None);
                settings.set_shortcut_message("".into());
                search(
                    &settings,
                    &state.borrow().desktop.player.preferences,
                    text.as_str(),
                );
            }
        }
    });
    settings.invoke_select_page(SettingsPage::Playback);
    search(&settings, &state.borrow().desktop.player.preferences, "");
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    install_diagnostics(ui, state.clone());

    settings.on_find_shortcut({
        let state = state.clone();
        move |scope, key, modifiers| {
            find_shortcut(
                scope,
                &ShortcutBinding {
                    key: key.to_lowercase(),
                    modifiers,
                },
                &state.borrow().desktop.player.preferences,
            )
        }
    });
    settings.on_bind_shortcut({
        let weak = ui.as_weak();
        let state = state.clone();
        move |scope, action, key, modifiers| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(shortcut) = scope
                .definitions()
                .iter()
                .find(|row| row.action == action && action != Action::Back)
            else {
                return;
            };
            let Some(code) = key.chars().next().filter(|_| key.chars().count() == 1) else {
                return;
            };
            if !(code.is_alphanumeric()
                || code.is_ascii_punctuation()
                || code == ' '
                || [
                    Key::LeftArrow,
                    Key::RightArrow,
                    Key::UpArrow,
                    Key::DownArrow,
                ]
                .map(char::from)
                .contains(&code)
                || function_keys().contains(&code))
            {
                return;
            }
            if scope != ShortcutScope::Overlay
                && modifiers == (CONTROL | SHIFT)
                && matches!(code, 'v' | 'V')
            {
                ui.global::<Settings>()
                    .set_shortcut_message("This shortcut is reserved.".into());
                return;
            }
            let binding = ShortcutBinding {
                key: key.to_lowercase(),
                modifiers,
            };
            if scope == ShortcutScope::System
                && !ui
                    .global::<Settings>()
                    .invoke_supported_global_key(binding.key.as_str().into(), modifiers)
            {
                ui.global::<Settings>()
                    .set_shortcut_message("Use a supported key with at least one modifier.".into());
                return;
            }
            update_shortcut(
                &ui,
                &mut state.borrow_mut().desktop.player.preferences,
                scope,
                shortcut,
                binding,
            );
        }
    });
    settings.on_reset_shortcut({
        let weak = ui.as_weak();
        let state = state.clone();
        move |scope, action| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(shortcut) = scope
                .definitions()
                .iter()
                .find(|row| row.action == action && action != Action::Back)
            else {
                return;
            };
            update_shortcut(
                &ui,
                &mut state.borrow_mut().desktop.player.preferences,
                scope,
                shortcut,
                shortcut.default_binding(),
            );
        }
    });
    settings.on_reset_shortcut_section({
        let weak = ui.as_weak();
        let state = state.clone();
        move |scope| {
            let Some(ui) = weak.upgrade() else { return };
            let settings = ui.global::<Settings>();
            let mut state = state.borrow_mut();
            let prefs = &mut state.desktop.player.preferences;
            scope.bindings_mut(prefs).clear();
            settings.set_recording(Action::None);
            let message = match scope {
                ShortcutScope::Main => "Main window shortcuts restored.",
                ShortcutScope::Overlay => "Miniplayer shortcuts restored.",
                ShortcutScope::System => "Global shortcuts restored.",
            };
            settings.set_shortcut_message(message.into());
            search(&settings, prefs, &settings.get_query());
        }
    });

    settings.on_set_toggle({
        let weak = ui.as_weak();
        let state = state.clone();
        move |setting, value| {
            let Some(ui) = weak.upgrade() else { return };
            let app = ui.global::<App>();
            let mut state = state.borrow_mut();
            let prefs = &mut state.desktop.player.preferences;
            match setting {
                crate::SettingsToggle::Autoplay => prefs.autoplay_similar = value,
                crate::SettingsToggle::PauseOnDeviceChange => prefs.pause_on_device_change = value,
                crate::SettingsToggle::Resume => {
                    prefs.default_playback_context = if value {
                        DefaultPlaybackContext::Resume
                    } else {
                        DefaultPlaybackContext::Empty
                    }
                }
                crate::SettingsToggle::Liked => prefs.show_liked_collection = value,
                crate::SettingsToggle::Local => prefs.show_local_collection = value,
                crate::SettingsToggle::RememberCategory => {
                    prefs.remember_library_category = value;
                    prefs.library_category = if value { app.get_library_tab() } else { 0 };
                }
                crate::SettingsToggle::RememberLayout => {
                    prefs.remember_library_layout = value;
                    prefs.library_list_layout = value && app.get_library_list();
                }
                crate::SettingsToggle::VolumeRepeats => prefs.volume_shortcut_repeats = value,
                crate::SettingsToggle::OverlayEnabled => prefs.overlay.enabled = value,
                crate::SettingsToggle::OverlayTopmost => prefs.overlay.topmost = value,
                crate::SettingsToggle::OverlayAutoShow => prefs.overlay.auto_show = value,
                crate::SettingsToggle::GlobalShortcuts => prefs.global_shortcuts_enabled = value,
            }
            publish(&ui, prefs);
            if matches!(
                setting,
                crate::SettingsToggle::Liked | crate::SettingsToggle::Local
            ) {
                crate::collections::library_rows(&ui, &state);
            }
        }
    });
    settings.on_set_volume_step({
        let weak = ui.as_weak();
        let state = state.clone();
        move |step| {
            let Some(ui) = weak.upgrade() else { return };
            if matches!(step, 1 | 2 | 5 | 10) {
                let mut state = state.borrow_mut();
                let prefs = &mut state.desktop.player.preferences;
                prefs.volume_shortcut_step = step as u8;
                publish(&ui, prefs);
            }
        }
    });
    settings.on_set_quality({
        let weak = ui.as_weak();
        let state = state.clone();
        move |index| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(&(quality, _)) = QUALITY_LABELS.get(index as usize) else {
                return;
            };
            state.borrow_mut().desktop.player.preferences.audio_quality = quality;
            ui.global::<Settings>().set_quality(index);
        }
    });
    settings.on_set_theme({
        let weak = ui.as_weak();
        let state = state.clone();
        move |index| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(&(id, _)) = THEMES.get(index as usize) else {
                return;
            };
            let mut state = state.borrow_mut();
            let prefs = &mut state.desktop.player.preferences;
            prefs.theme_preset = id.into();
            publish(&ui, prefs);
        }
    });
    settings.on_set_custom_color({
        let weak = ui.as_weak();
        let state = state.clone();
        move |value| {
            let Some(ui) = weak.upgrade() else {
                return false;
            };
            let Some(color) = parse_color(&value) else {
                return false;
            };
            let mut state = state.borrow_mut();
            let prefs = &mut state.desktop.player.preferences;
            prefs.custom_color = format!("#{color:06x}");
            publish(&ui, prefs);
            true
        }
    });
    settings.on_set_overlay_position({
        let weak = ui.as_weak();
        let state = state.clone();
        move |position| {
            let Some(ui) = weak.upgrade() else { return };
            if (0..=2).contains(&position) {
                state
                    .borrow_mut()
                    .desktop
                    .player
                    .preferences
                    .overlay
                    .position = position;
                ui.global::<Settings>().set_overlay_position(position);
            }
        }
    });
    settings.on_save_library_display(move |category, list| {
        let mut state = state.borrow_mut();
        let prefs = &mut state.desktop.player.preferences;
        if prefs.remember_library_category {
            prefs.library_category = category.clamp(0, 3);
        }
        if prefs.remember_library_layout {
            prefs.library_list_layout = list;
        }
    });
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn install_diagnostics(ui: &MainWindow, state: Rc<RefCell<State>>) {
    let settings = ui.global::<Settings>();
    let weak = ui.as_weak();
    settings.set_diagnostics_available(true);
    settings.on_run_diagnostics({
        let weak = weak.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let settings = ui.global::<Settings>();
            if settings.get_diagnostics_busy() {
                return;
            }
            let Some(catalog) = state.borrow().catalog.clone() else {
                settings.set_diagnostics_message("Network access is disabled.".into());
                return;
            };
            settings.set_diagnostics_busy(true);
            settings.set_diagnostics_report("".into());
            settings.set_diagnostics_message("Checking public services…".into());
            settings.set_can_export_diagnostics(false);
            let weak = ui.as_weak();
            let result = std::thread::Builder::new()
                .name("lane-connectivity-checks".into())
                .spawn(move || {
                    let result = catalog.check_connectivity();
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        let settings = ui.global::<Settings>();
                        settings.set_diagnostics_busy(false);
                        match result {
                            Ok(checks) => {
                                let report = checks
                                    .iter()
                                    .map(|check| {
                                        let status = check.http_status.map_or_else(
                                            || check.result.replace('_', " "),
                                            |status| format!("HTTP {status}"),
                                        );
                                        format!(
                                            "{} · {status} · {} ms",
                                            check.service, check.elapsed_ms
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                let reachable =
                                    checks.iter().filter(|check| check.reachable).count();
                                settings.set_diagnostics_message(
                                    format!("{reachable} of {} checks passed.", checks.len())
                                        .into(),
                                );
                                settings.set_diagnostics_report(report.into());
                                settings.set_diagnostics_json(
                                    serde_json::json!({
                                        "platform": std::env::consts::OS,
                                        "version": env!("CARGO_PKG_VERSION"),
                                        "checks": checks,
                                    })
                                    .to_string()
                                    .into(),
                                );
                                settings.set_can_export_diagnostics(true);
                            }
                            Err(error) => settings.set_diagnostics_message(error.into()),
                        }
                    });
                });
            if result.is_err() {
                settings.set_diagnostics_busy(false);
                settings.set_diagnostics_message("Could not start connectivity checks.".into());
            }
        }
    });
    settings.on_export_diagnostics(move || {
        let Some(ui) = weak.upgrade() else { return };
        let settings = ui.global::<Settings>();
        if !settings.get_can_export_diagnostics() {
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("JSON report", &["json"])
            .set_file_name("lane-connectivity.json")
            .save_file()
        else {
            return;
        };
        use std::io::Write;
        let result = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .and_then(|mut file| file.write_all(settings.get_diagnostics_json().as_bytes()));
        settings.set_diagnostics_message(if result.is_ok() {
            "Connectivity report saved.".into()
        } else {
            "Could not save report. Choose a new filename.".into()
        });
    });
}

fn update_shortcut(
    ui: &MainWindow,
    prefs: &mut Preferences,
    scope: ShortcutScope,
    shortcut: &Shortcut,
    binding: ShortcutBinding,
) {
    let settings = ui.global::<Settings>();
    let conflicting = [ShortcutScope::Main, ShortcutScope::Overlay, ShortcutScope::System]
        .into_iter()
        .filter(|&other_scope| {
            other_scope == scope
                || prefs.global_shortcuts_enabled
                    && (scope == ShortcutScope::System || other_scope == ShortcutScope::System)
        })
        .find_map(|other_scope| {
            other_scope.definitions().iter().find(|other| {
                (other_scope != scope || other.action != shortcut.action)
                    && other.effective_binding(other_scope, prefs) == binding
            })
        });
    if let Some(other) = conflicting {
        settings.set_shortcut_message(format!("Already assigned to {}.", other.title).into());
        return;
    }
    let bindings = scope.bindings_mut(prefs);
    if binding == shortcut.default_binding() {
        bindings.remove(shortcut.id);
    } else {
        bindings.insert(shortcut.id.into(), binding);
    }
    settings.set_recording(Action::None);
    settings.set_shortcut_message("".into());
    search(&settings, prefs, &settings.get_query());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_keeps_reference_group_order_and_matches_russian_keywords() {
        assert_eq!(
            groups(" ", true)
                .iter()
                .map(|group| group.tabs.row_count())
                .collect::<Vec<_>>(),
            [3, 2, 5, 3]
        );
        let matched = groups("  ЭКВАЛАЙЗЕР  ", false);
        assert_eq!(matched.len(), 1);
        assert_eq!(
            matched[0].tabs.row_data(0).unwrap().page,
            SettingsPage::Audio
        );
        assert!(groups("no matching setting", false).is_empty());
    }

    #[test]
    fn search_matches_individual_controls_and_hides_other_rows() {
        let rows = matching_entries(PLAYBACK, "двойной клик");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, SettingId::TrackClick);
        assert_eq!(matching_entries(APPEARANCE, "overall appearance").len(), 1);
        assert_eq!(matching_entries(APPEARANCE, "remember").len(), 2);
        assert!(matching_entries(APPEARANCE, "youtube").is_empty());
    }
}
