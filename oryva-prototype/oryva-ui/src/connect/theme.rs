use oryva_core::player_state::Preferences;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Theme {
    sync_enabled: bool,
    pub preference_version: u64,
    theme_version: u64,
    preset: String,
    #[serde(default)]
    custom_color: String,
}

impl From<&Preferences> for Theme {
    fn from(p: &Preferences) -> Self {
        Self {
            sync_enabled: p.sync_theme,
            // Legacy profiles have no clocks. Keep an existing opt-in, but
            // never give it priority over a timestamped choice on another peer.
            preference_version: p.theme_preference_version.max(u64::from(p.sync_theme)),
            theme_version: p.theme_version,
            preset: p.theme_preset.clone(),
            custom_color: p.custom_color.clone(),
        }
    }
}

impl Theme {
    pub fn matches(&self, p: &Preferences) -> bool {
        self.preference_version == p.theme_preference_version.max(u64::from(p.sync_theme))
            && self.theme_version == p.theme_version
            && self.sync_enabled == p.sync_theme
            && self.preset == p.theme_preset
            && self.custom_color == p.custom_color
    }
}

// Electron shared/theme/themePreferences.ts: disabling wins preference ties;
// a newer color must never implicitly undo a more recent opt-out.
pub(super) fn merge(p: &mut Preferences, value: &Value) -> bool {
    let Ok(other) = serde_json::from_value::<Theme>(value.clone()) else {
        return false;
    };
    if other.preference_version.max(other.theme_version) > super::now() + 60_000
        || (other.preset != "liquid-glass" && crate::settings::theme_index(&other.preset).is_none())
    {
        return false;
    }
    let old = Theme::from(&*p);
    if other.preference_version > old.preference_version
        || (other.preference_version == old.preference_version && !other.sync_enabled)
    {
        p.sync_theme = other.sync_enabled;
        p.theme_preference_version = other.preference_version;
    }
    if p.sync_theme
        && other.sync_enabled
        && (other.theme_version, &other.preset) > (p.theme_version, &p.theme_preset)
    {
        if other.preset == "custom" {
            let color = other.custom_color;
            p.custom_color = if color.len() == 7
                && color.starts_with('#')
                && color[1..].bytes().all(|c| c.is_ascii_hexdigit())
            {
                color.to_ascii_lowercase()
            } else {
                "#9288ad".into()
            };
        }
        // Desktop displays the mobile-only glass preset as Dark. Preserve
        // the actual wire value so reconnect does not change the phone.
        p.theme_preset = other.preset;
        p.theme_version = other.theme_version;
    }
    !old.matches(p)
}

#[test]
fn theme_clocks_survive_restart_and_resolve_independently() {
    use serde_json::json;
    let mut prefs = Preferences::default();
    let mut message = json!({"syncEnabled":true, "preferenceVersion":10,
        "themeVersion":20, "preset":"custom", "customColor":"#AB76FF"});
    assert!(merge(&mut prefs, &message));
    assert!(prefs.sync_theme);
    assert_eq!(prefs.custom_color, "#ab76ff");
    let mut prefs: Preferences =
        serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
    assert!(!merge(&mut prefs, &message));
    assert_eq!(serde_json::to_value(Theme::from(&prefs)).unwrap()["themeVersion"], 20);
    message["syncEnabled"] = json!(false);
    message["themeVersion"] = json!(12);
    assert!(merge(&mut prefs, &message));
    assert!(!prefs.sync_theme);
    message["syncEnabled"] = json!(true);
    message["themeVersion"] = json!(30);
    message["preset"] = json!("light");
    assert!(!merge(&mut prefs, &message));
    assert_eq!(prefs.theme_preset, "custom");
    message["preferenceVersion"] = json!(11);
    assert!(merge(&mut prefs, &message));
    assert_eq!(prefs.theme_preset, "light");
    message["preferenceVersion"] = json!(u64::MAX);
    assert!(!merge(&mut prefs, &message));
    message["preferenceVersion"] = json!(12);
    message["themeVersion"] = json!(31);
    message["preset"] = json!("liquid-glass");
    assert!(merge(&mut prefs, &message));
    assert_eq!(Theme::from(&prefs).preset, "liquid-glass");
}
