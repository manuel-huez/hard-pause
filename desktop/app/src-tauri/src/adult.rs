//! The adult website list: the public upstream file plus the bundled supplement, downloaded
//! to `%LOCALAPPDATA%\HardPause\AdultWebsites\domains.txt`. Visited addresses never enter
//! this module.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hard_pause_core::domains::{DomainListFormat, PortableDomainList, MAXIMUM_BYTES};
use hard_pause_engine::browser::AdultDomainIndex;
use serde::Serialize;

pub const SOURCE: &str = "https://blocklistproject.github.io/Lists/alt-version/porn-nl.txt";
const MINIMUM_COUNT: usize = 1_000;
const SUPPLEMENT: &[u8] = include_bytes!("../../../../data/adult-domains/supplement.txt");
/// Retry while no list exists.
const RETRY_WITHOUT_LIST: Duration = Duration::from_secs(60);
/// At most one attempt an hour while a list exists.
const RETRY_WITH_LIST: Duration = Duration::from_secs(3_600);
/// A saved list is refreshed when it is older than this.
const MAXIMUM_AGE: Duration = Duration::from_secs(86_400);

/// The upstream list and the supplement, checked separately.
#[derive(Debug)]
pub struct AdultIndex {
    upstream: PortableDomainList,
    supplement: PortableDomainList,
    count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidList;

impl AdultIndex {
    /// Checks the format, the `Entries` count, at least 1000 valid domains and at most
    /// 0.1% invalid lines, and the supplement headers.
    pub fn parse(data: &[u8], supplement: &[u8]) -> Result<Self, InvalidList> {
        let upstream = PortableDomainList::parse(
            data,
            &DomainListFormat::BlockListProject {
                minimum_count: MINIMUM_COUNT,
            },
        )
        .map_err(|_| InvalidList)?;
        let supplement = PortableDomainList::parse(
            supplement,
            &DomainListFormat::HardPauseSupplement {
                category: "adult".to_owned(),
            },
        )
        .map_err(|_| InvalidList)?;
        let count = upstream.domains.union(&supplement.domains).count();
        Ok(Self {
            upstream,
            supplement,
            count,
        })
    }

    pub fn domain_count(&self) -> usize {
        self.count
    }

    /// A new list must keep at least 80% of the current domains.
    pub fn may_replace(&self, current: Option<&Self>) -> bool {
        current.is_none_or(|current| self.count >= current.count * 4 / 5)
    }
}

impl AdultDomainIndex for AdultIndex {
    fn contains(&self, host: &str) -> bool {
        self.upstream.contains(host) || self.supplement.contains(host)
    }
}

/// Whether to download now. `since_attempt` is the time since the last attempt in this
/// run; `cache_age` is the age of the saved file.
pub fn should_download(
    force: bool,
    has_list: bool,
    since_attempt: Option<Duration>,
    cache_age: Option<Duration>,
) -> bool {
    if force {
        return true;
    }
    let interval = if has_list {
        RETRY_WITH_LIST
    } else {
        RETRY_WITHOUT_LIST
    };
    if since_attempt.is_some_and(|elapsed| elapsed < interval) {
        return false;
    }
    !has_list || cache_age.is_none_or(|age| age >= MAXIMUM_AGE)
}

/// `1234567` as `1,234,567`.
pub fn grouped(value: usize) -> String {
    let digits = value.to_string();
    let mut result = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result
}

/// The date of `time` in UTC, such as `Dec 21, 2026`.
pub fn short_date(time: SystemTime) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() / 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{} {day}, {year}", MONTHS[(month - 1) as usize])
}

/// The `adult_db_status` reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Status {
    pub ready: bool,
    pub status: String,
}

struct Inner {
    index: Option<Arc<AdultIndex>>,
    loaded: bool,
    last_attempt: Option<Instant>,
    downloading: bool,
    status: String,
}

/// The saved list, its refresh state and its status line.
pub struct AdultDatabase {
    cache: PathBuf,
    inner: Mutex<Inner>,
}

