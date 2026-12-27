//! Monochrome, the free lossless server (`tracks.monochrome.st`): no account, no key. Port of
//! `resolveMonochromeStream` / `checkMonochrome` in the Android app (`LosslessStreamResolver.kt`,
//! `SourceCheckService.kt`).
//!
//! `GET /search/tracks?q=<first artist> <title>&limit=5` answers `{"tracks": [{id | trackId, title,
//! artistNames: [..], albumTitle, duration (ms, or seconds when ≤ 10 000), playable}]}`; every candidate goes
//! through [`matching::evaluate`] and the best accepted one plays from `GET /track/<id>`, a 16-bit/44.1 kHz FLAC
//! file. A 5xx answer or a network error rests the server for [`super::REST`].
//!
//! When Monochrome requires session verification (HTTP 401/403), the user can click **Verify** in Settings to
//! complete the check directly in a visible browser window (`sf_auth::monochrome::verify_in_browser`). The
//! resulting session is stored in the OS credential store (`Slot::Monochrome`) and attached as `?s=<session>`
//! on Monochrome requests. No challenge is ever solved, clicked, or run headlessly.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use sf_auth::credentials::{Grant, Slot, Store};
use sf_auth::monochrome::{self, CONDUCTOR_URL, MonochromeSession, MonochromeVerifyError};
use sf_player::engine::youtube::{StreamRequest, YtStream};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::AbortHandle;

use super::matching::{self, Candidate};
use super::{Cooldown, Outcome, SourceError, lock};

pub const BASE_URL: &str = "https://tracks.monochrome.st";
/// The browser User-Agent the Android app sends.
pub const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36";
const SEARCH_LIMIT: u32 = 5;
const TIMEOUT: Duration = Duration::from_secs(8);
/// What `/track/<id>` serves.
const SAMPLE_RATE: u32 = 44_100;
const BIT_DEPTH: u32 = 16;

/// UI state of the optional Monochrome verification session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonochromeSessionState {
    #[default]
    Inactive,
    Verifying,
    Active,
    Required,
    Failed,
}

impl MonochromeSessionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inactive => "inactive",
            Self::Verifying => "verifying",
            Self::Active => "active",
            Self::Required => "required",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonochromeSessionSnapshot {
    pub state: MonochromeSessionState,
    pub expires: i64,
    pub error_text: String,
}

struct SessionSlot {
    session: Mutex<Option<MonochromeSession>>,
    state: watch::Sender<MonochromeSessionSnapshot>,
    store: Mutex<Option<(Handle, Store)>>,
    profile_dir: Mutex<PathBuf>,
    conductor: String,
    verify_task: Mutex<Option<AbortHandle>>,
    generation: Mutex<u64>,
}

impl Default for SessionSlot {
    fn default() -> Self {
        Self {
            session: Mutex::default(),
            state: watch::channel(MonochromeSessionSnapshot::default()).0,
            store: Mutex::default(),
            profile_dir: Mutex::new(mf_platform::dirs::state_dir().join("monochrome-verify-profile")),
            conductor: CONDUCTOR_URL.to_owned(),
            verify_task: Mutex::default(),
            generation: Mutex::new(0),
        }
    }
}

impl SessionSlot {
    fn active_value(&self) -> Option<String> {
        let mut guard = lock(&self.session);
        if let Some(sess) = guard.as_ref() {
            if sess.is_active() {
                return Some(sess.session.clone());
            }
            *guard = None;
        }
        None
    }

    fn set_snapshot(&self, state: MonochromeSessionState, expires: i64, error_text: String) {
        let next = MonochromeSessionSnapshot { state, expires, error_text };
        self.state.send_if_modified(|current| {
            if *current == next {
                false
            } else {
                *current = next;
                true
            }
        });
    }

    fn persist(&self, session: Option<MonochromeSession>) {
        let Some((rt, store)) = lock(&self.store).clone() else { return };
        if let Some(session) = session {
            let _ = store.invalidate(Slot::Monochrome);
            rt.spawn(async move {
                if let Err(error) = store.lease(Slot::Monochrome).save(Grant::Monochrome(session)).await {
                    tracing::warn!("monochrome session not saved: {error:#}");
                }
            });
        } else {
            let _ = store.revoke(Slot::Monochrome);
            rt.spawn(async move {
                if let Err(error) = store.lease(Slot::Monochrome).delete().await {
                    tracing::warn!("monochrome session not deleted: {error:#}");
                }
            });
        }
    }

