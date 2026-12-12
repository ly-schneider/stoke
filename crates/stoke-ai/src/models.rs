use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use stoke_core::AiModel;

use crate::client::{EU_BASE_URL, GLOBAL_BASE_URL};
use crate::types::{Freshness, ModelList};

const CACHE_TTL: Duration = Duration::from_secs(60 * 60);

#[derive(Deserialize)]
struct Listing<T> {
    data: Vec<T>,
}

#[derive(Deserialize)]
struct ListedModel {
    id: String,
    #[serde(default)]
    canonical_slug: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    architecture: Option<Architecture>,
    #[serde(default)]
    supported_parameters: Vec<String>,
    #[serde(default)]
    reasoning: Option<ReasoningInfo>,
}

#[derive(Deserialize)]
struct Architecture {
    #[serde(default)]
    output_modalities: Vec<String>,
}

#[derive(Deserialize)]
struct ReasoningInfo {
    #[serde(default)]
    mandatory: bool,
}

#[derive(Deserialize)]
struct ZdrEndpoint {
    model_id: String,
    #[serde(default)]
    safety_retention: Option<bool>,
    #[serde(default)]
    status: Option<i64>,
}

/// Public lists, no key. Holds the cache, so keep one for the life of the app.
#[derive(Debug)]
pub struct ModelCatalog {
    http: reqwest::Client,
    eu_base: String,
    global_base: String,
    ttl: Duration,
    cache: Mutex<HashMap<bool, (Instant, Vec<AiModel>)>>,
}

impl ModelCatalog {
    pub fn new() -> Self {
        Self::with_base_urls(EU_BASE_URL, GLOBAL_BASE_URL)
    }

    pub fn with_base_urls(eu: impl Into<String>, global: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .user_agent("Stoke")
            .build()
            .unwrap_or_default();
        ModelCatalog {
            http,
            eu_base: eu.into(),
            global_base: global.into(),
            ttl: CACHE_TTL,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// Models with a zero-retention endpoint that produce text and support structured outputs.
    /// With `eu_only` only the EU region's models are listed and `eu_hosted` is true for all of
    /// them; otherwise it is false everywhere. On a network failure the last good list is
    /// returned, or just `configured_model` with both flags false when there is none.
    pub async fn models(&self, eu_only: bool, configured_model: &str) -> ModelList {
        if let Some(models) = self.cached(eu_only, true) {
            return ModelList {
                models,
                freshness: Freshness::Fresh,
            };
        }
        match self.fetch(eu_only).await {
            Some(models) => {
                if let Ok(mut c) = self.cache.lock() {
                    c.insert(eu_only, (Instant::now(), models.clone()));
                }
                ModelList {
                    models,
                    freshness: Freshness::Fresh,
                }
            }
            None => match self.cached(eu_only, false) {
                Some(models) => ModelList {
                    models,
                    freshness: Freshness::Stale,
                },
                None => ModelList {
                    models: vec![AiModel {
                        id: configured_model.to_owned(),
                        name: configured_model.to_owned(),
                        eu_hosted: false,
                        zero_retention: false,
                    }],
                    freshness: Freshness::Fallback,
                },
            },
        }
    }

    fn cached(&self, eu_only: bool, fresh_only: bool) -> Option<Vec<AiModel>> {
        let c = self.cache.lock().ok()?;
        let (at, models) = c.get(&eu_only)?;
        (!fresh_only || at.elapsed() < self.ttl).then(|| models.clone())
    }

    async fn fetch(&self, eu_only: bool) -> Option<Vec<AiModel>> {
        let base = if eu_only {
            &self.eu_base
        } else {
            &self.global_base
        };
        let models_url = format!("{base}/models");
        let zdr_url = format!("{}/endpoints/zdr", self.global_base);
        let (models, zdr) = tokio::join!(
            self.get::<ListedModel>(&models_url),
            self.get::<ZdrEndpoint>(&zdr_url)
        );
        Some(merge(models?, zdr?, eu_only))
    }

    async fn get<T: for<'de> Deserialize<'de>>(&self, url: &str) -> Option<Vec<T>> {
        let resp = self.http.get(url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.json::<Listing<T>>().await.ok().map(|l| l.data)
    }
}

impl Default for ModelCatalog {
    fn default() -> Self {
        Self::new()
    }
}

fn merge(models: Vec<ListedModel>, endpoints: Vec<ZdrEndpoint>, eu_only: bool) -> Vec<AiModel> {
    // A negative status marks an endpoint that is down or degraded.
    let zero_retention: HashSet<String> = endpoints
        .into_iter()
        .filter(|e| e.safety_retention == Some(false) && e.status.is_none_or(|s| s >= 0))
        .map(|e| e.model_id)
        .collect();
    let mut out: Vec<AiModel> = models
        .into_iter()
        .filter(|m| {
            m.architecture
                .as_ref()
                .is_some_and(|a| a.output_modalities.iter().any(|o| o == "text"))
                && m.supported_parameters
                    .iter()
                    .any(|p| p == "structured_outputs")
                && !m.reasoning.as_ref().is_some_and(|r| r.mandatory)
                && (zero_retention.contains(&m.id)
                    || m.canonical_slug
                        .as_ref()
                        .is_some_and(|s| zero_retention.contains(s)))
        })
        .map(|m| AiModel {
            name: m
                .name
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| m.id.clone()),
            id: m.id,
            eu_hosted: eu_only,
            zero_retention: true,
        })
        .collect();
    out.sort_by_key(|m| m.name.to_lowercase());
    out
}
