//! Stream resolution (`StreamResolver.kt`): `POST player` for a video, then the best playable audio format —
//! preferring Opus in WebM (`audio/webm; codecs="opus"`, itag 251/774 usually) and falling back to `audio/mp4`
//! (AAC, itag 140 usually) when Opus is unavailable or only offered at a lower quality tier.
//!
//! Tier 1 is the signed-out clients (the anonymous visitor id, never the account's) without a PO token: every
//! `ANDROID_VR` build, then iOS, as the Android app's `STREAM_FALLBACK_CLIENTS` does; a bot check first gets a fresh
//! visitor id and the same client again (`anonymous_stage`). Direct URLs when it works. After `LOGIN_REQUIRED` or a bot check it rests for [`COOLDOWN`], twice as long after
//! each bot check in a row (up to [`MAX_REST_DOUBLINGS`] times: an address YouTube distrusts stays distrusted for
//! hours, and each try costs a song a round trip). With an account,
//! the same client is then asked for the user (`ANDROID_VR_USER`: the account's visitor id and `onBehalfOfUser`;
//! the client refuses browser cookies). It rests after a bot check or a refused request.
//!
//! The last tier is the web player (`WEB_REMIX`, as the user when signed in): the request carries the player
//! script's `signatureTimestamp` and a PO token bound to the video (`potoken.rs`, minted with the API key the
//! player script carries), the chosen format's signature and `n` go through the player's own code (`cipher.rs`),
//! and the URL gets `&pot=`. When the account's request is bot-checked, it is asked once more anonymously. It
//! rests after two technical failures in a row (script, BotGuard, HTTP), not after a song's own refusal.
//!
//! Results are cached until shortly before the URL's `expire=`; concurrent requests for one video share a
//! resolution. Signing in or out drops the cache, the rests, the PO tokens and the minter.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use serde_json::{Value, json};
use sf_player::engine::youtube::{StreamSource, YtStream};

use super::cipher::Cipher;
use super::client::{
    ANDROID_MUSIC, ANDROID_VR, ANDROID_VR_1_37, ANDROID_VR_1_43, ANDROID_VR_USER, ClientPreset, IOS, InnerTube, Login,
    TVHTML5, TVHTML5_SIMPLY_EMBEDDED_PLAYER, WEB_CREATOR, WEB_REMIX,
};
use super::jsworker::JsWorker;
use super::potoken::PoTokens;
use super::{Result, YouTubeError, YouTubeService};

/// How long a tier rests after it was refused.
pub const COOLDOWN: Duration = Duration::from_secs(15 * 60);
/// How many times a tier's rest doubles after bot checks in a row (15 min → 2 h).
pub const MAX_REST_DOUBLINGS: u32 = 3;
/// Most streams kept.
const CACHE_LIMIT: usize = 200;
/// A URL counts as expired this long before its `expire=`.
const EXPIRY_MARGIN_SECS: u64 = 600;
/// Validity of a URL without `expire=`.
const DEFAULT_TTL_SECS: u64 = 3600;
/// Bitrate the data saver aims for.
const DATA_SAVER_BPS: i64 = 64_000;
/// Technical failures of the web tier in a row before it rests.
const WEB_FAILURE_LIMIT: u32 = 2;
/// How long a tier whose URL was refused for a video is skipped for that video. A tier often hands out the same
/// kind of refused URL again (an ANDROID_VR URL that YouTube stops serving part-way): the player's retry then
/// asks the next tier instead of getting another refused URL.
const REFUSED_TTL: Duration = Duration::from_secs(30 * 60);
/// `YtStream::source` of a stream ANDROID_VR gave for the account (the preset's own name is ANDROID_VR's).
const ANDROID_VR_USER_SOURCE: &str = "ANDROID_VR_USER";

type Flight = Shared<BoxFuture<'static, Result<YtStream>>>;

struct Cached {
    stream: YtStream,
    /// unix seconds
    valid_until: u64,
    added: Instant,
}

#[derive(Default)]
struct Tiers {
    android_vr_until: Option<Instant>,
    /// bot checks in a row (a stream it gives starts over)
    android_vr_strikes: u32,
    /// what ANDROID_VR said when it began to rest, reported while it rests
    android_vr_reason: String,
    /// ANDROID_VR for the user, after a bot check or a refused request of its own
    android_vr_user_until: Option<Instant>,
    android_vr_user_strikes: u32,
    web_failures: u32,
    web_until: Option<Instant>,
    /// when the anonymous visitor id was last replaced after a bot check
    visitor_rotated: Option<Instant>,
    /// each fallback client ("ANDROID_VR 1.43.32", "TVHTML5 …") on its own: until when it rests after a bot check or
    /// a refused request, and its strikes in a row; a client that answers starts over
    clients: HashMap<String, (Instant, u32, String)>,
}

fn client_key(preset: &ClientPreset) -> String {
    format!("{} {}", preset.name, preset.version)
}

impl Streams {
    /// While the client rests: the reason it was refused with ("" for a failed request).
    fn client_resting(&self, preset: &ClientPreset) -> Option<String> {
        lock(&self.tiers)
            .clients
            .get(&client_key(preset))
            .filter(|(until, _, _)| Instant::now() < *until)
            .map(|(_, _, reason)| reason.clone())
    }

    /// Rest one fallback client (longer after each strike in a row), remembering why.
    fn rest_client(&self, preset: &ClientPreset, reason: &str) {
        let mut tiers = lock(&self.tiers);
        let entry = tiers.clients.entry(client_key(preset)).or_insert((Instant::now(), 0, String::new()));
        entry.1 += 1;
        entry.0 = Instant::now() + rest_after(entry.1);
        entry.2 = reason.to_owned();
        log::info!("youtube streams: {} rests for {:?}", client_key(preset), rest_after(entry.1));
    }

    fn client_answered(&self, preset: &ClientPreset) {
        lock(&self.tiers).clients.remove(&client_key(preset));
    }
}

