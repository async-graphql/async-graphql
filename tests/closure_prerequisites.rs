#![cfg(all(feature = "dataloader", feature = "tokio"))]

use std::{collections::HashMap, panic::AssertUnwindSafe, time::Duration};

use async_graphql::{
    dataloader::{DataLoader, Loader},
    runtime::TokioTimer,
};
use futures_util::{
    FutureExt,
    task::{FutureObj, Spawn, SpawnError},
};

struct RejectSpawner;

impl Spawn for RejectSpawner {
    fn spawn_obj(&self, _future: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        Err(SpawnError::shutdown())
    }
}

struct IdentityLoader;

#[cfg_attr(feature = "boxed-trait", async_trait::async_trait)]
impl Loader<i32> for IdentityLoader {
    type Value = i32;
    type Error = String;

    async fn load(&self, keys: &[i32]) -> Result<HashMap<i32, i32>, String> {
        Ok(keys.iter().map(|&key| (key, key)).collect())
    }
}

async fn assert_rejected_spawn_is_reported(batch_size: usize) {
    let loader = DataLoader::new(IdentityLoader, RejectSpawner, TokioTimer::default())
        .max_batch_size(batch_size);
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        AssertUnwindSafe(loader.load_one(1)).catch_unwind(),
    )
    .await
    .expect("a rejected spawner must not leave a pending load");
    let panic = result.expect_err("a rejected spawner must report its failure");
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(
        message.contains("DataLoader spawner rejected the load task"),
        "unexpected panic: {message}"
    );
}

#[tokio::test]
async fn rejected_immediate_spawn_reports_the_cause() {
    assert_rejected_spawn_is_reported(1).await;
}

#[tokio::test]
async fn rejected_delayed_spawn_does_not_hang() {
    assert_rejected_spawn_is_reported(100).await;
}

#[cfg(feature = "apollo_persisted_queries")]
#[tokio::test]
async fn duplicate_persisted_query_keeps_the_first_document() {
    use async_graphql::{
        extensions::apollo_persisted_queries::{CacheStorage, LruCacheStorage},
        parser::parse_query,
    };

    let cache = LruCacheStorage::new(64);
    let original = parse_query("{ first }").unwrap();
    cache.set("same-key".into(), original.clone()).await;
    cache
        .set("same-key".into(), parse_query("{ second }").unwrap())
        .await;
    assert_eq!(cache.get("same-key".into()).await, Some(original));
}
