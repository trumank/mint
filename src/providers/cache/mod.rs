pub(in crate::providers) mod cleanup;
pub(in crate::providers) mod compatibility;

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use fs_err as fs;
use serde::{Deserialize, Serialize};
use snafu::prelude::*;

use crate::state::config::ConfigWrapper;

pub type ProviderCache = Arc<RwLock<ConfigWrapper<VersionAnnotatedCache>>>;

/// The authoritative provider metadata path (the shared cache remains cache.json).
pub fn native_cache_path(dir: &Path) -> PathBuf {
    dir.join("mintfixed-cache.json")
}

#[typetag::serde(tag = "type")]
pub trait ModProviderCache: Sync + Send + std::fmt::Debug {
    fn new() -> Self
    where
        Self: Sized;
    fn as_any(&self) -> &dyn std::any::Any;
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
}

#[obake::versioned]
#[obake(version("0.0.0"))]
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Cache {
    #[serde(skip)]
    pub(super) revision: u64,
    pub(super) cache: HashMap<String, Box<dyn ModProviderCache>>,
}

impl Cache {
    pub(super) fn needs_initialization<T: ModProviderCache + 'static>(&self, id: &str) -> bool {
        self.cache
            .get(id)
            .and_then(|c| c.as_any().downcast_ref::<T>())
            .is_none()
    }

    pub(super) fn get<T: ModProviderCache + 'static>(&self, id: &str) -> Option<&T> {
        self.cache
            .get(id)
            .and_then(|c| c.as_any().downcast_ref::<T>())
    }

    pub(super) fn get_mut<T: ModProviderCache + 'static>(&mut self, id: &str) -> &mut T {
        self.revision = self.revision.wrapping_add(1);
        if self.needs_initialization::<T>(id) {
            self.cache.insert(id.to_owned(), Box::new(T::new()));
        }
        self.cache
            .get_mut(id)
            .and_then(|c| c.as_any_mut().downcast_mut::<T>())
            .unwrap()
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "version")]
pub enum VersionAnnotatedCache {
    #[serde(rename = "0.0.0")]
    V0_0_0(Cache!["0.0.0"]),
}

impl Default for VersionAnnotatedCache {
    fn default() -> Self {
        VersionAnnotatedCache::V0_0_0(Default::default())
    }
}

impl Deref for VersionAnnotatedCache {
    type Target = Cache!["0.0.0"];

    fn deref(&self) -> &Self::Target {
        match self {
            VersionAnnotatedCache::V0_0_0(c) => c,
        }
    }
}

