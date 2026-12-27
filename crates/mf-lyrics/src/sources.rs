//! Внешние источники (lyrics_sources.py). Все запросы — с User-Agent из crate::USER_AGENT, таймаут TIMEOUT_SECS,
//! до 2 повторов при сетевой ошибке/5xx с паузой 0,7·(n+1) с.
//!
//! - NetEase поиск: GET https://music.163.com/api/cloudsearch/pc?s=<clean_title primary_artist>&type=1&limit=15&offset=0
//!   (Referer: https://music.163.com); выбор лучшего — правила ne_search;
//! - NetEase текст: POST https://interface3.music.163.com/eapi/song/lyric/v1, форма params=<eapi>,
//!   Referer как выше, Cookie: "os=pc; appver=2.10.13"; eapi = HEX_UPPER(AES-128-ECB-PKCS7(key "e82ckenh8dichen8",
//!   f"{path}-36cd479b6b5-{json}-36cd479b6b5-{md5(f'nobody{path}use{json}md5forencrypt')}")), path "/api/song/lyric/v1",
//!   json — компактный (separators ',' ':') {"id","cp":"false","lv":"0","kv":"0","tv":"0","rv":"0","yv":"0","ytv":"0","yrv":"0","csrf_token":""};
//! - Musixmatch: https://apic-desktop.musixmatch.com/ws/1.1/, заголовки authority/cookie как MXM_HEADERS, app_id web-desktop-app-v1.0;
//!   токен token.get кэшируется в <cache>/mxm_token.json {"token", "expires"} (6 ч; null — 1 ч);
//! - LRCLIB: https://lrclib.net/api/get и /api/search, заголовок Lrclib-Client: pixelmusic.
//!
//! Чужие API меняются, поэтому JSON читается терпимо (отсутствующее поле = пусто), как в Kotlin-версии.
use std::fmt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aes::Aes128;
use ecb::cipher::block_padding::Pkcs7;
use ecb::cipher::{BlockEncryptMut, KeyInit};
use md5::{Digest, Md5};
use reqwest::header::{REFERER, USER_AGENT};
use serde_json::{Value, json};

use crate::lrc::{build_from_timed_lines, group_syllables, round3};
use crate::text::{clean_title, norm, primary_artist, similar, version_tags};
use crate::{Line, LyricsQuery, TIMEOUT_SECS};

const RETRIES: u32 = 2;
const NE_KEY: &[u8; 16] = b"e82ckenh8dichen8";
const NE_REFERER: &str = "https://music.163.com";
pub const NE_LYRIC_PATH: &str = "/api/song/lyric/v1";
pub const MXM_BASE: &str = "https://apic-desktop.musixmatch.com/ws/1.1/";
pub const MXM_HEADERS: [(&str, &str); 2] = [("authority", "apic-desktop.musixmatch.com"), ("cookie", "x-mxm-token-guid=")];
const MXM_APP_ID: &str = "web-desktop-app-v1.0";
const LRCLIB_HEADER: (&str, &str) = ("Lrclib-Client", "pixelmusic");

// ── HTTP ─────────────────────────────────────────────────────────────────────

#[derive(Debug)]
pub(crate) enum HttpError {
    Status(u16),
    Net(String),
    Json(String),
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // как urllib.error.HTTPError
            Self::Status(code) => {
                let reason = reqwest::StatusCode::from_u16(*code).ok().and_then(|s| s.canonical_reason()).unwrap_or("");
                write!(f, "HTTP Error {code}: {reason}")
            }
            Self::Net(e) | Self::Json(e) => f.write_str(e),
        }
    }
}

impl From<HttpError> for String {
    fn from(e: HttpError) -> Self {
        e.to_string()
    }
}

/// Текст ошибки reqwest вместе с причинами (сама по себе она слишком общая)
fn error_chain(e: &reqwest::Error) -> String {
    let mut out = e.to_string();
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        out.push_str(": ");
        out.push_str(&s.to_string());
        src = s.source();
    }
    out
}

/// Запрос с повторами при сетевой ошибке и 5xx; тело — UTF-8 с заменой битых байтов.
pub(crate) async fn http_text(build: impl Fn() -> reqwest::RequestBuilder) -> Result<String, HttpError> {
    http_text_ua(crate::USER_AGENT, build).await
}

