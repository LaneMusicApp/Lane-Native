//! History projections. Retain the original playback events for day totals,
//! deduplicate only the tracks displayed inside a source folder.
use super::{App, HistoryDayRow, HistoryGroupRow, MainWindow, State};
use chrono::{DateTime, Days, Local, NaiveDate};
use lane_core::account::{HistoryContext, HistoryItem, Page};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Source {
    Track, Liked, Vibe, Playlist(String), Album(String), Mix(String), Country(String), Radio(String),
}

impl Source {
    fn from_context(context: Option<&HistoryContext>, known_mix: impl Fn(&str) -> bool) -> Self {
        let Some(c) = context else { return Self::Track };
        let id = c.id.as_deref().unwrap_or_default();
        match c.kind.as_str() {
            "playlist" | "library" if id == "likes" || id == "liked" => Self::Liked,
            "playlist" if id.starts_with("country-mix") || id.starts_with("lane-country-") => Self::Country(id.into()),
            "playlist" if id.starts_with("lane-mix-") || id.starts_with("daily-mix") || id.starts_with("mix-") || known_mix(id) => Self::Mix(id.into()),
            "playlist" if !id.is_empty() => Self::Playlist(id.into()),
            "album" if !id.is_empty() => Self::Album(id.into()),
            "radio" if id.starts_with("vibe") || id == "my-vibe" => Self::Vibe,
            "radio" => Self::Radio(id.into()),
            _ => Self::Track,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Track => "Just tracks", Self::Liked => "Liked Songs", Self::Vibe => "My Vibe",
            Self::Playlist(_) => "Playlist", Self::Album(_) => "Album", Self::Mix(_) => "Daily Mix",
            Self::Country(_) => "Country Mix", Self::Radio(_) => "Radio",
        }
    }

    fn context(&self) -> String {
        match self {
            Self::Liked => "likes".into(),
            Self::Vibe => "my-vibe".into(),
            Self::Playlist(id) | Self::Mix(id) | Self::Country(id) => format!("playlist:{id}"),
            Self::Album(id) => format!("album:{id}"),
            Self::Radio(id) if !id.is_empty() => format!("radio:{id}"),
            _ => "catalog-history".into(),
        }
    }

    fn title(&self, state: &State, track: usize) -> String {
        match self {
            Self::Playlist(id) => state.playlists.iter().find(|p| &p.id == id).map(|p| p.title.to_string()).or_else(|| state.saved_playlists.iter().find(|p| p.id.as_str() == id.as_str()).map(|p| p.title.to_string())),
            Self::Mix(id) => state.mixes.iter().find(|m| &m.id == id).map(|m| m.title.to_string()).or_else(|| id.rsplit('-').next().and_then(|n| n.parse::<u32>().ok()).filter(|n| *n > 0).map(|n| format!("Daily Mix {n}"))),
            Self::Album(_) => state.track(track).and_then(|t| t.album.as_ref()).map(|a| a.title.to_string()),
            Self::Radio(_) => state.track(track).map(|t| format!("Radio · {}", t.title)),
            Self::Country(id) => id.strip_prefix("country-mix-").or_else(|| id.strip_prefix("lane-country-")).map(|code| format!("Top 25 · {}", code.to_uppercase())),
            _ => None,
        }.filter(|title| !title.is_empty()).unwrap_or_else(|| self.label().into())
    }
}

#[derive(Clone)]
pub(super) struct Play {
    index: usize,
    at: DateTime<Local>,
    source: Source,
    played_ms: f64,
}

struct Group {
    source: Source,
    tracks: Vec<usize>,
    at: DateTime<Local>,
    from: DateTime<Local>,
}
impl Group {
    fn absorb(&mut self, other: Self) {
        for track in other.tracks {
            if !self.tracks.contains(&track) { self.tracks.push(track); }
        }
        self.from = self.from.min(other.from);
        self.at = self.at.max(other.at);
    }
    fn same_source(&self, other: &Self) -> bool {
        self.source != Source::Track && self.source == other.source
    }
}
struct Day {
    date: NaiveDate,
    groups: Vec<Group>,
    plays: usize,
    played_ms: f64,
}