/// The signed-out clients in the order they are asked (the Android app's `STREAM_FALLBACK_CLIENTS` without the
/// ones that need an account): every `ANDROID_VR` build, then iOS. All give direct URLs without a PO token.
const ANONYMOUS_CLIENTS: [&ClientPreset; 4] = [&ANDROID_VR, &ANDROID_VR_1_43, &ANDROID_VR_1_37, &IOS];
/// A bot check replaces the anonymous visitor id at most this often (each replacement is one more request).
const VISITOR_ROTATION_GAP: Duration = Duration::from_secs(120);

/// A signed-in fallback client and how it is asked.
struct SignedInClient {
    preset: &'static ClientPreset,
    /// ciphered URLs (through the player script); false: direct URLs
    ciphered: bool,
    /// a PO token goes with the request (the web clients)
    with_token: bool,
}

const SIGNED_IN_CLIENTS: [SignedInClient; 4] = [
    SignedInClient { preset: &TVHTML5, ciphered: true, with_token: false },
    SignedInClient { preset: &WEB_CREATOR, ciphered: true, with_token: true },
    SignedInClient { preset: &ANDROID_MUSIC, ciphered: false, with_token: false },
    SignedInClient { preset: &TVHTML5_SIMPLY_EMBEDDED_PLAYER, ciphered: true, with_token: false },
];

/// The signed-in fallback clients in turn, as the user. A client that is bot-checked or refused outright (HTTP 4xx,
/// a failed script or token) rests on its own; a song's own refusal is kept in `last_error` and the next client
/// is asked.
async fn signed_in_stage(
    client: &InnerTube,
    streams: &Streams,
    clients: &[SignedInClient],
    video_id: &str,
    data_saver: bool,
    last_error: &mut Option<YouTubeError>,
) -> Option<YtStream> {
    for entry in clients {
        let preset = entry.preset;
        if streams.client_resting(preset).is_some() {
            continue;
        }
        let result = if entry.ciphered {
            ciphered_request(client, streams, preset, entry.with_token, video_id, data_saver, Login::Required).await
        } else {
            vr_request(client, preset, Login::Required, video_id, data_saver)
                .await
                .map_err(|(error, bot_check)| WebError::Refused(error, bot_check.is_some()))
        };
        match result {
            Ok(stream) => {
                streams.client_answered(preset);
                log::info!("youtube streams: {video_id}: plays through {} (signed in)", preset.name);
                return Some(stream);
            }
            Err(WebError::Refused(error, bot_check)) => {
                if bot_check || matches!(error, YouTubeError::Http(400..=499) | YouTubeError::SessionExpired) {
                    streams.rest_client(preset, &error.to_string());
                }
                if last_error.is_none() || matches!(error, YouTubeError::Unplayable(ref reason) if !reason.is_empty()) {
                    *last_error = Some(error);
                }
            }
            Err(WebError::Failed(error)) => {
                streams.rest_client(preset, "");
                last_error.get_or_insert(error);
            }
        }
    }
    None
}

/// The signed-out stage: each anonymous client in turn; a bot check first gets a fresh visitor id and the same
/// client again (the Android app's rotated-visitorData retry). The bot check's reason comes back only when every
/// client was bot-checked (the stage then rests); a client refusing otherwise just hands over to the next one.
async fn anonymous_stage(
    client: &InnerTube,
    streams: &Streams,
    video_id: &str,
    data_saver: bool,
) -> std::result::Result<YtStream, (YouTubeError, Option<String>)> {
    let mut last_error = None;
    let mut bot_check = None;
    let mut all_bot_checked = true;
    let mut rotated = false;
    for preset in ANONYMOUS_CLIENTS {
        // a resting client was bot-checked: its reason still stands for this song
        if let Some(reason) = streams.client_resting(preset) {
            if !reason.is_empty() && last_error.is_none() {
                last_error = Some(YouTubeError::Unplayable(reason.clone()));
                bot_check = Some(reason);
            }
            continue;
        }
        loop {
            match vr_request(client, preset, Login::Never, video_id, data_saver).await {
                Ok(stream) => {
                    streams.client_answered(preset);
                    return Ok(stream);
                }
                Err((error, Some(reason))) => {
                    let may_rotate = !rotated && {
                        let mut tiers = lock(&streams.tiers);
                        let due = tiers.visitor_rotated.is_none_or(|at| at.elapsed() >= VISITOR_ROTATION_GAP);
                        if due {
                            tiers.visitor_rotated = Some(Instant::now());
                        }
                        due
                    };
                    if may_rotate && client.rotate_visitor().await {
                        rotated = true;
                        log::info!("youtube streams: {video_id}: {} bot-checked; asking again with a new visitor id", preset.name);
                        continue;
                    }
                    // this client is distrusted for now; the next songs skip it
                    streams.rest_client(preset, &reason);
                    bot_check = Some(reason);
                    last_error = Some(error);
                }
                Err((error, None)) => {
                    all_bot_checked = false;
                    // a song's own reason says more than a failed request
                    if last_error.is_none() || matches!(error, YouTubeError::Unplayable(ref reason) if !reason.is_empty()) {
                        last_error = Some(error);
                    }
                }
            }
            break;
        }
    }
    let error = last_error.unwrap_or_else(|| YouTubeError::Unplayable(String::new()));
    Err((error, bot_check.filter(|_| all_bot_checked)))
}

/// The resolver's state, shared with the futures it hands out.
pub(crate) struct Streams {
    cache: Mutex<HashMap<String, Cached>>,
    flights: Mutex<HashMap<String, Flight>>,
    tiers: Mutex<Tiers>,
    data_saver: AtomicBool,
    /// the web player's URL transform
    cipher: Cipher,
    tokens: PoTokens,
    /// bumped when the identity changes: a resolution started before is not cached
    generation: AtomicU64,
    /// per video: the tiers (`YtStream::source`) whose URL stopped playing, and when
    refused: Mutex<HashMap<String, (Vec<String>, Instant)>>,
}

impl Default for Streams {
    fn default() -> Self {
        // the player script and BotGuard share one JS thread
        let js = Arc::new(JsWorker::default());
        Self {
            cache: Mutex::default(),
            flights: Mutex::default(),
            tiers: Mutex::default(),
            data_saver: AtomicBool::default(),
            cipher: Cipher::new(js.clone()),
            tokens: PoTokens::new(js),
            generation: AtomicU64::new(0),
            refused: Mutex::default(),
        }
    }
}

