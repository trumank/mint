//! Native provider metadata is authoritative; downloaded blobs remain shared.
use super::{CacheError, VersionAnnotatedCache, native_cache_path, read_cache_metadata_or_default};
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
    let cache = read_cache_metadata_or_default(&source)?;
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

fn mirror(path: &Path, _cache: &VersionAnnotatedCache) -> Result<(), StateError> {
    // Only serializes writers in this process; external forks do not cooperate.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK
        .lock()
        .map_err(|_| std::io::Error::other("Cache mirror lock poisoned"))?;
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Missing cache directory"))?;
    let baseline_path = dir.join(BASELINE);
    let old_baseline = compatibility::optional_read(&baseline_path)?;
    // An unreadable baseline must not prevent use of the native cache. Treat
    // unknown baseline content conservatively as untracked shared data.
    let previous = old_baseline
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<String>(bytes).ok());
    // Publish the exact committed native bytes. Semantic hashes are only used
    // to decide whether an external edit warrants a backup.
    let new = std::fs::read(path)?;
    let new_digest = cache_digest(&new);
    let old = compatibility::optional_read(&dir.join(SHARED))?;
    let old_digest = old.as_deref().map(cache_digest);
    if old.as_deref() != Some(new.as_slice()) {
        if let Some(bytes) = old.as_deref()
            && old_digest.as_ref() != Some(&new_digest)
            && old_digest != previous
        {
            // Preserve externally changed or legacy bytes before replacing them.
            let backup = dir.join(BACKUP);
            let existing = compatibility::optional_read(&backup)?;
            if existing.as_deref() != Some(bytes) {
                compatibility::write_bytes(&backup, bytes, existing.is_some())?;
            }
            tracing::warn!("Archived external shared cache before automatic replacement");
        }
        compatibility::replace_shared(dir, SHARED, &old, &new)?;
    }
    // Require byte equality before acknowledging a successful mirror.
    if compatibility::optional_read(&dir.join(SHARED))?.as_deref() != Some(new.as_slice()) {
        return Err(std::io::Error::other("Shared cache changed during synchronization").into());
    }
    if previous.as_ref() != Some(&new_digest) {
        let bytes = serde_json::to_vec(&new_digest)
            .map_err(|source| StateError::CfgSerializationFailed { source })?;
        compatibility::write_bytes(&baseline_path, &bytes, old_baseline.is_some())?;
    }
    Ok(())
}