pub(crate) async fn http_text_ua(user_agent: &str, build: impl Fn() -> reqwest::RequestBuilder) -> Result<String, HttpError> {
    let mut attempt = 0;
    loop {
        let req = build().header(USER_AGENT, user_agent);
        let err = match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                if status.is_client_error() || status.is_server_error() {
                    if status.as_u16() < 500 || attempt == RETRIES {
                        return Err(HttpError::Status(status.as_u16()));
                    }
                    HttpError::Status(status.as_u16())
                } else {
                    match resp.bytes().await {
                        Ok(body) => return Ok(String::from_utf8_lossy(&body).into_owned()),
                        Err(e) => HttpError::Net(error_chain(&e)),
                    }
                }
            }
            Err(e) => HttpError::Net(error_chain(&e)),
        };
        if attempt == RETRIES {
            return Err(err);
        }
        attempt += 1;
        tokio::time::sleep(Duration::from_secs_f64(0.7 * attempt as f64)).await;
    }
}

/// Request that treats specific HTTP status codes (e.g. 401/404) as a miss (`Ok(None)`).
pub(crate) async fn http_text_opt(
    user_agent: &str,
    miss_statuses: &[u16],
    build: impl Fn() -> reqwest::RequestBuilder,
) -> Result<Option<String>, HttpError> {
    match http_text_ua(user_agent, build).await {
        Ok(body) => Ok(Some(body)),
        Err(HttpError::Status(code)) if miss_statuses.contains(&code) => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) async fn http_json(build: impl Fn() -> reqwest::RequestBuilder) -> Result<Value, HttpError> {
    let text = http_text(build).await?;
    serde_json::from_str(&text).map_err(|e| HttpError::Json(e.to_string()))
}

pub(crate) fn timeout() -> Duration {
    Duration::from_secs(TIMEOUT_SECS)
}

// ── терпимое чтение JSON (семантика Python: x.get(k) or {}) ──────────────────

static NULL: Value = Value::Null;

fn get<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.get(key).unwrap_or(&NULL)
}

/// Истинность значения в Python
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// str(x) Python для значений из JSON (для параметров запроса)
fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn text_of(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// float(x) Python: число или строка с числом
fn py_float(v: &Value, what: &str) -> Result<f64, String> {
    match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| format!("bad number {what}")),
        Value::String(s) => s.trim().parse().map_err(|_| format!("could not convert string to float: '{s}'")),
        Value::Null => Err(format!("missing {what}")),
        other => Err(format!("float() argument must be a string or a real number, not {other} ({what})")),
    }
}

fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

// ── NetEase ──────────────────────────────────────────────────────────────────

/// Лучшее совпадение песни NetEase (объект song) или None.
pub async fn ne_search(http: &reqwest::Client, query: &LyricsQuery) -> Result<Option<Value>, String> {
    let q = format!("{} {}", clean_title(&query.title), primary_artist(&query.artist));
    let url = "https://music.163.com/api/cloudsearch/pc";
    let d = http_json(|| {
        http.get(url)
            .query(&[("s", q.as_str()), ("type", "1"), ("limit", "15"), ("offset", "0")])
            .header(REFERER, NE_REFERER)
            .timeout(timeout())
    })
    .await?;
    let songs = get(get(&d, "result"), "songs").as_array().cloned().unwrap_or_default();
    Ok(pick_ne_song(songs, query))
}

/// Правила выбора из ne_search: название похоже, длительность ±6 с, нет «лишних» версий (Remix и т. п.),
/// без длительности — обязательно совпадение исполнителя; очки — исполнитель 10, точное название 5, близость длительности до 5.
pub fn pick_ne_song(songs: Vec<Value>, query: &LyricsQuery) -> Option<Value> {
    let (title, artist, duration) = (query.title.as_str(), query.artist.as_str(), query.duration);
    let primary = primary_artist(artist);
    let title_clean = clean_title(title);
    let title_tags = version_tags(title);
    let mut best = None;
    let mut best_score = -1.0;
    for s in songs {
        let name = text_of(get(&s, "name")).to_owned();
        let artists: Vec<&str> = get(&s, "ar").as_array().map(|a| a.iter().map(|a| text_of(get(a, "name"))).collect()).unwrap_or_default();
        let dt = get(&s, "dt").as_f64().unwrap_or(0.0) / 1000.0;
        if !similar(&clean_title(&name), &title_clean) {
            continue;
        }
        let a_ok = artists.iter().any(|a| similar(a, &primary)) || similar(&artists.join(" "), artist);
        let diff = if duration > 0.0 { (dt - duration).abs() } else { 0.0 };
        if duration > 0.0 && diff > 6.0 {
            continue;
        }
        // "Song (Remix)", когда играет "Song": другой тайминг
        if version_tags(&name).iter().any(|t| !title_tags.contains(t)) {
            continue;
        }
        let score = (if a_ok { 10.0 } else { 0.0 }) + (if norm(&name) == norm(title) { 5.0 } else { 0.0 }) + (5.0 - diff).max(0.0);
        if !a_ok && duration <= 0.0 {
            continue;
        }
        if score > best_score {
            best = Some(s);
            best_score = score;
        }
    }
    best
}

