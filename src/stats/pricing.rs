use super::{Counts, Rate, fsutil};
use anyhow::{Result, ensure};
use chrono::{DateTime, Local, TimeDelta, Utc};
use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

const SOURCE_PAGE: &str = "https://github.com/BerriAI/litellm/blob/main/model_prices_and_context_window.json";
const SOURCE: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const MAX_USD: f64 = 1e9;
const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub(super) struct Catalog {
    fetched_at: DateTime<Utc>,
    models: BTreeMap<String, [Option<f64>; 4]>,
}

impl Catalog {
    fn copy_rate(&self, name: &str) -> Rate {
        let prices = self.models[name];
        Rate {
            prefix: name.into(), manual: true,
            usd: prices.map(Option::unwrap_or_default),
            catalog_missing: Some(prices.map(|v| v.is_none())),
        }
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        let entries: BTreeMap<String, Value> = serde_json::from_slice(bytes)?;
        let mut models = BTreeMap::new();
        let mut providers = BTreeSet::new();
        for (id, entry) in &entries {
            let Some(provider @ ("openai" | "anthropic" | "gemini")) = entry["litellm_provider"].as_str()
            else {
                continue;
            };
            if !matches!(entry["mode"].as_str(), Some("chat" | "responses")) {
                continue;
            }
            let name = model_name(id);
            if name.is_empty() || name.contains('/') {
                continue;
            }
            let usd = [
                "input_cost_per_token",
                "output_cost_per_token",
                "cache_read_input_token_cost",
                "cache_creation_input_token_cost",
            ]
            .map(|key| entry[key].as_f64().map(|v| v * 1e6).filter(|v| valid_price(*v)));
            let [Some(input), Some(output), ..] = usd else { continue };
            if input == 0. && output == 0. {
                continue;
            }
            providers.insert(provider);
            models.entry(name.to_owned()).or_insert(usd);
        }
        ensure!(providers.len() == 3, "incomplete public pricing catalog");
        Ok(Self { fetched_at: Utc::now(), models })
    }

    fn fetch(path: &Path) -> Result<Self> {
        let config = crate::quota::http_config().https_only(true).max_redirects(0).build();
        let mut response = ureq::Agent::new_with_config(config).get(SOURCE).call()?;
        ensure!(response.status().is_success(), "pricing catalog HTTP {}", response.status());
        let bytes = response.body_mut().with_config().limit(MAX_BYTES).read_to_vec()?;
        let catalog = Self::parse(&bytes)?;
        fsutil::atomic_write(path, &serde_json::to_vec(&catalog)?)?;
        Ok(catalog)
    }
}

fn model_name(id: &str) -> &str {
    let id = id.trim();
    match id.split_once('/') {
        Some(("openai" | "anthropic" | "gemini" | "google" | "models", name)) => name,
        _ => id,
    }
}

fn valid_price(value: f64) -> bool {
    (0.0..=MAX_USD).contains(&value)
}

pub(super) struct Pricing {
    path: PathBuf,
    catalog: Option<Catalog>,
    filter: String,
    in_flight: Option<mpsc::Receiver<Result<Catalog>>>,
    last_attempt: Option<Instant>,
    failed: bool,
}

impl Pricing {
    pub fn new(root: &Path) -> Self {
        let path = root.join("stats_prices.json");
        let catalog = fsutil::read(&path).ok().flatten().and_then(|bytes| {
            let catalog: Catalog = serde_json::from_slice(&bytes).ok()?;
            (!catalog.models.is_empty()
                && catalog.models.values().all(|usd| {
                    usd[0].is_some() && usd[1].is_some() && usd.iter().flatten().copied().all(valid_price)
                }))
            .then_some(catalog)
        });
        Self { path, catalog, filter: String::new(), in_flight: None, last_attempt: None, failed: false }
    }

