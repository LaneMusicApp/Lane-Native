use icu_normalizer::DecomposingNormalizer;
use icu_properties::{CodePointMapData, props::{GeneralCategory, GeneralCategoryGroup}};
use lane_core::client_track::Track;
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
    use lane_core::catalog::AlbumCredit;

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
