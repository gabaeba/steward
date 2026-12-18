//! Polite requests to one source: one at a time, at the source's pace, few retries, and a full
//! stop when the source refuses, cannot be reached or had its share (docs/SECURITY.md).

use std::time::Duration;

use crate::{Request, Response, Source, Transport, TransportError};

const RETRIES: u32 = 2;
const REDIRECTS: u32 = 3;
/// Why a question was not asked after the check was stopped.
pub const STOPPED: &str = "not asked: the check was stopped";
/// A server that asks for a longer pause than this is left alone for the rest of the check.
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// Longest time a server can make steward keep an answer without asking again.
const LONGEST_TTL_MS: i64 = 24 * 3600 * 1000;

/// Requests to one source during one check.
pub struct Session<'t, T> {
    transport: &'t T,
    source: Source,
    last_start_ms: Option<i64>,
    /// Why the source gets no more requests in this check.
    stopped: Option<String>,
    /// The last question ended in a server error.
    failed_last: bool,
    pub requests: u32,
    /// Answers that confirmed a stored one (HTTP 304).
    pub not_modified: u32,
    /// Response bodies, after decompression.
    pub bytes: u64,
}

impl<'t, T: Transport> Session<'t, T> {
    pub fn new(transport: &'t T, source: Source) -> Self {
        Self {
            transport,
            source,
            last_start_ms: None,
            stopped: None,
            failed_last: false,
            requests: 0,
            not_modified: 0,
            bytes: 0,
        }
    }

    /// Keeps the pace with the last answer of an earlier check.
    pub fn after(mut self, last_ms: Option<i64>) -> Self {
        self.last_start_ms = last_ms;
        self
    }

    pub fn now_ms(&self) -> i64 {
        self.transport.now_ms()
    }

    pub fn stopped(&self) -> Option<&str> {
        self.stopped.as_deref()
    }

    /// Asks for `url`. Returns only answers with status 200, 304, 404 or 410; anything else is
    /// an error text.
    pub fn fetch(
        &mut self,
        url: &str,
        body: Option<&str>,
        etag: Option<&str>,
        last_modified: Option<&str>,
    ) -> Result<Response, String> {
        let mut request = Request {
            source: self.source,
            url: url.to_string(),
            body: body.map(str::to_string),
            if_none_match: etag.map(str::to_string),
            if_modified_since: last_modified.map(str::to_string),
        };
        let (mut retries, mut redirects) = (0, 0);
        loop {
            if let Some(why) = &self.stopped {
                return Err(why.clone());
            }
            if self.requests >= self.source.max_requests() {
                return Err(format!(
                    "left for the next check: {} requests to {} per check",
                    self.source.max_requests(),
                    self.source.host()
                ));
            }
            self.pace();
            self.requests += 1;
            let (problem, pause) = match self.transport.send(&request) {
                Ok(r) => {
                    self.bytes += r.body.len() as u64;
                    tracing::debug!(url = request.url, status = r.status, "answer");
                    match r.status {
                        200 | 404 | 410 => {
                            self.failed_last = false;
                            return Ok(r);
                        }
                        304 => {
                            self.failed_last = false;
                            self.not_modified += 1;
                            return Ok(r);
                        }
                        // A repository GitHub blocks: the others can still be asked.
                        403 if has_requests_left(&r) => return Err("refused (HTTP 403)".into()),
                        301 | 302 | 307 | 308 => {
                            redirects += 1;
                            if redirects > REDIRECTS {
                                return Err(format!(
                                    "more than {REDIRECTS} redirects; not followed"
                                ));
                            }
                            request.url = self.redirect(&request.url, r.location.as_deref())?;
                            continue;
                        }
                        403 | 429 => return Err(self.stop(format!("refused (HTTP {})", r.status))),
                        500..=599 => (format!("HTTP {}", r.status), retry_after(&r)),
                        status => return Err(format!("HTTP {status}")),
                    }
                }
                Err(TransportError::Stopped) => {
                    self.requests -= 1;
                    return Err(STOPPED.into());
                }
                Err(TransportError::TooLarge) => {
                    let mib = self.source.max_body() >> 20;
                    return Err(format!("answer larger than {mib} MiB"));
                }
                Err(TransportError::Network(e)) => (steward_core::text::clean(&e), None),
            };
            let pause = pause.unwrap_or(Duration::from_secs(1 << (2 * retries)));
            if retries == RETRIES || pause > LONGEST_PAUSE {
                // GitHub can fail on one repository only. Two in a row mean GitHub itself.
                let one_repository = self.source == Source::GitHub
                    && problem.starts_with("HTTP")
                    && pause <= LONGEST_PAUSE;
                if one_repository && !self.failed_last {
                    self.failed_last = true;
                    return Err(problem);
                }
                return Err(self.stop(problem));
            }
            retries += 1;
            self.transport.wait(pause);
        }
    }

