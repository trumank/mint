//! Native provider metadata is authoritative; downloaded blobs remain shared.
use super::{
    CacheError, VersionAnnotatedCache, native_cache_path, read_cache_metadata,
    read_cache_metadata_or_default,
};
use crate::state::{StateError, compatibility, config::ConfigWrapper};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

const SHARED: &str = "cache.json";
const BASELINE: &str = "mintfixed-cache-sync.json";
// Cache metadata can be large: retain one latest external snapshot, not an
// unbounded history of complete cache files. Never archive ordinary native saves.
const BACKUP: &str = "mintfixed-cache-external.bak";

pub(in crate::providers) fn open(
    dir: &Path,
) -> Result<ConfigWrapper<VersionAnnotatedCache>, CacheError> {
    let fail = |error: StateError| CacheError::CachePersistenceFailed {
        reason: error.to_string(),
    };
    let native = native_cache_path(dir);
    let exists = native.try_exists().map_err(|e| fail(e.into()))?;
    if !exists
        && dir
            .join(BASELINE)
            .try_exists()
            .map_err(|e| fail(e.into()))?
    {
        return Err(CacheError::CachePersistenceFailed {
            reason: "Native cache is missing; restore mintfixed-cache.json or explicitly reset the cache".into(),
        });
    }
    let source = if exists {
        native.clone()
    } else {
        dir.join(SHARED)
    };
    let cache = if exists {
        read_cache_metadata(&source, false)?
    } else {
        read_cache_metadata_or_default(&source)?
    };
    if !exists {
        compatibility::create_native(&native, &cache).map_err(fail)?;
    }
    let cache = ConfigWrapper::new(&native, cache).with_shared_writer(mirror);
    // Native errors are fatal; compatibility errors are logged by ConfigWrapper.
    cache.save().map_err(fail)?;
    Ok(cache)
}

fn normalize_tags(value: &mut Value) {
    // ModioMod.tags is a HashSet; its serialized array order is not meaningful.
    if let Some(mods) = value
        .pointer_mut("/cache/modio/mods")
        .and_then(Value::as_object_mut)
    {
        for entry in mods.values_mut() {
            if let Some(tags) = entry.get_mut("tags").and_then(Value::as_array_mut) {
                tags.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
            }
        }
    }
}

fn value_digest(mut value: Value) -> String {
    normalize_tags(&mut value);
    value.sort_all_objects();
    let mut hash = Sha256::new();
    hash.update(b"json\0");
    hash.update(value.to_string().as_bytes());
    hex::encode(hash.finalize())
}

