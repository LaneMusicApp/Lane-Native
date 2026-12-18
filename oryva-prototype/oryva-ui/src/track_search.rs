use icu_normalizer::DecomposingNormalizer;
use icu_properties::{CodePointMapData, props::{GeneralCategory, GeneralCategoryGroup}};
use oryva_core::client_track::{Track, TrackDate};
use crate::{PlaylistTextMatch, PlaylistTrackMatches};
use slint::{ModelRc, VecModel};
use std::ops::Range;

pub(super) struct Query {
    active: bool,
    tokens: Vec<String>,
}

impl Query {
    pub(super) fn new(text: &str) -> Self {
        let text = text.trim_matches(search_space);
        let tokens = fold(text).split(search_space)
            .filter(|token| !token.is_empty())
            .map(str::to_owned)
            .collect();
        Self { active: !text.is_empty(), tokens }
    }

    pub(super) fn is_active(&self) -> bool {
        self.active
    }

    pub(super) fn matches(&self, track: &Track) -> bool {
        self.tokens.is_empty() || self.matches_text(&matching_text(track))
    }

    pub(super) fn matches_text(&self, text: &str) -> bool {
        self.tokens.iter().all(|token| text.contains(token.as_str()))
    }

    pub(super) fn matches_row(&self, row: &crate::TrackRow) -> bool {
        !self.active || self.matches_label(&format!("{} {} {}", row.title, row.artists, row.album))
    }

    pub(super) fn matches_label(&self, label: &str) -> bool {
        self.matches_text(&fold(label))
    }

    pub(super) fn marks(&self, track: &Track) -> PlaylistTrackMatches {
        let marks = |text: &str| ModelRc::new(VecModel::from(self.highlight_ranges(text).into_iter()
            .map(|range| PlaylistTextMatch {
                leading: text[..range.start].into(),
                through_match: text[..range.end].into(),
            }).collect::<Vec<_>>()));
        PlaylistTrackMatches {
            title: marks(&track.title),
            artists: marks(&track.artists),
            album: marks(track.album.as_ref().map_or("", |album| album.title.as_str())),
        }
    }

    pub(super) fn highlight_ranges(&self, text: &str) -> Vec<Range<usize>> {
        if self.tokens.is_empty() || text.is_empty() { return Vec::new(); }

        // Normalization may remove a character or expand it into several.
        // Keep a source range per normalized byte so marks never split UTF-8.
        let mut folded = String::with_capacity(text.len());
        let mut source = Vec::with_capacity(text.len());
        for (start, ch) in text.char_indices() {
            let source_range = start..start + ch.len_utf8();
            for part in fold_chars(std::iter::once(ch)) {
                folded.push(part);
                source.extend(std::iter::repeat_n(source_range.clone(), part.len_utf8()));
            }
        }
        let mut ranges: Vec<_> = self.tokens.iter().flat_map(|token| {
            folded.match_indices(token.as_str()).map(|(start, part)| {
                source[start].start..source[start + part.len() - 1].end
            })
        }).collect();
        ranges.sort_unstable_by_key(|range| range.start);
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
        for range in ranges {
            if let Some(last) = merged.last_mut().filter(|last| range.start <= last.end) {
                last.end = last.end.max(range.end);
            } else {
                merged.push(range);
            }
        }
        merged
    }
}

pub(super) fn timestamp(value: Option<&TrackDate>) -> Option<i64> {
    match value? {
        TrackDate::Number(ms) if ms.is_finite() => Some(*ms as i64),
        TrackDate::Text(date) => chrono::DateTime::parse_from_rfc3339(date).ok().map(|d| d.timestamp_millis()),
        _ => None,
    }
}

pub(super) fn date_label(value: Option<&TrackDate>, language: i32) -> slint::SharedString {
    let Some(date) = timestamp(value).and_then(chrono::DateTime::from_timestamp_millis) else {
        return Default::default();
    };
    let local = date.with_timezone(&chrono::Local);
    let format = match language {
        0 => "%b %-d, %Y",
        2 | 3 | 4 | 7 | 8 | 10 | 12..=16 => "%d.%m.%Y",
        _ => "%d/%m/%Y",
    };
    local.format(format).to_string().into()
}