    fn mark_required(&self) {
        let mut guard = lock(&self.session);
        let had = guard.take().is_some();
        drop(guard);
        if had {
            self.persist(None);
        }
        if self.state.borrow().state != MonochromeSessionState::Verifying {
            self.set_snapshot(MonochromeSessionState::Required, 0, String::new());
        }
    }
}

/// Append `?s=<session>` when a session value is active; leaves the URL untouched otherwise.
fn with_session(url: &str, session: Option<&str>) -> String {
    let Some(session) = session.filter(|s| !s.is_empty()) else {
        return url.to_owned();
    };
    let Ok(mut parsed) = reqwest::Url::parse(url) else {
        return url.to_owned();
    };
    let pairs: Vec<(String, String)> =
        parsed.query_pairs().filter(|(k, _)| k != "s").map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    {
        let mut qp = parsed.query_pairs_mut();
        qp.clear();
        for (k, v) in pairs {
            qp.append_pair(&k, &v);
        }
        qp.append_pair("s", session);
    }
    parsed.to_string()
}

/// The Monochrome client (cheap to clone; clones share the cooldown and session).
#[derive(Clone)]
pub struct Monochrome {
    http: sf_api::Http,
    base: String,
    pub(crate) cooldown: Arc<Cooldown>,
    session: Arc<SessionSlot>,
}

/// One search hit.
#[derive(Clone, Debug, PartialEq)]
pub struct MonochromeTrack {
    pub id: String,
    pub candidate: Candidate,
}

impl Monochrome {
    pub fn new(http: sf_api::Http) -> Self {
        Self { http, base: BASE_URL.to_owned(), cooldown: Arc::default(), session: Arc::default() }
    }

    /// Point requests at another host (tests).
    pub fn with_base_url(mut self, base: &str) -> Self {
        self.base = base.trim_end_matches('/').to_owned();
        self
    }

    /// Attach the OS credential store and restore any unexpired Monochrome verification session.
    pub fn attach_store(&self, rt: Handle, store: Store) {
        *lock(&self.session.store) = Some((rt.clone(), store.clone()));
        let slot = self.session.clone();
        rt.spawn(async move {
            let loaded = store.lease(Slot::Monochrome).load().await;
            if let Ok(loaded) = loaded
                && let Some(Grant::Monochrome(saved)) = loaded.grant
                && saved.is_active()
            {
                let expires = saved.expires;
                *lock(&slot.session) = Some(saved);
                slot.set_snapshot(MonochromeSessionState::Active, expires, String::new());
            }
        });
    }

    pub fn session_snapshot(&self) -> MonochromeSessionSnapshot {
        self.session.state.borrow().clone()
    }

    pub fn watch_session(&self) -> watch::Receiver<MonochromeSessionSnapshot> {
        self.session.state.subscribe()
    }

    /// Apply a session directly (tests / manual restore).
    pub fn apply_session(&self, session: Option<MonochromeSession>) {
        match session {
            Some(sess) if sess.is_active() => {
                let expires = sess.expires;
                *lock(&self.session.session) = Some(sess.clone());
                self.session.persist(Some(sess));
                self.session.set_snapshot(MonochromeSessionState::Active, expires, String::new());
            }
            _ => {
                *lock(&self.session.session) = None;
                self.session.persist(None);
                self.session.set_snapshot(MonochromeSessionState::Inactive, 0, String::new());
            }
        }
    }

    pub fn clear_session(&self) {
        self.cancel_verify();
        *lock(&self.session.session) = None;
        self.session.persist(None);
        self.session.set_snapshot(MonochromeSessionState::Inactive, 0, String::new());
    }

    pub fn cancel_verify(&self) {
        *lock(&self.session.generation) += 1;
        if let Some(handle) = lock(&self.session.verify_task).take() {
            handle.abort();
        }
        let state = match self.session.active_value() {
            Some(_) => {
                let expires = lock(&self.session.session).as_ref().map_or(0, |s| s.expires);
                (MonochromeSessionState::Active, expires)
            }
            None => (MonochromeSessionState::Inactive, 0),
        };
        self.session.set_snapshot(state.0, state.1, String::new());
    }