fn cache_digest(bytes: &[u8]) -> String {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(value) => value_digest(value),
        Err(_) => {
            let mut hash = Sha256::new();
            hash.update(b"raw\0");
            hash.update(bytes);
            hex::encode(hash.finalize())
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct CacheBaseline {
    version: u32,
    published: Option<String>,
    pending: Option<String>,
    exact: Option<String>,
}

fn read_baseline(bytes: Option<&[u8]>) -> Result<CacheBaseline, StateError> {
    let mut baseline = CacheBaseline {
        version: 1,
        ..Default::default()
    };
    if let Some(bytes) = bytes {
        if let Ok(hash) = serde_json::from_slice::<String>(bytes) {
            baseline.published = Some(hash);
        } else {
            if let Ok(value) = serde_json::from_slice::<Value>(bytes)
                && let Some(version) = value.get("version").and_then(Value::as_u64)
                && version != 1
            {
                return Err(
                    std::io::Error::other("Unsupported cache synchronization version").into(),
                );
            }
            baseline = serde_json::from_slice(bytes)
                .map_err(|source| StateError::CfgDeserializationFailed { source })?;
        }
    }
    Ok(baseline)
}

fn write_baseline(path: &Path, baseline: &CacheBaseline) -> Result<(), StateError> {
    let bytes = serde_json::to_vec(baseline)
        .map_err(|source| StateError::CfgSerializationFailed { source })?;
    compatibility::write_bytes(path, &bytes, path.try_exists()?)
}

fn save_backup(path: &Path, bytes: &[u8]) -> Result<(), StateError> {
    let old = compatibility::optional_read(path)?;
    if old.as_deref() != Some(bytes) {
        compatibility::write_bytes(path, bytes, old.is_some())?;
    }
    Ok(())
}

pub(in crate::providers) fn status(dir: &Path) -> Result<(bool, bool), StateError> {
    let baseline = compatibility::optional_read(&dir.join(BASELINE))?;
    read_baseline(baseline.as_deref())?;
    let native = std::fs::read(native_cache_path(dir))?;
    let shared = compatibility::optional_read(&dir.join(SHARED))?;
    Ok((
        shared.as_deref() != Some(native.as_slice()),
        shared.is_some(),
    ))
}

fn mirror(path: &Path, _cache: &VersionAnnotatedCache) -> Result<(), StateError> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK
        .lock()
        .map_err(|_| std::io::Error::other("Cache mirror lock poisoned"))?;
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Missing cache directory"))?;
    let baseline_path = dir.join(BASELINE);
    let old_baseline = compatibility::optional_read(&baseline_path)?;
    let new = std::fs::read(path)?;
    let old = compatibility::optional_read(&dir.join(SHARED))?;
    let mut baseline = match read_baseline(old_baseline.as_deref()) {
        Ok(baseline) => baseline,
        Err(StateError::CfgDeserializationFailed { .. }) => {
            if let Some(bytes) = &old_baseline {
                save_backup(&dir.join("mintfixed-cache-sync-corrupt.bak"), bytes)?;
            }
            if let Some(bytes) = &old {
                save_backup(&dir.join(BACKUP), bytes)?;
            }
            CacheBaseline {
                version: 1,
                published: old.as_deref().map(cache_digest),
                ..Default::default()
            }
        }
        Err(error) => return Err(error),
    };
    let exact = hex::encode(Sha256::digest(&new));
    // When both files and the previously acknowledged byte hash agree, skip JSON parsing.
    if old.as_deref() == Some(new.as_slice())
        && baseline.pending.is_none()
        && baseline.exact.as_ref() == Some(&exact)
        && baseline.published.is_some()
    {
        return Ok(());
    }
    let new_digest = cache_digest(&new);
    let old_digest = if old.as_deref() == Some(new.as_slice()) {
        Some(new_digest.clone())
    } else {
        old.as_deref().map(cache_digest)
    };
    if old.as_deref() != Some(new.as_slice()) {
        if let Some(bytes) = old.as_deref()
            && old_digest.as_ref() != Some(&new_digest)
            && old_digest != baseline.published
            && old_digest != baseline.pending
        {
            save_backup(&dir.join(BACKUP), bytes)?;
            tracing::warn!("Archived external shared cache before automatic replacement");
        }
        if old_digest == baseline.pending && baseline.pending.is_some() {
            baseline.published = old_digest;
        }
        baseline.pending = Some(new_digest.clone());
        baseline.exact = None;
        write_baseline(&baseline_path, &baseline)?;
        compatibility::replace_shared(dir, SHARED, &old, &new)?;
    }
    if compatibility::optional_read(&dir.join(SHARED))?.as_deref() != Some(new.as_slice()) {
        return Err(std::io::Error::other("Shared cache changed during synchronization").into());
    }
    baseline.published = Some(new_digest);
    baseline.pending = None;
    baseline.exact = Some(exact);
    write_baseline(&baseline_path, &baseline)?;
    Ok(())
}

#[cfg(test)]
mod mirror_tests {
    use super::*;

    #[test]
    fn dual_cache_strict_missing_native_never_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = native_cache_path(dir.path());
        assert!(read_cache_metadata(&path, false).is_err());
        std::fs::write(&path, b"{}").unwrap();
        assert!(read_cache_metadata(&path, false).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"{}");
    }

    #[test]
    fn dual_cache_pending_publication_survives_interruption() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let native = native_cache_path(root);
        let previous = br#"{"version":"0.0.0","cache":{},"revision":1}"#;
        let pending = br#"{"version":"0.0.0","cache":{},"revision":2}"#;
        let next = br#"{"version":"0.0.0","cache":{},"revision":3}"#;
        std::fs::write(root.join(SHARED), pending).unwrap();
        std::fs::write(&native, next).unwrap();
        let baseline = CacheBaseline {
            version: 1,
            published: Some(cache_digest(previous)),
            pending: Some(cache_digest(pending)),
            exact: None,
        };
        write_baseline(&root.join(BASELINE), &baseline).unwrap();
        mirror(&native, &VersionAnnotatedCache::default()).unwrap();
        assert!(!root.join(BACKUP).exists());
        assert_eq!(std::fs::read(root.join(SHARED)).unwrap(), next);
        let before = std::fs::read(root.join(BASELINE)).unwrap();
        mirror(&native, &VersionAnnotatedCache::default()).unwrap();
        assert_eq!(std::fs::read(root.join(BASELINE)).unwrap(), before);
    }

    #[test]
    #[ignore = "optional large-cache synchronization timing sample"]
    fn dual_cache_large_mirror_benchmark() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let native = native_cache_path(root);
        let mut mods = serde_json::Map::new();
        for i in 0..50_000 {
            mods.insert(i.to_string(), serde_json::json!({"name":format!("mod-{i}"),"tags":["B","A"],"description":"synthetic metadata"}));
        }
        let bytes = serde_json::to_vec(
            &serde_json::json!({"version":"0.0.0","cache":{"modio":{"mods":mods}}}),
        )
        .unwrap();
        std::fs::write(&native, &bytes).unwrap();
        let start = std::time::Instant::now();
        mirror(&native, &VersionAnnotatedCache::default()).unwrap();
        let first = start.elapsed();
        let start = std::time::Instant::now();
        for _ in 0..10 {
            mirror(&native, &VersionAnnotatedCache::default()).unwrap();
        }
        eprintln!(
            "{} bytes; first publish {:?}; 10 unchanged mirrors {:?}",
            bytes.len(),
            first,
            start.elapsed()
        );
        assert_eq!(std::fs::read(root.join(SHARED)).unwrap(), bytes);
    }

    #[test]
    fn dual_cache_corrupt_baseline_recovered_future_version_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let native = native_cache_path(root);
        std::fs::write(&native, br#"{"version":"0.0.0","cache":{}}"#).unwrap();
        std::fs::write(root.join(BASELINE), b"corrupt").unwrap();
        std::fs::write(root.join(SHARED), b"external").unwrap();
        mirror(&native, &VersionAnnotatedCache::default()).unwrap();
        assert_eq!(std::fs::read(root.join(BACKUP)).unwrap(), b"external");
        assert_eq!(
            std::fs::read(root.join("mintfixed-cache-sync-corrupt.bak")).unwrap(),
            b"corrupt"
        );
        std::fs::write(root.join(BASELINE), br#"{"version":99}"#).unwrap();
        std::fs::write(root.join(SHARED), b"future").unwrap();
        assert!(mirror(&native, &VersionAnnotatedCache::default()).is_err());
        assert_eq!(std::fs::read(root.join(SHARED)).unwrap(), b"future");
    }
}
