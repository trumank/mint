// ModStore orchestration methods mechanically extracted; bodies unchanged.
use super::*;
use tracing::info;

impl ModStore {
    pub async fn update_cache(&self, update: &CacheUpdate) -> Result<(), ProviderError> {
        let providers = self.providers.read().unwrap().clone();
        for (name, provider) in providers.iter() {
            info!("updating cache for {name} provider");
            provider.update_cache(self.cache.clone(), update).await?;
        }
        Ok(())
    }

    /// Compare the committed native cache and its shared copy under the cache lock.
    pub(crate) fn shared_cache_status(&self) -> Result<(bool, bool), crate::state::StateError> {
        let _cache = self
            .cache
            .read()
            .map_err(|_| std::io::Error::other("Cache lock poisoned"))?;
        crate::providers::cache::compatibility::status(&self.cache_path)
    }

    /// Retry the mirror, reporting shared errors separately from native persistence.
    pub(crate) fn synchronize_shared_cache(&self) -> Result<(), crate::state::StateError> {
        let cache = self
            .cache
            .write()
            .map_err(|_| std::io::Error::other("Cache lock poisoned"))?;
        cache.save_with_shared_result()??;
        Ok(())
    }

    /// Write status flags and updated metadata immediately (not just on app exit).
    pub fn save_cache_metadata(&self) -> Result<(), ProviderError> {
        let mut cache = self.cache.write().unwrap();
        cache.revision = cache.revision.wrapping_add(1);
        cache
            .save()
            .map_err(|error| ProviderError::CacheCleanupFailed {
                reason: format!("Could not save cache metadata: {error}"),
            })
    }
}
