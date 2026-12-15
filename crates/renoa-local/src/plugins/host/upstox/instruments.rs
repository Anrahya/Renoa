//! Cached daily BOD instrument master lookup for NSE and BSE securities
//! (equities, ETFs, indices, SMEs, and derivatives).
//!
//! Disk reads/writes run on blocking threads, downloaded bytes are decoded and
//! validated *before* persisting to disk (leaving zero corrupt residue), and a
//! per-exchange single-flight lock prevents duplicate cold downloads.

use std::{
    collections::HashMap,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex, OnceLock},
    time::{Duration, SystemTime},
};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, RwLock};
use tokio_util::sync::CancellationToken;

use super::client::{UpstoxClient, UpstoxHttpError};

const MAX_GZ_BYTES: usize = 32 * 1024 * 1024;
const MAX_JSON_BYTES: usize = 160 * 1024 * 1024;
const CACHE_TTL: Duration = Duration::from_hours(12);
/// Upper bound on cached `(cache_dir, exchange)` snapshots held in memory.
/// Production uses at most two (`NSE`, `BSE`); the cap bounds multi-root/test usage.
const MAX_MEMORY_CACHE_ENTRIES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ExchangeScope {
    Nse,
    Bse,
    All,
}

impl ExchangeScope {
    pub(crate) fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.unwrap_or("NSE").to_ascii_uppercase().as_str() {
            "NSE" => Ok(Self::Nse),
            "BSE" => Ok(Self::Bse),
            "ALL" => Ok(Self::All),
            other => Err(format!(
                "exchange `{other}` must be one of NSE, BSE, or ALL"
            )),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Nse => "NSE",
            Self::Bse => "BSE",
            Self::All => "ALL",
        }
    }

    fn files(self) -> &'static [&'static str] {
        match self {
            Self::Nse => &["NSE"],
            Self::Bse => &["BSE"],
            Self::All => &["NSE", "BSE"],
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct InstrumentRecord {
    pub(crate) instrument_key: String,
    #[serde(default)]
    pub(crate) trading_symbol: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) exchange: String,
    #[serde(default)]
    pub(crate) segment: String,
    #[serde(default)]
    pub(crate) instrument_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) isin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) lot_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) security_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expiry: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) strike_price: Option<f64>,
}

struct CachedExchange {
    loaded_at: SystemTime,
    records: Arc<Vec<InstrumentRecord>>,
}

type CacheKey = (PathBuf, String);

fn memory_cache() -> &'static RwLock<HashMap<CacheKey, CachedExchange>> {
    static CACHE: OnceLock<RwLock<HashMap<CacheKey, CachedExchange>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn single_flight_lock(key: &CacheKey) -> Arc<AsyncMutex<()>> {
    static LOCKS: OnceLock<StdMutex<HashMap<CacheKey, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.retain(|existing, lock| existing == key || Arc::strong_count(lock) > 1);
    Arc::clone(
        guard
            .entry(key.clone())
            .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
    )
}