fn merge_sessions(groups: &mut Vec<Group>) {
    let mut counts = HashMap::new();
    for g in groups.iter() { *counts.entry(g.source.clone()).or_insert(0usize) += 1; }
    loop {
        let mut merge = None;
        for i in 0..groups.len() {
            let a = &groups[i];
            if a.source == Source::Track { continue; }
            let mut j = i + 1;
            while j < groups.len() && !a.same_source(&groups[j])
                && (groups[j].source == Source::Track || (groups[j].tracks.len() == 1 && counts[&groups[j].source] <= 1)) {
                j += 1;
            }
            if j < groups.len() && a.same_source(&groups[j])
                && (i..j).all(|k| (groups[k].from - groups[k + 1].at).num_milliseconds() <= 30 * 60 * 1000) {
                merge = Some((i, j));
                break;
            }
        }
        let Some((i, j)) = merge else { break };
        let detours: Vec<_> = groups.drain(i + 1..=j).collect();
        for other in detours { groups[i].absorb(other); }
    }
}

fn group_history(mut plays: Vec<Play>) -> Vec<Day> {
    plays.sort_by(|a, b| b.at.cmp(&a.at));
    let mut days: Vec<Day> = Vec::new();
    for p in plays {
        let date = p.at.date_naive();
        if days.last().is_none_or(|d| d.date != date) {
            days.push(Day { date, groups: Vec::new(), plays: 0, played_ms: 0.0 });
        }
        let day = days.last_mut().unwrap();
        day.plays += 1;
        if p.played_ms.is_finite() { day.played_ms += p.played_ms.max(0.0); }
        let group = Group { source: p.source, tracks: vec![p.index], at: p.at, from: p.at };
        if let Some(last) = day.groups.last_mut().filter(|last| last.same_source(&group)) {
            last.absorb(group);
        } else {
            day.groups.push(group);
        }
    }
    for day in &mut days {
        merge_sessions(&mut day.groups);
        let mut consolidated: Vec<Group> = Vec::new();
        for group in day.groups.drain(..) {
            if let Some(prev) = consolidated.iter_mut().find(|prev| prev.source == group.source) {
                prev.absorb(group);
            } else {
                consolidated.push(group);
            }
        }
        day.groups = consolidated;
    }
    days
}

fn publish(ui: &MainWindow, state: &State, plays: Vec<Play>) {
    let today = Local::now().date_naive();
    let grouped = group_history(plays);
    let last = grouped.len().saturating_sub(1);
    let days: Vec<_> = grouped.into_iter().enumerate().map(|(index, day)| {
        let date = if day.date == today { "Today".into() }
            else if today.checked_sub_days(Days::new(1)) == Some(day.date) { "Yesterday".into() }
            else { day.date.format("%B %-d, %Y").to_string() };
        let minutes = (day.played_ms / 60_000.0).floor() as u64;
        let summary = if state.history_cursor.is_some() && index == last {
            "More plays may be available for this day".into()
        } else if minutes >= 60 {
            format!("{} plays · {}h {}m listened", day.plays, minutes / 60, minutes % 60)
        } else {
            format!("{} plays · {}m listened", day.plays, minutes)
        };
        let groups: Vec<_> = day.groups.into_iter().map(|group| {
            let first = group.tracks[0];
            let single = group.source == Source::Track && group.tracks.len() == 1;
            let title = if single { state.track_row(first).title.to_string() } else { group.source.title(state, first) };
            let source_kind = match &group.source { Source::Liked => 1, Source::Vibe => 2, Source::Track if !single => 3, _ => 0 };
            let rows: Vec<_> = group.tracks.into_iter().map(|i| state.track_row(i)).collect();
            let count = format!("{} {} played", rows.len(), if rows.len() == 1 { "song" } else { "songs" });
            let subtitle = if single { rows[0].artists.to_string() } else if matches!(&group.source, Source::Playlist(_) | Source::Album(_)) { format!("{} · {}", count, group.source.label()) } else { count };
            HistoryGroupRow {
                source_kind,
                title: title.into(),
                subtitle: subtitle.into(),
                time: group.at.format("%H:%M").to_string().into(),
                context: group.source.context().into(),
                tracks: ModelRc::new(VecModel::from(rows)),
            }
        }).collect();
        HistoryDayRow { date: date.into(), summary: summary.into(), groups: ModelRc::new(VecModel::from(groups)) }
    }).collect();
    ui.global::<App>().set_history_days(ModelRc::new(VecModel::from(days)));
}

