use super::*;
use crate::state::config::ConfigWrapper;
use std::time::Duration;

use super::cache::Unavailable;

#[test]
fn test_modio_url() {
    let valid_mod = ModIoModUrl {
        name_id: "build-inspector",
        mod_id: None,
        modfile_id: None,
    };
    assert_eq!(
        parse_url("https://mod.io/g/drg/m/build-inspector").ok(),
        Some(valid_mod)
    );
    assert_eq!(
        parse_url("https://mod.io/g/drg/m/build-inspector/").ok(),
        Some(valid_mod)
    );
    assert_eq!(
        parse_url("https://mod.io/g/drg/m/build-inspector#discussion").ok(),
        Some(valid_mod)
    );
    assert_eq!(
        parse_url("https://mod.io/g/drg/m/build-inspector/#discussion").ok(),
        Some(valid_mod)
    );

    let valid_mod = ModIoModUrl {
        name_id: "build-inspector",
        mod_id: Some(2101319),
        modfile_id: None,
    };
    assert_eq!(
        parse_url("https://mod.io/g/drg/m/build-inspector#2101319").ok(),
        Some(valid_mod)
    );
    assert_eq!(
        parse_url("https://mod.io/g/drg/m/build-inspector/#2101319").ok(),
        Some(valid_mod)
    );

    let valid_mod = ModIoModUrl {
        name_id: "build-inspector",
        mod_id: Some(2101319),
        modfile_id: Some(3169221),
    };
    assert_eq!(
        parse_url("https://mod.io/g/drg/m/build-inspector#2101319/3169221").ok(),
        Some(valid_mod)
    );
    assert_eq!(
        parse_url("https://mod.io/g/drg/m/build-inspector/#2101319/3169221").ok(),
        Some(valid_mod)
    );

    // should no panic
    parse_url("https://mod.io/g/drg/m/build-inspector#12345678912456789123456789").ok();
}

#[test]
fn unavailable_modio_error_classification_is_strict() {
    assert!(unavailable_modio_status(Some(404), ""));
    assert!(unavailable_modio_status(Some(410), ""));
    // 403 counts as gone only with mod.io's not-found/deleted message.
    assert!(unavailable_modio_status(
        Some(403),
        "HTTP status client error (403 Forbidden): The mod ID you have included in your request could not be found."
    ));
    assert!(unavailable_modio_status(
        Some(403),
        "The requested mod has been deleted."
    ));
    assert!(!unavailable_modio_status(Some(403), ""));
    assert!(!unavailable_modio_status(
        Some(403),
        "You do not have the required permissions to access this resource."
    ));
    assert!(!unavailable_modio_status(Some(401), "could not be found"));
    assert!(!unavailable_modio_status(Some(429), ""));
    assert!(!unavailable_modio_status(Some(500), ""));
    assert!(!unavailable_modio_status(None, "could not be found"));
    assert!(is_unavailable_error(&ProviderError::NoModsForNameId {
        name_id: "deleted".into(),
    }));
    assert!(!is_unavailable_error(&ProviderError::DrgModioError {
        source: DrgModioError::MissingOauthToken,
    }));
}

