//! Filtered Words and "Pure YouTube Music" (the Android app's ContentFilterUtils): songs whose title, artist or
//! album hold one of the user's filter words, and (pure mode) music videos, are kept out of the Home
//! recommendations and the autoplay queue. Playlists, albums, search and the library are left as they are: what
//! the user opens on purpose plays in full.
use std::sync::LazyLock;

use mf_platform::settings::{SettingKey, SettingsStore};
use regex::Regex;
use serde_json::Value;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("content filter regex")
}

/// "lofi", "lo-fi", "lo fi", "chillhop", "slowed + reverb", "slowed down"
static LOFI: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\b(lo-?fi|lo\s+fi|chillhop)\b|\b(slowed\s*(\+|&|and)\s*reverb|slowed\s+down)\b")
});
/// "(Piano Cover)", "[cover]"
static COVER_CONTAINED: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(\(([^)]*?\bcovers?\b[^)]*?)\)|\[([^\]]*?\bcovers?\b[^\]]*?)\])"));
/// "- cover", "| cover", "cover by", "acoustic cover", …
static COVER_PHRASE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(-\s*|\s+\|\s*|\s+/\s*|:\s*)\bcovers?\b|\bcovers?\s+(by|version|song)\b|\b(song|acoustic|piano|guitar|violin|drum|female|male|rock|metal|jazz|punk|orchestral|orchestra|choral|choir|harp|flute|cello|fingerstyle|lo-?fi|slowed|chill)\s+covers?\b")
});
static COVER_SUFFIX: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bcovers?\s*$"));
/// real titles that end in "cover": "Under Cover", "Under the Covers", "Run for Cover", "From the Cover"
static COVER_FALSE_POSITIVE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\b(under(\s+the)?|run\s+for|from\s+the)\s+covers?\s*$"));
static COVER_ARTIST: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(cover|covers|tribute)\b"));
/// "Official Video", "Lyric Video", "(MV)", "Visualizer", "- Official Music Video", …
static VIDEO_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\b(official\s+video|official\s+music\s+video|music\s+video|lyric\s+video|lyrics\s+video|lyrical\s+video|visualizer|visualiser|video\s+song|clip\s+officiel|video\s+oficial|videoclip|dance\s+video|performance\s+video|vertical\s+video|live\s+video|full\s+video|special\s+clip|music\s+clip|official\s+m[/／]?v)\b|[\(\[\{]\s*(official\s+)?(music\s+)?(video|m[/／]?v|visualizer|visualiser|lyrics?\s+video|lyrical\s+video|clip)\s*[\)\]\}]|[\(\[\{]\s*(4k|hd)?\s*video\s*[\)\]\}]|[-|/／]\s*(official\s+)?(music\s+)?(video|m[/／]?v)\s*$")
});

const COVER_WORDS: &[&str] = &["cover", "covers"];
const LOFI_WORDS: &[&str] = &["lofi", "lo-fi", "chillhop", "slowed", "reverb"];

/// A title that names a music video rather than the song.
pub fn is_video_title(title: &str) -> bool {
    !title.trim().is_empty() && VIDEO_TITLE.is_match(title)
}

/// A shelf of music videos ("Music videos for you", "Recommended music videos", "Live performances" clips).
pub fn is_video_shelf(title: &str) -> bool {
    let title = title.to_lowercase();
    title.contains("video") || title.contains("clip")
}

fn is_false_positive_cover(text: &str) -> bool {
    let text = text.trim();
    text.eq_ignore_ascii_case("cover") || text.eq_ignore_ascii_case("covers") || COVER_FALSE_POSITIVE.is_match(text)
}

fn is_cover(title: &str, artist: &str, album: &str) -> bool {
    let cover_in = |text: &str| {
        COVER_CONTAINED.is_match(text)
            || COVER_PHRASE.is_match(text)
            || (COVER_SUFFIX.is_match(text) && !is_false_positive_cover(text))
    };
    cover_in(title) || COVER_ARTIST.is_match(artist) || cover_in(album)
}

/// The user's filter words and the pure-music switch, read once for a batch of songs.
#[derive(Clone, Debug, Default)]
pub struct ContentFilter {
    covers: bool,
    lofi: bool,
    /// the other words, each matched as a whole word, case-insensitively
    custom: Vec<Regex>,
    pure: bool,
}

impl ContentFilter {
    pub fn new<S: AsRef<str>>(words: &[S], pure: bool) -> Self {
        let words: Vec<String> =
            words.iter().map(|word| word.as_ref().trim().to_lowercase()).filter(|word| !word.is_empty()).collect();
        let custom = words
            .iter()
            .filter(|word| !COVER_WORDS.contains(&word.as_str()) && !LOFI_WORDS.contains(&word.as_str()))
            .filter_map(|word| Regex::new(&format!(r"(?i)(^|\W){}($|\W)", regex::escape(word))).ok())
            .collect();
        Self {
            covers: words.iter().any(|word| COVER_WORDS.contains(&word.as_str())),
            lofi: words.iter().any(|word| LOFI_WORDS.contains(&word.as_str())),
            custom,
            pure,
        }
    }

