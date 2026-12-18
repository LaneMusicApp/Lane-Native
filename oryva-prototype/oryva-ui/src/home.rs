//! Home page glue: Daily Mixes from the liked library into Slint rows.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use oryva_core::{
    client_track::Track,
    mixes::{MixSeed, MIN_MIX_TRACKS, build_daily_mixes},
};
use slint::{Color, ModelRc, SharedString, VecModel};

use crate::{App, CountryMixRow, MixRow, State};
use crate::library::Library;

const COUNTRY_TILES: &[(&str, [u32; 20])] = include!("country_tiles.rs");

pub fn heading(title: SharedString) -> crate::HomeHeadingParts {
    let text = title.as_str();
    let (base, accent) = text.find(char::is_whitespace)
        .filter(|&i| i > 0 && !text[i..].trim().is_empty())
        .map_or(("", text), |i| text.split_at(i));
    crate::HomeHeadingParts { base: base.into(), accent: accent.into() }
}

// Same editorial order as GROUP_COUNTRIES in vibeLanguages.ts.
// English names are search fallbacks, separate from localized display names.
const COUNTRY_GROUPS: [&str; 5] = [
    "RU:Russia|DE:Germany|FR:France|ES:Spain|IT:Italy|UA:Ukraine|PL:Poland|NL:Netherlands|SE:Sweden|NO:Norway|DK:Denmark|FI:Finland|GR:Greece|CZ:Czechia|RO:Romania|HU:Hungary|RS:Serbia|HR:Croatia|BG:Bulgaria|BY:Belarus|SK:Slovakia|LT:Lithuania|LV:Latvia|EE:Estonia|SI:Slovenia|AL:Albania|BA:Bosnia & Herzegovina|MK:North Macedonia|AD:Andorra",
    "JP:Japan|KR:South Korea|CN:China|IN:India|TR:Türkiye|ID:Indonesia|VN:Vietnam|PH:Philippines|TH:Thailand|SA:Saudi Arabia|IL:Israel|MY:Malaysia|IR:Iran|PK:Pakistan|BD:Bangladesh|KZ:Kazakhstan|IQ:Iraq|AZ:Azerbaijan|UZ:Uzbekistan|AM:Armenia|GE:Georgia|LK:Sri Lanka|NP:Nepal|MM:Myanmar (Burma)|MN:Mongolia|KH:Cambodia|KG:Kyrgyzstan|TJ:Tajikistan|LA:Laos|TM:Turkmenistan|AF:Afghanistan",
    "US:United States|BR:Brazil|PE:Peru|BO:Bolivia|HT:Haiti",
    "ZA:South Africa|NG:Nigeria|TZ:Tanzania|ET:Ethiopia|CD:Congo - Kinshasa|UG:Uganda|SN:Senegal|ZW:Zimbabwe|ZM:Zambia|ML:Mali|MW:Malawi|RW:Rwanda|BW:Botswana|BF:Burkina Faso|SO:Somalia|BI:Burundi|SL:Sierra Leone|LS:Lesotho|CF:Central African Republic",
    "PG:Papua New Guinea",
];

pub fn country_group(group: i32) -> ModelRc<CountryMixRow> {
    let Some(countries) = COUNTRY_GROUPS.get(group as usize) else {
        return ModelRc::default();
    };
    let rows = countries.split('|').filter_map(|country| {
        let (code, name) = country.split_once(':')?;
        Some(CountryMixRow { code: code.into(), name: name.into() })
    }).collect::<Vec<_>>();
    ModelRc::new(VecModel::from(rows))
}

pub fn country_name(code: &str) -> Option<&'static str> {
    COUNTRY_GROUPS.iter().flat_map(|group| group.split('|'))
        .filter_map(|country| country.split_once(':'))
        .find_map(|(id, name)| (id == code).then_some(name))
}