#[tokio::test]
async fn deleted_mod_does_not_block_other_cache_updates() {
    let cache = Arc::new(RwLock::new(ConfigWrapper::<VersionAnnotatedCache>::memory(
        VersionAnnotatedCache::default(),
    )));
    let old = ModioMod {
        name_id: "deleted".into(),
        name: "Deleted mod".into(),
        latest_modfile: Some(1),
        modfiles: Vec::new(),
        tags: HashSet::new(),
    };
    let updated = ModioMod {
        name_id: "working".into(),
        name: "Working mod (updated)".into(),
        latest_modfile: Some(22),
        modfiles: Vec::new(),
        tags: HashSet::new(),
    };
    {
        let mut lock = cache.write().unwrap();
        let state = lock.get_mut::<ModioCache>(MODIO_PROVIDER_ID);
        state.mods.insert(1, old.clone());
        state.mods.insert(
            2,
            ModioMod {
                latest_modfile: Some(2),
                ..updated.clone()
            },
        );
        state.mod_id_map.insert("deleted".into(), 1);
        state.mod_id_map.insert("working".into(), 2);
        state.dependencies.insert(1, Vec::new());
        state.dependencies.insert(2, Vec::new());
        state.last_update_time = Some(UNIX_EPOCH);
    }
    let mut mock = MockDrgModio::new();
    mock.expect_fetch_mod_updates_since()
        .times(1)
        .returning(|_, _| Ok([1, 2].into_iter().collect()));
    mock.expect_fetch_mod().returning(move |_, id| {
        if id == 1 {
            Err(DrgModioError::GenericError {
                msg: "mod.io returned no mod for the requested ID",
            })
        } else {
            Ok(updated.clone())
        }
    });
    mock.expect_fetch_dependencies()
        .returning(|_, _| Ok(Vec::new()));
    let provider = ModioProvider::new(mock);
    provider
        .update_cache(cache.clone(), &CacheUpdate::default())
        .await
        .unwrap();
    assert!(is_unavailable(&cache, "https://mod.io/g/drg/m/deleted#1"));
    assert!(!is_unavailable(&cache, "https://mod.io/g/drg/m/working#2"));
    let lock = cache.read().unwrap();
    let c = lock.get::<ModioCache>(MODIO_PROVIDER_ID).unwrap();
    assert_eq!(c.mods.get(&1), Some(&old));
    assert_eq!(c.mods.get(&2).unwrap().latest_modfile, Some(22));
    assert!(c.last_update_time.unwrap() > UNIX_EPOCH);
}

/// Cache with a working mod (2), a mod mod.io no longer has (1, files 10 and
/// 11) and a library mod (3) that mod 2 depends on, last updated at epoch.
fn cache_with_gone_mod() -> ProviderCache {
    let cache = Arc::new(RwLock::new(ConfigWrapper::<VersionAnnotatedCache>::memory(
        VersionAnnotatedCache::default(),
    )));
    let file = |id| ModioFile {
        id,
        date_added: 0,
        version: None,
        changelog: None,
    };
    let modio_mod = |name: &str, files: Vec<u32>| ModioMod {
        name_id: name.into(),
        name: name.into(),
        latest_modfile: files.last().copied(),
        modfiles: files.into_iter().map(file).collect(),
        tags: HashSet::new(),
    };
    {
        let mut lock = cache.write().unwrap();
        let state = lock.get_mut::<ModioCache>(MODIO_PROVIDER_ID);
        for (id, name, files, deps) in [
            (1, "gone", vec![10, 11], vec![]),
            (2, "working", vec![20], vec![3]),
            (3, "library", vec![30], vec![]),
        ] {
            state.mods.insert(id, modio_mod(name, files));
            state.mod_id_map.insert(name.into(), id);
            state.dependencies.insert(id, deps);
        }
        for file in [10, 11, 20, 30] {
            let blob = serde_json::json!(format!("hash{file}"));
            state
                .modfile_blobs
                .insert(file, serde_json::from_value(blob).unwrap());
        }
        state.last_update_time = Some(UNIX_EPOCH);
    }
    cache
}

/// Mock where every cached mod has an update and `refused` fails with `error`.
fn mock_refusing(refused: u32, error: fn() -> DrgModioError) -> MockDrgModio {
    let mut mock = MockDrgModio::new();
    mock.expect_fetch_mod_updates_since()
        .returning(|ids, _| Ok(ids.into_iter().collect()));
    mock.expect_fetch_mod().returning(move |_, id| {
        if id == refused {
            return Err(error());
        }
        let name = ["", "gone", "working", "library"][id as usize];
        Ok(ModioMod {
            name_id: name.into(),
            name: name.into(),
            latest_modfile: Some(id * 10),
            modfiles: Vec::new(),
            tags: HashSet::new(),
        })
    });
    mock.expect_fetch_dependencies()
        .returning(|_, id| Ok(if id == 2 { vec![3] } else { vec![] }));
    mock
}

