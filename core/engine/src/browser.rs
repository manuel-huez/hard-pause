//! Browser URL rules, equal to the Mac `BrowserURLMatcher`. Exact domains, allowed
//! domains, URL patterns and the adult filter apply here; only http(s) URLs can match,
//! never `file:` or internal browser pages.

use hard_pause_core::domains::PortableDomainList;
use hard_pause_core::policy::{self, normalize_domain};
use url::Url;

use crate::model::{Rules, Snapshot};

/// An adult domain list lookup. `host` is a canonical ASCII host.
pub trait AdultDomainIndex {
    fn contains(&self, host: &str) -> bool;
}

impl AdultDomainIndex for PortableDomainList {
    fn contains(&self, host: &str) -> bool {
        PortableDomainList::contains(self, host)
    }
}

/// Rules of blocks whose phase enforces them: active, waiting for a break, or
/// waiting for a full unlock. Inactive blocks and open breaks do not contribute.
pub fn rules_from(snapshot: &Snapshot) -> Vec<&Rules> {
    snapshot
        .blocks
        .iter()
        .filter(|block| block.phase.enforces_rules())
        .map(|block| &block.draft.rules)
        .collect()
}

/// True if `url` must be blocked. Each rule set skips a host in its own allowed
/// domains. `adult_rating` runs only when an adult filter applies and nothing else matched.
pub fn matches(
    url: &str,
    rules: &[&Rules],
    adult_domains: Option<&dyn AdultDomainIndex>,
    adult_rating: impl FnOnce() -> bool,
) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if !rules.iter().any(|rule| {
        rule.all_blocked_domains().next().is_some()
            || !rule.blocked_url_patterns.is_empty()
            || rule.blocks_adult_websites
    }) {
        return false;
    }
    let host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    // Fail closed: a host the rules cannot interpret is blocked while rules apply.
    let Some(normalized_host) = normalize_domain(host) else {
        return true;
    };
    let browser_host = browser_host(&normalized_host);
    let browser_url = browser_url(&parsed);
    let mut needs_rating = false;
    for rule in rules {
        if rule
            .allowed_domains
            .iter()
            .any(|domain| self::browser_host(domain) == browser_host)
        {
            continue;
        }
        if rule.blocks_adult_websites {
            if adult_domains.is_some_and(|index| index.contains(&normalized_host)) {
                return true;
            }
            needs_rating = true;
        }
        if rule
            .all_blocked_domains()
            .any(|domain| self::browser_host(domain) == browser_host)
            || rule.blocked_url_patterns.iter().any(|pattern| {
                policy::matches_url(&policy::URLMatch {
                    pattern: pattern.clone(),
                    url: browser_url.clone_url(),
                })
            })
        {
            return true;
        }
    }
    needs_rating && adult_rating()
}

/// The ASCII host a browser shows for a rule domain, like Swift `URL(string: "https://" + value)?.host`.
pub fn browser_host(value: &str) -> String {
    Url::parse(&format!("https://{value}"))
        .ok()
        .and_then(|url| {
            url.host_str().map(|host| {
                host.strip_prefix('[')
                    .and_then(|inner| inner.strip_suffix(']'))
                    .unwrap_or(host)
                    .to_lowercase()
            })
        })
        .unwrap_or_else(|| value.to_lowercase())
}

struct BrowserURLParts {
    scheme: String,
    host: Option<String>,
    port: Option<i64>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

impl BrowserURLParts {
    fn clone_url(&self) -> policy::BrowserURL {
        policy::BrowserURL {
            scheme: Some(self.scheme.clone()),
            host: self.host.clone(),
            port: self.port,
            path: self.path.clone(),
            query: self.query.clone(),
            fragment: self.fragment.clone(),
        }
    }
}

fn browser_url(url: &Url) -> BrowserURLParts {
    BrowserURLParts {
        scheme: url.scheme().to_owned(),
        host: url.host_str().map(|host| {
            host.strip_prefix('[')
                .and_then(|inner| inner.strip_suffix(']'))
                .unwrap_or(host)
                .to_owned()
        }),
        port: url.port().map(i64::from),
        path: url.path().to_owned(),
        query: url.query().map(str::to_owned),
        fragment: url.fragment().map(str::to_owned),
    }
}