/// Параметры запроса текста NetEase в порядке ключей Python
pub fn ne_lyric_json(song_id: &str) -> String {
    let mut s = format!("{{\"id\":{}", Value::String(song_id.to_owned()));
    s.push_str(",\"cp\":\"false\"");
    for key in ["lv", "kv", "tv", "rv", "yv", "ytv", "yrv"] {
        s.push_str(&format!(",\"{key}\":\"0\""));
    }
    s.push_str(",\"csrf_token\":\"\"}");
    ensure_ascii(&s)
}

/// Ответ /eapi/song/lyric/v1 (поля yrc.lyric и lrc.lyric).
pub async fn ne_lyric(http: &reqwest::Client, song_id: i64) -> Result<Value, String> {
    ne_lyric_by_id(http, &song_id.to_string()).await
}

/// То же по строковому id (str(song["id"]) в Python).
pub async fn ne_lyric_by_id(http: &reqwest::Client, song_id: &str) -> Result<Value, String> {
    let params = ne_eapi_params_text(NE_LYRIC_PATH, &ne_lyric_json(song_id));
    let url = "https://interface3.music.163.com/eapi/song/lyric/v1";
    Ok(http_json(|| {
        http.post(url)
            .form(&[("params", params.as_str())])
            .header(REFERER, NE_REFERER)
            .header("Cookie", "os=pc; appver=2.10.13")
            .timeout(timeout())
    })
    .await?)
}

/// json.dumps(ensure_ascii=True): всё не-ASCII — \uXXXX (за пределами BMP — суррогатной парой)
fn ensure_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    out
}

/// eapi-шифрование NetEase. Ключи — в порядке обхода `params` (serde_json без preserve_order — по алфавиту).
pub fn ne_eapi_params(path: &str, params: &Value) -> String {
    let text = ensure_ascii(&serde_json::to_string(params).unwrap_or_default());
    ne_eapi_params_text(path, &text)
}

/// eapi-шифрование над готовым JSON-текстом (его же берёт md5)
pub fn ne_eapi_params_text(path: &str, text: &str) -> String {
    let digest = hex::encode(Md5::digest(format!("nobody{path}use{text}md5forencrypt").as_bytes()));
    let data = format!("{path}-36cd479b6b5-{text}-36cd479b6b5-{digest}");
    let enc = ecb::Encryptor::<Aes128>::new(NE_KEY.into()).encrypt_padded_vec_mut::<Pkcs7>(data.as_bytes());
    hex::encode_upper(enc)
}

// ── Musixmatch ───────────────────────────────────────────────────────────────

/// Токен Musixmatch (пользовательский или анонимный из кэша/token.get); None — заблокирован.
pub async fn mxm_token(http: &reqwest::Client, cache_dir: &Path, user_token: &str) -> Result<Option<String>, String> {
    if !user_token.is_empty() {
        return Ok(Some(user_token.to_owned()));
    }
    let path = cache_dir.join("mxm_token.json");
    if let Ok(raw) = tokio::fs::read_to_string(&path).await
        && let Ok(c) = serde_json::from_str::<Value>(&raw)
        && get(&c, "expires").as_f64().unwrap_or(0.0) > now_secs()
    {
        // None — заблокированы, повтор позже
        return Ok(get(&c, "token").as_str().map(str::to_owned));
    }
    let url = format!("{MXM_BASE}token.get?app_id={MXM_APP_ID}&format=json");
    let tok = match http_json(|| with_mxm_headers(http.get(&url)).timeout(Duration::from_secs(5))).await {
        Ok(d) => get(get(get(&d, "message"), "body"), "user_token")
            .as_str()
            .filter(|t| !t.is_empty() && t.chars().any(|c| c != '0'))
            .map(str::to_owned),
        Err(e) => {
            tracing::debug!("lyrics: mxm token error {e}");
            None
        }
    };
    let expires = now_secs() + if tok.is_some() { 6.0 * 3600.0 } else { 3600.0 };
    let body = json!({"token": tok, "expires": expires}).to_string();
    tokio::fs::write(&path, body).await.map_err(|e| e.to_string())?;
    Ok(tok)
}

fn with_mxm_headers(mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    for (k, v) in MXM_HEADERS {
        req = req.header(k, v);
    }
    req
}