/// How long a tier rests after its `strikes`-th refusal in a row (the first is 1).
fn rest_after(strikes: u32) -> Duration {
    COOLDOWN * (1 << strikes.saturating_sub(1).min(MAX_REST_DOUBLINGS))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

impl Streams {
    fn cached(&self, video_id: &str, now: u64) -> Option<YtStream> {
        let mut cache = lock(&self.cache);
        match cache.get(video_id) {
            Some(entry) if entry.valid_until > now => Some(entry.stream.clone()),
            Some(_) => {
                cache.remove(video_id);
                None
            }
            None => None,
        }
    }

    fn store(&self, stream: &YtStream, now: u64) {
        let valid_until = valid_until(&stream.url, now);
        if valid_until <= now {
            return;
        }
        let mut cache = lock(&self.cache);
        cache.retain(|_, entry| entry.valid_until > now);
        while cache.len() >= CACHE_LIMIT {
            let Some(oldest) = cache.iter().min_by_key(|(_, entry)| entry.added).map(|(id, _)| id.clone()) else { break };
            cache.remove(&oldest);
        }
        cache.insert(stream.video_id.clone(), Cached { stream: stream.clone(), valid_until, added: Instant::now() });
    }

    /// Another identity (signed in, out, another account): what the tiers refused, what was resolved and the PO
    /// tokens (and their minter) belonged to the previous one.
    /// The loaded player script's `signatureTimestamp`, if one is loaded (`tracking.rs`).
    pub(crate) fn loaded_sts(&self) -> Option<u64> {
        self.cipher.loaded_sts()
    }

    pub(crate) fn account_changed(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        *lock(&self.tiers) = Tiers::default();
        lock(&self.cache).clear();
        lock(&self.refused).clear();
        lock(&self.flights).clear();
        self.tokens.reset();
    }

    /// The tiers whose URL for this video stopped playing lately.
    fn refused_tiers(&self, video_id: &str) -> Vec<String> {
        let mut refused = lock(&self.refused);
        refused.retain(|_, (_, at)| at.elapsed() < REFUSED_TTL);
        refused.get(video_id).map(|(tiers, _)| tiers.clone()).unwrap_or_default()
    }

    fn invalidate(&self, video_id: &str) {
        let removed = lock(&self.cache).remove(video_id);
        self.tokens.forget(video_id);
        if let Some(entry) = &removed {
            let mut refused = lock(&self.refused);
            let (tiers, at) = refused.entry(video_id.to_owned()).or_insert_with(|| (Vec::new(), Instant::now()));
            if !tiers.contains(&entry.stream.source) {
                tiers.push(entry.stream.source.clone());
            }
            *at = Instant::now();
            log::info!("youtube streams: {video_id}: the {} URL stopped playing; next time another tier", entry.stream.source);
        }
        // a refused web URL may come from a stale player script (its signature or `n` transform): load it again
        if removed.is_some_and(|entry| entry.stream.source == WEB_REMIX.name) {
            self.cipher.reset();
        }
    }
}

/// Until when (unix seconds) a stream URL can be used: its `expire=` less the margin, or an hour from now.
pub fn valid_until(url: &str, now: u64) -> u64 {
    url_param(url, "expire")
        .and_then(|value| value.parse::<u64>().ok())
        .map_or(now + DEFAULT_TTL_SECS, |expire| expire.saturating_sub(EXPIRY_MARGIN_SECS))
}

fn url_param<'a>(url: &'a str, name: &str) -> Option<&'a str> {
    let query = url.split_once('?')?.1;
    query.split('&').find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
}

/// Why a player response gave no stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// `playabilityStatus.status` (`LOGIN_REQUIRED`, `UNPLAYABLE`, ...), or `NO_STREAM`
    pub status: String,
    pub reason: String,
}

impl Refusal {
    /// A bot check or a sign-in wall: the anonymous tier should rest.
    pub fn is_bot_check(&self) -> bool {
        let reason = self.reason.to_lowercase();
        self.status == "LOGIN_REQUIRED"
            || reason.contains("not a bot")
            || reason.contains("not a robot")
            || reason.contains("unusual traffic")
    }

    fn into_error(self) -> YouTubeError {
        YouTubeError::Unplayable(self.reason)
    }
}

/// The ciphered parts of a format without a plain URL (`signatureCipher`, form-encoded): `s` deciphers into the
/// query parameter `sp` of `url`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ciphered {
    pub url: String,
    pub sp: String,
    pub s: String,
}

impl Ciphered {
    pub fn parse(text: &str) -> Option<Self> {
        let parsed = reqwest::Url::parse(&format!("http://cipher/?{text}")).ok()?;
        let mut out = Self { sp: "signature".into(), ..Default::default() };
        for (key, value) in parsed.query_pairs() {
            match key.as_ref() {
                "url" => out.url = value.into_owned(),
                "sp" => out.sp = value.into_owned(),
                "s" => out.s = value.into_owned(),
                _ => {}
            }
        }
        (!out.url.is_empty() && !out.s.is_empty()).then_some(out)
    }
}

fn split_mime(mime_type: &str) -> (&str, &str) {
    match mime_type.split_once(';') {
        Some((mime, rest)) => {
            let codecs = rest
                .split(';')
                .find_map(|part| part.trim().strip_prefix("codecs="))
                .unwrap_or(rest.trim())
                .trim_matches('"');
            (mime.trim(), codecs)
        }
        None => (mime_type.trim(), ""),
    }
}

fn is_opus(format: &Value) -> bool {
    let Some(mime_type) = format["mimeType"].as_str() else { return false };
    split_mime(mime_type).1.eq_ignore_ascii_case("opus")
}

fn is_supported_audio(format: &Value) -> bool {
    let Some(mime_type) = format["mimeType"].as_str() else { return false };
    let (mime, codecs) = split_mime(mime_type);
    mime.starts_with("audio/mp4") || (mime.starts_with("audio/webm") && codecs.eq_ignore_ascii_case("opus"))
}

