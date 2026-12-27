//! Additional multi-source lyrics providers ported from ThePixelMusic and Mornye:
//!
//! - `lrc.red` (TTML, word- and line-synced, ISRC validated)
//! - `BetterLyrics` (`https://lyrics-api.boidu.dev/getLyrics`, Apple TTML; 401/404 = miss)
//! - `LyricsPlus` (`https://lyricsplus.binimum.org/v2/lyrics/get`, KPOE syllable JSON)
//! - `Apple Music` (anonymous web token + `lyrics.paxsenix.org/apple-music/lyrics`, syllable JSON)
//! - `Zarz-LRC` (Mornye's `mornye_lyrics`, `api.zarz.moe/apple-music/lyrics?v=1`, syllable JSON)
//! - `AMLL TTML (NetEase)` (`https://amlldb.bikonoo.com/lyrics/ncm-lyrics/{id}`)
//! - `KuGou` (`https://krcs.kugou.com`, base64 LRC)
//! - `QQ Music` (`https://c.y.qq.com`, smartbox + detail duration check + base64 LRC)
use std::collections::HashSet;
use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

use base64::Engine;
use base64::alphabet::STANDARD;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use regex::Regex;
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, AUTHORIZATION, ORIGIN, REFERER};
use serde::Deserialize;
use serde_json::Value;

use crate::lrc::{build_from_timed_lines, group_syllables, lines_from_lrc, parse_enhanced_lrc, round3};
use crate::sources::{HttpError, SearchHit, http_text_opt, http_text_ua, timeout};
use crate::text::{clean_title, is_meta_line, is_placeholder, norm, primary_artist, similar, version_tags};
use crate::ttml::parse_ttml;
use crate::{Line, LyricsQuery, LyricsResult};

pub const APP_USER_AGENT: &str = "PixelMusicDesktop/1.0 (https://github.com/Rajat-Solankii/PixelMusic-src)";
const LRC_RED_BASE: &str = "https://lrc.red";
const BETTER_LYRICS_URL: &str = "https://lyrics-api.boidu.dev/getLyrics";
const LYRICS_PLUS_URL: &str = "https://lyricsplus.binimum.org/v2/lyrics/get";
const AMLLDB_NCM_BASE: &str = "https://amlldb.bikonoo.com/lyrics/ncm-lyrics/";
const KUGOU_BASE: &str = "https://krcs.kugou.com";
const QQ_REFERER: &str = "https://y.qq.com/";
const APPLE_INDEX_RE: &str = r#"/assets/index~[^"' <]+\.js"#;
const APPLE_TOKEN_RE: &str = r"eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+";

static APPLE_INDEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(APPLE_INDEX_RE).unwrap());
static APPLE_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(APPLE_TOKEN_RE).unwrap());
static APPLE_TOKEN_CACHE: OnceLock<tokio::sync::Mutex<String>> = OnceLock::new();
static ARTIST_SPLIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s*(?:,|&|/|\||;|\bfeat\.?\b|\bft\.?\b|\bfeaturing\b|\bx\b|\band\b|\bи\b)\s*").unwrap());
static TOPIC_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s*-\s*topic$").unwrap());

fn token_cache() -> &'static tokio::sync::Mutex<String> {
    APPLE_TOKEN_CACHE.get_or_init(|| tokio::sync::Mutex::new(String::new()))
}