pub(crate) async fn search(
    client: &UpstoxClient,
    cache_dir: &Path,
    query: &str,
    exchange: ExchangeScope,
    instrument_type: Option<&str>,
    limit: usize,
    cancellation: &CancellationToken,
) -> Result<Vec<InstrumentRecord>, UpstoxHttpError> {
    search_at(
        client,
        cache_dir,
        query,
        exchange,
        instrument_type,
        limit,
        SystemTime::now(),
        cancellation,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn search_at(
    client: &UpstoxClient,
    cache_dir: &Path,
    query: &str,
    exchange: ExchangeScope,
    instrument_type: Option<&str>,
    limit: usize,
    now: SystemTime,
    cancellation: &CancellationToken,
) -> Result<Vec<InstrumentRecord>, UpstoxHttpError> {
    let needle = query.trim().to_ascii_lowercase();
    let filter_type = instrument_type.map(|t| t.trim().to_ascii_uppercase());
    let mut loaded: Vec<Arc<Vec<InstrumentRecord>>> = Vec::new();
    for code in exchange.files() {
        loaded.push(load_exchange_at(client, cache_dir, code, now, cancellation).await?);
    }

    // Rank by lightweight indices so only the final `limit` records are cloned.
    let mut ranked: Vec<(u8, usize, usize, usize)> = Vec::new();
    for (file_idx, records) in loaded.iter().enumerate() {
        for (rec_idx, rec) in records.iter().enumerate() {
            if let Some(ref want) = filter_type
                && !matches_type(rec, want)
            {
                continue;
            }
            let Some(score) = match_score(rec, &needle) else {
                continue;
            };
            ranked.push((score, rec.trading_symbol.len(), file_idx, rec_idx));
        }
    }

    ranked.sort_by(|a, b| {
        let ra = &loaded[a.2][a.3];
        let rb = &loaded[b.2][b.3];
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| ra.trading_symbol.cmp(&rb.trading_symbol))
            .then_with(|| ra.instrument_key.cmp(&rb.instrument_key))
    });
    ranked.truncate(limit);
    Ok(ranked
        .into_iter()
        .map(|(_, _, file_idx, rec_idx)| loaded[file_idx][rec_idx].clone())
        .collect())
}

fn matches_type(rec: &InstrumentRecord, want: &str) -> bool {
    if want == "ETF" {
        return is_etf(rec);
    }
    rec.instrument_type.eq_ignore_ascii_case(want) || rec.segment.eq_ignore_ascii_case(want)
}

/// Exchange-aware ETF classifier for Upstox BOD masters.
///
/// NSE lists cash ETFs under `NSE_EQ` + `instrument_type = "EQ"`, whereas BSE
/// stores exchange trading groups (`B`, `E`, `F`, ...) in `instrument_type`
/// under `BSE_EQ` (for example `NIFTYBEES` and `BANKBEES` are in group `B`).
/// Indian corporate equities carry `INE*` ISINs while ETFs/funds carry `INF*`.
fn is_etf(rec: &InstrumentRecord) -> bool {
    let cash_segment = match rec.segment.as_str() {
        "NSE_EQ" => rec.instrument_type.eq_ignore_ascii_case("EQ"),
        "BSE_EQ" => true,
        "" => {
            rec.exchange.eq_ignore_ascii_case("BSE")
                || matches!(rec.instrument_type.as_str(), "EQ" | "E")
        }
        _ => false,
    };
    if !cash_segment {
        return false;
    }
    let is_corporate_equity = rec
        .isin
        .as_deref()
        .is_some_and(|isin| isin.to_ascii_uppercase().starts_with("INE"));
    if is_corporate_equity {
        return false;
    }
    let name_u = rec.name.to_ascii_uppercase();
    let sym_u = rec.trading_symbol.to_ascii_uppercase();
    let name_has_etf = name_u
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == "ETF");
    name_has_etf || sym_u.ends_with("BEES") || sym_u.ends_with("ETF") || sym_u.ends_with("IETF")
}

/// Lower score = better match.
fn match_score(rec: &InstrumentRecord, needle: &str) -> Option<u8> {
    let sym = rec.trading_symbol.to_ascii_lowercase();
    let name = rec.name.to_ascii_lowercase();
    let key = rec.instrument_key.to_ascii_lowercase();
    let isin = rec.isin.as_deref().unwrap_or("").to_ascii_lowercase();
    let is_cash = matches!(
        rec.segment.as_str(),
        "NSE_EQ" | "BSE_EQ" | "NSE_INDEX" | "BSE_INDEX"
    );
    let cash_penalty: u8 = if is_cash { 0 } else { 10 };

    if sym == needle || isin == needle || key == needle {
        Some(cash_penalty)
    } else if sym.starts_with(needle) {
        Some(1 + cash_penalty)
    } else if name.starts_with(needle) {
        Some(2 + cash_penalty)
    } else if sym.contains(needle) {
        Some(3 + cash_penalty)
    } else if name.contains(needle) {
        Some(4 + cash_penalty)
    } else if key.contains(needle) {
        Some(5 + cash_penalty)
    } else {
        None
    }
}