    /// When an answer received now stops being fresh: the source's TTL or the server's
    /// `max-age`, whichever is later.
    pub fn expires_at_ms(&self, r: &Response) -> i64 {
        let max_age = r
            .cache_control
            .as_deref()
            .into_iter()
            .flat_map(|c| c.split(','))
            .filter_map(|d| d.trim().strip_prefix("max-age=")?.parse::<i64>().ok())
            .next()
            .map_or(0, |s| s.saturating_mul(1000));
        let ttl = self.source.ttl().as_millis() as i64;
        self.transport.now_ms() + max_age.clamp(ttl, LONGEST_TTL_MS)
    }

    fn pace(&mut self) {
        let now = self.transport.now_ms();
        let interval = self.source.interval().as_millis() as i64;
        if let Some(last) = self.last_start_ms {
            // A clock set back must not turn into a long sleep.
            let left = (last + interval - now).clamp(0, interval);
            if left > 0 {
                self.transport.wait(Duration::from_millis(left as u64));
            }
        }
        self.last_start_ms = Some(self.transport.now_ms());
    }

    fn stop(&mut self, problem: String) -> String {
        let why = format!("{} did not answer: {problem}", self.source.host());
        self.stopped = Some(why.clone());
        why
    }

    /// The absolute HTTPS address a redirect from `from` leads to, if it stays on the source's
    /// own host or its [`Source::redirect_hosts`]. The dry run promised that no other host is
    /// contacted.
    fn redirect(&self, from: &str, location: Option<&str>) -> Result<String, String> {
        let location = location.ok_or("redirected without an address; not followed")?;
        if location.starts_with('/') && !location.starts_with("//") {
            // `from` is an address steward built or followed: `https://host/...`.
            let host = from
                .strip_prefix("https://")
                .and_then(|r| r.split('/').next())
                .unwrap_or(self.source.host());
            return Ok(format!("https://{host}{location}"));
        }
        let (scheme, rest) = location
            .split_once("://")
            .unwrap_or(("", location.trim_start_matches('/')));
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let allowed = scheme == "https"
            && rest[host.len()..].starts_with('/')
            && (host == self.source.host() || self.source.redirect_hosts().contains(&host));
        if allowed {
            return Ok(location.to_string());
        }
        let shown = match scheme {
            "https" | "" => host.to_string(),
            _ => format!("{scheme}://{host}"),
        };
        Err(crate::parse::line(&format!(
            "redirected to {shown}; not followed"
        )))
    }
}

/// Whether a refusal is about the address asked: GitHub says in every answer how many requests
/// are left, and asks for a pause when it wants one
/// (<https://docs.github.com/rest/using-the-rest-api/rate-limits-for-the-rest-api>).
fn has_requests_left(r: &Response) -> bool {
    let left = r.requests_left.as_deref().and_then(|n| n.parse().ok());
    r.retry_after.is_none() && left.is_some_and(|n: u32| n > 0)
}