impl DerefMut for VersionAnnotatedCache {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            VersionAnnotatedCache::V0_0_0(c) => c,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MaybeVersionedCache {
    Versioned(VersionAnnotatedCache),
    Legacy(Cache!["0.0.0"]),
}

impl Default for MaybeVersionedCache {
    fn default() -> Self {
        MaybeVersionedCache::Versioned(Default::default())
    }
}

#[derive(Debug, Snafu)]
pub enum CacheError {
    #[snafu(display("could not persist native cache: {reason}"))]
    CachePersistenceFailed { reason: String },
    #[snafu(display("failed to read cache.json with provided path {}", search_path.display()))]
    CacheJsonReadFailed {
        source: std::io::Error,
        search_path: PathBuf,
    },
    #[snafu(display("failed to deserialize cache.json into dynamic JSON value: {reason}"))]
    DeserializeJsonFailed {
        #[snafu(source(false))]
        source: Option<serde_json::Error>,
        reason: &'static str,
    },
    #[snafu(display("failed attempt to deserialize as legacy cache format"))]
    DeserializeLegacyCacheFailed { source: serde_json::Error },
    #[snafu(display("failed to deserialize as cache {version} format"))]
    DeserializeVersionedCacheFailed {
        source: serde_json::Error,
        version: &'static str,
    },
}

pub(crate) fn read_cache_metadata_or_default(
    cache_metadata_path: &PathBuf,
) -> Result<VersionAnnotatedCache, CacheError> {
    read_cache_metadata(cache_metadata_path, true)
}

pub(in crate::providers) fn read_cache_metadata(
    cache_metadata_path: &PathBuf,
    allow_missing: bool,
) -> Result<VersionAnnotatedCache, CacheError> {
    let cache: MaybeVersionedCache = match fs::read(cache_metadata_path) {
        Ok(buf) => {
            let mut dyn_value = match serde_json::from_slice::<serde_json::Value>(&buf) {
                Ok(dyn_value) => dyn_value,
                Err(e) => {
                    return Err(CacheError::DeserializeJsonFailed {
                        source: Some(e),
                        reason: "malformed JSON",
                    });
                }
            };
            let Some(obj_map) = dyn_value.as_object_mut() else {
                return Err(CacheError::DeserializeJsonFailed {
                    source: None,
                    reason: "failed to deserialize into object map",
                });
            };
            let version = obj_map.remove("version");
            if !allow_missing && version.is_none() {
                return Err(CacheError::DeserializeJsonFailed {
                    source: None,
                    reason: "native cache is missing its version",
                });
            }
            if version.as_ref().is_some_and(|value| !value.is_string()) {
                return Err(CacheError::DeserializeJsonFailed {
                    source: None,
                    reason: "cache version is not a string",
                });
            }
            if let Some(v) = version
                && let serde_json::Value::String(vs) = v
            {
                match vs.as_str() {
                    "0.0.0" => {
                        // HACK: workaround a serde issue relating to flattening with tags
                        // involving numeric keys in hashmaps, see
                        // <https://github.com/serde-rs/serde/issues/1183>.
                        match serde_json::from_slice::<Cache!["0.0.0"]>(&buf) {
                            Ok(c) => {
                                MaybeVersionedCache::Versioned(VersionAnnotatedCache::V0_0_0(c))
                            }
                            Err(e) => Err(e).context(DeserializeVersionedCacheFailedSnafu {
                                version: "v0.0.0",
                            })?,
                        }
                    }
                    _ => {
                        return Err(CacheError::DeserializeJsonFailed {
                            source: None,
                            reason: "unsupported cache version",
                        });
                    }
                }
            } else {
                // HACK: workaround a serde issue relating to flattening with tags involving
                // numeric keys in hashmaps, see <https://github.com/serde-rs/serde/issues/1183>.
                match serde_json::from_slice::<HashMap<String, Box<dyn ModProviderCache>>>(&buf) {
                    Ok(c) => MaybeVersionedCache::Legacy(Cache_v0_0_0 {
                        cache: c,
                        revision: 0,
                    }),
                    Err(e) => Err(e).context(DeserializeLegacyCacheFailedSnafu)?,
                }
            }
        }
        Err(e) if allow_missing && e.kind() == std::io::ErrorKind::NotFound => {
            MaybeVersionedCache::default()
        }
        Err(e) => Err(e).context(CacheJsonReadFailedSnafu {
            search_path: cache_metadata_path.to_owned(),
        })?,
    };

    let cache: VersionAnnotatedCache = match cache {
        MaybeVersionedCache::Versioned(v) => match v {
            VersionAnnotatedCache::V0_0_0(v) => VersionAnnotatedCache::V0_0_0(v),
        },
        MaybeVersionedCache::Legacy(legacy) => VersionAnnotatedCache::V0_0_0(legacy),
    };

    Ok(cache)
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BlobRef(String);

#[derive(Debug, Snafu)]
#[snafu(display("blob cache {kind} failed"))]
pub struct BlobCacheError {
    source: std::io::Error,
    kind: &'static str,
}

#[derive(Debug, Clone)]
pub struct BlobCache {
    path: PathBuf,
}

impl BlobCache {
    pub(super) fn new<P: AsRef<Path>>(path: P) -> Self {
        fs::create_dir(&path).ok();
        Self {
            path: path.as_ref().to_path_buf(),
        }
    }

    pub(super) fn write(&self, blob: &[u8]) -> Result<BlobRef, BlobCacheError> {
        use sha2::{Digest, Sha256};

        let mut hasher = Sha256::new();
        hasher.update(blob);
        let hash = hex::encode(hasher.finalize());

        let tmp = self.path.join(format!(".{hash}"));
        fs::write(&tmp, blob).context(BlobCacheSnafu { kind: "write" })?;
        fs::rename(tmp, self.path.join(&hash)).context(BlobCacheSnafu { kind: "rename" })?;

        Ok(BlobRef(hash))
    }

    pub(super) fn get_path(&self, blob: &BlobRef) -> Option<PathBuf> {
        let path = self.path.join(&blob.0);
        path.is_file().then_some(path)
    }
}

#[cfg(test)]
mod cache_initialization_tests {
    use super::*;
    use crate::providers::{http::HttpProviderCache, modio::ModioCache};

    #[test]
    fn missing_and_existing_typed_entries() {
        let mut cache = VersionAnnotatedCache::default();
        assert!(cache.needs_initialization::<HttpProviderCache>("http"));
        cache.get_mut::<HttpProviderCache>("http");
        assert!(!cache.needs_initialization::<HttpProviderCache>("http"));
        assert!(cache.get::<HttpProviderCache>("http").is_some());
    }

    #[test]
    fn wrong_type_is_reinitialized_when_requested() {
        let mut cache = VersionAnnotatedCache::default();
        cache.get_mut::<HttpProviderCache>("shared");
        assert!(cache.needs_initialization::<ModioCache>("shared"));
        cache.get_mut::<ModioCache>("shared");
        assert!(!cache.needs_initialization::<ModioCache>("shared"));
        assert!(cache.get::<HttpProviderCache>("shared").is_none());
    }
    #[test]
    fn every_mutable_access_increments_the_cache_revision() {
        let mut cache = VersionAnnotatedCache::default();
        assert_eq!(cache.revision, 0);
        cache.get_mut::<HttpProviderCache>("http");
        assert_eq!(cache.revision, 1);
        cache.get_mut::<HttpProviderCache>("http");
        assert_eq!(cache.revision, 2);
    }
}