async fn load_exchange_at(
    client: &UpstoxClient,
    cache_dir: &Path,
    exchange: &str,
    now: SystemTime,
    cancellation: &CancellationToken,
) -> Result<Arc<Vec<InstrumentRecord>>, UpstoxHttpError> {
    let cache_key = (cache_dir.to_path_buf(), exchange.to_owned());
    if let Some(records) = lookup_memory(&cache_key, now).await {
        return Ok(records);
    }

    let flight = single_flight_lock(&cache_key);
    let _flight_guard = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(UpstoxHttpError::Cancelled),
        guard = flight.lock() => guard,
    };
    if let Some(records) = lookup_memory(&cache_key, now).await {
        return Ok(records);
    }

    let disk_path = cache_dir.join(format!("{exchange}.json.gz"));
    let disk_path_for_read = disk_path.clone();
    let disk_entry =
        tokio::task::spawn_blocking(move || read_and_decode_disk_cache(&disk_path_for_read, now))
            .await
            .map_err(|error| UpstoxHttpError::Transport(error.to_string()))?;

    let (loaded_at, records) = if let Some((modified, records)) = disk_entry {
        // Preserve the snapshot's original disk modification time so promoting
        // a disk snapshot after a Host restart does not extend its 12h TTL.
        (modified, records)
    } else {
        let path = format!("/market-quote/instruments/exchange/{exchange}.json.gz");
        let downloaded = client
            .get_public_bytes(&path, MAX_GZ_BYTES, cancellation)
            .await?;
        let disk_path_for_write = disk_path.clone();
        // Validate & decode BEFORE writing to disk so corrupt responses leave zero residue.
        let parsed = tokio::task::spawn_blocking(move || {
            let parsed = decode_gz_instruments(&downloaded)?;
            if let Err(error) = write_disk_cache(&disk_path_for_write, &downloaded) {
                eprintln!(
                    "Upstox instrument cache write failed for {}: {error}",
                    disk_path_for_write.display()
                );
            }
            Ok::<Vec<InstrumentRecord>, UpstoxHttpError>(parsed)
        })
        .await
        .map_err(|error| UpstoxHttpError::Transport(error.to_string()))??;
        (now, parsed)
    };

    let records = Arc::new(records);
    let mut guard = memory_cache().write().await;
    guard.retain(|_, entry| is_fresh(entry.loaded_at, now));
    while guard.len() >= MAX_MEMORY_CACHE_ENTRIES && !guard.contains_key(&cache_key) {
        let Some(oldest_key) = guard
            .iter()
            .min_by_key(|(_, entry)| entry.loaded_at)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        guard.remove(&oldest_key);
    }
    guard.insert(
        cache_key,
        CachedExchange {
            loaded_at,
            records: Arc::clone(&records),
        },
    );
    Ok(records)
}

async fn lookup_memory(key: &CacheKey, now: SystemTime) -> Option<Arc<Vec<InstrumentRecord>>> {
    let guard = memory_cache().read().await;
    let entry = guard.get(key)?;
    is_fresh(entry.loaded_at, now).then(|| Arc::clone(&entry.records))
}

fn is_fresh(when: SystemTime, now: SystemTime) -> bool {
    now.duration_since(when).is_ok_and(|age| age < CACHE_TTL)
}

fn read_and_decode_disk_cache(
    path: &Path,
    now: SystemTime,
) -> Option<(SystemTime, Vec<InstrumentRecord>)> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    if !is_fresh(modified, now) || meta.len() == 0 || meta.len() > MAX_GZ_BYTES as u64 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if let Ok(records) = decode_gz_instruments(&bytes) {
        Some((modified, records))
    } else {
        if let Err(error) = fs::remove_file(path) {
            eprintln!(
                "Upstox corrupt instrument cache removal failed for {}: {error}",
                path.display()
            );
        }
        None
    }
}

fn write_disk_cache(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("gz.tmp.{}", uuid::Uuid::new_v4()));
    if let Err(error) = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

fn decode_gz_instruments(gz_bytes: &[u8]) -> Result<Vec<InstrumentRecord>, UpstoxHttpError> {
    let mut reader = GzDecoder::new(gz_bytes).take((MAX_JSON_BYTES + 1) as u64);
    let mut json_bytes = Vec::new();
    reader
        .read_to_end(&mut json_bytes)
        .map_err(|error| UpstoxHttpError::InvalidJson(format!("gzip decode failed: {error}")))?;
    if json_bytes.len() > MAX_JSON_BYTES {
        return Err(UpstoxHttpError::ResponseTooLarge {
            limit: MAX_JSON_BYTES,
        });
    }
    serde_json::from_slice(&json_bytes)
        .map_err(|error| UpstoxHttpError::InvalidJson(format!("instrument master JSON: {error}")))
}