async fn mxm_call(http: &reqwest::Client, method: &str, token: &str, params: &[(&str, String)]) -> Result<Value, HttpError> {
    let url = format!("{MXM_BASE}{method}");
    let mut all: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
    all.extend([("app_id", MXM_APP_ID), ("format", "json"), ("usertoken", token)]);
    let d = http_json(|| with_mxm_headers(http.get(&url).query(&all)).timeout(timeout())).await?;
    Ok(get(&d, "message").clone())
}

/// ("word", строки) / ("line", строки) / None.
pub async fn mxm_fetch(http: &reqwest::Client, query: &LyricsQuery, token: &str) -> Result<Option<(&'static str, Vec<Line>)>, String> {
    let duration = query.duration;
    let q_duration = if duration != 0.0 { (duration.trunc() as i64).to_string() } else { String::new() };
    let msg = mxm_call(
        http,
        "macro.subtitles.get",
        token,
        &[
            ("q_track", clean_title(&query.title)),
            ("q_artist", query.artist.clone()),
            ("q_duration", q_duration),
            ("namespace", "lyrics_richsynched".into()),
            ("subtitle_format", "mxm".into()),
            ("optional_calls", "track.richsync".into()),
        ],
    )
    .await?;
    let calls = get(get(&msg, "body"), "macro_calls");
    let track = get(get(get(get(calls, "matcher.track.get"), "message"), "body"), "track");
    if !truthy(track) {
        return Ok(None);
    }
    if truthy(get(track, "has_richsync")) {
        let rs = mxm_call(
            http,
            "track.richsync.get",
            token,
            &[
                ("commontrack_id", py_str(get(track, "commontrack_id"))),
                ("f_richsync_length", py_str(get(track, "track_length"))),
            ],
        )
        .await?;
        let body = get(get(get(&rs, "body"), "richsync"), "richsync_body");
        if let Some(body) = body.as_str().filter(|b| !b.is_empty()) {
            let lines = parse_richsync(body)?;
            if !lines.is_empty() {
                return Ok(Some(("word", lines)));
            }
        }
    }
    let sub = get(get(get(get(calls, "track.subtitles.get"), "message"), "body"), "subtitle_list");
    if let Some(first) = sub.as_array().and_then(|s| s.first()) {
        let body = get(get(first, "subtitle"), "subtitle_body");
        let body = body.as_str().ok_or("subtitle_body missing")?;
        let pairs = parse_subtitles(body)?;
        return Ok(Some(("line", build_from_timed_lines(&pairs, duration))));
    }
    Ok(None)
}

/// richsync_body: [{"ts", "te", "l": [{"c": текст, "o": смещение от ts}]}] → строки по словам.
/// Пробельный кусок приклеивается к предыдущему слогу (он и завершает слово).
pub fn parse_richsync(body: &str) -> Result<Vec<Line>, String> {
    let items: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let mut lines = Vec::new();
    for ln in items.as_array().ok_or("richsync_body is not a list")? {
        let ts = py_float(get(ln, "ts"), "ts")?;
        let te = py_float(get(ln, "te"), "te")?;
        let chunks = get(ln, "l").as_array().map(Vec::as_slice).unwrap_or_default();
        let mut sylls: Vec<(String, f64, f64)> = Vec::new();
        for (i, ch) in chunks.iter().enumerate() {
            let c = get(ch, "c").as_str().ok_or("richsync chunk without text")?;
            let s = ts + py_float(get(ch, "o"), "o")?;
            let e = match chunks.get(i + 1) {
                Some(next) => ts + py_float(get(next, "o"), "o")?,
                None => te,
            };
            if crate::text::py_strip(c).is_empty()
                && let Some(last) = sylls.last_mut()
            {
                last.0.push_str(c);
            } else if !c.is_empty() {
                sylls.push((c.to_owned(), s, e));
            }
        }
        let words = group_syllables(&sylls);
        if !words.is_empty() {
            lines.push(Line::words(round3(ts), round3(te), words, false));
        }
    }
    Ok(lines)
}

/// subtitle_body: [{"text", "time": {"total"}}] → пары (время, текст)
pub fn parse_subtitles(body: &str) -> Result<Vec<(f64, String)>, String> {
    let items: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    items
        .as_array()
        .ok_or("subtitle_body is not a list")?
        .iter()
        .map(|it| Ok((py_float(get(get(it, "time"), "total"), "time.total")?, text_of(get(it, "text")).to_owned())))
        .collect()
}

// ── LRCLIB ───────────────────────────────────────────────────────────────────

