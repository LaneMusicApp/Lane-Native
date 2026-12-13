//! Device preference, like Electron's localStorage: available before sign-in.
use crate::{Language, MainWindow, desktop::profile_dir};
use icu_locale_core::Locale;
use icu_plurals::{PluralCategory, PluralRules};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{collections::HashMap, fs, sync::LazyLock};

// Lane e88f753: options.tsx order, locale names, then English msgid + translations.
const COPY: &str = include_str!("../assets/interface.tsv");
static ROWS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    COPY.lines()
        .skip(2)
        .filter_map(|line| Some((line.split_once('\t')?.0, line)))
        .collect()
});

fn index(code: &str) -> Option<usize> {
    // A manually selected novelty locale must survive reopening the app.
    let normalized = code.to_ascii_lowercase();
    if let Some(i) = COPY.lines().next()?.split('\t').position(|key| key == normalized.as_str()) {
        return Some(i);
    }
    let code = code.split(['-', '_', '.']).next()?.to_ascii_lowercase();
    let code = if code == "ua" { "uk" } else { &code };
    COPY.lines().next()?.split('\t').position(|key| key == code)
}

pub(super) fn lookup(index: usize, source: &str) -> &str {
    ROWS.get(source)
        .and_then(|line| line.split('\t').nth(index))
        .unwrap_or(source)
}

pub(super) fn matches(source: &str, query: &str) -> bool {
    !source.is_empty()
        && ROWS.get(source).is_some_and(|row| {
            row.split('\t')
                .any(|text| text.to_lowercase().contains(query))
        })
}

// common.{songs,tracks}_{one,few,many,other}, including number-last locales.
const COUNTS: &str = include_str!("../assets/song-counts.tsv");
fn media_count(language: usize, count: i32, tracks: bool) -> SharedString {
    let row = COUNTS
        .lines()
        .nth(language)
        .unwrap_or_else(|| COUNTS.lines().next().unwrap());
    let mut fields = row.split('\t');
    let code = fields.next().unwrap();
    let locale = if code == "ru-x-flip" { "ru" } else { code }.parse::<Locale>().unwrap();
    let category = PluralRules::try_new_cardinal(locale.into())
        .map(|rules| rules.category_for(count))
        .unwrap_or(PluralCategory::Other);
    let column = match category {
        PluralCategory::One => 0,
        PluralCategory::Few => 1,
        PluralCategory::Many => 2,
        _ => 3,
    };
    fields
        .nth(if tracks { column + 4 } else { column })
        .unwrap()
        .replace("{count}", &count.to_string())
        .into()
}

pub(super) fn install(ui: &MainWindow) {
    let path = profile_dir().ok().map(|dir| dir.join("locale"));
    let selected = path
        .as_ref()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|code| index(code.trim()))
        .or_else(|| sys_locale::get_locales().find_map(|code| index(&code)))
        .unwrap_or(0);
    let language = ui.global::<Language>();
    language.on_song_count(|i, count| media_count(i as usize, count, false));
    language.on_track_count(|i, count| media_count(i as usize, count, true));
    language.on_translate(|i, source, argument| {
        let text = lookup(i as usize, &source);
        if argument.is_empty() {
            return text.into();
        }
        // Never interpret placeholders inside an address or search query.
        let token = ["{step}", "{seconds}", "{email}", "{query}", "{size}", "{count}", "{name}"]
            .into_iter()
            .find(|token| source.contains(token));
        match token {
            Some(key) => text.replace("{total}", "2").replace(key, &argument).into(),
            None => text.into(),
        }
    });
    let names = COPY
        .lines()
        .nth(1)
        .unwrap()
        .split('\t')
        .map(SharedString::from)
        .collect::<Vec<_>>();
    language.set_names(ModelRc::new(VecModel::from(names)));
    language.set_selected(selected as i32);
    let weak = ui.as_weak();
    language.on_select(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(code) = COPY.lines().next().unwrap().split('\t').nth(i as usize) else {
            return;
        };
        ui.global::<Language>().set_selected(i);
        let app = ui.global::<crate::App>();
        if app.get_page() == 3 && !app.get_library_query().is_empty() {
            app.invoke_filter_library();
        }
        if let Some(path) = &path {
            if let Some(dir) = path.parent() {
                let _ = fs::create_dir_all(dir).and_then(|_| fs::write(path, code));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_order_fallback_and_interpolation_are_consistent() {
        assert_eq!(index("pt_BR.UTF-8"), index("pt-BR"));
        assert_eq!(index("ua"), index("uk"));
        assert_eq!(index("unknown"), None);
        assert_eq!(lookup(index("ru").unwrap(), "Language"), "Язык");
        let flip = index("ru-x-flip").unwrap();
        assert_eq!(flip, 17);
        assert_ne!(lookup(flip, "Your music, your way"), lookup(index("ru").unwrap(), "Your music, your way"));
        assert_eq!(lookup(99, "Language"), "Language");
        for row in COPY.lines().skip(1) {
            let source = row.split('\t').next().unwrap();
            assert_eq!(row.split('\t').count(), 18, "{source}");
            for value in row.split('\t') {
                assert!(!value.is_empty());
                for token in ["{email}", "{step}", "{total}", "{seconds}", "{query}", "{size}"] {
                    assert_eq!(source.contains(token), value.contains(token), "{value}");
                }
            }
        }
    }

    #[test]
    fn song_counts_use_the_reference_cardinal_forms() {
        assert_eq!(COUNTS.lines().count(), 18);
        for (i, row) in COUNTS.lines().enumerate() {
            assert_eq!(index(row.split('\t').next().unwrap()), Some(i));
            assert_eq!(row.split('\t').count(), 9);
            assert!(media_count(i, 100, false).contains("100"));
            assert!(media_count(i, 100, true).contains("100"));
        }
        let ru = index("ru").unwrap();
        assert_eq!(media_count(ru, 21, false), "21 песня");
        assert_eq!(media_count(ru, 22, false), "22 песни");
        assert_eq!(media_count(ru, 12, false), "12 песен");
        assert_eq!(media_count(ru, 0, true), "0 треков");
        assert_eq!(media_count(0, 0, false), "0 songs");
        let flip = index("ru-x-flip").unwrap();
        assert_eq!(media_count(flip, 21, false), "21 пęсня");
        assert_eq!(media_count(flip, 22, false), "22 пęснn");
        assert_eq!(media_count(flip, 12, false), "12 пęсęн");
    }
}
