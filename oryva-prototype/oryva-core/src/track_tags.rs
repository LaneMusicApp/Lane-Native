//! Original Oryva genre / tempo taxonomy. No labels are inferred from track titles.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackTag { Fast, Slow, Rap, Pop, Rnb, Rock, Electronic, Jazz, Classical }

impl TrackTag {
    pub const ALL: [Self; 9] = [Self::Fast, Self::Slow, Self::Rap, Self::Pop, Self::Rnb,
        Self::Rock, Self::Electronic, Self::Jazz, Self::Classical];
    pub fn from_filter(index: i32) -> Option<Self> {
        usize::try_from(index.checked_sub(1)?).ok().and_then(|index| Self::ALL.get(index).copied())
    }
}

pub fn pace_tag(bpm: Option<f64>) -> Option<TrackTag> {
    let bpm = bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.0)?;
    if bpm >= 122.0 { Some(TrackTag::Fast) }
    else if bpm <= 92.0 { Some(TrackTag::Slow) }
    else { None }
}

pub fn genre_tags(genres: &[String]) -> Vec<TrackTag> {
    let lower: Vec<_> = genres.iter().map(|genre| genre.to_lowercase()).collect();
    let matches = |words: &[&str]| lower.iter().any(|genre| words.iter().any(|word| genre.contains(word)));
    let hip_hop = lower.iter().any(|genre| genre.match_indices("hip").any(|(i, _)| {
        let suffix = &genre[i + 3..];
        suffix.starts_with("hop") || suffix.chars().next().is_some_and(|c| suffix[c.len_utf8()..].starts_with("hop"))
    }));
    let mut tags = Vec::new();
    if matches(&["rap", "рэп", "хип"]) || hip_hop { tags.push(TrackTag::Rap); }
    if matches(&["r&b", "rnb", "soul", "funk"]) { tags.push(TrackTag::Rnb); }
    if matches(&["rock", "metal", "punk", "alternative", "indie", "рок"]) { tags.push(TrackTag::Rock); }
    if matches(&["electro", "dance", "house", "techno", "edm", "trance", "drum", "dubstep", "club"]) { tags.push(TrackTag::Electronic); }
    if matches(&["jazz", "blues"]) { tags.push(TrackTag::Jazz); }
    if matches(&["classical", "классик", "opera", "film", "score"]) { tags.push(TrackTag::Classical); }
    if matches(&["pop", "поп", "эстрад"]) { tags.push(TrackTag::Pop); }
    tags
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_tempo_boundaries_and_unknown() {
        assert_eq!(pace_tag(Some(122.0)), Some(TrackTag::Fast));
        assert_eq!(pace_tag(Some(92.0)), Some(TrackTag::Slow));
        for value in [None, Some(93.0), Some(121.0), Some(0.0), Some(f64::NAN), Some(f64::INFINITY)] {
            assert_eq!(pace_tag(value), None);
        }
    }
    #[test]
    fn multi_genre_and_filter_indices() {
        let tags = genre_tags(&["Hip-Hop / Rap".into(), "Поп рок".into(), "Jazz & blues".into(), "Soul".into()]);
        assert_eq!(tags, [TrackTag::Rap, TrackTag::Rnb, TrackTag::Rock, TrackTag::Jazz, TrackTag::Pop]);
        assert_eq!(TrackTag::from_filter(0), None);
        assert_eq!(TrackTag::from_filter(9), Some(TrackTag::Classical));
        assert_eq!(TrackTag::from_filter(10), None);
    }
}