    pub fn poll(&mut self, automatic: bool, ctx: &egui::Context) -> bool {
        if let Some(rx) = &self.in_flight {
            let success = match rx.try_recv() {
                Ok(Ok(catalog)) => {
                    self.catalog = Some(catalog);
                    true
                }
                Err(mpsc::TryRecvError::Empty) => return false,
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => false,
            };
            self.in_flight = None;
            self.failed = !success;
            return success;
        }
        if automatic
            && self.last_attempt.is_none_or(|at| at.elapsed() >= Duration::from_secs(3600))
            && self.catalog.as_ref().is_none_or(|c| {
                !(TimeDelta::zero()..TimeDelta::days(1)).contains(&(Utc::now() - c.fetched_at))
            })
        {
            self.refresh(ctx);
        }
        false
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        self.last_attempt = Some(Instant::now());
        self.failed = false;
        let path = self.path.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.in_flight = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(Catalog::fetch(&path));
            ctx.request_repaint();
        });
    }

    pub fn controls(&mut self, ui: &mut egui::Ui, automatic: &mut bool, rates: &mut Vec<Rate>) {
        use crate::i18n::t;
        ui.horizontal_wrapped(|ui| {
            crate::ui_theme::check(ui, automatic, t("stats.prices_auto"));
            if ui.add_enabled(self.in_flight.is_none(), crate::ui_theme::button_widget(t("stats.prices_fetch"))).clicked()
            {
                self.refresh(ui.ctx());
            }
            if self.in_flight.is_some() {
                crate::ui_theme::loading_state(ui);
            }
            ui.hyperlink_to(t("stats.prices_source"), SOURCE_PAGE);
        });
        if let Some(catalog) = &self.catalog {
            ui.small(tr!(
                "stats.prices_last",
                time = catalog.fetched_at.with_timezone(&Local).format("%Y-%m-%d %H:%M"),
                count = crate::numbers::integer(catalog.models.len())
            ));
            crate::ui_theme::section(ui, t("stats.catalog_edit"), t("stats.catalog_edit"), "", false, |ui| {
                ui.add(crate::ui_theme::input(ui, &mut self.filter).hint_text(t("ep.search")));
                let query = self.filter.trim().to_lowercase();
                egui::ScrollArea::vertical().max_height(160.).show(ui, |ui| {
                    for (name, prices) in &catalog.models {
                        if !name.to_lowercase().contains(&query) { continue; }
                        let exists = rates.iter().any(|r| r.catalog_missing.is_some() && r.prefix == *name);
                        let values = prices.map(|v| v.map_or_else(|| "—".into(), |p| crate::numbers::integer(p)));
                        if ui.add_enabled(!exists, crate::ui_theme::button_widget(format!("{name}   {}", values.join(" / ")))).clicked() {
                            rates.push(catalog.copy_rate(name));
                        }
                    }
                });
            });
        } else {
            ui.small(t("stats.prices_offline"));
        }
        if self.failed {
            ui.colored_label(ui.visuals().error_fg_color, t("stats.prices_failure"));
        }
    }

    pub fn price(&self, rates: &[Rate], model: &str, counts: Counts) -> Option<f64> {
        price(rates, self.catalog.as_ref(), model, counts)
    }
}

