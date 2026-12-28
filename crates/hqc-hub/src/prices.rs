//! The API prices of models (SPEC §6 "Usage"): LiteLLM's table, loaded from
//! [`crate::Config::prices_url`] on the first report that needs it and kept in memory.
//!
//! - A table older than [`KEEP`] is still served while a new one loads in the background.
//! - A failed load is logged and not tried again for [`RETRY`]; without a table there are no
//!   prices.
//! - One load runs at a time.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{bail, Context};
use serde::Deserialize;
use serde_json::value::RawValue;
use tokio::time::Instant;

use crate::app::AppState;

/// LiteLLM's table: a JSON object, model name -> entry.
pub const PRICES_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";

const KEEP: Duration = Duration::from_secs(24 * 3600);
const RETRY: Duration = Duration::from_secs(600);
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_BYTES: usize = 16 * 1024 * 1024;

/// The prefixes the table puts before a model's name, by provider.
const PROVIDERS: [&str; 9] = [
    "anthropic",
    "openai",
    "gemini",
    "xai",
    "zai",
    "deepseek",
    "moonshot",
    "mistral",
    "openrouter",
];

/// One model's rates, USD per token, as an entry of the table has them.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Price {
    #[serde(rename = "input_cost_per_token")]
    pub input: f64,
    #[serde(rename = "output_cost_per_token")]
    pub output: f64,
    #[serde(rename = "cache_read_input_token_cost")]
    pub cache_read: Option<f64>,
    /// A write into the five-minute cache.
    #[serde(rename = "cache_creation_input_token_cost")]
    pub cache_write: Option<f64>,
    /// A write into the one-hour cache.
    #[serde(rename = "cache_creation_input_token_cost_above_1hr")]
    pub cache_write_1h: Option<f64>,
}

impl Price {
    /// No rate is below zero or above a dollar for a token.
    fn plausible(&self) -> bool {
        [
            Some(self.input),
            Some(self.output),
            self.cache_read,
            self.cache_write,
            self.cache_write_1h,
        ]
        .into_iter()
        .flatten()
        .all(|rate| (0.0..=1.0).contains(&rate))
    }

    /// The rates of the tokens of Claude Code's main agent alone, which writes the cache for an
    /// hour.
    pub fn of_main_agent(&self) -> Price {
        Price {
            cache_write: self.cache_write_1h.or(self.cache_write),
            ..*self
        }
    }
}

#[derive(Debug, Default)]
pub struct Table(HashMap<String, Price>);

impl Table {
    /// The table's entries that have an input and an output price and whose rates are plausible
    /// numbers. The other entries, and the fields that are not read, are not built in memory: the
    /// table is another's file, and nested values take a hundred times its size.
    fn parse(body: &[u8]) -> anyhow::Result<Self> {
        let entries: HashMap<String, &RawValue> =
            serde_json::from_slice(body).context("not a JSON object")?;
        Ok(Table(
            entries
                .into_iter()
                .filter_map(|(model, e)| {
                    let price: Price = serde_json::from_str(e.get()).ok()?;
                    price.plausible().then_some((model, price))
                })
                .collect(),
        ))
    }

    /// The price of `model` (a name without a `[…]` suffix): under its name as it is, else
    /// under a provider's prefix.
    pub fn price(&self, model: &str) -> Option<&Price> {
        self.0.get(model).or_else(|| {
            PROVIDERS
                .iter()
                .find_map(|p| self.0.get(&format!("{p}/{model}")))
        })
    }
}

/// The hub's copy of the table.
#[derive(Default)]
pub struct Prices {
    cache: Mutex<Cache>,
    /// Held by the load under way.
    loading: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Default)]
struct Cache {
    table: Option<(Arc<Table>, Instant)>,
    failed: Option<Instant>,
}

impl Prices {
    /// The table there is, and whether a load is due.
    fn state(&self) -> (Option<Arc<Table>>, bool) {
        let c = self.cache.lock().unwrap();
        let fresh = c.table.as_ref().is_some_and(|(_, at)| at.elapsed() < KEEP);
        let failed = c.failed.is_some_and(|at| at.elapsed() < RETRY);
        (c.table.as_ref().map(|(t, _)| t.clone()), !fresh && !failed)
    }
}

/// The price table; `None` when the hub has no URL for it or could not load one.
pub async fn table(app: &AppState) -> Option<Arc<Table>> {
    let url = app.config.prices_url.clone()?;
    let (table, due) = app.prices.state();
    if !due {
        return table;
    }
    let guard = match &table {
        // The old table serves while the load under way, this one or another's, runs.
        Some(_) => match app.prices.loading.clone().try_lock_owned() {
            Ok(guard) => guard,
            Err(_) => return table,
        },
        None => app.prices.loading.clone().lock_owned().await,
    };
    // A task of its own: a request that goes away does not abandon the load.
    let task = tokio::spawn({
        let app = app.clone();
        async move {
            let _guard = guard;
            // Another load may have ended while this one waited for the lock.
            if app.prices.state().1 {
                let loaded = fetch(&url).await;
                let mut c = app.prices.cache.lock().unwrap();
                match loaded {
                    Ok(t) => {
                        c.table = Some((Arc::new(t), Instant::now()));
                        c.failed = None;
                    }
                    Err(e) => {
                        tracing::warn!(error = %format!("{e:#}"), "model prices not loaded");
                        c.failed = Some(Instant::now());
                    }
                }
            }
        }
    });
    if table.is_some() {
        return table;
    }
    if let Err(e) = task.await {
        tracing::error!(error = %e, "loading model prices");
    }
    app.prices.state().0
}

async fn fetch(url: &str) -> anyhow::Result<Table> {
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut response = client.get(url).send().await?;
    if !response.status().is_success() {
        bail!("{url}: {}", response.status());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > MAX_BYTES {
            bail!("{url}: over {MAX_BYTES} bytes");
        }
        body.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || Table::parse(&body)).await?
}
