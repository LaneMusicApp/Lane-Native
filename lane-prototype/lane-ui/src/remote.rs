use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use lane_core::{catalog::SearchResult, client_track::Track};
use lane_platform::catalog::{Catalog, ChartEntry, ChartWindow, PublicProfile};

#[derive(Clone, Copy)]
pub enum Feed {
    Popular,
    AllTime,
    Trending,
}

pub const HOME_FEED_COUNT: usize = 3;
const MAX_SEARCH_JOBS: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SearchFilter { All, Users, Library, Songs, Youtube, SoundCloud, Artists, Albums, Playlists }
impl SearchFilter {
    pub fn from_index(index: i32, query: &str) -> Self {
        if query.trim_start().starts_with('@') { return Self::Users; }
        match index {
            1 => Self::Users, 2 => Self::Library, 3 => Self::Songs, 4 => Self::Youtube,
            5 => Self::SoundCloud, 6 => Self::Artists, 7 => Self::Albums, 8 => Self::Playlists,
            _ => Self::All,
        }
    }
    pub fn index(self) -> i32 { self as i32 }
    pub fn local(self) -> bool { matches!(self, Self::All | Self::Library) }
}
pub type Search = (Result<Vec<Track>, String>, Vec<SearchResult>, Result<Vec<PublicProfile>, String>);

fn poll_search_jobs(jobs: &mut Vec<(u64, Receiver<Search>)>, revision: u64) -> Option<Search> {
        let mut latest = None;
        jobs.retain(|(job_revision, receiver)| {
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Disconnected) => (Err("Search stopped".into()), Vec::new(), Err("User search stopped".into())),
                Err(TryRecvError::Empty) => return true,
            };
            if *job_revision == revision { latest = Some(result); }
            false
        });
    latest
}

pub struct Fetches {
    catalog: Catalog,
    home: Receiver<(Feed, Result<Vec<ChartEntry>, String>)>,
    search: Vec<(u64, Receiver<Search>)>,
    pending: Option<(String, String, SearchFilter, Instant)>,
    revision: u64,
}

impl Fetches {
    pub fn new(catalog: Catalog) -> Self {
        let (sender, home) = mpsc::sync_channel(HOME_FEED_COUNT);
        for feed in [Feed::Popular, Feed::AllTime, Feed::Trending] {
            let sender = sender.clone();
            let client = catalog.clone();
            std::thread::spawn(move || {
                let result = match feed {
                    Feed::Popular => client.chart(ChartWindow::Week),
                    Feed::AllTime => client.chart(ChartWindow::AllTime),
                    Feed::Trending => client.trending().map(|tracks| tracks.into_iter()
                        .map(|track| ChartEntry { track, played_duration_ms: None }).collect()),
                };
                let _ = sender.send((feed, result));
            });
        }
        Self {
            catalog,
            home,
            search: Vec::new(),
            pending: None,
            revision: 0,
        }
    }

    pub fn next_feed(&self) -> Option<(Feed, Result<Vec<ChartEntry>, String>)> {
        self.home.try_recv().ok()
    }

    pub fn query(&mut self, text: &str, backend: &str, filter: SearchFilter) {
        self.revision += 1;
        self.pending = (!text.is_empty() && filter != SearchFilter::Library).then(|| {
            (
                text.chars().take(200).collect(),
                backend.to_owned(),
                filter,
                Instant::now() + Duration::from_millis(300),
            )
        });
    }

    pub fn poll_search(&mut self) -> Option<Search> {
        let latest = poll_search_jobs(&mut self.search, self.revision);
        if self.search.len() < MAX_SEARCH_JOBS && self
            .pending
            .as_ref()
            .is_some_and(|(_, _, _, due)| Instant::now() >= *due)
        {
            let (query, backend, filter, _) = self.pending.take().expect("query is ready");
            let catalog = self.catalog.clone();
            let (sender, result) = mpsc::sync_channel(1);
            std::thread::spawn(move || {
                let empty_people = || Ok(Vec::new());
                let result = match filter {
                    SearchFilter::Users => (Ok(Vec::new()), Vec::new(), catalog.search_people(&query, &backend)),
                    SearchFilter::Songs => (catalog.search(&query), Vec::new(), empty_people()),
                    SearchFilter::Youtube => match catalog.search_youtube(&query) {
                        Ok((tracks, collections)) => (Ok(tracks), collections, empty_people()),
                        Err(error) => (Err(error), Vec::new(), empty_people()),
                    },
                    SearchFilter::SoundCloud => (catalog.search_soundcloud(&query), Vec::new(), empty_people()),
                    SearchFilter::Artists | SearchFilter::Albums | SearchFilter::Playlists => {
                        let kind = match filter { SearchFilter::Artists => "artist", SearchFilter::Albums => "album", _ => "playlist" };
                        match catalog.search_typed_collections(&query, kind) {
                            Ok(collections) => (Ok(Vec::new()), collections, empty_people()),
                            Err(error) => (Err(error), Vec::new(), empty_people()),
                        }
                    }
                    SearchFilter::Library => (Ok(Vec::new()), Vec::new(), empty_people()),
                    SearchFilter::All => std::thread::scope(|scope| {
                        let collections = scope.spawn(|| catalog.search_collections(&query));
                        let people = scope.spawn(|| catalog.search_people(&query, &backend));
                        (catalog.search(&query), collections.join().unwrap_or_default(),
                            people.join().unwrap_or_else(|_| Err("User search stopped".into())))
                    }),
                };
                let _ = sender.send(result);
            });
            self.search.push((self.revision, result));
        }
        latest
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;
    #[test]
    fn username_overrides_selected_filter_and_library_never_needs_network() {
        assert!(SearchFilter::from_index(4, " @rick") == SearchFilter::Users);
        assert!(SearchFilter::from_index(2, "Song").local());
        assert!(!SearchFilter::from_index(5, "Song").local());
        assert_eq!(SearchFilter::from_index(8, "List").index(), 8);
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slow_obsolete_search_does_not_block_new_result() {
        let (old_tx, old_rx) = std::sync::mpsc::channel();
        let (new_tx, new_rx) = std::sync::mpsc::channel();
        let mut jobs = vec![(1, old_rx), (2, new_rx)];
        new_tx.send((Err("new result".into()), Vec::new(), Ok(Vec::new()))).unwrap();
        assert!(matches!(poll_search_jobs(&mut jobs, 2), Some((Err(message), _, _)) if message == "new result"));
        assert_eq!(jobs.len(), 1);
        old_tx.send((Err("stale result".into()), Vec::new(), Ok(Vec::new()))).unwrap();
        assert!(poll_search_jobs(&mut jobs, 2).is_none());
        assert!(jobs.is_empty());
    }
}