fn gone() -> DrgModioError {
    DrgModioError::GenericError {
        msg: "mod.io returned no mod for the requested ID",
    }
}

#[tokio::test]
async fn gone_mod_keeps_cached_version() {
    let cache = cache_with_gone_mod();
    ModioProvider::new(mock_refusing(1, gone))
        .update_cache(cache.clone(), &CacheUpdate::default())
        .await
        .unwrap();
    assert!(is_unavailable(&cache, "https://mod.io/g/drg/m/gone#1"));
    let lock = cache.read().unwrap();
    let c = lock.get::<ModioCache>(MODIO_PROVIDER_ID).unwrap();
    assert_eq!(c.mods.get(&1).unwrap().latest_modfile, Some(11));
    assert!(c.modfile_blobs.contains_key(&10) && c.modfile_blobs.contains_key(&11));
    // The refusal did not stop the other mods' update.
    assert_eq!(c.mods.get(&2).unwrap().latest_modfile, Some(20));
    assert!(c.last_update_time.unwrap() > UNIX_EPOCH);
}

#[tokio::test]
async fn failed_refresh_keeps_cached_version_and_retries() {
    let cache = cache_with_gone_mod();
    // A failure that isn't a "gone" answer doesn't fail the update either,
    // but the mod isn't flagged, and last_update_time stays put so the next
    // update asks about it again.
    ModioProvider::new(mock_refusing(1, || DrgModioError::MissingOauthToken))
        .update_cache(cache.clone(), &CacheUpdate::default())
        .await
        .unwrap();
    assert!(!is_unavailable(&cache, "https://mod.io/g/drg/m/gone#1"));
    let lock = cache.read().unwrap();
    let c = lock.get::<ModioCache>(MODIO_PROVIDER_ID).unwrap();
    assert_eq!(c.mods.get(&1).unwrap().latest_modfile, Some(11));
    assert!(c.modfile_blobs.contains_key(&10));
    assert_eq!(c.mods.get(&2).unwrap().latest_modfile, Some(20));
    assert_eq!(c.last_update_time, Some(UNIX_EPOCH));
}

