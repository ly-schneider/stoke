mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::{Resp, Server, fixture};
use stoke_ai::{Freshness, ModelCatalog};

fn ids(list: &stoke_ai::ModelList) -> Vec<&str> {
    list.models.iter().map(|m| m.id.as_str()).collect()
}

async fn servers(up: Arc<AtomicBool>) -> (Server, Server) {
    let eu_up = up.clone();
    let eu = Server::start(move |_, _| {
        if eu_up.load(Ordering::SeqCst) {
            Resp::ok(fixture("eu_models.json"))
        } else {
            Resp::new(503, "{}")
        }
    })
    .await;
    let global = Server::start(move |req, _| {
        if !up.load(Ordering::SeqCst) {
            return Resp::new(503, "{}");
        }
        match req.path.as_str() {
            "/models" => Resp::ok(fixture("global_models.json")),
            "/endpoints/zdr" => Resp::ok(fixture("zdr.json")),
            _ => Resp::new(404, "{}"),
        }
    })
    .await;
    (eu, global)
}

#[tokio::test]
async fn eu_only_lists_eu_models_with_zero_retention_text_and_structured_outputs() {
    let (eu, global) = servers(Arc::new(AtomicBool::new(true))).await;
    let cat = ModelCatalog::with_base_urls(&eu.url, &global.url);
    let list = cat.models(true, "vendor/configured").await;
    assert_eq!(list.freshness, Freshness::Fresh);
    // Excluded from the fixture: mandatory reasoning (gpt-6.1-terra-pro), no structured outputs
    // (nova-2-lite), no zero-retention endpoint (gemini-4-neon).
    assert_eq!(
        ids(&list),
        ["deepseek/deepseek-v4.1-flash-1017", "openai/gpt-6.1-terra"]
    );
    assert!(list.models.iter().all(|m| m.eu_hosted && m.zero_retention));
    assert!(list.models.iter().all(|m| !m.name.is_empty()));
    assert_eq!(eu.requests()[0].path, "/models");
    assert_eq!(global.requests()[0].path, "/endpoints/zdr");
}

#[tokio::test]
async fn without_eu_only_the_global_list_is_used_and_nothing_is_marked_eu() {
    let (eu, global) = servers(Arc::new(AtomicBool::new(true))).await;
    let cat = ModelCatalog::with_base_urls(&eu.url, &global.url);
    let list = cat.models(false, "vendor/configured").await;
    assert_eq!(
        ids(&list),
        [
            "deepseek/deepseek-v4.1-flash-1017",
            "openai/gpt-6.1-terra",
            "qwen/qwen4-35b-a3b"
        ]
    );
    assert!(list.models.iter().all(|m| !m.eu_hosted && m.zero_retention));
    assert_eq!(eu.count(), 0);
}

#[tokio::test]
async fn results_are_cached_and_the_last_good_list_survives_a_network_failure() {
    let up = Arc::new(AtomicBool::new(true));
    let (eu, global) = servers(up.clone()).await;
    let cat =
        ModelCatalog::with_base_urls(&eu.url, &global.url).with_ttl(Duration::from_millis(50));
    let first = cat.models(true, "x").await;
    let again = cat.models(true, "x").await;
    assert_eq!(first, again);
    assert_eq!(eu.count(), 1, "second call is served from the cache");

    up.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let stale = cat.models(true, "x").await;
    assert_eq!(stale.freshness, Freshness::Stale);
    assert_eq!(stale.models, first.models);
    assert_eq!(eu.count(), 2);

    up.store(true, Ordering::SeqCst);
    assert_eq!(cat.models(true, "x").await.freshness, Freshness::Fresh);
}

#[tokio::test]
async fn without_any_list_only_the_configured_model_comes_back_unverified() {
    let (eu, global) = servers(Arc::new(AtomicBool::new(false))).await;
    let cat = ModelCatalog::with_base_urls(&eu.url, &global.url);
    let list = cat.models(true, "vendor/configured").await;
    assert_eq!(list.freshness, Freshness::Fallback);
    assert_eq!(list.models.len(), 1);
    let m = &list.models[0];
    assert_eq!(m.id, "vendor/configured");
    assert!(!m.eu_hosted && !m.zero_retention);

    let cat = ModelCatalog::with_base_urls("http://127.0.0.1:1", "http://127.0.0.1:1");
    assert_eq!(
        cat.models(false, "a/b").await.freshness,
        Freshness::Fallback
    );
}

#[tokio::test]
async fn a_malformed_list_counts_as_a_failure() {
    let eu = Server::sequence(vec![Resp::ok("{\"nope\":1}")]).await;
    let global = Server::sequence(vec![Resp::ok(fixture("zdr.json"))]).await;
    let cat = ModelCatalog::with_base_urls(&eu.url, &global.url);
    assert_eq!(cat.models(true, "a/b").await.freshness, Freshness::Fallback);
}

#[tokio::test]
#[ignore = "calls the public OpenRouter model lists"]
async fn live_public_lists() {
    let cat = ModelCatalog::new();
    let eu = cat.models(true, "x/y").await;
    assert_eq!(eu.freshness, Freshness::Fresh);
    assert!(!eu.models.is_empty());
    assert!(eu.models.iter().all(|m| m.eu_hosted && m.zero_retention));
    let all = cat.models(false, "x/y").await;
    assert!(all.models.len() >= eu.models.len());
}