/// Best LRCLIB result (`syncedLyrics` preferred over `plainLyrics`), or `None`.
pub async fn lrclib_fetch_best(http: &reqwest::Client, query: &LyricsQuery) -> Result<Option<(bool, String)>, String> {
    let found = lrclib_candidates(http, query).await?;
    if let Some(lrc) = pick_lrclib(&found, query) {
        return Ok(Some((true, lrc)));
    }
    Ok(pick_lrclib_plain(&found, query).map(|plain| (false, plain)))
}

async fn lrclib_candidates(http: &reqwest::Client, query: &LyricsQuery) -> Result<Vec<Value>, String> {
    let duration = query.duration;
    let mut params: Vec<(&str, String)> = vec![("track_name", query.title.clone()), ("artist_name", query.artist.clone())];
    if !query.album.is_empty() {
        params.push(("album_name", query.album.clone()));
    }
    if duration != 0.0 {
        params.push(("duration", (duration.round_ties_even() as i64).to_string()));
    }
    let mut found = Vec::new();
    match lrclib(http, "https://lrclib.net/api/get", &params).await {
        Ok(d) => found.push(d),
        Err(HttpError::Status(404)) => {}
        Err(e) => return Err(e.into()),
    }
    let artist = primary_artist(&query.artist);
    let q = [("track_name", clean_title(&query.title)), ("artist_name", artist.clone())];
    extend_found(&mut found, lrclib(http, "https://lrclib.net/api/search", &q).await)?;
    if pick_lrclib(&found, query).is_some() {
        return Ok(found);
    }
    extend_found(&mut found, lrclib(http, "https://lrclib.net/api/search", &[("q", artist)]).await)?;
    Ok(found)
}

/// syncedLyrics с LRCLIB. Кандидаты — точный get и поиск по названию с исполнителем, а если среди них
/// ничего не подошло — все треки исполнителя (поиск LRCLIB ищет по словам целиком: «погибать» не найдёт
/// «Пагибать»). Из синхронных записей с похожим названием и длительностью берётся разметка, с которой
/// согласно больше всего записей, — одну и ту же разметку часто копируют на версии другой длины.
pub async fn lrclib_fetch(http: &reqwest::Client, query: &LyricsQuery) -> Result<Option<String>, String> {
    let found = lrclib_candidates(http, query).await?;
    Ok(pick_lrclib(&found, query))
}

