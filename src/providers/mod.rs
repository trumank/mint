pub mod file;
pub mod http;
pub mod modio;
#[macro_use]
pub mod cache;
mod dependencies;
pub mod mod_store;

use snafu::prelude::*;
use tokio::sync::mpsc::Sender;

use std::collections::HashMap;
use std::io::{Read, Seek};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

pub use cache::*;
pub use mint_lib::mod_info::*;
pub use mod_store::*;

use self::modio::DrgModioError;

type Providers = RwLock<HashMap<&'static str, Arc<dyn ModProvider>>>;

pub trait ReadSeek: Read + Seek + Send {}
impl<T: Seek + Read + Send> ReadSeek for T {}

#[derive(Debug)]
pub enum FetchProgress {
    Progress {
        resolution: ModResolution,
        progress: u64,
        size: u64,
    },
    Complete {
        resolution: ModResolution,
    },
}

impl FetchProgress {
    pub fn resolution(&self) -> &ModResolution {
        match self {
            FetchProgress::Progress { resolution, .. } => resolution,
            FetchProgress::Complete { resolution, .. } => resolution,
        }
    }
}

#[async_trait::async_trait]
pub trait ModProvider: Send + Sync {
    async fn resolve_mod(
        &self,
        spec: &ModSpecification,
        update: bool,
        cache: ProviderCache,
    ) -> Result<ModResponse, ProviderError>;
    async fn fetch_mod(
        &self,
        url: &ModResolution,
        update: bool,
        cache: ProviderCache,
        blob_cache: &BlobCache,
        tx: Option<Sender<FetchProgress>>,
    ) -> Result<PathBuf, ProviderError>;
    /// Refresh cached metadata, as `update` says.
    async fn update_cache(
        &self,
        cache: ProviderCache,
        update: &CacheUpdate,
    ) -> Result<(), ProviderError>;
    /// Check if provider is configured correctly
    async fn check(&self) -> Result<(), ProviderError>;
    fn get_mod_info(&self, spec: &ModSpecification, cache: ProviderCache) -> Option<ModInfo>;
    fn is_pinned(&self, spec: &ModSpecification, cache: ProviderCache) -> bool;
    fn get_version_name(&self, spec: &ModSpecification, cache: ProviderCache) -> Option<String>;
}

#[derive(Debug, Snafu)]
pub enum ProviderError {
    #[snafu(display("failed to initialize provider {id} with parameters {parameters:?}"))]
    InitProviderFailed {
        id: &'static str,
        parameters: HashMap<String, String>,
    },
    #[snafu(transparent)]
    CacheError { source: CacheError },
    #[snafu(display("cache cleanup failed: {reason}"))]
    CacheCleanupFailed { reason: String },
    #[snafu(transparent)]
    DrgModioError { source: DrgModioError },
    #[snafu(display("mod.io-related error encountered while working on mod {mod_id}: {source}"))]
    ModCtxtModioError { source: ::modio::Error, mod_id: u32 },
    #[snafu(display("I/O error encountered while working on mod {mod_id}: {source}"))]
    ModCtxtIoError { source: std::io::Error, mod_id: u32 },
    #[snafu(transparent)]
    BlobCacheError { source: BlobCacheError },
    #[snafu(display("{}", provider_not_found_message(url)))]
    ProviderNotFound { url: String },
    NoProvider {
        url: String,
        factory: &'static ProviderFactory,
    },
    #[snafu(display("invalid url <{url}>"))]
    InvalidUrl { url: String },
    #[snafu(display("request for <{url}> failed: {source}"))]
    RequestFailed { source: reqwest::Error, url: String },
    #[snafu(display("response from <{url}> failed: {source}"))]
    ResponseError { source: reqwest::Error, url: String },
    #[snafu(display("mime from <{url}> contains non-ascii characters"))]
    InvalidMime {
        source: reqwest::header::ToStrError,
        url: String,
    },
    #[snafu(display("unexpected content type from <{url}>: {found_content_type}"))]
    UnexpectedContentType {
        found_content_type: String,
        url: String,
    },
    #[snafu(display("error while fetching mod <{url}>"))]
    FetchError { source: reqwest::Error, url: String },
    #[snafu(display("error processing <{url}> while writing to local buffer"))]
    BufferIoError { source: std::io::Error, url: String },
    #[snafu(display(
        "preview mod links cannot be added directly, please subscribe to the mod on mod.io and and then use the non-preview link"
    ))]
    PreviewLink { url: String },
    #[snafu(display("mod <{url}> does not have an associated modfile"))]
    NoAssociatedModfile { url: String },
    #[snafu(display("multiple mods returned for name \"{name_id}\""))]
    AmbiguousModNameId { name_id: String },
    #[snafu(display("no mods returned for name \"{name_id}\""))]
    NoModsForNameId { name_id: String },
}