#[tokio::test]
async fn strict_update_stops_on_failed_refresh_but_not_on_gone_mod() {
    let cache = cache_with_gone_mod();
    let result = ModioProvider::new(mock_refusing(1, || DrgModioError::MissingOauthToken))
        .update_cache(
            cache.clone(),
            &CacheUpdate {
                strict: true,
                ..Default::default()
            },
        )
        .await;
    assert!(result.is_err());
    {
        let lock = cache.read().unwrap();
        let c = lock.get::<ModioCache>(MODIO_PROVIDER_ID).unwrap();
        assert_eq!(c.mods.get(&1).unwrap().latest_modfile, Some(11));
        assert!(c.modfile_blobs.contains_key(&10));
        assert_eq!(c.last_update_time, Some(UNIX_EPOCH));
    }

    // A mod mod.io has removed never stops the update, strict or not.
    let cache = cache_with_gone_mod();
    ModioProvider::new(mock_refusing(1, gone))
        .update_cache(
            cache.clone(),
            &CacheUpdate {
                strict: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(is_unavailable(&cache, "https://mod.io/g/drg/m/gone#1"));
}

#[tokio::test]
async fn test_check_pass() {
    let mut mock = MockDrgModio::new();
    mock.expect_check().times(1).returning(|| Ok(()));
    let modio_provider = ModioProvider::new(mock);
    assert!(modio_provider.check().await.is_ok());
}

#[tokio::test]
async fn test_check_fail() {
    let mut mock = MockDrgModio::new();
    mock.expect_check()
        .times(1)
        .returning(|| Err(DrgModioError::MissingOauthToken));
    let modio_provider = ModioProvider::new(mock);
    assert!(modio_provider.check().await.is_err());
}

struct FullMod {
    mod_: ModioMod,
    dependencies: Vec<u32>,
}

static MODS: OnceLock<HashMap<u32, FullMod>> = OnceLock::new();

#[tokio::test]
async fn test_fetch_mod_simple() {
    let mods = MODS.get_or_init(|| {
        [(
            3,
            FullMod {
                mod_: ModioMod {
                    name_id: "test-mod".to_string(),
                    name: "Test Mod".to_string(),
                    latest_modfile: Some(5),
                    modfiles: vec![ModioFile {
                        id: 5,
                        date_added: 12345,
                        version: None,
                        changelog: None,
                    }],
                    tags: HashSet::new(),
                },
                dependencies: vec![],
            },
        )]
        .into_iter()
        .collect::<HashMap<_, _>>()
    });
    let mod_names = mods
        .iter()
        .map(|(id, m)| (m.mod_.name_id.as_str(), id))
        .collect::<HashMap<_, _>>();
    let mut mock = MockDrgModio::new();

    mock.expect_fetch_mods_by_name()
        .times(1)
        .returning(move |name| {
            mod_names
                .get(name)
                .map(|id| vec![ModioModResponse { id: **id }])
                .ok_or(DrgModioError::GenericError { msg: "not found" })
        });
    mock.expect_fetch_mod().times(1).returning(move |_, id| {
        mods.get(&id)
            .map(|m| m.mod_.clone())
            .ok_or(DrgModioError::GenericError { msg: "not found" })
    });
    mock.expect_fetch_dependencies()
        .times(1)
        .returning(move |_, id| {
            mods.get(&id)
                .map(|m| m.dependencies.clone())
                .ok_or(DrgModioError::GenericError { msg: "not found" })
        });

    let cache = Arc::new(RwLock::new(ConfigWrapper::<VersionAnnotatedCache>::memory(
        VersionAnnotatedCache::default(),
    )));

    let modio_provider = ModioProvider::new(mock);
    let resolved_mod = modio_provider
        .resolve_mod(
            &ModSpecification::new("https://mod.io/g/drg/m/test-mod".to_string()),
            false,
            cache.clone(),
        )
        .await
        .unwrap();

    let resolved_mod = match resolved_mod {
        ModResponse::Redirect(spec) => spec,
        _ => unreachable!(),
    };
    let _resolved_mod = modio_provider
        .resolve_mod(&resolved_mod, false, cache.clone())
        .await
        .unwrap();
    let lock = cache.read().unwrap();
    let modio_cache = lock.get::<ModioCache>(MODIO_PROVIDER_ID).unwrap();

    assert_eq!(
        modio_cache.mod_id_map,
        [("test-mod".to_string(), 3)].into_iter().collect()
    );
    assert_eq!(
        modio_cache.dependencies,
        [(3, vec![])].into_iter().collect()
    );
    assert_eq!(
        modio_cache.mods,
        [(3, mods.get(&3).map(|m| m.mod_.clone()).unwrap())]
            .into_iter()
            .collect()
    );
}

// Behavior-focused regression tests for the mechanical mod.io module split.
// These use only in-memory cache entries and do not require mod.io access.
fn refactor_sample_cached_mod() -> ModioMod {
    ModioMod {
        name_id: "refactor-offline-mod".to_owned(),
        name: "Refactor offline mod".to_owned(),
        latest_modfile: Some(42),
        modfiles: vec![
            ModioFile {
                id: 41,
                date_added: 1,
                version: Some("v1".to_owned()),
                changelog: None,
            },
            ModioFile {
                id: 42,
                date_added: 2,
                version: Some("v2".to_owned()),
                changelog: None,
            },
        ],
        tags: HashSet::new(),
    }
}

#[tokio::test]
async fn refactor_offline_pinned_mod_resolves_without_network() {
    let cache = Arc::new(RwLock::new(crate::state::config::ConfigWrapper::<
        VersionAnnotatedCache,
    >::memory(VersionAnnotatedCache::default())));
    {
        let mut lock = cache.write().unwrap();
        let state = lock.get_mut::<ModioCache>(MODIO_PROVIDER_ID);
        state.mods.insert(7, refactor_sample_cached_mod());
        state
            .mod_id_map
            .insert("refactor-offline-mod".to_owned(), 7);
        state.dependencies.insert(7, Vec::new());
    }

    // No mock expectations: any accidental remote API call fails this test.
    let provider = ModioProvider::new(MockDrgModio::new());
    let pinned =
        ModSpecification::new("https://mod.io/g/drg/m/refactor-offline-mod#7/41".to_owned());
    assert!(provider.is_pinned(&pinned, cache.clone()));
    assert!(matches!(
        provider
            .resolve_mod(&pinned, false, cache.clone())
            .await
            .unwrap(),
        ModResponse::Resolve(_)
    ));
    assert!(provider.get_mod_info(&pinned, cache.clone()).is_some());
    assert_eq!(
        provider.get_version_name(&pinned, cache.clone()).as_deref(),
        Some("41 - v1")
    );

    let latest = ModSpecification::new("https://mod.io/g/drg/m/refactor-offline-mod#7".to_owned());
    match provider.resolve_mod(&latest, false, cache).await.unwrap() {
        ModResponse::Redirect(target) => {
            assert_eq!(
                target.url,
                "https://mod.io/g/drg/m/refactor-offline-mod#7/42"
            );
        }
        _ => panic!("unpinned version should redirect to cached latest"),
    }
}

#[test]
fn refactor_unavailable_flags_preserve_cached_mod_metadata() {
    let cache = Arc::new(RwLock::new(crate::state::config::ConfigWrapper::<
        VersionAnnotatedCache,
    >::memory(VersionAnnotatedCache::default())));
    {
        let mut lock = cache.write().unwrap();
        let state = lock.get_mut::<ModioCache>(MODIO_PROVIDER_ID);
        state.mods.insert(7, refactor_sample_cached_mod());
        state
            .mod_id_map
            .insert("refactor-offline-mod".to_owned(), 7);
    }
    let url = "https://mod.io/g/drg/m/refactor-offline-mod#7/41";
    mark_unavailable(&cache, url);
    assert!(is_unavailable(&cache, url));
    assert_eq!(cache_counts(&cache), (1, 1));
    clear_unavailable(&cache, url);
    assert!(!is_unavailable(&cache, url));
    assert_eq!(cache_counts(&cache), (1, 0));
    let lock = cache.read().unwrap();
    let state = lock.get::<ModioCache>(MODIO_PROVIDER_ID).unwrap();
    assert_eq!(state.mods.get(&7).unwrap().latest_modfile, Some(42));
}

#[test]
fn refactor_cache_json_round_trip_preserves_numeric_ids_and_unavailable_state() {
    let mut original = ModioCache::default();
    original
        .mod_id_map
        .insert("refactor-offline-mod".to_owned(), 7);
    original.mods.insert(7, refactor_sample_cached_mod());
    original.dependencies.insert(7, vec![9]);
    let flag = Unavailable {
        failures: 3,
        last_checked: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
    };
    original
        .unavailable_names
        .insert("refactor-offline-mod".to_owned(), flag.clone());
    let json = serde_json::to_string(&original).unwrap();
    let loaded: ModioCache = serde_json::from_str(&json).unwrap();
    assert_eq!(loaded.mod_id_map.get("refactor-offline-mod"), Some(&7));
    assert_eq!(loaded.mods.get(&7), original.mods.get(&7));
    assert_eq!(loaded.dependencies.get(&7), Some(&vec![9]));
    assert_eq!(
        loaded.unavailable_names.get("refactor-offline-mod"),
        Some(&flag)
    );

    // A cache written before the retry interval stored `true`: it loads as
    // one failure that is due now.
    let legacy = json.replace(&serde_json::to_string(&flag).unwrap(), "true");
    let loaded: ModioCache = serde_json::from_str(&legacy).unwrap();
    let entry = loaded
        .unavailable_names
        .get("refactor-offline-mod")
        .unwrap();
    assert_eq!(entry.failures, 1);
    assert!(entry.retry_due(SystemTime::now()));
}

#[test]
fn unavailable_retry_interval_doubles_up_to_a_week() {
    let checked = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let hour = Duration::from_secs(60 * 60);
    let due_after = |failures| {
        let u = Unavailable {
            failures,
            last_checked: Some(checked),
        };
        assert!(!u.retry_due(checked));
        (1..=24 * 8)
            .map(|h| hour * h)
            .find(|wait| u.retry_due(checked + *wait))
            .unwrap()
    };
    assert_eq!(due_after(1), hour);
    assert_eq!(due_after(2), hour * 2);
    assert_eq!(due_after(4), hour * 8);
    assert_eq!(due_after(9), hour * 24 * 7);
    assert_eq!(due_after(u32::MAX), hour * 24 * 7);
}

/// `cache_with_gone_mod` with mod 1 flagged unavailable, checked `ago`, and a
/// mock where mod.io reports no changes, every fetch of mod 1 answers with
/// `error`, and `fetched` counts those fetches.
fn flagged_gone_mod(
    ago: Duration,
    error: fn() -> DrgModioError,
    fetched: Arc<std::sync::atomic::AtomicUsize>,
) -> (ProviderCache, ModioProvider<MockDrgModio>) {
    let cache = cache_with_gone_mod();
    {
        let mut lock = cache.write().unwrap();
        lock.get_mut::<ModioCache>(MODIO_PROVIDER_ID)
            .unavailable_names
            .insert(
                "gone".into(),
                Unavailable {
                    failures: 1,
                    last_checked: Some(SystemTime::now() - ago),
                },
            );
    }
    let mut mock = MockDrgModio::new();
    mock.expect_fetch_mod_updates_since()
        .returning(|_, _| Ok(HashSet::new()));
    mock.expect_fetch_mod().returning(move |_, id| {
        assert_eq!(id, 1, "only the flagged mod is asked about");
        fetched.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(error())
    });
    mock.expect_fetch_dependencies()
        .returning(|_, _| Ok(Vec::new()));
    (cache, ModioProvider::new(mock))
}

fn uses_gone() -> CacheUpdate {
    CacheUpdate {
        strict: true,
        referenced: vec![format_spec("gone", 1, None)],
    }
}

#[tokio::test]
async fn unavailable_mod_is_rechecked_only_when_used_and_due() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let hour = Duration::from_secs(60 * 60);

    // No profile uses it: never asked about, however long ago it was checked.
    let fetched = Arc::new(AtomicUsize::new(0));
    let (cache, provider) = flagged_gone_mod(hour * 24 * 30, gone, fetched.clone());
    provider
        .update_cache(cache.clone(), &CacheUpdate::default())
        .await
        .unwrap();
    assert_eq!(fetched.load(Ordering::SeqCst), 0);

    // Used, but checked a minute ago: it waits.
    let (cache, provider) = flagged_gone_mod(Duration::from_secs(60), gone, fetched.clone());
    provider
        .update_cache(cache.clone(), &uses_gone())
        .await
        .unwrap();
    assert_eq!(fetched.load(Ordering::SeqCst), 0);

    // Used and due: asked once, and still gone, so the next wait doubles.
    let (cache, provider) = flagged_gone_mod(hour * 2, gone, fetched.clone());
    provider
        .update_cache(cache.clone(), &uses_gone())
        .await
        .unwrap();
    assert_eq!(fetched.load(Ordering::SeqCst), 1);
    let lock = cache.read().unwrap();
    let entry = lock
        .get::<ModioCache>(MODIO_PROVIDER_ID)
        .unwrap()
        .unavailable_names
        .get("gone")
        .unwrap()
        .clone();
    assert_eq!(entry.failures, 2);
    assert!(!entry.retry_due(SystemTime::now() + hour));
    assert!(entry.retry_due(SystemTime::now() + hour * 2));
}

#[tokio::test]
async fn failed_recheck_does_not_hold_back_the_update() {
    use std::sync::atomic::AtomicUsize;
    // The recheck fails for a reason that may pass, with the strict setting on:
    // the update still succeeds and moves last_update_time on, so the other
    // mods' incremental updates are not repeated; the mod stays flagged.
    let fetched = Arc::new(AtomicUsize::new(0));
    let (cache, provider) = flagged_gone_mod(
        Duration::from_secs(60 * 60 * 2),
        || DrgModioError::MissingOauthToken,
        fetched,
    );
    provider
        .update_cache(cache.clone(), &uses_gone())
        .await
        .unwrap();
    assert!(is_unavailable(&cache, "https://mod.io/g/drg/m/gone#1"));
    let lock = cache.read().unwrap();
    assert!(
        lock.get::<ModioCache>(MODIO_PROVIDER_ID)
            .unwrap()
            .last_update_time
            .unwrap()
            > UNIX_EPOCH
    );
}

#[test]
fn unavailable_preflight_requires_the_requested_download_on_disk() {
    let cache = Arc::new(RwLock::new(crate::state::config::ConfigWrapper::<
        VersionAnnotatedCache,
    >::memory(VersionAnnotatedCache::default())));
    let temp = tempfile::tempdir().unwrap();
    let blobs = BlobCache::new(temp.path());
    let url = "https://mod.io/g/drg/m/refactor-offline-mod";
    {
        let mut lock = cache.write().unwrap();
        let state = lock.get_mut::<ModioCache>(MODIO_PROVIDER_ID);
        state.mods.insert(7, refactor_sample_cached_mod());
        state.mod_id_map.insert("refactor-offline-mod".into(), 7);
    }
    assert!(!has_cached_download(url, &cache, &blobs));
    let old = blobs.write(b"old version").unwrap();
    cache
        .write()
        .unwrap()
        .get_mut::<ModioCache>(MODIO_PROVIDER_ID)
        .modfile_blobs
        .insert(41, old);
    assert!(has_cached_download(&format!("{url}#7/41"), &cache, &blobs));
    assert!(!has_cached_download(url, &cache, &blobs));
    let latest = blobs.write(b"latest version").unwrap();
    let path = blobs.get_path(&latest).unwrap();
    cache
        .write()
        .unwrap()
        .get_mut::<ModioCache>(MODIO_PROVIDER_ID)
        .modfile_blobs
        .insert(42, latest);
    assert!(has_cached_download(url, &cache, &blobs));
    assert!(has_cached_download(&format!("{url}#7/42"), &cache, &blobs));
    std::fs::remove_file(&path).unwrap();
    assert!(!has_cached_download(url, &cache, &blobs));
    std::fs::create_dir(&path).unwrap();
    assert!(!has_cached_download(url, &cache, &blobs));
    // Explicit pins remain usable even if the mod's metadata is absent.
    cache
        .write()
        .unwrap()
        .get_mut::<ModioCache>(MODIO_PROVIDER_ID)
        .mods
        .clear();
    assert!(has_cached_download(&format!("{url}#7/41"), &cache, &blobs));
    assert!(!has_cached_download(url, &cache, &blobs));
}

#[tokio::test]
async fn missing_modfile_blob_falls_back_to_exact_file_lookup() {
    let cache = Arc::new(RwLock::new(ConfigWrapper::<VersionAnnotatedCache>::memory(
        VersionAnnotatedCache::default(),
    )));
    let temp = tempfile::tempdir().unwrap();
    let blobs = BlobCache::new(temp.path());
    let blob = blobs.write(b"cached file").unwrap();
    let path = blobs.get_path(&blob).unwrap();
    let url = "https://mod.io/g/drg/m/refactor-offline-mod#7/42";
    cache
        .write()
        .unwrap()
        .get_mut::<ModioCache>(MODIO_PROVIDER_ID)
        .modfile_blobs
        .insert(42, blob);
    let mut mock = MockDrgModio::new();
    mock.expect_fetch_file()
        .times(1)
        .returning(|url, mod_id, modfile_id| {
            assert_eq!((mod_id, modfile_id), (7, 42));
            Err(DrgModioError::ModFileNotFound {
                url,
                mod_id,
                modfile_id,
            })
        });
    let provider = ModioProvider::new(mock);
    let resolution = ModResolution::resolvable(url.into());
    assert_eq!(
        provider
            .fetch_mod(&resolution, false, cache.clone(), &blobs, None)
            .await
            .unwrap(),
        path
    );
    std::fs::remove_file(&path).unwrap();
    let error = provider
        .fetch_mod(&resolution, false, cache, &blobs, None)
        .await
        .unwrap_err();
    assert_eq!(error.opt_mod_id(), Some(7));
    assert!(!is_unavailable_error(&error));
    assert!(error.to_string().contains("file ID 42"));
}

#[tokio::test]
async fn missing_modfile_refresh_changes_latest_but_not_explicit_pin() {
    let cache = Arc::new(RwLock::new(ConfigWrapper::<VersionAnnotatedCache>::memory(
        VersionAnnotatedCache::default(),
    )));
    let mut fresh = refactor_sample_cached_mod();
    fresh.latest_modfile = Some(43);
    fresh.modfiles.retain(|file| file.id != 42);
    fresh.modfiles.push(ModioFile {
        id: 43,
        date_added: 3,
        version: Some("v3".into()),
        changelog: None,
    });
    {
        let mut lock = cache.write().unwrap();
        let state = lock.get_mut::<ModioCache>(MODIO_PROVIDER_ID);
        state.mods.insert(7, refactor_sample_cached_mod());
        state.mod_id_map.insert("refactor-offline-mod".into(), 7);
        state.dependencies.insert(7, Vec::new());
    }
    let mut mock = MockDrgModio::new();
    mock.expect_fetch_mod().times(1).returning(move |_, id| {
        assert_eq!(id, 7);
        Ok(fresh.clone())
    });
    let provider = ModioProvider::new(mock);
    let latest = format_spec("refactor-offline-mod", 7, None);
    let pinned = format_spec("refactor-offline-mod", 7, Some(42));
    let ModResponse::Redirect(before) = provider
        .resolve_mod(&latest, false, cache.clone())
        .await
        .unwrap()
    else {
        panic!("expected a redirect");
    };
    assert_eq!(pinned_file(&before.url), Some((7, 42)));
    let ModResponse::Redirect(after) = provider
        .resolve_mod(&latest, true, cache.clone())
        .await
        .unwrap()
    else {
        panic!("expected a redirect");
    };
    assert_eq!(pinned_file(&after.url), Some((7, 43)));
    let ModResponse::Resolve(info) = provider.resolve_mod(&pinned, false, cache).await.unwrap()
    else {
        panic!("expected an exact resolution");
    };
    // Keep an explicit pin even if its cached metadata no longer lists it:
    // a locally cached archive can still be valid, and a missing one must fail
    // rather than being silently replaced by the latest version.
    assert_eq!(pinned_file(&info.resolution.url.0), Some((7, 42)));
}