    /// Start interactive user verification in a visible browser window (`https://monochrome.st/challenge`).
    /// Never runs headlessly or automatically.
    pub fn start_verify(&self, rt: &Handle) {
        let generation = {
            let mut guard = lock(&self.session.generation);
            *guard += 1;
            if let Some(prev) = lock(&self.session.verify_task).take() {
                prev.abort();
            }
            *guard
        };
        self.session.set_snapshot(MonochromeSessionState::Verifying, 0, String::new());
        let me = self.clone();
        let profile = lock(&self.session.profile_dir).clone();
        let conductor = self.session.conductor.clone();
        let task = rt.spawn(async move {
            let result = async {
                let token = monochrome::verify_in_browser(&profile).await?;
                let client = me.http.client().map_err(|_| MonochromeVerifyError::Exchange)?;
                monochrome::exchange_token(&client, &conductor, USER_AGENT, &token).await
            }
            .await;
            if *lock(&me.session.generation) != generation {
                return;
            }
            *lock(&me.session.verify_task) = None;
            match result {
                Ok(session) => {
                    let expires = session.expires;
                    *lock(&me.session.session) = Some(session.clone());
                    me.session.persist(Some(session));
                    me.cooldown.mark_up();
                    me.session.set_snapshot(MonochromeSessionState::Active, expires, String::new());
                }
                Err(MonochromeVerifyError::Closed) => {
                    let next = if me.session.active_value().is_some() {
                        (MonochromeSessionState::Active, lock(&me.session.session).as_ref().map_or(0, |s| s.expires))
                    } else {
                        (MonochromeSessionState::Required, 0)
                    };
                    me.session.set_snapshot(next.0, next.1, MonochromeVerifyError::Closed.to_string());
                }
                Err(error) => {
                    me.session.set_snapshot(MonochromeSessionState::Failed, 0, error.to_string());
                }
            }
        });
        *lock(&self.session.verify_task) = Some(task.abort_handle());
    }

    /// Not resting after a failure.
    pub fn is_up(&self) -> bool {
        self.cooldown.is_up()
    }

    pub fn track_url(&self, id: &str) -> String {
        let base = format!("{}/track/{id}", self.base);
        let active = self.session.active_value();
        with_session(&base, active.as_deref())
    }

    /// The search query the Android app sends: first artist, then the title.
    pub fn query(request: &StreamRequest) -> String {
        match request.artists.first().map(|artist| artist.trim()).filter(|artist| !artist.is_empty()) {
            Some(artist) => format!("{artist} {}", request.title.trim()),
            None => request.title.trim().to_owned(),
        }
    }