fn extend_found(found: &mut Vec<Value>, res: Result<Value, HttpError>) -> Result<(), String> {
    match res {
        Ok(Value::Array(rows)) => found.extend(rows),
        Ok(_) => {}
        // уже есть что выбирать — сбой дополнительного поиска не страшен
        Err(_) if !found.is_empty() => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

/// Похожие названия: совпадение/вхождение после нормализации или отличие в паре букв (≥ 80 % совпадения).
fn title_like(a: &str, b: &str) -> bool {
    if similar(a, b) {
        return true;
    }
    let (a, b): (Vec<char>, Vec<char>) = (norm(a).chars().collect(), norm(b).chars().collect());
    let longest = a.len().max(b.len());
    longest >= 4 && levenshtein(&a, &b) as f64 <= longest as f64 * 0.2
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

struct LrcCandidate<'a> {
    lrc: &'a str,
    duration: f64,
    /// true when the LRC carries inline `<mm:ss.xx>` word timings
    enhanced: bool,
    /// времена первых строк с текстом — «почерк» разметки
    stamps: Vec<f64>,
}

impl LrcCandidate<'_> {
    fn same_sync(&self, other: &Self) -> bool {
        let n = self.stamps.len().min(other.stamps.len());
        n > 0 && self.stamps.iter().zip(&other.stamps).take(n).all(|(a, b)| (a - b).abs() <= 0.6)
    }
}

fn pick_lrclib(found: &[Value], query: &LyricsQuery) -> Option<String> {
    let title = clean_title(&query.title);
    let artist = primary_artist(&query.artist);
    let duration = query.duration;
    let mut ids = std::collections::HashSet::new();
    let mut all = Vec::new();
    for r in found {
        let Some(lrc) = get(r, "syncedLyrics").as_str().filter(|s| !s.is_empty()) else { continue };
        if let Some(id) = get(r, "id").as_i64()
            && !ids.insert(id)
        {
            continue;
        }
        if !title_like(&clean_title(text_of(get(r, "trackName"))), &title) || !similar(text_of(get(r, "artistName")), &artist) {
            continue;
        }
        let stamps = crate::lrc::lines_from_lrc(lrc).into_iter().filter(|(_, t)| !t.is_empty()).map(|(t, _)| t).take(3).collect();
        let enhanced = crate::lrc::parse_enhanced_lrc(lrc, duration).is_some_and(|lines| crate::has_real_word_timing(&lines));
        all.push(LrcCandidate { lrc, duration: get(r, "duration").as_f64().unwrap_or(0.0), enhanced, stamps });
    }
    if duration <= 0.0 {
        return all.iter().max_by_key(|c| c.enhanced).map(|c| c.lrc.to_owned());
    }
    let off = |c: &LrcCandidate| (c.duration - duration).abs();
    let near: Vec<&LrcCandidate> = all.iter().filter(|c| off(c) <= 3.0).collect();
    let pool = if near.is_empty() { all.iter().filter(|c| off(c) <= 5.0).collect() } else { near };
    pool.iter()
        .max_by(|a, b| {
            let score = |c: &LrcCandidate| {
                let support = pool.iter().filter(|o| o.same_sync(c)).count() as i64;
                let copies = all.iter().filter(|o| off(o) > 10.0 && o.same_sync(c)).count() as i64;
                2 * support - copies
            };
            a.enhanced.cmp(&b.enhanced).then_with(|| score(a).cmp(&score(b))).then(off(b).total_cmp(&off(a)))
        })
        .map(|c| c.lrc.to_owned())
}

fn pick_lrclib_plain(found: &[Value], query: &LyricsQuery) -> Option<String> {
    let title = clean_title(&query.title);
    let artist = primary_artist(&query.artist);
    let duration = query.duration;
    let mut best: Option<(f64, String)> = None;
    for r in found {
        let Some(plain) = get(r, "plainLyrics").as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
        if !title_like(&clean_title(text_of(get(r, "trackName"))), &title) || !similar(text_of(get(r, "artistName")), &artist) {
            continue;
        }
        let d = get(r, "duration").as_f64().unwrap_or(0.0);
        let diff = if duration > 0.0 && d > 0.0 { (d - duration).abs() } else { 0.0 };
        if duration > 0.0 && d > 0.0 && diff > 8.0 {
            continue;
        }
        if best.as_ref().is_none_or(|(bd, _)| diff < *bd) {
            best = Some((diff, plain.to_owned()));
        }
    }
    best.map(|(_, p)| p)
}

/// One lyrics search answer for the Search Lyrics dialog (`LRCLIB` or `lrc.red`).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct SearchHit {
    pub id: i64,
    pub source: String,
    pub isrc: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// seconds
    pub duration: f64,
    /// LRC with [mm:ss.xx] stamps, empty when the entry has no synced lyrics (or is fetched on pick, e.g. lrc.red)
    pub synced: String,
    pub plain: String,
    pub instrumental: bool,
}

/// LRCLIB /api/search rows → hits that have some text (or are marked instrumental); synced ones first,
/// otherwise in LRCLIB's order; the same id once.
pub fn parse_lrclib_hits(found: &Value) -> Vec<SearchHit> {
    let mut seen = std::collections::HashSet::new();
    let mut hits: Vec<SearchHit> = found
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|r| {
            // some uploads carry the text "null" for a missing name
            let name = |key: &str| Some(text_of(get(r, key)).trim()).filter(|s| *s != "null").unwrap_or("").to_owned();
            let hit = SearchHit {
                id: get(r, "id").as_i64().unwrap_or(0),
                source: "LRCLIB".into(),
                isrc: String::new(),
                title: name("trackName"),
                artist: name("artistName"),
                album: name("albumName"),
                duration: get(r, "duration").as_f64().unwrap_or(0.0),
                synced: text_of(get(r, "syncedLyrics")).to_owned(),
                plain: text_of(get(r, "plainLyrics")).to_owned(),
                instrumental: truthy(get(r, "instrumental")),
            };
            let has_text = !hit.synced.trim().is_empty() || !hit.plain.trim().is_empty() || hit.instrumental;
            (has_text && seen.insert(hit.id)).then_some(hit)
        })
        .collect();
    hits.sort_by_key(|h| h.synced.trim().is_empty());
    hits
}

/// LRCLIB free-text search (`/api/search?q=`), for the user's own query.
pub async fn lrclib_search(http: &reqwest::Client, query: &str) -> Result<Vec<SearchHit>, String> {
    let found = lrclib(http, "https://lrclib.net/api/search", &[("q", query.trim().to_owned())]).await?;
    Ok(parse_lrclib_hits(&found))
}