// Bitfix uses the same provider registry as ordinary mods, but its errors
// must identify the script and explain how to recover a missing local source.
fn provider_not_found_message(url: &str) -> String {
    let spec = ModSpecification::new(url.to_owned());
    if crate::bitfix::is_patch_spec(&spec) {
        if !url.contains("://") {
            return format!(
                "Bitfix Lua script is missing or inaccessible: {url}. Re-import the script through the Bitfix menu."
            );
        }
        return format!("Could not find a provider for Bitfix Lua script URL: {url}");
    }
    format!("could not find mod provider for {url}")
}

impl ProviderError {
    /// mod.io error reference 11005 means an expired or revoked access token.
    /// Do not confuse other authentication or permission errors with expiry.
    pub(crate) fn is_expired_modio_token(&self) -> bool {
        match self {
            Self::DrgModioError { source } => source.is_expired_token(),
            Self::ModCtxtModioError { source, .. } => source.error_ref() == Some(11005),
            _ => false,
        }
    }

    pub fn opt_mod_id(&self) -> Option<u32> {
        match self {
            ProviderError::DrgModioError { source } => source.opt_mod_id(),
            ProviderError::ModCtxtModioError { mod_id, .. }
            | ProviderError::ModCtxtIoError { mod_id, .. } => Some(*mod_id),
            _ => None,
        }
    }
}

/// How an `update_cache` call treats failures and unavailable mods.
#[derive(Debug, Default, Clone)]
pub struct CacheUpdate {
    /// A mod that fails to refresh for a reason that may pass fails the whole
    /// update; otherwise it is logged and its cached version kept.
    pub strict: bool,
    /// The mods the active profile lists, enabled or not. A mod.io mod
    /// flagged unavailable is asked about again only when it is one of these
    /// and its retry interval has passed (or mod.io reports a change to it).
    pub referenced: Vec<ModSpecification>,
}

#[derive(Clone)]
pub struct ProviderFactory {
    pub id: &'static str,
    #[allow(clippy::type_complexity)]
    new: fn(&HashMap<String, String>) -> Result<Arc<dyn ModProvider>, ProviderError>,
    can_provide: fn(&str) -> bool,
    pub parameters: &'static [ProviderParameter<'static>],
}

impl std::fmt::Debug for ProviderFactory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderFactory")
            .field("id", &self.id)
            .field("parameters", &self.parameters)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct ProviderParameter<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub description: &'a str,
    pub link: Option<&'a str>,
}

inventory::collect!(ProviderFactory);

#[cfg(test)]
mod bitfix_provider_error_tests {
    use super::*;

    #[test]
    fn bitfix_missing_local_script_has_actionable_error() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ModStore::new(tmp.path(), &HashMap::new()).unwrap();
        let path = tmp.path().join("aggro_cap.LUA");
        let url = path.to_string_lossy().into_owned();
        let error = store
            .get_provider(&url)
            .err()
            .expect("missing local script");
        assert!(matches!(&error, ProviderError::ProviderNotFound { .. }));
        assert_eq!(
            error.to_string(),
            format!(
                "Bitfix Lua script is missing or inaccessible: {url}. Re-import the script through the Bitfix menu."
            )
        );
        std::fs::write(&path, "return {}").unwrap();
        assert!(store.get_provider(&url).is_ok());
    }

    #[test]
    fn bitfix_unsupported_remote_url_is_not_reported_as_missing_local_file() {
        let url = "ftp://example.com/fix.lua?download=1#fragment";
        let error = ProviderError::ProviderNotFound { url: url.into() };
        assert_eq!(
            error.to_string(),
            format!("Could not find a provider for Bitfix Lua script URL: {url}")
        );
    }

    #[test]
    fn bitfix_error_wording_does_not_change_ordinary_mod_errors() {
        for url in [
            "missing.pak",
            "missing.zip",
            "invalid-mod-url",
            "https://example.com/fix.lua.zip",
        ] {
            let error = ProviderError::ProviderNotFound { url: url.into() };
            assert_eq!(
                error.to_string(),
                format!("could not find mod provider for {url}")
            );
        }
    }
}