/// `Retry-After` in seconds. A date or anything unreadable counts as a long pause: the server
/// asked for one, and guessing a short one would be impolite.
fn retry_after(r: &Response) -> Option<Duration> {
    let v = r.retry_after.as_deref()?;
    Some(v.trim().parse().map_or(Duration::MAX, Duration::from_secs))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicI64, Ordering};

    use super::*;

    const URL: &str = "https://api.osv.dev/v1/vulns/X";

    /// Answers in order; the clock moves only while waiting.
    struct Script {
        answers: Mutex<VecDeque<Result<Response, TransportError>>>,
        /// (time, address) of every request.
        sent: Mutex<Vec<(i64, String)>>,
        clock: AtomicI64,
    }

    impl Script {
        fn new(answers: impl IntoIterator<Item = Result<Response, TransportError>>) -> Self {
            Self {
                answers: Mutex::new(answers.into_iter().collect()),
                sent: Mutex::default(),
                clock: AtomicI64::new(1_000_000),
            }
        }

        fn times(&self) -> Vec<i64> {
            let sent = self.sent.lock().unwrap();
            sent.iter().map(|(t, _)| t - 1_000_000).collect()
        }
    }

    impl Transport for Script {
        fn send(&self, r: &Request) -> Result<Response, TransportError> {
            let now = self.now_ms();
            self.sent.lock().unwrap().push((now, r.url.clone()));
            self.answers.lock().unwrap().pop_front().unwrap()
        }
        fn now_ms(&self) -> i64 {
            self.clock.load(Ordering::SeqCst)
        }
        fn wait(&self, time: Duration) {
            self.clock
                .fetch_add(time.as_millis() as i64, Ordering::SeqCst);
        }
    }

    fn status(status: u16) -> Response {
        Response {
            status,
            ..Response::default()
        }
    }

    fn offline() -> Result<Response, TransportError> {
        Err(TransportError::Network("dns error".into()))
    }

    #[test]
    fn at_most_one_request_per_second() {
        let t = Script::new([Ok(status(200)), Ok(status(404)), Ok(status(304))]);
        let mut s = Session::new(&t, Source::Osv);
        for _ in 0..3 {
            s.fetch(URL, None, None, None).unwrap();
        }
        assert_eq!(t.times(), [0, 1000, 2000]);
        assert_eq!((s.requests, s.not_modified), (3, 1));

        // Chocolatey: ten per minute.
        let t = Script::new((0..11).map(|_| Ok(status(200))));
        let mut s = Session::new(&t, Source::Chocolatey);
        for _ in 0..11 {
            s.fetch(URL, None, None, None).unwrap();
        }
        assert_eq!(t.times().last(), Some(&60_000));
        // Also right after another check, and not for ever when the clock was set back.
        for (last, wait) in [(999_000, 5_000), (900_000, 0), (99_000_000, 6_000)] {
            let t = Script::new([Ok(status(200))]);
            let mut s = Session::new(&t, Source::Chocolatey).after(Some(last));
            s.fetch(URL, None, None, None).unwrap();
            assert_eq!(t.times(), [wait]);
        }
    }

    #[test]
    fn github_gets_at_most_thirty_requests_with_their_retries() {
        let t = Script::new((0..40).map(|n| if n < 2 { offline() } else { Ok(status(200)) }));
        let mut s = Session::new(&t, Source::GitHub);
        let answered = (0..40)
            .filter(|_| s.fetch(URL, None, None, None).is_ok())
            .count();
        assert_eq!((t.times().len(), answered), (30, 28));
        let e = s.fetch(URL, None, None, None).unwrap_err();
        assert!(e.starts_with("left for the next check"), "{e}");
    }

    #[test]
    fn an_unreachable_source_is_tried_three_times_and_then_left_alone() {
        let t = Script::new([offline(), offline(), offline()]);
        let mut s = Session::new(&t, Source::Osv);
        let e = s.fetch(URL, None, None, None).unwrap_err();
        assert_eq!(e, "api.osv.dev did not answer: dns error");
        assert_eq!(s.fetch(URL, None, None, None).unwrap_err(), e);
        assert_eq!(t.times(), [0, 1000, 5000], "waits grow");
    }

    #[test]
    fn a_refusal_stops_the_source_at_once() {
        for code in [403, 429] {
            let t = Script::new([Ok(status(code))]);
            let mut s = Session::new(&t, Source::Osv);
            assert!(s.fetch(URL, None, None, None).is_err());
            assert!(s.fetch(URL, None, None, None).is_err());
            assert_eq!(s.requests, 1, "{code}");
        }
        // One bad question is not a reason to give up on the source.
        let t = Script::new([Ok(status(400)), Ok(status(200))]);
        let mut s = Session::new(&t, Source::Osv);
        assert!(s.fetch(URL, None, None, None).is_err());
        assert!(s.fetch(URL, None, None, None).is_ok());
    }

    #[test]
    fn one_repository_github_refuses_does_not_stop_the_others() {
        let refused = |left: &str, after: Option<&str>| {
            Ok(Response {
                requests_left: Some(left.into()),
                retry_after: after.map(str::to_string),
                ..status(403)
            })
        };
        let t = Script::new([refused("41", None), Ok(status(200))]);
        let mut s = Session::new(&t, Source::GitHub);
        assert!(s.fetch(URL, None, None, None).is_err());
        assert!(s.fetch(URL, None, None, None).is_ok());
        // No requests left, or a pause asked for: the limit, not the repository.
        for limit in [refused("0", None), refused("41", Some("60"))] {
            let t = Script::new([limit]);
            let mut s = Session::new(&t, Source::GitHub);
            assert!(s.fetch(URL, None, None, None).is_err());
            assert!(s.stopped().is_some());
        }

        // Server errors: one repository may have them, two in a row are GitHub's.
        let broken = || (0..3).map(|_| Ok(status(502)));
        let t = Script::new(
            broken()
                .chain([Ok(status(200))])
                .chain(broken())
                .chain(broken()),
        );
        let mut s = Session::new(&t, Source::GitHub);
        let answered: Vec<bool> = (0..4)
            .map(|_| s.fetch(URL, None, None, None).is_ok())
            .collect();
        assert_eq!(answered, [false, true, false, false]);
        assert!(s.stopped().is_some());
    }

    #[test]
    fn retry_after_is_honoured() {
        let busy = |after: &str| {
            Ok(Response {
                retry_after: Some(after.into()),
                ..status(503)
            })
        };
        let t = Script::new([busy("7"), Ok(status(200))]);
        Session::new(&t, Source::Osv)
            .fetch(URL, None, None, None)
            .unwrap();
        assert_eq!(t.times(), [0, 7000]);
        for long in ["3600", "Fri, 18 Dec 2026 00:00:00 GMT"] {
            let t = Script::new([busy(long)]);
            let mut s = Session::new(&t, Source::Osv);
            assert!(s.fetch(URL, None, None, None).is_err());
            assert!(s.stopped().is_some(), "{long}");
            assert_eq!(t.times(), [0], "{long}");
        }
    }

    #[test]
    fn redirects_stay_on_the_host_the_dry_run_listed() {
        let to = |l: &str| {
            Ok(Response {
                location: Some(l.into()),
                ..status(301)
            })
        };
        let t = Script::new([to("/v2/x"), to("https://api.osv.dev/v3/x"), Ok(status(200))]);
        Session::new(&t, Source::Osv)
            .fetch(URL, None, None, None)
            .unwrap();
        let sent: Vec<String> = t
            .sent
            .into_inner()
            .unwrap()
            .into_iter()
            .map(|x| x.1)
            .collect();
        assert_eq!(
            sent,
            [URL, "https://api.osv.dev/v2/x", "https://api.osv.dev/v3/x"]
        );

        for elsewhere in [
            "https://example.com/",
            "//example.com/",
            "http://api.osv.dev/x",
            "https://api.osv.dev.example.com/",
            "https://api.osv.dev@example.com/",
            "https://api.osv.dev:8443/",
        ] {
            let t = Script::new([to(elsewhere)]);
            let mut s = Session::new(&t, Source::Osv);
            assert!(s.fetch(URL, None, None, None).is_err(), "{elsewhere}");
            assert_eq!(s.requests, 1, "{elsewhere}");
        }
        // GitHub's own release host is for steward's releases only.
        let t = Script::new([to("https://release-assets.githubusercontent.com/x")]);
        let e = Session::new(&t, Source::Osv)
            .fetch(URL, None, None, None)
            .unwrap_err();
        assert_eq!(
            e,
            "redirected to release-assets.githubusercontent.com; not followed"
        );
        let t = Script::new([to("/a"), to("/b"), to("/c"), to("/d")]);
        let mut s = Session::new(&t, Source::Osv);
        assert!(s.fetch(URL, None, None, None).is_err(), "a fourth redirect");
    }

    /// The chain GitHub answered for a release file on 2026-12-18.
    #[test]
    fn steward_releases_follow_github_to_its_release_host_and_nowhere_else() {
        let to = |l: &str| {
            Ok(Response {
                location: Some(l.into()),
                ..status(302)
            })
        };
        let feed = crate::steward::FEED;
        let tagged = "https://github.com/gabaeba/steward/releases/download/v0.2.0/latest.json";
        let assets =
            "https://release-assets.githubusercontent.com/github-production-release-asset/1?sp=r";
        for source in [Source::Steward, Source::StewardPackage] {
            let t = Script::new([to(tagged), to(assets), to("/again"), Ok(status(200))]);
            Session::new(&t, source)
                .fetch(feed, None, None, None)
                .unwrap();
            let sent: Vec<String> = t
                .sent
                .into_inner()
                .unwrap()
                .into_iter()
                .map(|x| x.1)
                .collect();
            assert_eq!(
                sent,
                [
                    feed,
                    tagged,
                    assets,
                    "https://release-assets.githubusercontent.com/again"
                ]
            );

            for (elsewhere, named) in [
                (
                    "https://objects.githubusercontent.com/x",
                    "objects.githubusercontent.com",
                ),
                (
                    "http://release-assets.githubusercontent.com/x",
                    "http://release-assets.githubusercontent.com",
                ),
                ("https://github.com.example.com/x", "github.com.example.com"),
                ("https://github.com@example.com/x", "github.com@example.com"),
                ("https://api.github.com/x", "api.github.com"),
                ("//example.com/x", "example.com"),
            ] {
                let t = Script::new([to(tagged), to(elsewhere)]);
                let mut s = Session::new(&t, source);
                let e = s.fetch(feed, None, None, None).unwrap_err();
                assert_eq!(e, format!("redirected to {named}; not followed"));
                assert_eq!(s.requests, 2, "{elsewhere}");
            }
            let t = Script::new([to(tagged), to(assets), to(tagged), to(assets)]);
            let e = Session::new(&t, source)
                .fetch(feed, None, None, None)
                .unwrap_err();
            assert_eq!(e, "more than 3 redirects; not followed");
        }
    }

    #[test]
    fn an_answer_over_the_cap_fails_alone() {
        let t = Script::new([Err(TransportError::TooLarge), Ok(status(200))]);
        let mut s = Session::new(&t, Source::Npm);
        assert_eq!(
            s.fetch(URL, None, None, None).unwrap_err(),
            "answer larger than 64 MiB"
        );
        assert!(s.fetch(URL, None, None, None).is_ok());
    }

    #[test]
    fn answers_stay_fresh_for_the_ttl_or_longer_if_the_server_says_so() {
        let t = Script::new([]);
        let s = Session::new(&t, Source::Osv);
        let hours = |cache: Option<&str>| {
            let r = Response {
                cache_control: cache.map(str::to_string),
                ..status(200)
            };
            (s.expires_at_ms(&r) - 1_000_000) as f64 / 3_600_000.0
        };
        assert_eq!(hours(None), 1.0);
        assert_eq!(hours(Some("public, max-age=60")), 1.0);
        assert_eq!(hours(Some("public,max-age=7200, immutable")), 2.0);
        assert_eq!(hours(Some("max-age=999999999999999999")), 24.0);
        assert_eq!(hours(Some("no-store")), 1.0);
    }
}