/// Strictly validate an ISRC before placing it in `/s/{ISRC}.ttml`.
pub fn valid_isrc(raw: &str) -> Option<String> {
    let isrc = raw.trim().to_ascii_uppercase();
    (isrc.len() == 12 && isrc.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(isrc)
}

fn split_artists(raw: &str) -> Vec<String> {
    let cleaned = TOPIC_SUFFIX.replace(raw.trim(), "");
    ARTIST_SPLIT
        .split(&cleaned)
        .map(norm)
        .filter(|s| !s.is_empty() && s != "unknown" && s != "unknownartist" && s != "variousartists")
        .collect()
}

fn artists_overlap(query_artist: &str, candidate_artist: &str) -> bool {
    let qa = split_artists(query_artist);
    if qa.is_empty() {
        return true;
    }
    let ca = split_artists(candidate_artist);
    if ca.is_empty() {
        return false;
    }
    qa.iter().any(|q| ca.iter().any(|c| q == c || (q.len() >= 3 && c.contains(q.as_str())) || (c.len() >= 3 && q.contains(c.as_str()))))
}

fn duration_ok(candidate_secs: f64, target_secs: f64) -> bool {
    if target_secs <= 0.0 || candidate_secs <= 0.0 {
        return true;
    }
    let tol = (target_secs * 0.03).max(4.0);
    (candidate_secs - target_secs).abs() <= tol
}

fn version_compatible(candidate_title: &str, target_title: &str) -> bool {
    let ct: HashSet<&str> = version_tags(candidate_title).into_iter().collect();
    let tt: HashSet<&str> = version_tags(target_title).into_iter().collect();
    ct == tt
}

fn decode_base64_utf8(raw: &str) -> Option<String> {
    let clean: Vec<u8> = raw.bytes().filter(|b| !matches!(b, b'\r' | b'\n' | b' ' | b'\t')).collect();
    let std_cfg = GeneralPurpose::new(
        &STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    let bytes = std_cfg.decode(&clean).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_lrc_or_enhanced(source: &str, raw: &str, duration: f64) -> Option<LyricsResult> {
    if let Some(lines) = parse_enhanced_lrc(raw, duration) {
        let texts: Vec<String> = lines.iter().map(Line::text).collect();
        if !is_placeholder(texts.iter().map(String::as_str)) {
            let kind = if crate::has_real_word_timing(&lines) { "word" } else { "line" };
            return Some(LyricsResult::found(source, kind, lines));
        }
    }
    let pairs = lines_from_lrc(raw);
    if !pairs.is_empty() && !is_placeholder(pairs.iter().map(|(_, t)| t.as_str())) {
        let lines = build_from_timed_lines(&pairs, duration);
        if !lines.is_empty() {
            return Some(LyricsResult::found(source, "line", lines));
        }
    }
    // Untimed fallback: keep static plain text if it isn't a placeholder.
    let plain_lines = crate::plain_lines(raw.trim());
    let texts: Vec<String> = plain_lines.iter().map(Line::text).collect();
    if plain_lines.iter().any(|l| !l.text().is_empty()) && !is_placeholder(texts.iter().map(String::as_str)) {
        return Some(LyricsResult::found(source, "plain", plain_lines));
    }
    None
}

// ── lrc.red (TTML, word/line/plain) ──────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LrcRedSearch {
    hits: Vec<LrcRedHit>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct LrcRedHit {
    pub isrc: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
}

pub fn pick_lrc_red_hit<'a>(hits: &'a [LrcRedHit], query: &LyricsQuery) -> Option<&'a LrcRedHit> {
    let target_full = norm(&query.title);
    let target_base = norm(&clean_title(&query.title));
    if target_full.is_empty() && target_base.is_empty() {
        return None;
    }
    hits.iter()
        .filter_map(|hit| {
            valid_isrc(&hit.isrc)?;
            let hit_full = norm(&hit.title);
            let hit_base = norm(&clean_title(&hit.title));
            let exact = !target_full.is_empty() && hit_full == target_full;
            let base = !target_base.is_empty() && hit_base == target_base;
            if !exact && !base {
                return None;
            }
            if !version_compatible(&hit.title, &query.title) {
                return None;
            }
            if !artists_overlap(&query.artist, &hit.artist) {
                return None;
            }
            if !duration_ok(hit.duration, query.duration) {
                return None;
            }
            let diff = if query.duration > 0.0 && hit.duration > 0.0 { (hit.duration - query.duration).abs() } else { 0.0 };
            Some((hit, exact, diff))
        })
        .min_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.total_cmp(&b.2)))
        .map(|(hit, _, _)| hit)
}

pub async fn lrc_red_search_hits(http: &reqwest::Client, query: &str) -> Result<Vec<SearchHit>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let url = format!("{LRC_RED_BASE}/search.json");
    let Some(body) = http_text_opt(APP_USER_AGENT, &[404], || http.get(&url).query(&[("q", q)]).timeout(timeout())).await? else {
        return Ok(Vec::new());
    };
    let parsed: LrcRedSearch = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let mut seen = HashSet::new();
    let hits = parsed
        .hits
        .into_iter()
        .filter_map(|hit| {
            let isrc = valid_isrc(&hit.isrc)?;
            if !seen.insert(isrc.clone()) {
                return None;
            }
            let id = -((isrc.bytes().fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(u32::from(b))) & 0x7fff_ffff).max(1) as i64);
            Some(SearchHit {
                id,
                source: "lrc.red".into(),
                isrc,
                title: hit.title,
                artist: hit.artist,
                album: hit.album,
                duration: hit.duration,
                synced: String::new(),
                plain: String::new(),
                instrumental: false,
            })
        })
        .collect();
    Ok(hits)
}

pub async fn lrc_red_fetch_isrc(http: &reqwest::Client, raw_isrc: &str, duration: f64) -> Result<Option<LyricsResult>, String> {
    let Some(isrc) = valid_isrc(raw_isrc) else { return Ok(None) };
    let url = format!("{LRC_RED_BASE}/s/{isrc}.ttml");
    let Some(ttml) = http_text_opt(APP_USER_AGENT, &[404], || {
        http.get(&url).header(ACCEPT, "application/ttml+xml, application/xml").timeout(timeout())
    })
    .await?
    else {
        return Ok(None);
    };
    Ok(parse_ttml(&ttml, "lrc.red", duration))
}

pub async fn lrc_red_fetch(http: &reqwest::Client, query: &LyricsQuery) -> Result<Option<LyricsResult>, String> {
    let q = format!("{} {}", clean_title(&query.title), primary_artist(&query.artist));
    let q = q.trim();
    if q.is_empty() {
        return Ok(None);
    }
    let url = format!("{LRC_RED_BASE}/search.json");
    let Some(body) = http_text_opt(APP_USER_AGENT, &[404], || http.get(&url).query(&[("q", q)]).timeout(timeout())).await? else {
        return Ok(None);
    };
    let parsed: LrcRedSearch = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let Some(hit) = pick_lrc_red_hit(&parsed.hits, query) else { return Ok(None) };
    lrc_red_fetch_isrc(http, &hit.isrc, query.duration).await
}

// ── BetterLyrics (Apple Music TTML) ──────────────────────────────────────────

#[derive(Default, Deserialize)]
#[serde(default)]
struct BetterLyricsResponse {
    ttml: String,
}