    async fn get(&self, url: &str, query: &[(&str, String)]) -> Result<Value, SourceError> {
        let client = self.http.client().map_err(SourceError::Network)?;
        let active = self.session.active_value();
        let target = with_session(url, active.as_deref());
        let response = client
            .get(&target)
            .query(query)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(|error| SourceError::Network(error.without_url().to_string()))?;
        let status = response.status();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            self.session.mark_required();
            return Err(SourceError::Status(status.as_u16()));
        }
        if !status.is_success() {
            return Err(SourceError::Status(status.as_u16()));
        }
        let text = response.text().await.map_err(|error| SourceError::Network(error.without_url().to_string()))?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|error| SourceError::Parse(error.to_string()))
    }

    /// Search hits for the query (the server rests after a 5xx or network error).
    pub async fn search(&self, query: &str) -> Result<Vec<MonochromeTrack>, SourceError> {
        let url = format!("{}/search/tracks", self.base);
        let result = self.get(&url, &[("q", query.to_owned()), ("limit", SEARCH_LIMIT.to_string())]).await;
        self.cooldown.record(&result);
        Ok(parse_search(&result?))
    }

    /// Is the server answering? (`SourceCheckService.checkMonochrome`)
    pub async fn check(&self) -> Result<(), SourceError> {
        self.search("test").await.map(drop)
    }

    /// The best accepted match of the request, as a stream (`None`: resting, nothing matched).
    pub async fn resolve(&self, request: &StreamRequest) -> Outcome {
        if request.title.trim().is_empty() || !self.is_up() {
            return Ok(None);
        }
        let tracks = self.search(&Self::query(request)).await?;
        let duration = (request.duration_ms > 0).then_some(request.duration_ms);
        let album = Some(request.album.as_str()).filter(|album| !album.trim().is_empty());
        let best = tracks
            .into_iter()
            .map(|track| {
                let verdict = matching::evaluate(&request.title, &request.artists, album, duration, &track.candidate);
                log::debug!(
                    "monochrome: \"{}\" vs \"{}\": {} ({:.2})",
                    request.title,
                    track.candidate.title,
                    verdict.reason,
                    verdict.score
                );
                (track, verdict)
            })
            .filter(|(_, verdict)| verdict.accepted)
            .fold(None::<(MonochromeTrack, f64)>, |best, (track, verdict)| match best {
                Some((_, score)) if score >= verdict.score => best,
                _ => Some((track, verdict.score)),
            });
        Ok(best.map(|(track, _)| self.stream(request, track)))
    }

    fn stream(&self, request: &StreamRequest, track: MonochromeTrack) -> YtStream {
        YtStream {
            video_id: request.video_id.clone(),
            url: self.track_url(&track.id),
            mime: "audio/flac".into(),
            codecs: "flac".into(),
            bitrate: i64::from(SAMPLE_RATE * BIT_DEPTH * 2),
            duration_ms: track.candidate.duration_ms.unwrap_or(request.duration_ms),
            user_agent: USER_AGENT.into(),
            source: "Monochrome".into(),
            title: track.candidate.title,
            author: track.candidate.artist.unwrap_or_default(),
            sample_rate: SAMPLE_RATE,
            bit_depth: BIT_DEPTH,
            ..Default::default()
        }
    }
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn number(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64().or_else(|| number.as_f64().map(|float| float as i64)),
        Value::String(text) => text.trim().parse::<f64>().ok().map(|float| float as i64),
        _ => None,
    }
}

/// The hits of a `/search/tracks` answer (unplayable ones and ones without an id dropped).
pub fn parse_search(body: &Value) -> Vec<MonochromeTrack> {
    let Some(tracks) = body["tracks"].as_array() else { return Vec::new() };
    tracks
        .iter()
        .filter(|item| item["playable"].as_bool() != Some(false))
        .filter_map(|item| {
            let id = text(&item["id"]).or_else(|| text(&item["trackId"]))?;
            let artists: Vec<String> =
                item["artistNames"].as_array().map(|names| names.iter().filter_map(text).collect()).unwrap_or_default();
            // the server answers milliseconds, older builds seconds
            let duration = number(&item["duration"]).unwrap_or(0);
            let duration_ms = if duration > 10_000 { duration } else { duration * 1000 };
            Some(MonochromeTrack {
                id,
                candidate: Candidate {
                    title: item["title"].as_str().unwrap_or_default().to_owned(),
                    artist: artists.into_iter().next(),
                    album: text(&item["albumTitle"]),
                    duration_ms: (duration_ms > 0).then_some(duration_ms),
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod session_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn appends_session_query_param_only_when_active() {
        assert_eq!(with_session("https://tracks.monochrome.st/track/42", None), "https://tracks.monochrome.st/track/42");
        assert_eq!(
            with_session("https://tracks.monochrome.st/track/42", Some("tok+1")),
            "https://tracks.monochrome.st/track/42?s=tok%2B1"
        );
        assert_eq!(
            with_session("https://tracks.monochrome.st/track/42?s=old&x=1", Some("new")),
            "https://tracks.monochrome.st/track/42?x=1&s=new"
        );
    }

    #[test]
    fn active_session_expires_and_marks_required_cleanly() {
        let http = sf_api::Http::from_proxy(&sf_auth::ProxyConfig::default()).unwrap();
        let client = Monochrome::new(http);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        client.apply_session(Some(MonochromeSession { session: "sec".into(), expires: now + 300 }));
        assert_eq!(client.session_snapshot().state, MonochromeSessionState::Active);
        assert!(client.track_url("7").ends_with("?s=sec"));

        client.session.mark_required();
        assert_eq!(client.session_snapshot().state, MonochromeSessionState::Required);
        assert_eq!(client.track_url("7"), format!("{BASE_URL}/track/7"));

        client.apply_session(Some(MonochromeSession { session: "old".into(), expires: now - 10 }));
        assert_eq!(client.session_snapshot().state, MonochromeSessionState::Inactive);
    }
}