impl AdultDatabase {
    pub fn new(cache: PathBuf) -> Self {
        Self {
            cache,
            inner: Mutex::new(Inner {
                index: None,
                loaded: false,
                last_attempt: None,
                downloading: false,
                status: "Checking saved adult website list…".to_owned(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The loaded list. `None` until [`Self::load`] finds a valid saved list or a download
    /// succeeds.
    pub fn current(&self) -> Option<Arc<AdultIndex>> {
        self.lock().index.clone()
    }

    pub fn status(&self) -> Status {
        let inner = self.lock();
        Status {
            ready: inner.index.is_some(),
            status: inner.status.clone(),
        }
    }

    pub fn is_downloading(&self) -> bool {
        self.lock().downloading
    }

    /// Loads the saved list once. Slow for a full list; call it off the UI thread.
    pub fn load(&self) {
        if self.lock().loaded {
            return;
        }
        let parsed = read_capped(&self.cache)
            .and_then(|data| AdultIndex::parse(&data, SUPPLEMENT).ok())
            .map(Arc::new);
        let mut inner = self.lock();
        if inner.loaded {
            return;
        }
        inner.loaded = true;
        if inner.index.is_none() {
            inner.index = parsed;
        }
        inner.status = match &inner.index {
            Some(index) => format!("{} domains · local checks", grouped(index.domain_count())),
            None => "Adult website list not downloaded yet.".to_owned(),
        };
    }

    /// Marks a download as started if one is due. Returns false when none is due or one runs.
    pub fn begin_download(&self, force: bool) -> bool {
        let cache_age = std::fs::metadata(&self.cache)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok());
        let mut inner = self.lock();
        if inner.downloading
            || !should_download(
                force,
                inner.index.is_some(),
                inner.last_attempt.map(|at| at.elapsed()),
                cache_age,
            )
        {
            return false;
        }
        inner.downloading = true;
        inner.last_attempt = Some(Instant::now());
        inner.status = if inner.index.is_some() {
            "Updating website list · local checks remain active".to_owned()
        } else {
            "Downloading adult website list…".to_owned()
        };
        true
    }

    /// Ends a download started with [`Self::begin_download`]: checks the data, saves it
    /// atomically and switches to it.
    pub fn finish_download(&self, data: Option<Vec<u8>>) {
        let installed = data.and_then(|data| self.install(&data).ok());
        let mut inner = self.lock();
        inner.downloading = false;
        inner.loaded = true;
        if let Some(next) = installed {
            inner.status = format!(
                "{} domains · updated {}",
                grouped(next.domain_count()),
                short_date(SystemTime::now())
            );
            inner.index = Some(next);
            return;
        }
        inner.status = match &inner.index {
            Some(index) => format!(
                "{} domains · update failed; using saved list",
                grouped(index.domain_count())
            ),
            None => "Adult website list unavailable. Retrying automatically.".to_owned(),
        };
    }

    fn install(&self, data: &[u8]) -> Result<Arc<AdultIndex>, InvalidList> {
        let next = AdultIndex::parse(data, SUPPLEMENT)?;
        if !next.may_replace(self.current().as_deref()) {
            return Err(InvalidList);
        }
        write_atomic(&self.cache, data).map_err(|_| InvalidList)?;
        Ok(Arc::new(next))
    }
}

fn read_capped(path: &Path) -> Option<Vec<u8>> {
    let size = std::fs::metadata(path).ok()?.len();
    if size > MAXIMUM_BYTES as u64 {
        return None;
    }
    std::fs::read(path).ok()
}

/// Writes a temporary file in the same folder, then renames it over `path`.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| std::io::Error::other("the file has no folder"))?;
    std::fs::create_dir_all(folder)?;
    let temporary = folder.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("file"),
        std::process::id()
    ));
    let result = (|| {
        use std::io::Write;
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(count: usize, invalid: usize) -> Vec<u8> {
        let mut text = format!("# Title: test\n# Entries: {}\n", count + invalid);
        for index in 0..count {
            text.push_str(&format!("site{index}.example\n"));
        }
        for _ in 0..invalid {
            text.push_str("not_valid\n");
        }
        text.into_bytes()
    }

    #[test]
    fn bundled_supplement_is_valid() {
        let index = AdultIndex::parse(&list(1_000, 0), SUPPLEMENT).unwrap();
        assert!(index.domain_count() >= 1_000);
        assert!(index.contains("www.site7.example"));
        assert!(!index.contains("example"));
    }

    #[test]
    fn rejects_small_invalid_or_miscounted_lists() {
        assert!(AdultIndex::parse(&list(999, 0), SUPPLEMENT).is_err());
        assert!(AdultIndex::parse(&list(2_000, 2), SUPPLEMENT).is_ok());
        assert!(AdultIndex::parse(&list(2_000, 3), SUPPLEMENT).is_err());
        let mut miscounted = list(1_000, 0);
        miscounted.extend_from_slice(b"extra.example\n");
        assert!(AdultIndex::parse(&miscounted, SUPPLEMENT).is_err());
    }

    #[test]
    fn keeps_a_list_that_would_shrink_too_much() {
        let current = AdultIndex::parse(&list(2_000, 0), SUPPLEMENT).unwrap();
        let smaller = AdultIndex::parse(&list(1_599, 0), SUPPLEMENT).unwrap();
        let enough = AdultIndex::parse(&list(1_600, 0), SUPPLEMENT).unwrap();
        assert!(!smaller.may_replace(Some(&current)));
        assert!(enough.may_replace(Some(&current)));
        assert!(smaller.may_replace(None));
    }

    #[test]
    fn download_cadence() {
        let minute = Duration::from_secs(60);
        assert!(should_download(false, false, None, None));
        assert!(!should_download(false, false, Some(minute / 2), None));
        assert!(should_download(false, false, Some(minute), None));
        assert!(!should_download(
            false,
            true,
            Some(minute * 59),
            Some(MAXIMUM_AGE)
        ));
        assert!(!should_download(
            false,
            true,
            Some(minute * 60),
            Some(minute)
        ));
        assert!(should_download(
            false,
            true,
            Some(minute * 60),
            Some(MAXIMUM_AGE)
        ));
        assert!(should_download(false, true, None, None));
        assert!(should_download(
            true,
            true,
            Some(Duration::ZERO),
            Some(minute)
        ));
    }

    #[test]
    fn formats_counts_and_dates() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(short_date(UNIX_EPOCH), "Jan 1, 1970");
        let time = UNIX_EPOCH + Duration::from_secs(1_798_243_200); // 2026-12-26
        assert_eq!(short_date(time), "Dec 26, 2026");
        let leap = UNIX_EPOCH + Duration::from_secs(951_782_400); // 2000-02-29
        assert_eq!(short_date(leap), "Feb 29, 2000");
    }

    #[test]
    fn saves_and_loads_the_list() {
        let folder = std::env::temp_dir().join(format!("hard-pause-adult-{}", std::process::id()));
        let cache = folder.join("domains.txt");
        let database = AdultDatabase::new(cache.clone());
        database.load();
        assert!(!database.status().ready);
        assert!(database.begin_download(false));
        assert!(!database.begin_download(true), "one download at a time");
        database.finish_download(Some(list(1_000, 0)));
        assert!(database.status().ready);
        assert!(database
            .status()
            .status
            .starts_with("1,000 domains · updated "));
        assert!(database.begin_download(true));
        database.finish_download(Some(list(10, 0)));
        assert_eq!(
            database.status().status,
            "1,000 domains · update failed; using saved list"
        );
        let reloaded = AdultDatabase::new(cache);
        reloaded.load();
        assert_eq!(reloaded.status().status, "1,000 domains · local checks");
        std::fs::remove_dir_all(folder).unwrap();
    }
}
