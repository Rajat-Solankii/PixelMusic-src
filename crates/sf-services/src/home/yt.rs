//! YouTube Music home on `HomeService`: the home feed as `HomeShelf`s in its own snapshot (`watch_youtube`),
//! more shelves through the continuation, and explore / charts / moods / "see all" pages on request. Works
//! anonymously; signing in or out of YouTube Music reloads it (the feed is personal when signed in).
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use md3_model::{HomeShelf, LibraryEntry};
use tokio::sync::{broadcast, watch};

use super::HomeService;
use crate::ServiceError;
use crate::auth::YouTubeAuthEvent;
use crate::catalog::yt_error;
use crate::content_filter::{self, ContentFilter};
use mf_platform::settings::SettingKey;
use crate::youtube::{BrowseRef, Mood, Shelf, ShelvesPage, YtItem};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct YouTubeHomeSnapshot {
    pub loading: bool,
    pub shelves: Arc<Vec<HomeShelf>>,
    /// more shelves can be loaded (`more_youtube`)
    pub has_more: bool,
    pub error_text: String,
}

#[derive(Default)]
pub(super) struct YtHome {
    continuation: Option<String>,
    /// when the first page of the feed now shown was read
    loaded_at: Option<Instant>,
}

/// How long a feed that is already shown counts as fresh when Home is opened again. Within it the shelves stay as
/// they are, with every page read so far: reading the first page again replaced them all, the page shrank to that
/// page and scrolled to the top, then grew back as the next pages came (the flash when coming back to Home).
const FEED_FRESH: Duration = Duration::from_secs(30 * 60);

/// Whether opening Home again keeps the feed it shows (see [`FEED_FRESH`]).
fn feed_is_fresh(loaded_at: Option<Instant>, shown: bool, failed: bool, now: Instant) -> bool {
    shown && !failed && loaded_at.is_some_and(|at| now.saturating_duration_since(at) < FEED_FRESH)
}

/// The release type behind a tile's kind label ("Single", "EP", "Album"), for the New releases Play / Shuffle.
fn album_type(label: &str) -> &'static str {
    if label == "EP" {
        "ep"
    } else if label == mf_i18n::t("Single") || label.eq_ignore_ascii_case("single") {
        "single"
    } else {
        "album"
    }
}

fn to_value(value: impl serde::Serialize) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or_default()
}

/// A tile for anything a shelf can hold (`HomeShelf` kind "tiles").
pub(crate) fn tile(item: &YtItem) -> LibraryEntry {
    match item {
        YtItem::Track(track) => LibraryEntry {
            kind: "track".to_owned(),
            id: track.uri.clone(),
            uri: track.uri.clone(),
            title: track.title.clone(),
            subtitle: track.artists.clone(),
            cover: track.cover.clone(),
            read_only: true,
            ..Default::default()
        },
        YtItem::Album(album) => LibraryEntry {
            kind: "album".to_owned(),
            id: album.uri.clone(),
            uri: album.uri.clone(),
            title: album.title.clone(),
            subtitle: album.artists.clone(),
            cover: album.cover.clone(),
            read_only: true,
            album_type: album_type(&album.kind).to_owned(),
            ..Default::default()
        },
        YtItem::Artist(artist) => LibraryEntry {
            kind: "artist".to_owned(),
            id: artist.uri.clone(),
            uri: artist.uri.clone(),
            title: artist.name.clone(),
            cover: artist.cover.clone(),
            read_only: true,
            ..Default::default()
        },
        YtItem::Playlist(playlist) => LibraryEntry {
            kind: "playlist".to_owned(),
            id: playlist.uri.clone(),
            uri: playlist.uri.clone(),
            title: playlist.title.clone(),
            subtitle: playlist.owner.clone(),
            cover: playlist.cover.clone(),
            owner: playlist.owner.clone(),
            read_only: !playlist.can_edit,
            track_count: playlist.track_count,
            ..Default::default()
        },
    }
}