pub async fn better_lyrics_fetch(http: &reqwest::Client, query: &LyricsQuery) -> Result<Option<LyricsResult>, String> {
    let title = clean_title(&query.title);
    let artist = primary_artist(&query.artist);
    if title.is_empty() || artist.is_empty() {
        return Ok(None);
    }
    let mut params = vec![("s", title), ("a", artist)];
    if query.duration > 0.0 && query.duration.is_finite() {
        params.push(("d", (query.duration.round() as i64).to_string()));
    }
    // Without an API key BetterLyrics returns 401/404 for uncached songs — treat as a miss, not an outage.
    let Some(body) = http_text_opt(APP_USER_AGENT, &[401, 404], || {
        http.get(BETTER_LYRICS_URL).query(&params).timeout(timeout())
    })
    .await?
    else {
        return Ok(None);
    };
    let payload: BetterLyricsResponse = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    if payload.ttml.trim().is_empty() {
        return Ok(None);
    }
    Ok(parse_ttml(&payload.ttml, "BetterLyrics", query.duration))
}

// ── LyricsPlus (KPOE v2 syllable JSON) ───────────────────────────────────────

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct KpoeResponse {
    #[serde(rename = "type")]
    kind: String,
    metadata: KpoeMetadata,
    selected_song_metadata: KpoeMetadata,
    processing_time: KpoeProcessing,
    lyrics: Vec<KpoeLine>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct KpoeProcessing {
    selected_song_metadata: KpoeMetadata,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct KpoeMetadata {
    title: String,
    artist: String,
    duration: f64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct KpoeLine {
    time: f64,
    duration: f64,
    text: String,
    syllabus: Vec<KpoeSyllable>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct KpoeSyllable {
    text: String,
    time: f64,
    duration: f64,
    is_background: bool,
}

pub fn parse_kpoe_json(body: &str, query: &LyricsQuery) -> Option<LyricsResult> {
    let payload: KpoeResponse = serde_json::from_str(body).ok()?;
    if payload.lyrics.is_empty() {
        return None;
    }
    // Reject mismatches (including wrong versions like "(Remix)" or wrong duration).
    // LyricsPlus v2 puts song metadata under `processingTime.selectedSongMetadata` (not `metadata`).
    let meta_title = if !payload.processing_time.selected_song_metadata.title.is_empty() {
        &payload.processing_time.selected_song_metadata.title
    } else if !payload.selected_song_metadata.title.is_empty() {
        &payload.selected_song_metadata.title
    } else {
        &payload.metadata.title
    };
    let meta_artist = if !payload.processing_time.selected_song_metadata.artist.is_empty() {
        &payload.processing_time.selected_song_metadata.artist
    } else if !payload.selected_song_metadata.artist.is_empty() {
        &payload.selected_song_metadata.artist
    } else {
        &payload.metadata.artist
    };
    let meta_dur = if payload.processing_time.selected_song_metadata.duration > 0.0 {
        payload.processing_time.selected_song_metadata.duration
    } else if payload.selected_song_metadata.duration > 0.0 {
        payload.selected_song_metadata.duration
    } else {
        payload.metadata.duration
    };
    if !meta_title.is_empty() {
        if !similar(&clean_title(meta_title), &clean_title(&query.title)) {
            return None;
        }
        if !version_compatible(meta_title, &query.title) {
            return None;
        }
    }
    if !meta_artist.is_empty() && !artists_overlap(&query.artist, meta_artist) {
        return None;
    }
    if meta_dur > 0.0 && !duration_ok(meta_dur, query.duration) {
        return None;
    }

    let kpoe_kind = payload.kind.to_ascii_lowercase();
    let is_word = matches!(kpoe_kind.as_str(), "word" | "syllable");
    let is_plain = matches!(kpoe_kind.as_str(), "static" | "plain" | "unsynced");
    if is_word {
        let mut lines = Vec::new();
        for ln in &payload.lyrics {
            let mut syls: Vec<&KpoeSyllable> = ln.syllabus.iter().filter(|s| !s.is_background).collect();
            if syls.is_empty() {
                syls = ln.syllabus.iter().collect();
            }
            if syls.is_empty() || (syls.len() == 1 && syls[0].text.split_whitespace().count() > 1) {
                let raw_text = if syls.len() == 1 { syls[0].text.trim() } else { ln.text.trim() };
                if !raw_text.is_empty() && !is_meta_line(raw_text) {
                    let t = ln.time / 1000.0;
                    lines.extend(build_from_timed_lines(&[(t, raw_text.to_owned())], query.duration));
                }
                continue;
            }
            let mut timed: Vec<(String, f64, f64)> = Vec::with_capacity(syls.len());
            for (idx, s) in syls.iter().enumerate() {
                let start = s.time / 1000.0;
                let mut end = if s.duration > 0.0 {
                    (s.time + s.duration) / 1000.0
                } else if let Some(next) = syls.get(idx + 1) {
                    next.time / 1000.0
                } else {
                    (ln.time + ln.duration) / 1000.0
                };
                if end < start {
                    end = start;
                }
                if s.text.chars().all(|c| c.is_whitespace()) {
                    if let Some(prev) = timed.last_mut()
                        && !prev.0.ends_with(char::is_whitespace)
                    {
                        prev.0.push(' ');
                    }
                } else {
                    timed.push((s.text.clone(), start, end));
                }
            }
            let plain: String = timed.iter().map(|(x, _, _)| x.as_str()).collect();
            if plain.trim().is_empty() || is_meta_line(plain.trim()) {
                continue;
            }
            let words = group_syllables(&timed);
            if let Some(last) = words.last() {
                let start = round3(ln.time / 1000.0);
                let end = round3(start.max((ln.time + ln.duration) / 1000.0).max(last.e));
                lines.push(Line::words(start, end, words, false));
            }
        }
        if !lines.is_empty() {
            let kind = if crate::has_real_word_timing(&lines) { "word" } else { "line" };
            return Some(LyricsResult::found("LyricsPlus", kind, lines));
        }
    }

    if !is_plain {
        let pairs: Vec<(f64, String)> = payload
            .lyrics
            .iter()
            .filter_map(|ln| {
                let text = ln.text.trim();
                (!text.is_empty() && !is_meta_line(text)).then(|| (ln.time / 1000.0, text.to_owned()))
            })
            .collect();
        let all_zero = pairs.len() > 1 && pairs.iter().all(|(t, _)| *t <= 0.0);
        if !pairs.is_empty() && !all_zero {
            let lines = build_from_timed_lines(&pairs, query.duration);
            if !lines.is_empty() {
                return Some(LyricsResult::found("LyricsPlus", "line", lines));
            }
        }
    }
    let plain_text: Vec<&str> = payload
        .lyrics
        .iter()
        .map(|ln| ln.text.trim())
        .filter(|t| !t.is_empty() && !is_meta_line(t))
        .collect();
    if plain_text.is_empty() {
        return None;
    }
    let lines = crate::plain_lines(&plain_text.join("\n"));
    (!lines.is_empty()).then(|| LyricsResult::found("LyricsPlus", "plain", lines))
}

pub async fn lyrics_plus_fetch(http: &reqwest::Client, query: &LyricsQuery) -> Result<Option<LyricsResult>, String> {
    let title = clean_title(&query.title);
    let artist = primary_artist(&query.artist);
    if title.is_empty() || artist.is_empty() {
        return Ok(None);
    }
    let mut params = vec![("title", title), ("artist", artist)];
    if !query.album.is_empty() {
        params.push(("album", query.album.clone()));
    }
    if query.duration > 0.0 && query.duration.is_finite() {
        params.push(("duration", (query.duration.round() as i64).to_string()));
    }
    let Some(body) = http_text_opt(APP_USER_AGENT, &[404], || {
        http.get(LYRICS_PLUS_URL).query(&params).timeout(timeout())
    })
    .await?
    else {
        return Ok(None);
    };
    Ok(parse_kpoe_json(&body, query))
}

// ── Apple Music catalog + Paxsenix / Mornye (Zarz-LRC) ───────────────────────

#[derive(Default, Deserialize)]
#[serde(default)]
struct AppleSearchResponse {
    results: AppleSearchResults,
    resources: AppleSearchResources,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AppleSearchResults {
    songs: AppleSearchSongs,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AppleSearchSongs {
    data: Vec<AppleSongRef>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AppleSongRef {
    id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AppleSearchResources {
    songs: std::collections::HashMap<String, AppleSongResource>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AppleSongResource {
    attributes: AppleSongAttributes,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AppleSongAttributes {
    name: String,
    artist_name: String,
    duration_in_millis: f64,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AppleLyricsPayload {
    #[serde(rename = "type")]
    kind: String,
    content: Vec<AppleLine>,
    elrc: String,
    plain: String,
    ttml_content: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AppleLine {
    timestamp: f64,
    endtime: f64,
    text: Vec<AppleDetail>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AppleDetail {
    text: String,
    part: bool,
    timestamp: Option<f64>,
    endtime: Option<f64>,
}

async fn apple_web_token(http: &reqwest::Client) -> Result<String, String> {
    let mut cached = token_cache().lock().await;
    if !cached.is_empty() {
        return Ok(cached.clone());
    }
    let html = http_text_ua(crate::USER_AGENT, || http.get("https://beta.music.apple.com").timeout(timeout())).await?;
    let index = APPLE_INDEX.find(&html).ok_or("apple music index script not found")?;
    let script_url = format!("https://beta.music.apple.com{}", index.as_str());
    let js = http_text_ua(crate::USER_AGENT, || http.get(&script_url).timeout(timeout())).await?;
    let token = APPLE_TOKEN.find(&js).ok_or("apple music token not found")?.as_str().to_owned();
    *cached = token.clone();
    Ok(token)
}

async fn apple_catalog_search(http: &reqwest::Client, token: &str, q: &str) -> Result<Option<AppleSearchResponse>, HttpError> {
    let auth = format!("Bearer {token}");
    let url = "https://amp-api.music.apple.com/v1/catalog/us/search";
    let Some(body) = http_text_opt(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:95.0) Gecko/20100101 Firefox/95.0",
        &[401, 404],
        || {
            http.get(url)
                .query(&[
                    ("term", q),
                    ("types", "songs"),
                    ("limit", "15"),
                    ("l", "en-US"),
                    ("platform", "web"),
                    ("format[resources]", "map"),
                    ("include[songs]", "artists"),
                ])
                .header(AUTHORIZATION, &auth)
                .header(ORIGIN, "https://music.apple.com")
                .header(REFERER, "https://music.apple.com/")
                .header(ACCEPT, "application/json")
                .header(ACCEPT_LANGUAGE, "en-US,en;q=0.5")
                .header("x-apple-renewal", "true")
                .timeout(timeout())
        },
    )
    .await?
    else {
        return Ok(None);
    };
    serde_json::from_str(&body).map(Some).map_err(|e| HttpError::Json(e.to_string()))
}

pub async fn apple_song_id(http: &reqwest::Client, query: &LyricsQuery) -> Result<Option<String>, String> {
    let q = format!("{} {}", clean_title(&query.title), primary_artist(&query.artist));
    let q = q.trim();
    if q.is_empty() {
        return Ok(None);
    }
    let token = apple_web_token(http).await?;
    let search = match apple_catalog_search(http, &token, q).await? {
        Some(res) => res,
        None => {
            {
                let mut cached = token_cache().lock().await;
                if *cached == token {
                    cached.clear();
                }
            }
            let refreshed = apple_web_token(http).await?;
            match apple_catalog_search(http, &refreshed, q).await? {
                Some(res) => res,
                None => return Ok(None),
            }
        }
    };
    let best = search
        .results
        .songs
        .data
        .iter()
        .filter_map(|item| {
            let attr = &search.resources.songs.get(&item.id)?.attributes;
            if !similar(&clean_title(&attr.name), &clean_title(&query.title)) {
                return None;
            }
            if !version_compatible(&attr.name, &query.title) {
                return None;
            }
            if !artists_overlap(&query.artist, &attr.artist_name) {
                return None;
            }
            let dur = attr.duration_in_millis / 1000.0;
            if !duration_ok(dur, query.duration) {
                return None;
            }
            let exact = norm(&attr.name) == norm(&query.title);
            let diff = if query.duration > 0.0 && dur > 0.0 { (dur - query.duration).abs() } else { 0.0 };
            Some((&item.id, exact, diff))
        })
        .min_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.total_cmp(&b.2)))
        .map(|(id, _, _)| id.clone());
    Ok(best)
}

pub fn parse_apple_json(raw: &str, source: &str, duration: f64) -> Option<LyricsResult> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('<') {
        return None;
    }
    let payload: AppleLyricsPayload = serde_json::from_str(trimmed).ok()?;
    let kind = payload.kind.trim().to_ascii_lowercase();

    if !payload.content.is_empty() {
        let has_syllables = kind == "syllable"
            || payload.content.iter().any(|ln| ln.text.iter().any(|d| d.timestamp.is_some()));
        if has_syllables && kind != "unsynced" {
            let mut lines = Vec::new();
            for ln in &payload.content {
                // If the whole multi-word line is stuffed into a single element, treat it as line-synced
                // so words are split properly for wrapping and interpolation.
                let is_single_line_blob = ln.text.len() == 1 && ln.text[0].text.split_whitespace().count() > 1;
                if is_single_line_blob {
                    let text = ln.text[0].text.trim();
                    if !text.is_empty() && !is_meta_line(text) {
                        lines.extend(build_from_timed_lines(&[(ln.timestamp / 1000.0, text.to_owned())], duration));
                    }
                    continue;
                }
                let mut timed: Vec<(String, f64, f64)> = Vec::new();
                let mut cursor = ln.timestamp / 1000.0;
                for (idx, d) in ln.text.iter().enumerate() {
                    let s = d.timestamp.map_or(cursor, |v| v / 1000.0);
                    let next_s = ln.text.get(idx + 1).and_then(|n| n.timestamp).map(|v| v / 1000.0);
                    let mut e = d.endtime.map(|v| v / 1000.0).or(next_s).unwrap_or_else(|| (ln.endtime / 1000.0).max(s));
                    if e < s {
                        e = s;
                    }
                    cursor = e;
                    let mut txt = d.text.clone();
                    if !d.part && idx + 1 < ln.text.len() && !txt.ends_with(char::is_whitespace) {
                        txt.push(' ');
                    }
                    if !txt.trim().is_empty() {
                        timed.push((txt, s, e));
                    }
                }
                let plain: String = timed.iter().map(|(x, _, _)| x.as_str()).collect();
                if plain.trim().is_empty() || is_meta_line(plain.trim()) {
                    continue;
                }
                let words = group_syllables(&timed);
                if let Some(last) = words.last() {
                    let start = round3(ln.timestamp / 1000.0);
                    let end = round3(start.max(ln.endtime / 1000.0).max(last.e));
                    lines.push(Line::words(start, end, words, false));
                }
            }
            if !lines.is_empty() {
                let result_kind = if crate::has_real_word_timing(&lines) { "word" } else { "line" };
                return Some(LyricsResult::found(source, result_kind, lines));
            }
        }
        if kind != "unsynced" {
            let pairs: Vec<(f64, String)> = payload
                .content
                .iter()
                .filter_map(|ln| {
                    let text: String = ln.text.iter().map(|d| d.text.as_str()).collect();
                    let text = text.trim();
                    (!text.is_empty() && !is_meta_line(text)).then(|| (ln.timestamp / 1000.0, text.to_owned()))
                })
                .collect();
            if !pairs.is_empty() {
                let lines = build_from_timed_lines(&pairs, duration);
                if !lines.is_empty() {
                    return Some(LyricsResult::found(source, "line", lines));
                }
            }
        }
    }
    if !payload.elrc.trim().is_empty()
        && let Some(res) = parse_lrc_or_enhanced(&source, &payload.elrc, duration)
    {
        return Some(res);
    }
    if !payload.ttml_content.trim().is_empty()
        && let Some(res) = parse_ttml(&payload.ttml_content, source, duration)
    {
        return Some(res);
    }
    if !payload.plain.trim().is_empty() {
        let lines = crate::plain_lines(payload.plain.trim());
        if lines.iter().any(|l| !l.text().is_empty()) {
            return Some(LyricsResult::found(source, "plain", lines));
        }
    }
    None
}

/// Fetch Apple Music lyrics via Paxsenix's unrestricted `/apple-music/lyrics` endpoint.
pub async fn apple_paxsenix_fetch(http: &reqwest::Client, id: &str, duration: f64) -> Result<Option<LyricsResult>, String> {
    let Some(body) = http_text_opt(APP_USER_AGENT, &[404], || {
        http.get("https://lyrics.paxsenix.org/apple-music/lyrics")
            .query(&[("id", id)])
            .timeout(timeout())
    })
    .await?
    else {
        return Ok(None);
    };
    Ok(parse_apple_json(&body, "Apple Music", duration))
}

/// Fetch Mornye's `mornye_lyrics` backend (`Zarz-LRC`: `api.zarz.moe/apple-music/lyrics?v=1`).
/// Single-entry multi-word lines are downgraded to split `line` lyrics inside `parse_apple_json`.
pub async fn zarz_lrc_fetch(http: &reqwest::Client, id: &str, duration: f64) -> Result<Option<LyricsResult>, String> {
    let Some(body) = http_text_opt(APP_USER_AGENT, &[404], || {
        http.get("https://api.zarz.moe/apple-music/lyrics")
            .query(&[("id", id), ("v", "1")])
            .timeout(Duration::from_secs(10))
    })
    .await?
    else {
        return Ok(None);
    };
    Ok(parse_apple_json(&body, "Zarz-LRC", duration))
}

// ── AMLL TTML DB (NetEase song id) ───────────────────────────────────────────

pub async fn amll_ncm_ttml_fetch(http: &reqwest::Client, netease_id: &str, duration: f64) -> Result<Option<LyricsResult>, String> {
    let id = netease_id.trim();
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let url = format!("{AMLLDB_NCM_BASE}{id}");
    let Some(ttml) = http_text_opt(APP_USER_AGENT, &[404], || http.get(&url).timeout(timeout())).await? else {
        return Ok(None);
    };
    if ttml.trim().is_empty() || ttml.contains("歌词不存在") {
        return Ok(None);
    }
    Ok(parse_ttml(&ttml, "AMLL TTML (NetEase)", duration))
}

// ── KuGou (direct LRC) ───────────────────────────────────────────────────────

pub async fn kugou_fetch(http: &reqwest::Client, query: &LyricsQuery) -> Result<Option<LyricsResult>, String> {
    let title = clean_title(&query.title);
    let artist = primary_artist(&query.artist);
    if title.is_empty() {
        return Ok(None);
    }
    let keyword = if artist.is_empty() { title.clone() } else { format!("{artist} - {title}") };
    let mut params = vec![
        ("ver", "1".to_owned()),
        ("man", "yes".to_owned()),
        ("client", "mobi".to_owned()),
        ("keyword", keyword),
        ("hash", String::new()),
    ];
    if query.duration > 0.0 {
        params.push(("duration", (query.duration * 1000.0).round().to_string()));
    }
    let search_url = format!("{KUGOU_BASE}/search");
    let Some(body) = http_text_opt(crate::USER_AGENT, &[404], || http.get(&search_url).query(&params).timeout(timeout())).await? else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let candidates = parsed.get("candidates").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    for cand in candidates.iter().take(5) {
        let cand_title = cand.get("song").and_then(Value::as_str).unwrap_or("");
        let cand_artist = cand.get("singer").and_then(Value::as_str).unwrap_or("");
        let cand_dur = cand.get("duration").and_then(Value::as_f64).unwrap_or(0.0) / 1000.0;
        if !duration_ok(cand_dur, query.duration) {
            continue;
        }
        if !artists_overlap(&query.artist, cand_artist) {
            continue;
        }
        if !similar(&clean_title(cand_title), &title) || !version_compatible(cand_title, &query.title) {
            continue;
        }
        let id = cand.get("id").and_then(Value::as_str).unwrap_or("");
        let key = cand.get("accesskey").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() || key.is_empty() {
            continue;
        }
        let dl_url = format!("{KUGOU_BASE}/download");
        let Some(dl_body) = http_text_opt(crate::USER_AGENT, &[404], || {
            http.get(&dl_url)
                .query(&[("ver", "1"), ("client", "pc"), ("id", id), ("accesskey", key), ("fmt", "lrc"), ("charset", "utf8")])
                .timeout(timeout())
        })
        .await?
        else {
            continue;
        };
        let dl_json: Value = match serde_json::from_str(&dl_body) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let Some(content) = dl_json.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(lrc) = decode_base64_utf8(content) else { continue };
        if let Some(res) = parse_lrc_or_enhanced("KuGou", &lrc, query.duration) {
            return Ok(Some(res));
        }
    }
    Ok(None)
}

// ── QQ Music (direct LRC) ────────────────────────────────────────────────────

pub async fn qqmusic_fetch(http: &reqwest::Client, query: &LyricsQuery) -> Result<Option<LyricsResult>, String> {
    let title = clean_title(&query.title);
    let artist = primary_artist(&query.artist);
    let q = format!("{title} {artist}").trim().to_owned();
    if q.is_empty() {
        return Ok(None);
    }
    let Some(body) = http_text_opt(crate::USER_AGENT, &[404], || {
        http.get("https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg")
            .query(&[("format", "json"), ("key", q.as_str())])
            .header(REFERER, QQ_REFERER)
            .timeout(timeout())
    })
    .await?
    else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    if parsed.get("code").and_then(Value::as_i64).unwrap_or(-1) != 0 {
        return Ok(None);
    }
    let items = parsed
        .pointer("/data/song/itemlist")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let matches: Vec<(&str, &str)> = items
        .iter()
        .filter_map(|item| {
            let mid = item.get("mid").and_then(Value::as_str)?.trim();
            let id = item.get("id").and_then(Value::as_str).unwrap_or("");
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            let singer = item.get("singer").and_then(Value::as_str).unwrap_or("").replace('/', ", ");
            if mid.is_empty() || !similar(&clean_title(name), &title) || !version_compatible(name, &query.title) {
                return None;
            }
            if !artists_overlap(&query.artist, &singer) {
                return None;
            }
            Some((mid, id))
        })
        .take(3)
        .collect();
    let mut selected = None;
    for (mid, id) in matches {
        if query.duration > 0.0
            && let Ok(Some(detail)) = http_text_opt(crate::USER_AGENT, &[404], || {
                http.get("https://c.y.qq.com/v8/fcg-bin/fcg_play_single_song.fcg")
                    .query(&[("format", "json"), ("songmid", mid)])
                    .header(REFERER, QQ_REFERER)
                    .timeout(timeout())
            })
            .await
            && let Ok(v) = serde_json::from_str::<Value>(&detail)
            && v.get("code").and_then(Value::as_i64) == Some(0)
            && let Some(interval) = v.pointer("/data/0/interval").and_then(Value::as_f64)
            && interval > 0.0
            && !duration_ok(interval, query.duration)
        {
            continue;
        }
        selected = Some((mid, id));
        break;
    }
    let Some((mid, id)) = selected else { return Ok(None) };
    let Some(lyric_body) = http_text_opt(crate::USER_AGENT, &[404], || {
        http.get("https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg")
            .query(&[
                ("format", "json"),
                ("inCharset", "utf8"),
                ("outCharset", "utf-8"),
                ("notice", "0"),
                ("platform", "yqq.json"),
                ("needNewCode", "0"),
                ("songmid", mid),
                ("songid", id),
            ])
            .header(REFERER, QQ_REFERER)
            .timeout(timeout())
    })
    .await?
    else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&lyric_body).map_err(|e| e.to_string())?;
    if parsed.get("code").and_then(Value::as_i64) != Some(0) || parsed.get("retcode").and_then(Value::as_i64) != Some(0) {
        return Ok(None);
    }
    let raw = parsed.get("lyric").and_then(Value::as_str).unwrap_or("").trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let lrc = if raw.starts_with('[') {
        raw.to_owned()
    } else {
        match decode_base64_utf8(raw) {
            Some(decoded) => decoded,
            None => return Ok(None),
        }
    };
    Ok(parse_lrc_or_enhanced("QQ Music", &lrc, query.duration))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(title: &str, artist: &str, duration: f64) -> LyricsQuery {
        LyricsQuery { title: title.into(), artist: artist.into(), duration, ..Default::default() }
    }

    #[test]
    fn validates_isrc_and_selects_best_lrc_red_hit() {
        assert_eq!(valid_isrc(" gbahs1700003 ").as_deref(), Some("GBAHS1700003"));
        assert_eq!(valid_isrc("../../secret"), None);
        assert_eq!(valid_isrc("SHORT"), None);

        let hits = vec![
            LrcRedHit { isrc: "AAA000000001".into(), title: "Song (Live)".into(), artist: "Artist".into(), duration: 200.0, ..Default::default() },
            LrcRedHit { isrc: "AAA000000002".into(), title: "Song".into(), artist: "Other".into(), duration: 200.0, ..Default::default() },
            LrcRedHit { isrc: "AAA000000003".into(), title: "Song".into(), artist: "Artist".into(), duration: 203.0, ..Default::default() },
            LrcRedHit { isrc: "AAA000000004".into(), title: "Song".into(), artist: "Artist".into(), duration: 200.5, ..Default::default() },
        ];
        assert_eq!(pick_lrc_red_hit(&hits, &q("Song", "Artist", 200.0)).unwrap().isrc, "AAA000000004");
        assert!(pick_lrc_red_hit(&hits, &q("Song (Remix)", "Artist", 200.0)).is_none());
    }

    #[test]
    fn parses_kpoe_and_apple_syllable_json() {
        let kpoe = r#"{
            "type": "Word",
            "metadata": { "title": "Shape of You", "artist": "Ed Sheeran" },
            "lyrics": [{
                "time": 1000,
                "duration": 2000,
                "text": "isn't real",
                "syllabus": [
                    { "time": 1000, "duration": 200, "text": "is" },
                    { "time": 1200, "duration": 300, "text": "n't " },
                    { "time": 1500, "duration": 500, "text": "real" },
                    { "time": 1500, "duration": 400, "text": "(oh)", "isBackground": true }
                ]
            }]
        }"#;
        let res = parse_kpoe_json(kpoe, &q("Shape of You", "Ed Sheeran", 233.0)).unwrap();
        assert_eq!((res.source.as_str(), res.kind.as_str()), ("LyricsPlus", "word"));
        let Line::Words { w, i, .. } = &res.lines[0] else { panic!() };
        assert!(!i);
        assert_eq!(w.iter().map(|w| w.x.as_str()).collect::<Vec<_>>(), vec!["isn't ", "real"]);
        assert_eq!(w[0].p, Some(vec![(2, 1.0, 1.2), (3, 1.2, 1.5)]));

        let apple = r#"{
            "type": "Syllable",
            "content": [{
                "timestamp": 1000,
                "endtime": 3000,
                "text": [
                    { "timestamp": 1000, "endtime": 1400, "part": true, "text": "Hel" },
                    { "timestamp": 1400, "endtime": 1900, "part": false, "text": "lo" },
                    { "timestamp": 2000, "endtime": 3000, "part": false, "text": "world" }
                ]
            }]
        }"#;
        let res = parse_apple_json(apple, "Apple Music", 200.0).unwrap();
        assert_eq!((res.source.as_str(), res.kind.as_str()), ("Apple Music", "word"));
        let Line::Words { w, i, .. } = &res.lines[0] else { panic!() };
        assert!(!i);
        assert_eq!(w.iter().map(|w| w.x.as_str()).collect::<Vec<_>>(), vec!["Hello ", "world"]);
        assert_eq!(w[0].p, Some(vec![(3, 1.0, 1.4), (2, 1.4, 1.9)]));
    }

    #[test]
    fn single_line_blob_in_syllable_json_downgrades_to_split_line_lyrics() {
        let blob = r#"{
            "type": "Syllable",
            "content": [{
                "timestamp": 12004,
                "endtime": 14607,
                "text": [
                    { "timestamp": 12004, "endtime": 14607, "part": false, "text": "Indo-Aryan Haryanvi DNA" }
                ]
            }]
        }"#;
        let res = parse_apple_json(blob, "Apple Music", 180.0).unwrap();
        assert_eq!((res.source.as_str(), res.kind.as_str()), ("Apple Music", "line"));
        let Line::Words { w, i, .. } = &res.lines[0] else { panic!() };
        assert!(*i);
        assert_eq!(w.iter().map(|w| w.x.as_str()).collect::<Vec<_>>(), vec!["Indo-Aryan ", "Haryanvi ", "DNA"]);
    }

    #[test]
    fn kpoe_rejects_wrong_version_and_duration_from_processing_time_metadata() {
        let wrong_version = r#"{
            "type": "Line",
            "metadata": { "source": "Deezer" },
            "lyrics": [{ "time": 8090, "duration": 3960, "text": "Intro line" }],
            "processingTime": {
                "selectedSongMetadata": {
                    "title": "Gundey Dore Pe (Remix)",
                    "artist": "Sachin Jaat",
                    "duration": 177
                }
            }
        }"#;
        assert!(parse_kpoe_json(wrong_version, &q("Gundey Dore Pe", "Sachin Jaat", 171.0)).is_none());
        assert!(parse_kpoe_json(wrong_version, &q("Gundey Dore Pe (Remix)", "Sachin Jaat", 177.0)).is_some());
    }

    #[test]
    fn parses_static_kpoe_and_untimed_lrc_as_plain() {
        let static_kpoe = r#"{
            "type": "Static",
            "metadata": { "title": "Song", "artist": "Artist" },
            "lyrics": [
                { "time": 0, "text": "First line" },
                { "time": 0, "text": "Second line" }
            ]
        }"#;
        let res = parse_kpoe_json(static_kpoe, &q("Song", "Artist", 120.0)).unwrap();
        assert_eq!((res.source.as_str(), res.kind.as_str()), ("LyricsPlus", "plain"));
        assert_eq!(res.lines.len(), 2);

        let all_zero_kpoe = r#"{
            "type": "Line",
            "metadata": { "title": "Song", "artist": "Artist" },
            "lyrics": [
                { "time": 0, "text": "One" },
                { "time": 0, "text": "Two" }
            ]
        }"#;
        let res = parse_kpoe_json(all_zero_kpoe, &q("Song", "Artist", 120.0)).unwrap();
        assert_eq!(res.kind, "plain");

        let plain = parse_lrc_or_enhanced("KuGou", "Just plain text\nSecond line", 20.0).unwrap();
        assert_eq!((plain.source.as_str(), plain.kind.as_str()), ("KuGou", "plain"));
        assert!(parse_lrc_or_enhanced("KuGou", "纯音乐，请欣赏", 20.0).is_none());
    }

    #[test]
    fn parses_base64_and_rejects_placeholder_lrc() {
        let encoded = base64::engine::general_purpose::STANDARD.encode("[00:01.00]Hello\r\n[00:05.00]World\n");
        let lrc = decode_base64_utf8(&encoded).unwrap();
        let res = parse_lrc_or_enhanced("KuGou", &lrc, 20.0).unwrap();
        assert_eq!((res.source.as_str(), res.kind.as_str()), ("KuGou", "line"));
        assert!(parse_lrc_or_enhanced("KuGou", "[00:00.00]纯音乐，请欣赏", 20.0).is_none());
    }
}
