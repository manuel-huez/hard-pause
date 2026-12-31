//! HTTP requests: the adult website list, site ratings and updates. No cookies, no
//! proxies, rustls only.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, Client, ClientBuilder, Response, Url};

use crate::rating::{self, Rating};

const RATING_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
const RATING_BODY_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub enum NetError {
    Request(reqwest::Error),
    /// Wrong status, wrong final URL or too large.
    Rejected(&'static str),
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request(error) => write!(f, "The download failed: {error}"),
            Self::Rejected(detail) => write!(f, "The download was rejected: {detail}."),
        }
    }
}

impl From<reqwest::Error> for NetError {
    fn from(error: reqwest::Error) -> Self {
        Self::Request(error)
    }
}

fn builder() -> ClientBuilder {
    Client::builder()
        .tls_backend_rustls()
        .tls_version_min(reqwest::tls::Version::TLS_1_2)
        .no_proxy()
}

/// Reads the body and refuses one over `limit` bytes. `progress` gets (received, expected)
/// after each chunk.
async fn read_body(
    mut response: Response,
    limit: usize,
    mut progress: impl FnMut(usize, Option<u64>),
) -> Result<Vec<u8>, NetError> {
    let expected = response.content_length();
    if expected.is_some_and(|length| length > limit as u64) {
        return Err(NetError::Rejected("the file is too large"));
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if data.len() + chunk.len() > limit {
            return Err(NetError::Rejected("the file is too large"));
        }
        data.extend_from_slice(&chunk);
        progress(data.len(), expected);
    }
    Ok(data)
}

async fn read_start(mut response: Response, limit: usize) -> Result<Vec<u8>, NetError> {
    let mut data = Vec::new();
    while data.len() < limit {
        let Some(chunk) = response.chunk().await? else {
            break;
        };
        data.extend_from_slice(&chunk[..chunk.len().min(limit - data.len())]);
    }
    Ok(data)
}

/// The adult website list: no redirects, HTTP 200 from exactly `url`, at most `limit` bytes.
pub async fn download_list(url: &str, limit: usize) -> Result<Vec<u8>, NetError> {
    let client = builder()
        .redirect(redirect::Policy::none())
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(120))
        .build()?;
    let response = client.get(url).send().await?;
    if response.status().as_u16() != 200 || response.url().as_str() != url {
        return Err(NetError::Rejected("unexpected response"));
    }
    read_body(response, limit, |_, _| {}).await
}

/// A release file from GitHub. Redirects must pass [`crate::manifest::allowed_redirect`].
pub async fn download_release(
    url: &Url,
    limit: usize,
    timeout: Duration,
    progress: impl FnMut(usize, Option<u64>),
) -> Result<Vec<u8>, NetError> {
    let client = builder()
        .https_only(true)
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if crate::manifest::allowed_redirect(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("unexpected redirect")
            }
        }))
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(30))
        .timeout(timeout)
        .build()?;
    let response = client.get(url.clone()).send().await?;
    if response.status().as_u16() != 200 {
        return Err(NetError::Rejected("unexpected response"));
    }
    read_body(response, limit, progress).await
}

/// Resolves names with the system resolver and refuses the name if any address is not public,
/// so a public-looking name cannot reach a local service.
struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addresses: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if addresses.is_empty()
                || !addresses
                    .iter()
                    .all(|address| rating::is_public_ip(address.ip()))
            {
                return Err("the site does not have a public address".into());
            }
            let addresses: Addrs = Box::new(addresses.into_iter());
            Ok(addresses)
        })
    }
}

/// Rates `url` for adult content: a GET to a public destination only (each resolved
/// address and each redirect is checked), TLS 1.2 or later, 8 s, the first 64 KiB.
pub async fn fetch_rating(url: Url) -> Rating {
    if rating::rating_host(&url).is_none() {
        return Rating::Unknown;
    }
    let client = builder()
        .dns_resolver(Arc::new(PublicResolver))
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if rating::rating_host(attempt.url()).is_some() {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .user_agent(RATING_AGENT)
        .timeout(Duration::from_secs(8))
        .build();
    let Ok(client) = client else {
        return Rating::Unknown;
    };
    let Ok(response) = client.get(url).send().await else {
        return Rating::Unknown;
    };
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let status = response.status().as_u16();
    let rating_header = header("rating");
    let cf_mitigated = header("cf-mitigated");
    let media_type = header("content-type").map(|value| {
        value
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
    });
    let body = read_start(response, RATING_BODY_BYTES)
        .await
        .unwrap_or_default();
    rating::classify(&rating::Response {
        status,
        rating_header: rating_header.as_deref(),
        media_type: media_type.as_deref(),
        cf_mitigated: cf_mitigated.as_deref(),
        body: &body,
    })
}