/// A YouTube shelf as a home shelf: only songs → "tracks", only artists → "artists", anything else → "tiles".
/// `key` is "youtube:<index>:<title>" (stable while the feed is unchanged).
pub(crate) fn home_shelf(index: usize, shelf: &Shelf) -> HomeShelf {
    let all = |test: fn(&YtItem) -> bool| !shelf.items.is_empty() && shelf.items.iter().all(test);
    let (kind, items) = if all(|item| matches!(item, YtItem::Track(_))) {
        ("tracks", shelf.items.iter().filter_map(|item| item.clone().into_track()).map(to_value).collect())
    } else if all(|item| matches!(item, YtItem::Artist(_))) {
        let artists = shelf.items.iter().filter_map(|item| match item {
            YtItem::Artist(artist) => Some(to_value(artist)),
            _ => None,
        });
        ("artists", artists.collect())
    } else {
        ("tiles", shelf.items.iter().map(|item| to_value(tile(item))).collect())
    };
    let more = shelf.more.as_ref();
    HomeShelf {
        key: format!("youtube:{index}:{}", shelf.title),
        title: shelf.title.clone(),
        kind: kind.to_owned(),
        items,
        strapline: shelf.strapline.clone(),
        thumbnail: shelf.thumbnail.clone(),
        browse_id: more.map(|more| more.browse_id.clone()).unwrap_or_default(),
        browse_params: more.and_then(|more| more.params.clone()).unwrap_or_default(),
    }
}

/// Mood and genre buttons grouped by their section, in the page's order.
fn mood_shelves(moods: &[Mood]) -> Vec<HomeShelf> {
    let mut out: Vec<HomeShelf> = Vec::new();
    for mood in moods {
        let item = serde_json::json!({
            "kind": "browse",
            "title": mood.title,
            "browseId": mood.browse.browse_id,
            "browseParams": mood.browse.params.clone().unwrap_or_default(),
            "color": mood.color,
        });
        match out.iter_mut().find(|shelf| shelf.title == mood.group) {
            Some(shelf) => shelf.items.push(item),
            None => out.push(HomeShelf {
                key: format!("youtube:moods:{}", mood.group),
                title: mood.group.clone(),
                kind: "moods".to_owned(),
                items: vec![item],
                ..Default::default()
            }),
        }
    }
    out
}

fn home_shelves(offset: usize, page: &ShelvesPage) -> Vec<HomeShelf> {
    page.shelves
        .iter()
        .filter(|shelf| !shelf.items.is_empty())
        .enumerate()
        .map(|(index, shelf)| home_shelf(offset + index, shelf))
        .collect()
}

/// Songs in the Quick picks shelf, and at most this many by one artist (as the Android app's Quick Picks).
pub(crate) const QUICK_PICKS: usize = 20;
const QUICK_PICKS_PER_ARTIST: usize = 2;
pub(crate) const QUICK_PICKS_KEY: &str = "quickPicks";

/// YouTube Music no longer names a shelf "Quick picks" (its song lists are "Song mixes", "Trending songs for you",
/// …), so Home builds its own, as the Android app does: the songs of the feed's first page in its order, each once,
/// two per artist at most. A feed that still sends "Quick picks" keeps its own; too few songs make none.
pub(crate) fn with_quick_picks(mut shelves: Vec<HomeShelf>) -> Vec<HomeShelf> {
    if shelves.iter().any(|shelf| shelf.title.to_lowercase().contains("quick")) {
        return shelves;
    }
    let mut seen = std::collections::HashSet::new();
    let mut per_artist: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut items = Vec::new();
    for item in shelves.iter().filter(|shelf| shelf.kind == "tracks").flat_map(|shelf| shelf.items.iter()) {
        let uri = item["uri"].as_str().unwrap_or("");
        if uri.is_empty() || !seen.insert(uri.to_owned()) {
            continue;
        }
        let artist = item["artists"].as_str().unwrap_or("").to_lowercase();
        let count = per_artist.entry(artist).or_insert(0);
        if *count >= QUICK_PICKS_PER_ARTIST {
            continue;
        }
        *count += 1;
        items.push(item.clone());
        if items.len() == QUICK_PICKS {
            break;
        }
    }
    if items.len() >= 4 {
        let quick = HomeShelf {
            key: QUICK_PICKS_KEY.to_owned(),
            title: mf_i18n::t("Quick picks"),
            kind: "tracks".to_owned(),
            items,
            ..Default::default()
        };
        shelves.insert(0, quick);
    }
    shelves
}