// Keep the stored position as the identity, even when two rows use the same
// catalog track. Stable sorts retain the server's order for equal keys.
pub(super) fn sort<'a>(
    order: &mut [usize], mode: i32,
    track: impl Fn(usize) -> Option<&'a Track>,
    added: impl Fn(usize) -> Option<i64>,
) {
    match mode {
        1 => order.sort_by_cached_key(|&i| std::cmp::Reverse(added(i))),
        2 | 3 => order.sort_by_cached_key(|&i| track(i).map(|t|
            natural_key(if mode == 2 { &t.title } else { &t.artists }))),
        4 => {
            let duration = |i| track(i).map_or(f64::INFINITY, |t| {
                if t.duration_ms > 0.0 { t.duration_ms } else { f64::INFINITY }
            });
            order.sort_by(|&a, &b| duration(a).total_cmp(&duration(b)));
        }
        5 => {
            let plays = |i| track(i).map_or(0.0, |t| t.plays.unwrap_or(t.play_count));
            order.sort_by(|&a, &b| plays(b).total_cmp(&plays(a)));
        }
        6 => order.reverse(),
        _ => {}
    }
}

// Compare digit runs by magnitude without parsing arbitrary-length numbers.
fn natural_key(text: &str) -> String {
    let text = fold(text);
    let mut key = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        key.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        let digits = rest[..end].trim_start_matches('0');
        use std::fmt::Write;
        write!(key, "0{:020}{digits}", digits.len()).unwrap();
        rest = &rest[end..];
    }
    key.push_str(rest);
    key
}

pub(super) fn matching_text(track: &Track) -> String {
    let album = track.album.as_ref().map_or("", |album| album.title.as_str());
    fold(&format!("{} {} {album}", track.title, track.artists))
}

// JavaScript's trim and whitespace tokens include the BOM and exclude NEL.
fn search_space(ch: char) -> bool {
    ch == '\u{feff}' || (ch.is_whitespace() && ch != '\u{85}')
}

fn fold(text: &str) -> String {
    fold_chars(text.chars()).collect()
}

fn fold_chars(chars: impl Iterator<Item = char>) -> impl Iterator<Item = char> {
    let categories = CodePointMapData::<GeneralCategory>::new();
    DecomposingNormalizer::new_nfkd()
        .normalize_iter(chars)
        .filter(move |&ch| !GeneralCategoryGroup::Mark.contains(categories.get(ch)))
        .flat_map(|ch| match ch {
            '‘' | '’' | 'ʼ' | '`' | '´' => '\'',
            '‐'..='―' | '−' => '-',
            _ => ch,
        }.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oryva_core::catalog::AlbumCredit;

    #[test]
    fn stable_order_uses_occurrence_dates_and_natural_titles() {
        let tracks = ["Étude 10", "etude 02", "Étude 2", "Étude 10"]
            .map(|title| Track { title: title.into(), ..Track::default() });
        let ordered = |mode| {
            let mut rows = [0, 1, 2, 3];
            sort(&mut rows, mode, |i| tracks.get(i), |i| [Some(1), None, Some(1), Some(9)][i]);
            rows
        };
        assert_eq!(ordered(1), [3, 0, 2, 1]);
        assert_eq!(ordered(2), [1, 2, 0, 3]);
    }

    #[test]
    fn searches_all_words_across_title_artist_and_album() {
        let track = Track {
            title: "L’été — Соловьёв".into(),
            artists: "Björk, Їжак".into(),
            album: Some(AlbumCredit { id: "album".into(), title: "Ofﬁcial Ⅳ".into() }),
            ..Track::default()
        };
        assert!(Query::new("  official\u{feff}l'ete  ").matches(&track));
        assert!(Query::new("  OFFICIAL соловьев l'ete іжак bjork iv -  ").matches(&track));
        assert!(!Query::new("bjork missing").matches(&track));
        assert!(!Query::new("  \t\u{feff}").is_active());
        assert!(Query::new("\u{0301}").matches(&track));
    }

    #[test]
    fn highlights_original_unicode_spans_and_merges_overlapping_words() {
        let text = "Béacon — Ofﬁcial Béacon";
        let words: Vec<_> = Query::new("beac eacon fi -").highlight_ranges(text).into_iter()
            .map(|range| &text[range]).collect();
        assert_eq!(words, ["Béacon", "—", "ﬁ", "Béacon"]);
    }
}