    pub fn from_settings(settings: &SettingsStore) -> Self {
        Self::new(&settings.get_string_list(SettingKey::FilterWords), settings.get_bool(SettingKey::PureYtMusic))
    }

    /// Nothing to filter: callers skip the work.
    pub fn is_off(&self) -> bool {
        !self.covers && !self.lofi && self.custom.is_empty() && !self.pure
    }

    pub fn pure(&self) -> bool {
        self.pure
    }

    /// The song is kept out of recommendations and the autoplay queue.
    pub fn blocks(&self, title: &str, artist: &str, album: &str) -> bool {
        if self.pure && is_video_title(title) {
            return true;
        }
        if self.lofi && [title, artist, album].iter().any(|text| LOFI.is_match(text)) {
            return true;
        }
        if self.covers && is_cover(title, artist, album) {
            return true;
        }
        self.custom.iter().any(|word| [title, artist, album].iter().any(|text| word.is_match(text)))
    }

    /// A song as QML / the home feed carry it (`title`, `artists`, `album`); other items (albums, artists,
    /// playlists) are never blocked.
    pub fn blocks_item(&self, item: &Value) -> bool {
        let kind = item["kind"].as_str().unwrap_or("track");
        let uri = item["uri"].as_str().unwrap_or("");
        let is_song = kind == "track" || uri.contains(":track:");
        is_song
            && self.blocks(
                item["title"].as_str().unwrap_or(""),
                item["artists"].as_str().or_else(|| item["subtitle"].as_str()).unwrap_or(""),
                item["album"].as_str().unwrap_or(""),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> ContentFilter {
        ContentFilter::new(mf_platform::settings::DEFAULT_FILTER_WORDS, false)
    }

    #[test]
    fn covers_are_caught_but_real_titles_are_kept() {
        let filter = defaults();
        assert!(filter.blocks("Perfect (Piano Cover)", "Someone", ""));
        assert!(filter.blocks("Shape of You - Cover", "Someone", ""));
        assert!(filter.blocks("Shape of You acoustic cover", "Someone", ""));
        assert!(filter.blocks("Song", "Best Covers Band", ""));
        assert!(!filter.blocks("Cover Me", "Bruce Springsteen", "Born in the U.S.A."));
        assert!(!filter.blocks("Under Cover of Darkness", "The Strokes", "Angles"));
        assert!(!filter.blocks("Under Cover", "Someone", ""));
    }

    #[test]
    fn lofi_and_slowed_are_caught() {
        let filter = defaults();
        assert!(filter.blocks("Tum Hi Ho (Lofi)", "Arijit Singh", ""));
        assert!(filter.blocks("Kesariya [Slowed + Reverb]", "Arijit Singh", ""));
        assert!(filter.blocks("Song", "Chillhop Music", ""));
        assert!(!filter.blocks("Kesariya", "Arijit Singh", "Brahmastra"));
    }

    #[test]
    fn custom_words_match_whole_words_only() {
        let filter = ContentFilter::new(&["remix", "8d"], false);
        assert!(filter.blocks("Levitating (Remix)", "Dua Lipa", ""));
        assert!(filter.blocks("Believer 8D Audio", "Imagine Dragons", ""));
        assert!(!filter.blocks("Remixed Feelings", "Someone", ""), "a whole word, not part of one");
        assert!(!filter.blocks("Kesariya (Lofi)", "Arijit Singh", ""), "lofi is not on this list");
    }

    #[test]
    fn pure_mode_drops_music_videos_only() {
        let pure = ContentFilter::new(&[] as &[&str], true);
        assert!(pure.blocks("Kesariya (Official Video)", "Arijit Singh", ""));
        assert!(pure.blocks("Perfect - Official Music Video", "Ed Sheeran", ""));
        assert!(pure.blocks("Aawas | Lyric Video", "Bintu Pabra", ""));
        assert!(!pure.blocks("Perfect", "Ed Sheeran", "Divide"));
        assert!(!ContentFilter::new(&[] as &[&str], false).blocks("Kesariya (Official Video)", "Arijit Singh", ""));
        assert!(is_video_shelf("Music videos for you"));
        assert!(!is_video_shelf("Quick picks"));
    }

    #[test]
    fn only_songs_are_blocked() {
        let filter = defaults();
        let song = serde_json::json!({ "uri": "youtube:track:a", "title": "Song (Cover)", "artists": "X" });
        let album = serde_json::json!({ "kind": "album", "uri": "youtube:album:b", "title": "Covers", "artists": "X" });
        assert!(filter.blocks_item(&song));
        assert!(!filter.blocks_item(&album));
        assert!(ContentFilter::new(&[] as &[&str], false).is_off());
    }
}