/// Filtered Words / Pure YouTube Music on the home feed: blocked songs leave their shelves, a shelf left empty goes,
/// and in pure mode the music-video shelves go as a whole.
pub(crate) fn filter_shelves(filter: &ContentFilter, shelves: Vec<HomeShelf>) -> Vec<HomeShelf> {
    if filter.is_off() {
        return shelves;
    }
    shelves
        .into_iter()
        .filter(|shelf| !(filter.pure() && content_filter::is_video_shelf(&shelf.title)))
        .filter_map(|mut shelf| {
            let before = shelf.items.len();
            shelf.items.retain(|item| !filter.blocks_item(item));
            (before == 0 || !shelf.items.is_empty()).then_some(shelf)
        })
        .collect()
}

impl HomeService {
    fn filter_feed(&self, shelves: Vec<HomeShelf>) -> Vec<HomeShelf> {
        filter_shelves(&ContentFilter::from_settings(&self.settings), shelves)
    }

    /// Changing the filter words or pure mode reads the feed again, filtered the new way.
    pub(super) fn spawn_filter_listener(&self) {
        let mut changes = self.settings.subscribe();
        let me = self.me.clone();
        self.rt.spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(SettingKey::FilterWords | SettingKey::PureYtMusic) => {
                        let Some(service) = me.upgrade() else { return };
                        service.reload_youtube_if_shown();
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }

    pub(super) fn spawn_yt_listener(&self) {
        let mut events = self.auth.subscribe_youtube();
        let me = self.me.clone();
        self.rt.spawn(async move {
            loop {
                let event = events.recv().await;
                let Some(service) = me.upgrade() else { return };
                match event {
                    Ok(YouTubeAuthEvent::SignedIn(_) | YouTubeAuthEvent::SignedOut)
                    | Err(broadcast::error::RecvError::Lagged(_)) => service.reload_youtube_if_shown(),
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }

    /// Read the feed again (another identity, or personalised ↔ anonymous) — only a feed someone has looked at.
    pub fn reload_youtube_if_shown(&self) {
        let shown = !self.yt_home.borrow().shelves.is_empty() || self.yt_home.borrow().loading;
        if shown {
            self.refresh_youtube(true);
        }
    }

    pub fn youtube_snapshot(&self) -> YouTubeHomeSnapshot {
        self.yt_home.borrow().clone()
    }

    pub fn watch_youtube(&self) -> watch::Receiver<YouTubeHomeSnapshot> {
        self.yt_home.subscribe()
    }

    /// Load the YouTube Music home feed (`force`: past the 60 s cache of `YouTubeService::home`).
    pub fn refresh_youtube(&self, force: bool) {
        if !force {
            let (shown, failed) = {
                let snapshot = self.yt_home.borrow();
                (!snapshot.shelves.is_empty() || snapshot.loading, !snapshot.error_text.is_empty())
            };
            if feed_is_fresh(crate::lock(&self.yt_state).loaded_at, shown, failed, Instant::now()) {
                // Home is shown: on a new day the mixes are built again
                self.publish_mixes();
                return;
            }
        }
        let generation = self.yt_generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.yt_home.send_modify(|s| {
            s.loading = true;
            s.error_text.clear();
        });
        // Home is shown: on a new day the mixes are built again
        self.publish_mixes();
        let me = self.me.clone();
        self.rt.spawn(async move {
            let Some(service) = me.upgrade() else { return };
            let page = service.auth.youtube().home(force).await;
            if service.yt_generation.load(Ordering::SeqCst) != generation {
                return;
            }
            match page {
                Ok(page) => {
                    {
                        let mut state = crate::lock(&service.yt_state);
                        state.continuation = page.continuation.clone();
                        state.loaded_at = Some(Instant::now());
                    }
                    service.yt_home.send_replace(YouTubeHomeSnapshot {
                        loading: false,
                        shelves: Arc::new(with_quick_picks(service.filter_feed(home_shelves(0, &page)))),
                        has_more: page.continuation.is_some(),
                        error_text: String::new(),
                    });
                    // Your Mix also draws from the feed's songs
                    service.publish_mixes();
                }
                Err(error) => service.yt_home.send_modify(|s| {
                    s.loading = false;
                    s.error_text = error.to_string();
                }),
            }
        });
    }

    /// Append the next shelves of the YouTube home feed.
    pub fn more_youtube(&self) {
        let Some(token) = crate::lock(&self.yt_state).continuation.take() else { return };
        let generation = self.yt_generation.load(Ordering::SeqCst);
        self.yt_home.send_modify(|s| s.loading = true);
        let me = self.me.clone();
        self.rt.spawn(async move {
            let Some(service) = me.upgrade() else { return };
            let page = service.auth.youtube().home_continuation(&token).await;
            if service.yt_generation.load(Ordering::SeqCst) != generation {
                return;
            }
            match page {
                Ok(page) => {
                    crate::lock(&service.yt_state).continuation = page.continuation.clone();
                    service.yt_home.send_modify(|s| {
                        let mut shelves = (*s.shelves).clone();
                        shelves.extend(service.filter_feed(home_shelves(shelves.len(), &page)));
                        s.shelves = Arc::new(shelves);
                        s.has_more = page.continuation.is_some();
                        s.loading = false;
                    });
                }
                Err(error) => {
                    // the token stays usable: try again later
                    crate::lock(&service.yt_state).continuation = Some(token);
                    service.yt_home.send_modify(|s| {
                        s.loading = false;
                        s.error_text = error.to_string();
                    });
                }
            }
        });
    }

    /// YouTube Music "Explore" as home shelves.
    pub async fn youtube_explore(&self) -> Result<Vec<HomeShelf>, ServiceError> {
        let page = self.auth.youtube().explore().await.map_err(yt_error)?;
        Ok(home_shelves(0, &page))
    }

    /// Charts (`country`: ISO code, `None` = the account's region).
    pub async fn youtube_charts(&self, country: Option<&str>) -> Result<Vec<HomeShelf>, ServiceError> {
        let page = self.auth.youtube().charts(country).await.map_err(yt_error)?;
        Ok(home_shelves(0, &page))
    }

    /// Mood and genre tiles; open one with `youtube_browse(&mood.browse)`.
    pub async fn youtube_moods(&self) -> Result<Vec<Mood>, ServiceError> {
        self.auth.youtube().moods().await.map_err(yt_error)
    }

    /// A "see all" / mood / genre page as home shelves.
    /// Charts and Moods & genres (the Search page's Browse tiles) go through their own readers: charts retry with
    /// the fallback params, and the mood/genre buttons become "moods" shelves (one per group) whose items open
    /// their own browse page ({kind: "browse", title, browseId, browseParams}).
    pub async fn youtube_browse(&self, target: &BrowseRef) -> Result<Vec<HomeShelf>, ServiceError> {
        match target.browse_id.as_str() {
            "FEmusic_charts" if target.params.is_none() => return self.youtube_charts(None).await,
            "FEmusic_moods_and_genres" => return Ok(mood_shelves(&self.youtube_moods().await?)),
            _ => {}
        }
        let page = self.auth.youtube().browse_shelves(target).await.map_err(yt_error)?;
        Ok(home_shelves(0, &page))
    }
}

#[cfg(test)]
mod tests {
    use md3_model::{ArtistItem, TrackItem};

    use super::*;

    fn shelf(items: Vec<YtItem>) -> Shelf {
        Shelf { title: "Quick picks".into(), items, more: None, continuation: None, ..Default::default() }
    }

    fn song_shelf(title: &str, songs: &[(&str, &str)]) -> HomeShelf {
        let items = songs
            .iter()
            .map(|(id, artist)| serde_json::json!({ "uri": format!("youtube:track:{id}"), "title": id, "artists": artist }))
            .collect();
        HomeShelf { key: format!("youtube:0:{title}"), title: title.into(), kind: "tracks".into(), items, ..Default::default() }
    }

    #[test]
    fn home_builds_its_own_quick_picks_from_the_feeds_songs() {
        let mixes = song_shelf("Song mixes", &[("a", "X"), ("b", "X"), ("c", "X"), ("d", "Y"), ("e", "Z")]);
        let trending = song_shelf("Trending songs for you", &[("a", "X"), ("f", "W"), ("g", "V")]);
        let shelves = with_quick_picks(vec![mixes, trending]);
        assert_eq!(shelves.len(), 3);
        assert_eq!((shelves[0].key.as_str(), shelves[0].kind.as_str()), (QUICK_PICKS_KEY, "tracks"));
        let ids: Vec<&str> = shelves[0].items.iter().map(|item| item["title"].as_str().unwrap()).collect();
        // each song once, two per artist at most, in the feed's order
        assert_eq!(ids, ["a", "b", "d", "e", "f", "g"]);
    }

    #[test]
    fn a_feed_with_its_own_quick_picks_or_too_few_songs_gets_none() {
        let own = song_shelf("Quick picks", &[("a", "X"), ("b", "Y"), ("c", "Z"), ("d", "W")]);
        assert_eq!(with_quick_picks(vec![own]).len(), 1);
        let few = song_shelf("Song mixes", &[("a", "X"), ("b", "Y")]);
        assert_eq!(with_quick_picks(vec![few]).len(), 1);
    }

    #[test]
    fn filter_words_empty_a_shelf_and_pure_mode_drops_video_shelves() {
        let filter = ContentFilter::new(&["cover"], true);
        let covers = song_shelf("Covers and remixes", &[("Song (Cover)", "X"), ("Other - Cover", "Y")]);
        let videos = song_shelf("Music videos for you", &[("a", "X")]);
        let kept = song_shelf("Trending", &[("Perfect", "Ed Sheeran"), ("Hit (Piano Cover)", "Z")]);
        let shelves = filter_shelves(&filter, vec![covers, videos, kept]);
        assert_eq!(shelves.len(), 1);
        assert_eq!(shelves[0].items.len(), 1);
        assert_eq!(shelves[0].items[0]["title"], "Perfect");
    }

    #[test]
    fn shelves_take_the_kind_of_their_items() {
        let track = YtItem::Track(TrackItem { uri: "youtube:track:v".into(), title: "Song".into(), ..Default::default() });
        let artist = YtItem::Artist(ArtistItem { uri: "youtube:artist:UC".into(), ..Default::default() });
        let tracks = home_shelf(0, &shelf(vec![track.clone()]));
        assert_eq!((tracks.kind.as_str(), tracks.key.as_str()), ("tracks", "youtube:0:Quick picks"));
        assert_eq!(tracks.items[0]["uri"], "youtube:track:v");
        assert_eq!(home_shelf(1, &shelf(vec![artist.clone()])).kind, "artists");
        let mixed = home_shelf(2, &shelf(vec![track, artist]));
        assert_eq!(mixed.kind, "tiles");
        assert_eq!(mixed.items[0]["kind"], "track");
        assert_eq!(mixed.items[1]["uri"], "youtube:artist:UC");
    }

    #[test]
    fn a_similar_to_shelf_keeps_its_strapline_picture_and_full_page() {
        let album = YtItem::Album(md3_model::AlbumItem { uri: "youtube:album:MPREb".into(), ..Default::default() });
        let similar = Shelf {
            title: "Daft Punk".into(),
            items: vec![album],
            more: Some(BrowseRef { browse_id: "UCdaft".into(), params: Some("ggMIegYIARoCAQI=".into()) }),
            strapline: "Similar to".into(),
            thumbnail: "https://lh3.googleusercontent.com/a=w240-h240-l90-rj".into(),
            ..Default::default()
        };
        let shelf = home_shelf(3, &similar);
        assert_eq!((shelf.strapline.as_str(), shelf.title.as_str()), ("Similar to", "Daft Punk"));
        assert_eq!(shelf.browse_id, "UCdaft");
        assert_eq!(shelf.browse_params, "ggMIegYIARoCAQI=");
        let json = serde_json::to_value(&shelf).unwrap();
        assert_eq!(json["browseId"], "UCdaft");
        assert_eq!(json["thumbnail"], "https://lh3.googleusercontent.com/a=w240-h240-l90-rj");
        // a shelf with no full page leaves the keys out
        let plain = serde_json::to_value(home_shelf(0, &shelf_of_one())).unwrap();
        assert!(plain.get("browseId").is_none() && plain.get("strapline").is_none());
    }

    fn shelf_of_one() -> Shelf {
        shelf(vec![YtItem::Track(TrackItem { uri: "youtube:track:v".into(), ..Default::default() })])
    }
}

#[cfg(test)]
mod feed_fresh_tests {
    use super::*;

    #[test]
    fn a_shown_feed_is_kept_for_half_an_hour() {
        let now = Instant::now();
        let read = now.checked_sub(Duration::from_secs(5 * 60));
        assert!(feed_is_fresh(read, true, false, now));
        let old = now.checked_sub(Duration::from_secs(31 * 60));
        if old.is_some() {
            assert!(!feed_is_fresh(old, true, false, now), "a stale feed is read again");
        }
        assert!(!feed_is_fresh(read, false, false, now), "nothing shown yet");
        assert!(!feed_is_fresh(read, true, true, now), "a failed read is tried again");
        assert!(!feed_is_fresh(None, true, false, now), "never read");
    }
}