fn audio_quality_rank(format: &Value) -> u8 {
    match format["audioQuality"].as_str() {
        Some("AUDIO_QUALITY_HIGH") => 3,
        Some("AUDIO_QUALITY_MEDIUM") => 2,
        Some("AUDIO_QUALITY_LOW") => 1,
        _ => 0,
    }
}

/// The stream a player response offers: the best direct Opus (`audio/webm`) or `audio/mp4` format (preferring
/// Opus within the same quality tier; nearest 64 kbps with `data_saver`), described with the response's video
/// details.
pub fn parse_player(
    response: &Value,
    preset: &ClientPreset,
    data_saver: bool,
) -> std::result::Result<YtStream, Refusal> {
    choose(response, preset, data_saver, false).map(|(stream, _)| stream)
}

/// As `parse_player`; with `ciphered`, formats with only a `signatureCipher` count too, and the chosen one's
/// cipher comes back (the stream's `url` is then empty).
pub fn choose(
    response: &Value,
    preset: &ClientPreset,
    data_saver: bool,
    ciphered: bool,
) -> std::result::Result<(YtStream, Option<Ciphered>), Refusal> {
    let playability = &response["playabilityStatus"];
    let status = playability["status"].as_str().unwrap_or("UNKNOWN");
    if status != "OK" {
        let reason = playability["reason"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                playability["errorScreen"]["playerErrorMessageRenderer"]["subreason"]["runs"][0]["text"]
                    .as_str()
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        return Err(Refusal { status: status.to_owned(), reason });
    }
    let no_stream = || Refusal { status: "NO_STREAM".into(), reason: String::new() };
    let formats = response["streamingData"]["adaptiveFormats"].as_array().ok_or_else(no_stream)?;
    let cipher_of = |format: &Value| format["signatureCipher"].as_str().or(format["cipher"].as_str()).and_then(Ciphered::parse);
    let playable = formats.iter().filter(|format| {
        is_supported_audio(format)
            && (format["url"].as_str().is_some_and(|url| !url.is_empty()) || (ciphered && cipher_of(format).is_some()))
    });
    let bitrate = |format: &&Value| format["bitrate"].as_i64().unwrap_or(0);
    let chosen = if data_saver {
        playable.min_by_key(|format| ((bitrate(format) - DATA_SAVER_BPS).abs(), !is_opus(format)))
    } else {
        playable.max_by_key(|format| (audio_quality_rank(format), is_opus(format), bitrate(format)))
    }
    .ok_or_else(no_stream)?;

    let details = &response["videoDetails"];
    let mime_type = chosen["mimeType"].as_str().unwrap_or_default();
    let (mime, codecs) = split_mime(mime_type);
    let (mime, codecs) = (mime.to_owned(), codecs.to_owned());
    let number = |value: &Value| value.as_i64().or_else(|| value.as_str().and_then(|text| text.parse().ok()));
    let duration_ms = number(&chosen["approxDurationMs"])
        .or_else(|| number(&details["lengthSeconds"]).map(|seconds| seconds * 1000))
        .unwrap_or(0);
    let thumbnail = details["thumbnail"]["thumbnails"]
        .as_array()
        .and_then(|list| list.iter().max_by_key(|item| item["width"].as_i64().unwrap_or(0)))
        .and_then(|item| item["url"].as_str())
        .unwrap_or_default();
    let cipher = if chosen["url"].as_str().is_some_and(|url| !url.is_empty()) { None } else { cipher_of(chosen) };
    let stream = YtStream {
        video_id: details["videoId"].as_str().unwrap_or_default().to_owned(),
        url: chosen["url"].as_str().unwrap_or_default().to_owned(),
        mime,
        codecs,
        itag: chosen["itag"].as_i64().unwrap_or(0),
        bitrate: bitrate(&chosen),
        content_length: number(&chosen["contentLength"]).and_then(|length| u64::try_from(length).ok()),
        duration_ms,
        loudness_db: chosen["loudnessDb"].as_f64().or_else(|| response["playerConfig"]["audioConfig"]["loudnessDb"].as_f64()),
        user_agent: preset.user_agent.to_owned(),
        source: preset.name.to_owned(),
        title: details["title"].as_str().unwrap_or_default().to_owned(),
        author: details["author"].as_str().unwrap_or_default().to_owned(),
        thumbnail: thumbnail.to_owned(),
        ..Default::default()
    };
    Ok((stream, cipher))
}

/// One `ANDROID_VR` player request. A refusal comes with the bot check's reason when it was one.
async fn vr_request(
    client: &InnerTube,
    preset: &'static ClientPreset,
    login: Login,
    video_id: &str,
    data_saver: bool,
) -> std::result::Result<YtStream, (YouTubeError, Option<String>)> {
    let who = if login == Login::Never { "anonymous" } else { "signed in" };
    match client.post(preset, "player", json!({ "videoId": video_id }), login).await {
        Ok(response) => match parse_player(&response, preset, data_saver) {
            Ok(stream) => Ok(with_id(stream, video_id)),
            Err(refusal) => {
                log_refusal(preset, video_id, &refusal, &response);
                let bot_check = refusal.is_bot_check().then(|| refusal.reason.clone());
                if bot_check.is_some() {
                    log::info!("youtube streams: {} {} ({who}) bot-checked ({})", preset.name, preset.version, refusal.status);
                }
                Err((refusal.into_error(), bot_check))
            }
        },
        Err(error) => {
            log::debug!("youtube streams: {video_id}: {} {} ({who}) request failed: {error:?}", preset.name, preset.version);
            Err((error, None))
        }
    }
}

/// One go of the web tier for one identity; its error goes to `last_error` when it says more.
async fn web_attempt(
    client: &InnerTube,
    streams: &Streams,
    video_id: &str,
    data_saver: bool,
    login: Login,
    last_error: &mut Option<YouTubeError>,
) -> std::result::Result<YtStream, bool> {
    match web_tier(client, streams, video_id, data_saver, login).await {
        Ok(stream) => {
            lock(&streams.tiers).web_failures = 0;
            Ok(stream)
        }
        Err(WebError::Refused(error, bot_check)) => {
            // the anonymous tier's reason says more than "no stream"
            if last_error.is_none() || !matches!(error, YouTubeError::Unplayable(ref reason) if reason.is_empty()) {
                *last_error = Some(error);
            }
            Err(bot_check)
        }
        Err(WebError::Failed(error)) => {
            let mut tiers = lock(&streams.tiers);
            tiers.web_failures += 1;
            if tiers.web_failures >= WEB_FAILURE_LIMIT {
                log::info!("youtube streams: the web tier failed {} times, resting", tiers.web_failures);
                tiers.web_failures = 0;
                tiers.web_until = Some(Instant::now() + COOLDOWN);
            }
            if last_error.is_none() {
                *last_error = Some(error);
            }
            Err(false)
        }
    }
}

/// Asks the tiers in turn.
async fn fetch(client: Arc<InnerTube>, streams: Arc<Streams>, video_id: String) -> Result<YtStream> {
    let data_saver = streams.data_saver.load(Ordering::Relaxed);
    let mut last_error = None;
    // tiers whose URL for this video was refused part-way lately go last, after the web tier
    let refused = streams.refused_tiers(&video_id);
    let skip_vr = refused.iter().any(|tier| tier == ANDROID_VR.name);
    let skip_vr_user = refused.iter().any(|tier| tier == ANDROID_VR_USER_SOURCE);
    if skip_vr || skip_vr_user {
        log::info!("youtube streams: {video_id}: skipping {refused:?}, refused for this song");
    }

    let vr_resting = skip_vr || {
        let tiers = lock(&streams.tiers);
        let resting = tiers.android_vr_until.is_some_and(|until| Instant::now() < until);
        if resting {
            log::debug!("youtube streams: {video_id}: ANDROID_VR is resting");
            // otherwise a song tried while it rests only gets the generic "can't be played"
            last_error = Some(YouTubeError::Unplayable(tiers.android_vr_reason.clone()));
        }
        resting
    };
    if !vr_resting {
        match anonymous_stage(&client, &streams, &video_id, data_saver).await {
            Ok(stream) => {
                lock(&streams.tiers).android_vr_strikes = 0;
                return Ok(stream);
            }
            Err((error, bot_check)) => {
                if let Some(reason) = bot_check {
                    let mut tiers = lock(&streams.tiers);
                    tiers.android_vr_strikes += 1;
                    tiers.android_vr_until = Some(Instant::now() + rest_after(tiers.android_vr_strikes));
                    tiers.android_vr_reason = reason;
                }
                last_error = Some(error);
            }
        }
    }

    // the same client for the user: the account's device is what a bot check asks for
    let user_resting = lock(&streams.tiers).android_vr_user_until.is_some_and(|until| Instant::now() < until);
    if client.signed_in() && !user_resting && !skip_vr_user {
        match vr_request(&client, &ANDROID_VR_USER, Login::Required, &video_id, data_saver).await {
            Ok(mut stream) => {
                lock(&streams.tiers).android_vr_user_strikes = 0;
                // told apart from the anonymous tier when its URL is refused (`invalidate`)
                stream.source = ANDROID_VR_USER_SOURCE.to_owned();
                return Ok(stream);
            }
            Err((error, bot_check)) => {
                // a bot check, or the request itself refused (HTTP 4xx): every song would get the same answer
                if bot_check.is_some() || matches!(error, YouTubeError::Http(400..=499) | YouTubeError::SessionExpired) {
                    let mut tiers = lock(&streams.tiers);
                    tiers.android_vr_user_strikes += 1;
                    tiers.android_vr_user_until = Some(Instant::now() + rest_after(tiers.android_vr_user_strikes));
                }
                // what the account was told says more than the anonymous answer; a failed request does not
                if last_error.is_none() || matches!(error, YouTubeError::Unplayable(ref reason) if !reason.is_empty()) {
                    last_error = Some(error);
                }
            }
        }
    }

    let web_resting = lock(&streams.tiers).web_until.is_some_and(|until| Instant::now() < until);
    if web_resting {
        log::debug!("youtube streams: {video_id}: the web tier is resting");
    } else {
        let login = if client.signed_in() { Login::IfSignedIn } else { Login::Never };
        match web_attempt(&client, &streams, &video_id, data_saver, login, &mut last_error).await {
            Ok(stream) => return Ok(stream),
            // the account's request was bot-checked: the anonymous web player is still let through
            Err(true) if login == Login::IfSignedIn => {
                log::info!("youtube streams: {video_id}: the web player bot-checked the account; trying anonymously");
                if let Ok(stream) = web_attempt(&client, &streams, &video_id, data_saver, Login::Never, &mut last_error).await {
                    return Ok(stream);
                }
            }
            Err(_) => {}
        }
    }

    // the Android app's signed-in fallbacks, after the web player (its tested route): the TV app, YouTube Studio's
    // player, the YouTube Music app, the embedded TV player
    if client.signed_in()
        && let Some(stream) = signed_in_stage(&client, &streams, &SIGNED_IN_CLIENTS, &video_id, data_saver, &mut last_error).await
    {
        return Ok(stream);
    }

    // nothing else answered: the tiers skipped for this song are still better than an error
    if skip_vr {
        let resting = lock(&streams.tiers).android_vr_until.is_some_and(|until| Instant::now() < until);
        if !resting {
            log::info!("youtube streams: {video_id}: the other tiers failed; asking ANDROID_VR again");
            match vr_request(&client, &ANDROID_VR, Login::Never, &video_id, data_saver).await {
                Ok(stream) => return Ok(stream),
                Err((error, _)) => {
                    last_error.get_or_insert(error);
                }
            }
        }
    }
    if skip_vr_user && client.signed_in() && !user_resting {
        log::info!("youtube streams: {video_id}: the other tiers failed; asking ANDROID_VR_USER again");
        match vr_request(&client, &ANDROID_VR_USER, Login::Required, &video_id, data_saver).await {
            Ok(mut stream) => {
                stream.source = ANDROID_VR_USER_SOURCE.to_owned();
                return Ok(stream);
            }
            Err((error, _)) => {
                last_error.get_or_insert(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| YouTubeError::Unplayable(String::new())))
}

enum WebError {
    /// the song's own refusal (or no usable format); true for a bot check
    Refused(YouTubeError, bool),
    /// the tier itself failed: player script, BotGuard, HTTP
    Failed(YouTubeError),
}

/// The web player's stream: `signatureTimestamp` and a PO token in the request, the format's URL deciphered by
/// the player script, `&pot=` added.
async fn web_tier(
    client: &InnerTube,
    streams: &Streams,
    video_id: &str,
    data_saver: bool,
    login: Login,
) -> std::result::Result<YtStream, WebError> {
    ciphered_request(client, streams, &WEB_REMIX, true, video_id, data_saver, login).await
}

/// One player request of a client whose URLs are ciphered (the web player, TV and embedded players): the player
/// script's `signatureTimestamp`, a PO token when `with_token` (the web clients), then the chosen format's signature
/// and `n` through the player's own code.
async fn ciphered_request(
    client: &InnerTube,
    streams: &Streams,
    preset: &ClientPreset,
    with_token: bool,
    video_id: &str,
    data_saver: bool,
    login: Login,
) -> std::result::Result<YtStream, WebError> {
    let failed = |what: &'static str| {
        move |error: String| {
            log::info!("youtube streams: {video_id}: {what} failed: {error}");
            WebError::Failed(YouTubeError::Unexpected(what))
        }
    };
    let script = streams.cipher.load(client).await.map_err(failed("the player script"))?;
    let sts = script.sts;
    let key = script.botguard_key.as_deref();
    let token = if with_token { streams.tokens.token(client, key, video_id).await.map_err(failed("the PO token"))? } else { None };
    let mut body = json!({
        "videoId": video_id,
        "playbackContext": { "contentPlaybackContext": { "signatureTimestamp": sts } },
    });
    if let Some(token) = &token {
        body["serviceIntegrityDimensions"] = json!({ "poToken": token });
    }
    let response = client.post(preset, "player", body, login).await.map_err(|error| {
        log::debug!("youtube streams: {video_id}: {} request failed: {error:?}", preset.name);
        WebError::Failed(error)
    })?;
    let (mut stream, cipher) = choose(&response, preset, data_saver, true).map_err(|refusal| {
        log_refusal(preset, video_id, &refusal, &response);
        let bot_check = refusal.is_bot_check();
        WebError::Refused(refusal.into_error(), bot_check)
    })?;
    let cipher = cipher.unwrap_or_else(|| Ciphered { url: stream.url.clone(), sp: String::new(), s: String::new() });
    let mut url = streams.cipher.decipher(&cipher.url, &cipher.sp, &cipher.s).await.map_err(failed("deciphering the stream"))?;
    match &token {
        Some(token) => {
            url.push_str("&pot=");
            url.push_str(token);
        }
        None if with_token => {
            log::info!("youtube streams: {video_id}: no PO token; the stream may stop after the first megabyte")
        }
        None => {}
    }
    stream.url = url;
    log::debug!("youtube streams: {video_id}: {} stream itag {} (as the user: {})", preset.name, stream.itag, login != Login::Never);
    Ok(with_id(stream, video_id))
}

/// The playability status and reason of a refused player response (debug log); for `NO_STREAM`, how many audio
/// formats only came with a `signatureCipher` (they would need the player's decipher code).
fn log_refusal(preset: &ClientPreset, video_id: &str, refusal: &Refusal, response: &Value) {
    if !log::log_enabled!(log::Level::Debug) {
        return;
    }
    let ciphered = response["streamingData"]["adaptiveFormats"].as_array().map_or(0, |formats| {
        formats
            .iter()
            .filter(|format| {
                format["mimeType"].as_str().is_some_and(|mime| mime.starts_with("audio/"))
                    && format.get("url").is_none()
                    && (format.get("signatureCipher").is_some() || format.get("cipher").is_some())
            })
            .count()
    });
    log::debug!(
        "youtube streams: {video_id}: {} playability {} reason {:?} (ciphered audio formats: {ciphered})",
        preset.name,
        refusal.status,
        refusal.reason
    );
}

fn with_id(mut stream: YtStream, video_id: &str) -> YtStream {
    if stream.video_id.is_empty() {
        stream.video_id = video_id.to_owned();
    }
    stream
}

async fn resolve(client: Arc<InnerTube>, streams: Arc<Streams>, video_id: String) -> Result<YtStream> {
    if let Some(stream) = streams.cached(&video_id, unix_now()) {
        return Ok(stream);
    }
    let generation = streams.generation.load(Ordering::SeqCst);
    let flight = {
        let mut flights = lock(&streams.flights);
        flights
            .entry(video_id.clone())
            .or_insert_with(|| fetch(client, streams.clone(), video_id.clone()).boxed().shared())
            .clone()
    };
    let result = flight.await;
    {
        let mut flights = lock(&streams.flights);
        // signed in or out meanwhile: the flight and its stream belong to the previous identity
        if streams.generation.load(Ordering::SeqCst) == generation {
            flights.remove(&video_id);
            if let Ok(stream) = &result {
                streams.store(stream, unix_now());
            }
        }
    }
    result
}

/// Opens the first kilobyte of the stream so the connection to its host is warm; a refused URL is forgotten.
async fn preheat(client: Arc<InnerTube>, streams: Arc<Streams>, video_id: String) {
    let Ok(stream) = resolve(client.clone(), streams.clone(), video_id.clone()).await else { return };
    let Ok(http) = client.http_client() else { return };
    let request = http
        .get(&stream.url)
        .header(reqwest::header::RANGE, "bytes=0-1024")
        .header(reqwest::header::USER_AGENT, &stream.user_agent)
        .timeout(Duration::from_secs(10));
    match request.send().await {
        Ok(response) if matches!(response.status().as_u16(), 403 | 410) => {
            log::info!("youtube streams: {video_id} refused on preheat ({})", response.status());
            streams.invalidate(&video_id);
        }
        Ok(_) => {}
        Err(error) => log::debug!("youtube streams: preheat failed: {}", error.without_url()),
    }
}

/// Loads the player script and gets the PO token minter ready, so the first song the web tier plays does not wait
/// for them (about two seconds).
async fn warm(client: Arc<InnerTube>, streams: Arc<Streams>) {
    let started = Instant::now();
    let script = match streams.cipher.load(&client).await {
        Ok(script) => script,
        Err(error) => return log::info!("youtube streams: warming up the player script failed: {error}"),
    };
    match streams.tokens.warm(&client, script.botguard_key.as_deref()).await {
        Ok(()) => log::debug!("youtube streams: the web player is warm in {:?}", started.elapsed()),
        Err(error) => log::info!("youtube streams: warming up the PO token minter failed: {error}"),
    }
}

impl YouTubeService {
    /// Loads the web player's script and PO token minter ahead of the first song (call once the identity is
    /// known: signing in or out drops the minter).
    pub fn warm_streams(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        warm(self.client.clone(), self.streams.clone())
    }

    /// A directly playable stream of the video (cached while its URL is valid).
    pub async fn resolve_stream(&self, video_id: &str) -> Result<YtStream> {
        resolve(self.client.clone(), self.streams.clone(), video_id.to_owned()).await
    }

    /// Resolves the video ahead of time and warms the connection to its host.
    pub async fn preheat_stream(&self, video_id: &str) {
        preheat(self.client.clone(), self.streams.clone(), video_id.to_owned()).await
    }

    /// Forget a stream that stopped working.
    pub fn invalidate_stream(&self, video_id: &str) {
        self.streams.invalidate(video_id);
    }

    /// Where web-player PO tokens come from: an external bgutil-style provider (`Some(base URL)`), or the built-in
    /// BotGuard minter (`None`). `PIXELMUSIC_POT_PROVIDER` sets the provider at start.
    pub fn set_po_token_server(&self, server: Option<String>) {
        self.streams.tokens.set_server(server);
    }

    /// Prefer the stream nearest 64 kbps.
    pub fn set_data_saver(&self, on: bool) {
        self.streams.data_saver.store(on, Ordering::Relaxed);
    }
}

impl StreamSource for YouTubeService {
    fn resolve(&self, video_id: String) -> sf_player::engine::youtube::BoxFuture<std::result::Result<YtStream, String>> {
        let (client, streams) = (self.client.clone(), self.streams.clone());
        Box::pin(async move { resolve(client, streams, video_id).await.map_err(|error| error.to_string()) })
    }

    fn prefetch(&self, video_id: String) -> sf_player::engine::youtube::BoxFuture<()> {
        Box::pin(preheat(self.client.clone(), self.streams.clone(), video_id))
    }

    fn invalidate(&self, video_id: &str) {
        self.invalidate_stream(video_id);
    }

    fn signed_out_hint(&self) -> Option<String> {
        (!self.client.signed_in()).then(|| {
            mf_i18n::t("YouTube is limiting playback for signed-out listeners. Sign in to YouTube Music (Settings → Accounts) to keep listening.")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::youtube::parser_tests::fixture;

    /// The recorded VR response with its URLs made valid for another few hours.
    pub(crate) fn android_vr_response() -> Value {
        let text = fixture("player_response_android_vr.json").to_string();
        let future = (unix_now() + 6 * 3600).to_string();
        serde_json::from_str(&text.replace("expire=1710003600", &format!("expire={future}"))).unwrap()
    }

    #[test]
    fn picks_the_opus_stream_over_aac() {
        let stream = parse_player(&android_vr_response(), &ANDROID_VR, false).unwrap();
        assert_eq!(stream.itag, 251);
        assert_eq!(stream.mime, "audio/webm");
        assert_eq!(stream.codecs, "opus");
        assert_eq!(stream.bitrate, 154_238);
        assert_eq!(stream.content_length, Some(5_829_104));
        assert_eq!(stream.duration_ms, 355_000);
        assert_eq!(stream.loudness_db, Some(-3.2));
        assert_eq!(stream.video_id, "fJ9rUzIMcZQ");
        assert_eq!((stream.title.as_str(), stream.author.as_str()), ("Bohemian Rhapsody", "Queen"));
        assert_eq!(stream.thumbnail, "https://i.ytimg.com/vi/fJ9rUzIMcZQ/hqdefault.jpg");
        assert_eq!(stream.source, "ANDROID_VR");
        assert_eq!(stream.user_agent, ANDROID_VR.user_agent);
        assert!(stream.url.starts_with("https://rr1---sn-4g5ednls.googlevideo.com/videoplayback?"));
        assert_eq!(stream.codec_label(), "OPUS 154");
        assert_eq!(stream.quality_label(), "OPUS · 154 kbps");
    }

    #[test]
    fn falls_back_to_aac_and_prefers_opus_within_a_tier() {
        // AAC only: falls back to itag 140
        let mut response = android_vr_response();
        response["streamingData"]["adaptiveFormats"].as_array_mut().unwrap().retain(|f| f["itag"] == 140);
        let stream = parse_player(&response, &ANDROID_VR, false).unwrap();
        assert_eq!(stream.itag, 140);
        assert_eq!(stream.codec_label(), "AAC 129");

        // Same quality tier, VBR Opus slightly below CBR AAC: still prefers Opus
        let mut response = android_vr_response();
        response["streamingData"]["adaptiveFormats"][0]["bitrate"] = json!(118_000);
        assert_eq!(parse_player(&response, &ANDROID_VR, false).unwrap().itag, 251);

        // Low-quality Opus only alongside medium AAC: picks medium AAC
        let mut response = android_vr_response();
        response["streamingData"]["adaptiveFormats"][0]["itag"] = json!(249);
        response["streamingData"]["adaptiveFormats"][0]["audioQuality"] = json!("AUDIO_QUALITY_LOW");
        response["streamingData"]["adaptiveFormats"][0]["bitrate"] = json!(50_000);
        assert_eq!(parse_player(&response, &ANDROID_VR, false).unwrap().itag, 140);

        // Non-Opus WebM (legacy Vorbis) is ignored
        let mut response = android_vr_response();
        response["streamingData"]["adaptiveFormats"][0]["mimeType"] = json!("audio/webm; codecs=\"vorbis\"");
        assert_eq!(parse_player(&response, &ANDROID_VR, false).unwrap().itag, 140);
    }

    #[test]
    fn data_saver_takes_the_nearest_64k() {
        let mut response = android_vr_response();
        let formats = response["streamingData"]["adaptiveFormats"].as_array_mut().unwrap();
        let mut low = formats[1].clone();
        low["itag"] = json!(139);
        low["bitrate"] = json!(50_000);
        let mut low_opus = formats[0].clone();
        low_opus["itag"] = json!(249);
        low_opus["bitrate"] = json!(50_000);
        formats.push(low);
        assert_eq!(parse_player(&response, &ANDROID_VR, true).unwrap().itag, 139);
        // an Opus format equally close to 64 kbps wins the tie
        response["streamingData"]["adaptiveFormats"].as_array_mut().unwrap().push(low_opus);
        assert_eq!(parse_player(&response, &ANDROID_VR, true).unwrap().itag, 249);
        assert_eq!(parse_player(&response, &ANDROID_VR, false).unwrap().itag, 251);
    }

    #[test]
    fn ciphered_formats_are_no_stream() {
        let refusal = parse_player(&fixture("player_response_web_remix.json"), &WEB_REMIX, false).unwrap_err();
        assert_eq!(refusal.status, "NO_STREAM");
        assert!(!refusal.is_bot_check());
    }

    #[test]
    fn ciphered_formats_come_with_their_cipher_for_the_web_tier() {
        let response = fixture("player_response_web_remix.json");
        let (stream, cipher) = choose(&response, &WEB_REMIX, false, true).unwrap();
        assert!(stream.url.is_empty());
        assert_eq!((stream.itag, stream.mime.as_str(), stream.codecs.as_str()), (251, "audio/webm", "opus"));
        let cipher = cipher.expect("cipher");
        assert_eq!(cipher.sp, "sig");
        assert_eq!(cipher.s, "mR3k...cipher_sig...");
        assert_eq!(cipher.url, "https://rr1---sn-4g5ednls.googlevideo.com/videoplayback?expire=1710003600&itag=251");
        assert!(parse_player(&response, &WEB_REMIX, false).is_err(), "ANDROID_VR's reading takes plain URLs only");
        assert_eq!(Ciphered::parse("sp=sig&url=x"), None);
        assert_eq!(Ciphered::parse("s=a%2Bb&url=u").unwrap().sp, "signature");
        assert_eq!(Ciphered::parse("s=a%2Bb&url=u").unwrap().s, "a+b");
    }

    #[test]
    fn a_refused_url_sends_that_song_to_another_tier() {
        let streams = Streams::default();
        let mut stream = parse_player(&android_vr_response(), &ANDROID_VR, false).unwrap();
        let now = unix_now();
        streams.store(&stream, now);
        streams.invalidate(&stream.video_id);
        assert_eq!(streams.refused_tiers(&stream.video_id), vec!["ANDROID_VR".to_owned()]);
        stream.source = ANDROID_VR_USER_SOURCE.into();
        streams.store(&stream, now);
        streams.invalidate(&stream.video_id);
        assert_eq!(streams.refused_tiers(&stream.video_id), vec!["ANDROID_VR".to_owned(), "ANDROID_VR_USER".to_owned()]);
        assert!(streams.refused_tiers("other").is_empty());
        // nothing cached: nothing refused
        streams.invalidate("other");
        assert!(streams.refused_tiers("other").is_empty());
        streams.account_changed();
        assert!(streams.refused_tiers(&stream.video_id).is_empty());
    }

    #[test]
    fn bot_checks_in_a_row_rest_a_tier_longer_up_to_two_hours() {
        let minutes = |strikes| rest_after(strikes).as_secs() / 60;
        assert_eq!([minutes(1), minutes(2), minutes(3), minutes(4), minutes(9)], [15, 30, 60, 120, 120]);
    }

    #[test]
    fn refusals_are_classified() {
        let errors = fixture("error_responses.json");
        let age = parse_player(&errors["unplayable_age_restricted"], &ANDROID_VR, false).unwrap_err();
        assert_eq!(age.status, "UNPLAYABLE");
        assert_eq!(age.reason, "Sign in to confirm your age");
        assert!(!age.is_bot_check());
        let bot = parse_player(&errors["bot_challenge_login_required"], &ANDROID_VR, false).unwrap_err();
        assert!(bot.is_bot_check());
        assert_eq!(bot.clone().into_error(), YouTubeError::Unplayable(bot.reason));
    }

    #[test]
    fn validity_follows_expire() {
        assert_eq!(valid_until("https://x/videoplayback?expire=5000&ei=1", 100), 4_400);
        assert_eq!(valid_until("https://x/videoplayback?ei=1", 100), 3_700);
        assert_eq!(valid_until("https://x/videoplayback?notexpire=9&ei=1", 100), 3_700);
    }

    #[test]
    fn the_cache_drops_expired_then_oldest() {
        let streams = Streams::default();
        let now = unix_now();
        let stream = |id: &str, expire: u64| YtStream {
            video_id: id.into(),
            url: format!("https://x/videoplayback?expire={expire}"),
            ..Default::default()
        };
        // already inside the margin: never stored
        streams.store(&stream("soon", now + 100), now);
        assert!(streams.cached("soon", now).is_none());
        for index in 0..CACHE_LIMIT {
            streams.store(&stream(&format!("v{index}"), now + 7_200), now);
        }
        streams.store(&stream("newest", now + 7_200), now);
        assert_eq!(lock(&streams.cache).len(), CACHE_LIMIT);
        assert!(streams.cached("v0", now).is_none(), "the oldest went");
        assert!(streams.cached("newest", now).is_some());
        // past its validity
        assert!(streams.cached("newest", now + 7_000).is_none());
        streams.store(&stream("again", now + 7_200), now);
        streams.invalidate("again");
        assert!(streams.cached("again", now).is_none());
    }
}