async fn lrclib(http: &reqwest::Client, url: &str, params: &[(&str, String)]) -> Result<Value, HttpError> {
    let q: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
    http_json(|| http.get(url).query(&q).header(LRCLIB_HEADER.0, LRCLIB_HEADER.1).timeout(timeout())).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(title: &str, artist: &str, duration: f64) -> LyricsQuery {
        LyricsQuery { title: title.into(), artist: artist.into(), duration, ..Default::default() }
    }

    fn lrc_row(id: i64, title: &str, artist: &str, duration: f64, first: &str) -> Value {
        json!({"id": id, "trackName": title, "artistName": artist, "duration": duration,
               "syncedLyrics": format!("[{first}] a
[00:30.00] b
[00:40.00] c")})
    }

    #[test]
    fn search_hits_put_synced_first_and_drop_empty_and_repeated_rows() {
        let rows = json!([
            {"id": 1, "trackName": "Aroma", "artistName": "Sidhu Moose Wala", "albumName": "null", "duration": 200.0,
             "plainLyrics": "a
b", "syncedLyrics": null},
            {"id": 2, "trackName": "Aroma ", "artistName": "Sidhu Moose Wala", "albumName": "Moosetape", "duration": 201.0,
             "plainLyrics": "a", "syncedLyrics": "[00:01.00] a"},
            {"id": 2, "trackName": "Aroma", "artistName": "dup", "syncedLyrics": "[00:01.00] a"},
            {"id": 3, "trackName": "Empty", "artistName": "x", "plainLyrics": "", "syncedLyrics": ""},
            {"id": 4, "trackName": "Intro", "artistName": "x", "instrumental": true}
        ]);
        let hits = parse_lrclib_hits(&rows);
        assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), [2, 1, 4]);
        assert_eq!((hits[0].title.as_str(), hits[0].album.as_str(), hits[0].duration), ("Aroma", "Moosetape", 201.0));
        assert_eq!((hits[1].album.as_str(), hits[1].synced.as_str()), ("", ""));
        assert!(hits[2].instrumental);
        assert!(parse_lrclib_hits(&json!({"error": "x"})).is_empty());
    }

    #[test]
    fn lrclib_prefers_agreeing_sync_over_copied_one() {
        // разметку с 00:21 скопировали на версии любой длины, независимые синхронизации сходятся на 00:02
        let rows = vec![
            lrc_row(1, "No Coke", "Dr. Alban", 224.0, "00:21.16"),
            lrc_row(2, "No Coke", "Dr. Alban", 222.0, "00:21.16"),
            lrc_row(3, "No coke", "Dr. Alban", 245.0, "00:21.16"),
            lrc_row(4, "No Coke", "Dr. Alban", 402.0, "00:21.16"),
            lrc_row(5, "No Coke", "Dr. Alban", 256.0, "00:21.16"),
            lrc_row(6, "No Coke", "Dr. Alban", 224.0, "00:02.41"),
            lrc_row(7, "No Coke 7 Mix", "Dr Alban", 224.5, "00:02.77"),
            lrc_row(8, "No Coke", "Dr. Alban", 225.0, "00:02.49"),
        ];
        let lrc = pick_lrclib(&rows, &q("No Coke", "Dr. Alban", 224.0)).unwrap();
        assert!(lrc.starts_with("[00:02"), "{lrc}");
    }

    #[test]
    fn lrclib_prefers_enhanced_word_lrc_over_line_duplicates() {
        let rows = vec![
            lrc_row(1, "Track", "Artist", 200.0, "00:05.00"),
            lrc_row(2, "Track", "Artist", 200.0, "00:05.00"),
            json!({
                "id": 3,
                "trackName": "Track",
                "artistName": "Artist",
                "duration": 200.0,
                "syncedLyrics": "[00:05.00]<00:05.00>First <00:05.40>word\n[00:10.00]<00:10.00>Second <00:10.50>line"
            }),
        ];
        let lrc = pick_lrclib(&rows, &q("Track", "Artist", 200.0)).unwrap();
        assert!(lrc.contains("<00:05.40>"), "{lrc}");
    }

    #[test]
    fn lrclib_falls_back_to_plain_when_no_synced_matches() {
        let rows = vec![json!({
            "id": 9,
            "trackName": "Track",
            "artistName": "Artist",
            "duration": 201.0,
            "syncedLyrics": "",
            "plainLyrics": "First line\nSecond line"
        })];
        assert!(pick_lrclib(&rows, &q("Track", "Artist", 200.0)).is_none());
        assert_eq!(pick_lrclib_plain(&rows, &q("Track", "Artist", 200.0)).as_deref(), Some("First line\nSecond line"));
    }

    #[test]
    fn lrclib_title_tolerates_spelling() {
        let rows = vec![
            lrc_row(1, "Шмыг под кожу", "Мистер Малой", 134.0, "00:10.00"),
            lrc_row(2, "Буду Пагибать Малодым", "Мистер Малой", 134.0, "00:17.00"),
        ];
        let lrc = pick_lrclib(&rows, &q("Буду погибать молодым", "Мистер Малой", 135.0)).unwrap();
        assert!(lrc.starts_with("[00:17"));
        assert!(!title_like("Шмыг под кожу", "Буду погибать молодым"));
        assert!(pick_lrclib(&rows, &q("Буду погибать молодым", "Другой", 135.0)).is_none());
    }

    #[tokio::test]
    #[ignore = "сеть: настоящий LRCLIB"]
    async fn lrclib_live() {
        let http = reqwest::Client::new();
        let malo = lrclib_fetch(&http, &q("Буду погибать молодым", "Мистер Малой", 135.0)).await.unwrap().unwrap();
        assert!(malo.contains("[00:1"), "{}", &malo[..80.min(malo.len())]);
        let coke = lrclib_fetch(&http, &q("No Coke", "Dr. Alban", 224.0)).await.unwrap().unwrap();
        assert!(coke.trim_start().starts_with("[00:02"), "{}", &coke[..80.min(coke.len())]);
    }

    #[test]
    fn ne_lyric_json_keeps_python_order() {
        assert_eq!(
            ne_lyric_json("123"),
            r#"{"id":"123","cp":"false","lv":"0","kv":"0","tv":"0","rv":"0","yv":"0","ytv":"0","yrv":"0","csrf_token":""}"#
        );
        assert_eq!(ensure_ascii("ж😀"), "\\u0436\\ud83d\\ude00");
    }

    #[test]
    fn ne_song_is_picked_by_rules() {
        let songs = json!([
            {"id": 1, "name": "Creep (Acoustic)", "ar": [{"name": "Radiohead"}], "dt": 238000},
            {"id": 2, "name": "Creep", "ar": [{"name": "Someone"}], "dt": 239000},
            {"id": 3, "name": "Creep", "ar": [{"name": "Radiohead"}], "dt": 236000},
            {"id": 4, "name": "Creep", "ar": [{"name": "Radiohead"}], "dt": 300000},
            {"id": 5, "name": "Other", "ar": [{"name": "Radiohead"}], "dt": 238000}
        ]);
        let songs = songs.as_array().unwrap().clone();
        let best = pick_ne_song(songs.clone(), &q("Creep", "Radiohead", 238.0)).unwrap();
        assert_eq!(best["id"], 3);
        // без длительности чужой исполнитель не подходит
        let best = pick_ne_song(songs[1..2].to_vec(), &q("Creep", "Radiohead", 0.0));
        assert!(best.is_none());
        // версия, которая есть в названии играющего трека, — не лишняя
        let best = pick_ne_song(songs, &q("Creep (Acoustic)", "Radiohead", 238.0)).unwrap();
        assert_eq!(best["id"], 1);
    }

    #[test]
    fn richsync_chunks_become_words() {
        let body = r#"[{"ts": 1.0, "te": 3.0, "l": [{"c": "Hel", "o": 0}, {"c": "lo", "o": 0.5}, {"c": " ", "o": 0.9}, {"c": "world", "o": 1.0}]}]"#;
        let lines = parse_richsync(body).unwrap();
        let Line::Words { t, e, w, i, .. } = &lines[0] else { panic!() };
        assert_eq!((*t, *e, *i), (1.0, 3.0, false));
        assert_eq!(w.iter().map(|w| w.x.as_str()).collect::<Vec<_>>(), vec!["Hello ", "world"]);
        assert_eq!(w[0].p, Some(vec![(3, 1.0, 1.5), (2, 1.5, 1.9)]));
        assert_eq!((w[1].s, w[1].e), (2.0, 3.0));
    }

    #[test]
    fn subtitles_are_pairs() {
        let pairs = parse_subtitles(r#"[{"text": "a", "time": {"total": 1.5}}, {"time": {"total": "2"}}]"#).unwrap();
        assert_eq!(pairs, vec![(1.5, "a".to_owned()), (2.0, String::new())]);
    }

    #[test]
    fn python_truthiness() {
        assert!(!truthy(&json!({})));
        assert!(truthy(&json!(1)));
        assert!(!truthy(&json!(0)));
        assert_eq!(py_str(&json!(null)), "None");
        assert_eq!(py_str(&json!(12)), "12");
    }
}