pub fn country_tile(code: SharedString, tile: i32) -> Color {
    COUNTRY_TILES.binary_search_by_key(&code.as_str(), |(code, _)| *code)
        .ok()
        .and_then(|index| COUNTRY_TILES[index].1.get(tile as usize))
        .map_or(Color::default(), |rgb| Color::from_argb_encoded(0xff00_0000 | rgb))
}

/// One Daily Mix card. `track_indices` point into the visible library.
pub struct MixCard {
    pub index: i32,
    pub id: String,
    pub title: SharedString,
    pub artists: SharedString,
    pub track_indices: Vec<usize>,
}

/// Build Daily Mixes from the listener's liked tracks, in the same order the
/// web client shows them (one card per artist cluster, up to ten).
///
/// The web client also feeds recently played tracks into the seeds and grows
/// mixes with the radio engine; the native client has no history radio yet,
/// so mixes are grown from the local library instead (see `oryva_core::mixes`).
pub fn build_mix_cards(library: &Library, liked: &[Arc<Track>]) -> Vec<MixCard> {
    let catalogue = liked.iter().map(Arc::as_ref).collect::<Vec<_>>();
    let by_id = library.tracks.iter().enumerate().map(|(index, track)| (track.id.as_str(), index)).collect();
    local_mix_cards(&catalogue, &[], by_id)
}

pub fn account_mix_cards(state: &State) -> Vec<MixCard> {
    use slint::Model;
    let likes = state.liked_rows().filter_map(|index| state.track(index)).collect::<Vec<_>>();
    let history = state.history_model.iter().filter_map(|row| state.track(row.index as usize)).collect::<Vec<_>>();
    let by_id = likes.iter().chain(&history).filter_map(|track| {
        state.index_of(&track.id).map(|index| (track.id.as_str(), index))
    }).collect();
    local_mix_cards(&likes, &history, by_id)
}

fn local_mix_cards(likes: &[&Track], history: &[&Track], by_id: HashMap<&str, usize>) -> Vec<MixCard> {
    let seeds: Vec<_> = likes.iter().take(300).map(|track| MixSeed::liked((*track).clone()))
        .chain(history.iter().take(200).map(|track| MixSeed::played((*track).clone())))
        .collect();
    let catalogue: Vec<_> = likes.iter().chain(history).copied().collect();
    let mixes = build_daily_mixes(&seeds, &catalogue);
    mixes.into_iter()
        .filter_map(|mix| {
            let track_indices: Vec<usize> = mix.track_ids.iter()
                .filter_map(|id| by_id.get(id.as_str()).copied())
                .collect();
            (track_indices.len() >= MIN_MIX_TRACKS).then(|| MixCard {
                index: mix.index as i32,
                id: format!("daily-mix-{}", mix.index),
                title: format!("Daily Mix {}", mix.index).into(),
                artists: mix.artists.join(", ").into(),
                track_indices,
            })
        })
        .collect()
}

pub fn mix_artists(cluster: &[String], tracks: &[Track]) -> SharedString {
    let mut seen = HashSet::new();
    let names = cluster.iter().map(String::as_str).chain(tracks.iter().flat_map(|track| {
        track.artist_list.as_deref().filter(|list| !list.is_empty()).map_or_else(
            || track.artists.split(',').collect::<Vec<_>>(),
            |credits| credits.iter().map(|credit| credit.name.as_str()).collect(),
        )
    }));
    names.map(str::trim).filter(|name| {
        !name.is_empty() && !name.eq_ignore_ascii_case("unknown") && seen.insert(name.to_lowercase())
    }).take(4).collect::<Vec<_>>().join(", ").into()
}

pub fn publish_mixes(app: &App, mixes: &[MixCard]) {
    app.set_mix_model(ModelRc::new(VecModel::from(mixes.iter().map(|mix| MixRow {
        index: mix.index,
        title: mix.title.clone(),
        artists: mix.artists.clone(),
    }).collect::<Vec<_>>())));
}
