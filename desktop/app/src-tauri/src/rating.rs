//! The RTA rating fallback for adult-site rules when the list has no match.
//!
//! The first visit is allowed while a background request reads the site's `Rating` header
//! or `<meta name="rating">`. Results are cached by the SHA-256 of the registrable domain in
//! `%LOCALAPPDATA%\HardPause\PrivateRatings\sites.json`: positive forever, negative 24 h,
//! unknown 5 min. Requests go only to public addresses (see [`is_public_ip`]).

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use hard_pause_core::policy::{is_literal_ip_address, normalize_domain};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

const RTA_PREFIX_LIMIT: usize = 64 * 1024;
const NEGATIVE_SECONDS: u64 = 86_400;
const UNKNOWN_SECONDS: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rating {
    Positive,
    Negative,
    Unknown,
}

/// The host to rate, or `None` when the URL must not be fetched: not http(s), with a user or
/// password, a non-public literal IP, a single-label name, or a local suffix.
pub fn rating_host(url: &Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() {
        return None;
    }
    if url.password().is_some() {
        return None;
    }
    let raw = url.host_str()?;
    let raw = raw
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(raw);
    let host = normalize_domain(raw)?;
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_public_ip(ip).then_some(host);
    }
    let local = ["localhost", "local", "internal", "lan", "home.arpa"]
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")));
    (host.contains('.') && !local).then_some(host)
}

/// False for private, loopback, link-local, CGNAT, documentation, benchmark, multicast and
/// reserved IPv4, and for IPv6 outside 2000::/3. IPv6 that wraps IPv4 (IPv4-mapped, 6to4
/// `2002::/16` and NAT64 `64:ff9b::/96`) is checked as that IPv4.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(
                (a, b, c),
                (0, _, _)
                    | (10, _, _)
                    | (100, 64..=127, _)
                    | (127, _, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 0, 0 | 2)
                    | (192, 168, _)
                    | (198, 18..=19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
                    | (224.., _, _)
            )
        }
        IpAddr::V6(ip) => {
            let octets = ip.octets();
            let wrapped = match octets {
                [0x20, 0x02, a, b, c, d, ..] => Some([a, b, c, d]),
                [0x00, 0x64, 0xff, 0x9b, 0, 0, 0, 0, 0, 0, 0, 0, a, b, c, d] => Some([a, b, c, d]),
                _ => ip.to_ipv4_mapped().map(|ipv4| ipv4.octets()),
            };
            match wrapped {
                Some(ipv4) => is_public_ip(IpAddr::from(ipv4)),
                None => octets[0] & 0xe0 == 0x20,
            }
        }
    }
}

/// The cache key: base64 of the SHA-256 of the registrable domain (or the literal IP).
pub fn site_key(host: &str) -> String {
    let site = if is_literal_ip_address(host) {
        host
    } else {
        psl::domain_str(host).unwrap_or(host)
    };
    STANDARD.encode(Sha256::digest(site.as_bytes()))
}

/// The response facts the rating needs.
pub struct Response<'a> {
    pub status: u16,
    pub rating_header: Option<&'a str>,
    /// The media type without parameters, lowercase.
    pub media_type: Option<&'a str>,
    pub cf_mitigated: Option<&'a str>,
    /// At most the first 64 KiB.
    pub body: &'a [u8],
}

