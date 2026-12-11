use icu_normalizer::DecomposingNormalizer;
use icu_properties::{CodePointMapData, props::{GeneralCategory, GeneralCategoryGroup}};
use lane_core::client_track::Track;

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
    let categories = CodePointMapData::<GeneralCategory>::new();
    DecomposingNormalizer::new_nfkd()
        .normalize(text)
        .chars()
        .filter(|&ch| !GeneralCategoryGroup::Mark.contains(categories.get(ch)))
        .flat_map(|ch| match ch {
            '‘' | '’' | 'ʼ' | '`' | '´' => '\'',
            '‐'..='―' | '−' => '-',
            _ => ch,
        }.to_lowercase())
        .collect()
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
}