pub(super) fn publish_account(ui: &MainWindow, state: &mut State, page: Page<HistoryItem>, append: bool) {
    if !append {
        state.history_plays.clear();
        state.history_seen.clear();
    }
    let mut records = Vec::new();
    let mut tracks = Vec::new();
    for item in page.items {
        if !state.history_seen.insert(item.id) { continue; }
        let Ok(at) = DateTime::parse_from_rfc3339(&item.listened_at) else { continue };
        let source = Source::from_context(item.context.as_ref(), |id| state.mixes.iter().any(|m| m.id == id));
        records.push((at.with_timezone(&Local), source, item.played_duration_ms));
        tracks.push(item.track.into());
    }
    let indices = state.register_tracks(tracks);
    state.history_plays.extend(indices.into_iter().zip(records).map(|(index, (at, source, played_ms))| Play { index, at, source, played_ms }));
    state.history_plays.sort_by(|a, b| b.at.cmp(&a.at));
    state.history_model.set_vec(state.history_plays.iter().map(|p| state.track_row(p.index)).collect::<Vec<_>>());
    state.history_cursor = page.next_cursor;
    let app = ui.global::<App>();
    app.set_history_more(state.history_cursor.is_some());
    app.set_history_loading(false);
    app.set_history_error("".into());
    publish(ui, state, state.history_plays.clone());
}

pub(super) fn refresh_titles(ui: &MainWindow, state: &mut State) {
    for play in &mut state.history_plays {
        if let Source::Playlist(id) = &play.source
            && state.mixes.iter().any(|m| &m.id == id) {
            play.source = Source::Mix(id.clone());
        }
    }
    if !state.history_plays.is_empty() { publish(ui, state, state.history_plays.clone()); }
}

// Deliberately only for the explicit offline screenshot/smoke fixture.
pub(super) fn publish_fixture(ui: &MainWindow, state: &State) {
    let now = Local::now();
    let plays = state.history_model.iter().enumerate().map(|(i, row)| Play {
        index: row.index as usize,
        at: now - chrono::Duration::minutes(i as i64 * 4),
        source: if i < 3 { Source::Vibe } else { Source::Liked },
        played_ms: 120_000.0,
    }).collect();
    publish(ui, state, plays);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn play(index: usize, minute: i64, source: Source) -> Play {
        Play { index, at: chrono::TimeZone::with_ymd_and_hms(&Local, 2026, 12, 10, 12, 0, 0).single().unwrap() - chrono::Duration::minutes(minute), source, played_ms: 60_000.0 }
    }
    #[test]
    fn native_and_electron_sources_are_compatible() {
        let classify = |kind: &str, id: &str| Source::from_context(Some(&HistoryContext { kind: kind.into(), id: Some(id.into()) }), |id| id == "server-mix");
        assert_eq!(classify("playlist", "likes"), Source::Liked);
        assert_eq!(classify("library", "likes"), Source::Liked);
        assert_eq!(classify("radio", "vibe-123"), Source::Vibe);
        assert_eq!(classify("radio", "my-vibe"), Source::Vibe);
        assert_eq!(classify("playlist", "server-mix"), Source::Mix("server-mix".into()));
        assert_eq!(classify("playlist", "country-mix-RU"), Source::Country("country-mix-RU".into()));
        assert_eq!(classify("album", "album-1"), Source::Album("album-1".into()));
    }
    #[test]
    fn repeats_count_but_group_tracks_are_unique() {
        let days = group_history(vec![play(1, 0, Source::Liked), play(2, 1, Source::Liked), play(1, 2, Source::Liked)]);
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].plays, 3);
        assert_eq!(days[0].played_ms, 180_000.0);
        assert_eq!(days[0].groups[0].tracks, vec![1, 2]);
    }
    #[test]
    fn absorbs_short_detour_but_not_long_detour() {
        let days = group_history(vec![play(1, 0, Source::Vibe), play(2, 2, Source::Track), play(3, 4, Source::Vibe)]);
        assert_eq!(days[0].groups.len(), 1);
        assert_eq!(days[0].groups[0].tracks, vec![1, 2, 3]);
        let days = group_history(vec![play(1, 0, Source::Vibe), play(2, 40, Source::Track), play(3, 45, Source::Vibe)]);
        assert_eq!(days[0].groups.len(), 2);
    }
    #[test]
    fn days_and_source_folders_are_separate() {
        let days = group_history(vec![play(1, 1440, Source::Track), play(2, 0, Source::Track), play(3, 1, Source::Liked), play(4, 2, Source::Track)]);
        assert_eq!(days.len(), 2);
        assert_eq!(days[0].groups[0].tracks, vec![2, 4]);
        assert_eq!(days[0].groups[1].source, Source::Liked);
    }
}