/// Positive for an RTA label in the `Rating` header or a `<meta>` before the body; unknown
/// for non-2xx and Cloudflare challenges; otherwise negative.
pub fn classify(response: &Response<'_>) -> Rating {
    let body = &response.body[..response.body.len().min(RTA_PREFIX_LIMIT)];
    let text = String::from_utf8_lossy(body);
    let html = matches!(
        response.media_type,
        None | Some("text/html" | "application/xhtml+xml")
    );
    let labelled = hard_pause_core::rating::labelled(hard_pause_core::rating::Response {
        header: response.rating_header.unwrap_or_default().to_owned(),
        html: if html {
            text.to_string()
        } else {
            String::new()
        },
    });
    if labelled {
        return Rating::Positive;
    }
    let lower = text.to_lowercase();
    let challenge = response
        .cf_mitigated
        .is_some_and(|value| value.eq_ignore_ascii_case("challenge"))
        || lower.contains("just a moment")
        || lower.contains("cf-chl")
        || lower.contains("/cdn-cgi/challenge-platform/");
    if (200..300).contains(&response.status) && !challenge {
        Rating::Negative
    } else {
        Rating::Unknown
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    result: Rating,
    /// Seconds since the Unix epoch; none for positive results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires: Option<u64>,
}

impl Entry {
    fn new(result: Rating, now: u64) -> Self {
        let expires = match result {
            Rating::Positive => None,
            Rating::Negative => Some(now + NEGATIVE_SECONDS),
            // The request has no browser cookies, so solving a challenge in the browser
            // cannot clear it here. Retry soon for transient failures.
            Rating::Unknown => Some(now + UNKNOWN_SECONDS),
        };
        Self { result, expires }
    }

    fn valid(&self, now: u64) -> bool {
        self.result == Rating::Positive || self.expires.is_some_and(|expires| now < expires)
    }
}

/// What [`RatingStore::check`] decided.
#[derive(Debug, PartialEq, Eq)]
pub enum Check {
    Blocked(bool),
    /// Allowed for now; rate the site with this request.
    Fetch {
        key: String,
        url: Url,
    },
}

#[derive(Default)]
struct State {
    entries: HashMap<String, Entry>,
    pending: HashSet<String>,
    last_page: Option<[u8; 32]>,
}

pub struct RatingStore {
    file: Option<PathBuf>,
    state: Mutex<State>,
}

pub fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

impl RatingStore {
    /// `file` is `None` in tests: nothing is saved.
    pub fn new(file: Option<PathBuf>) -> Self {
        let entries = file
            .as_ref()
            .and_then(|file| std::fs::read(file).ok())
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        Self {
            file,
            state: Mutex::new(State {
                entries,
                ..State::default()
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A cached result, or a request to rate the site. Asks only once per navigation and
    /// site, and only on a new page.
    pub fn check(&self, url: &str, now: u64) -> Check {
        let mut state = self.lock();
        let Some((parsed, host)) = Url::parse(url)
            .ok()
            .and_then(|parsed| rating_host(&parsed).map(|host| (parsed, host)))
        else {
            state.last_page = None;
            return Check::Blocked(false);
        };
        let key = site_key(&host);
        let page: [u8; 32] = Sha256::digest(url.as_bytes()).into();
        let navigated = state.last_page != Some(page);
        state.last_page = Some(page);
        if let Some(entry) = state.entries.get(&key).filter(|entry| entry.valid(now)) {
            return Check::Blocked(entry.result == Rating::Positive);
        }
        if !navigated || !state.pending.insert(key.clone()) {
            return Check::Blocked(false);
        }
        Check::Fetch { key, url: parsed }
    }

    /// Saves a result from a [`Check::Fetch`] and drops expired entries.
    pub fn record(&self, key: String, result: Rating, now: u64) {
        let data = {
            let mut state = self.lock();
            state.pending.remove(&key);
            state.entries.retain(|_, entry| entry.valid(now));
            state.entries.insert(key, Entry::new(result, now));
            serde_json::to_vec(&state.entries)
        };
        if let (Some(file), Ok(data)) = (&self.file, data) {
            // Keep enforcing in memory even if the cache cannot be written.
            crate::report(
                "save the site ratings",
                crate::adult::write_atomic(file, &data),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(url: &str) -> Option<String> {
        rating_host(&Url::parse(url).unwrap())
    }

    #[test]
    fn rates_only_public_hosts() {
        assert_eq!(
            host("https://Example.COM/x").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            host("http://93.184.216.34/").as_deref(),
            Some("93.184.216.34")
        );
        assert_eq!(
            host("http://[2606:4700::1]/").as_deref(),
            Some("2606:4700::1")
        );
        // 6to4 and NAT64 around a public IPv4 stay public.
        assert!(host("http://[2002:5db8:d822::1]/").is_some());
        assert!(host("http://[64:ff9b::5db8:d822]/").is_some());
        for rejected in [
            "file:///C:/x",
            "https://user@example.com/",
            "https://u:p@example.com/",
            "http://localhost/",
            "http://printer.local/",
            "http://nas.home.arpa/",
            "http://intranet/",
            "http://127.0.0.1/",
            "http://127.1/",
            "http://10.1.2.3/",
            "http://100.64.0.1/",
            "http://169.254.1.1/",
            "http://172.16.0.1/",
            "http://192.168.1.1/",
            "http://198.18.0.1/",
            "http://224.0.0.1/",
            "http://0.0.0.0/",
            "http://[::1]/",
            "http://[fe80::1]/",
            "http://[fc00::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://192.0.0.1/",
            "http://192.0.2.1/",
            "http://198.51.100.1/",
            "http://203.0.113.1/",
            "http://[2002:a00:1::]/",
            "http://[2002:c000:201::1]/",
            "http://[64:ff9b::c0a8:101]/",
            "http://[64:ff9b::7f00:1]/",
        ] {
            assert_eq!(host(rejected), None, "{rejected}");
        }
    }

    #[test]
    fn keys_by_registrable_domain() {
        assert_eq!(site_key("a.b.example.co.uk"), site_key("example.co.uk"));
        assert_ne!(site_key("example.com"), site_key("example.org"));
        assert_eq!(site_key("93.184.216.34").len(), 44);
    }

    #[test]
    fn classifies_responses() {
        let response = |status, header, media, body: &'static str| Response {
            status,
            rating_header: header,
            media_type: media,
            cf_mitigated: None,
            body: body.as_bytes(),
        };
        let label =
            r#"<html><head><meta name="rating" content="RTA-5042-1996-1400-1577-RTA"></head>"#;
        assert_eq!(
            classify(&response(200, None, Some("text/html"), label)),
            Rating::Positive
        );
        assert_eq!(
            classify(&response(403, None, None, label)),
            Rating::Positive
        );
        assert_eq!(
            classify(&response(200, None, Some("text/plain"), label)),
            Rating::Negative
        );
        assert_eq!(
            classify(&response(
                200,
                Some("rta-5042-1996-1400-1577-rta"),
                Some("image/png"),
                ""
            )),
            Rating::Positive
        );
        assert_eq!(
            classify(&response(200, None, Some("text/html"), "<p>hi</p>")),
            Rating::Negative
        );
        assert_eq!(
            classify(&response(503, None, Some("text/html"), "<p>hi</p>")),
            Rating::Unknown
        );
        assert_eq!(
            classify(&response(
                200,
                None,
                Some("text/html"),
                "<title>Just a moment...</title>"
            )),
            Rating::Unknown
        );
        let mut challenged = response(200, None, Some("text/html"), "");
        challenged.cf_mitigated = Some("Challenge");
        assert_eq!(classify(&challenged), Rating::Unknown);
    }

    #[test]
    fn asks_once_per_navigation_and_caches_results() {
        let store = RatingStore::new(None);
        let now = 1_000;
        let Check::Fetch { key, .. } = store.check("https://a.example.com/1", now) else {
            panic!("expected a fetch")
        };
        // Same page again, and another page while the request runs: allowed, no new request.
        assert_eq!(
            store.check("https://a.example.com/1", now),
            Check::Blocked(false)
        );
        assert_eq!(
            store.check("https://b.example.com/2", now),
            Check::Blocked(false)
        );
        store.record(key.clone(), Rating::Unknown, now);
        assert_eq!(
            store.check("https://a.example.com/3", now),
            Check::Blocked(false)
        );
        // Unknown expires after 5 minutes; a new navigation asks again.
        assert!(matches!(
            store.check("https://a.example.com/4", now + UNKNOWN_SECONDS),
            Check::Fetch { .. }
        ));
        store.record(key.clone(), Rating::Positive, now);
        assert_eq!(
            store.check("https://www.example.com/5", now + 10 * NEGATIVE_SECONDS),
            Check::Blocked(true)
        );
        store.record(key, Rating::Negative, now);
        assert_eq!(
            store.check("https://example.com/6", now + 1),
            Check::Blocked(false)
        );
        assert!(matches!(
            store.check("https://example.com/7", now + NEGATIVE_SECONDS),
            Check::Fetch { .. }
        ));
        assert_eq!(store.check("http://localhost/", now), Check::Blocked(false));
    }
}