pub(super) fn price(rates: &[Rate], catalog: Option<&Catalog>, model: &str, counts: Counts) -> Option<f64> {
    let name = model_name(model);
    let exact = rates.iter().filter(|r| r.prefix == name).find_map(|r| {
        let missing = r.catalog_missing?;
        Some(std::array::from_fn(|i| (!missing[i]).then_some(r.usd[i])))
    });
    let matching = |manual| {
        rates
            .iter()
            .filter(|r| {
                let prefix = r.prefix.trim();
                r.catalog_missing.is_none() && !prefix.is_empty()
                    && (model.starts_with(prefix) || name.starts_with(prefix))
                    && r.is_manual() == manual
            })
            .max_by_key(|r| r.prefix.trim().len())
            .map(|r| r.usd.map(Some))
    };
    let usd = exact
        .or_else(|| matching(true))
        .or_else(|| catalog.and_then(|c| c.models.get(name).copied()))
        .or_else(|| matching(false))?;
    [counts.input, counts.output, counts.read, counts.write]
        .into_iter()
        .zip(usd)
        .filter(|(n, _)| *n > 0)
        .try_fold(0., |sum, (n, cost)| Some(sum + n as f64 * cost.filter(|v| valid_price(*v))? / 1e6))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::defaults;

    #[test]
    fn public_prices_override_legacy_defaults_but_not_manual_edits() {
        let catalog = Catalog::parse(br#"{
            "gpt-4o": {"mode":"chat","litellm_provider":"openai","input_cost_per_token":0.000005,"output_cost_per_token":0.000015,"cache_read_input_token_cost":0.000001},
            "claude-sonnet-4-6":{"mode":"chat","litellm_provider":"anthropic","input_cost_per_token":0.000003,"output_cost_per_token":0.000015},
            "gemini/gemini-2.5-pro":{"mode":"chat","litellm_provider":"gemini","input_cost_per_token":0.00000125,"output_cost_per_token":0.00001},
            "openrouter/private-model":{"mode":"chat","litellm_provider":"openrouter","input_cost_per_token":0.000001,"output_cost_per_token":0.000001}
        }"#).unwrap();
        let mut rates = defaults();
        let input = Counts { input: 1_000_000, ..Default::default() };
        assert_eq!(price(&rates, Some(&catalog), "openai/gpt-4o", input), Some(5.));
        assert_eq!(price(&rates, Some(&catalog), "models/gemini-2.5-pro", input), Some(1.25));
        assert_eq!(price(&rates, Some(&catalog), "gpt-4o-mini-2024", input), Some(0.15));
        assert_eq!(price(&rates, Some(&catalog), "openrouter/private-model", input), None);
        assert_eq!(price(&rates, Some(&catalog), "gpt-4o", Counts { write: 1, ..input }), None);
        let mut copy = catalog.copy_rate("gpt-4o");
        assert_eq!(copy.usd, [5., 15., 1., 0.]);
        copy.usd[0] = 4.;
        rates.push(serde_json::from_str(&serde_json::to_string(&copy).unwrap()).unwrap());
        assert_eq!(price(&rates, Some(&catalog), "openai/gpt-4o", input), Some(4.));
        assert_eq!(price(&rates, Some(&catalog), "gpt-4o", Counts { write: 1, ..input }), None);
        assert_eq!(price(&rates, Some(&catalog), "gpt-4o-mini", input), Some(0.15));
        rates.pop();
        assert_eq!(price(&rates, Some(&catalog), "gpt-4o", input), Some(5.));
        rates[0].manual = true;
        assert_eq!(price(&rates, Some(&catalog), "gpt-4o", input), Some(2.5));
        rates[0].manual = false;
        rates[0].usd[0] = 3.;
        assert_eq!(price(&rates, Some(&catalog), "gpt-4o", input), Some(3.));
        rates.push(Rate { prefix: "gpt-4o-mini".into(), usd: [0.1; 4], manual: true, catalog_missing: None });
        assert_eq!(price(&rates, Some(&catalog), "gpt-4o-mini-2024", input), Some(0.1));
        assert_eq!(price(&rates, None, "gpt-4o-mini-2024", input), Some(0.1));
        assert!(Catalog::parse(b"{}").is_err());
    }

    #[test]
    fn failed_refresh_keeps_the_cached_prices() {
        let dir = fsutil::TestDir::new();
        let catalog = Catalog {
            fetched_at: Utc::now() - TimeDelta::days(2),
            models: BTreeMap::from([("gpt-cached".into(), [Some(1.), Some(2.), None, None])]),
        };
        let bytes = serde_json::to_vec(&catalog).unwrap();
        fsutil::atomic_write(&dir.0.join("stats_prices.json"), &bytes).unwrap();
        let ctx = egui::Context::default();
        let mut pricing = Pricing::new(&dir.0);
        assert!(!pricing.poll(false, &ctx));
        assert!(pricing.in_flight.is_none());

        let (tx, rx) = mpsc::channel();
        pricing.in_flight = Some(rx);
        tx.send(Err(anyhow::anyhow!("test failure"))).unwrap();
        assert!(!pricing.poll(false, &ctx));
        assert!(pricing.failed);
        assert_eq!(fsutil::read(&pricing.path).unwrap().unwrap(), bytes);
        assert_eq!(
            pricing.price(&[], "gpt-cached", Counts { input: 1_000_000, ..Default::default() }),
            Some(1.)
        );
    }
}
