//! Implementación de [`PriceProvider`] sobre la API REST v3 de CoinGecko.
//!
//! Consulta precios directamente en `CLP` y `USD` en una sola petición por ciclo
//! (`/simple/price`) y soporta búsqueda de monedas (`/search`) y API Key Demo opcional.

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::Duration;

use chrono::Utc;
use reqwest::StatusCode;
use reqwest::blocking::Client;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::domain::{Asset, AssetSearchResult, PriceQuote};
use crate::provider::{PriceProvider, ProviderError};

/// Endpoint público por defecto de CoinGecko v3.
pub const DEFAULT_COINGECKO_BASE_URL: &str = "https://api.coingecko.com/api/v3";
/// Nombre registrado del proveedor.
pub const PROVIDER_COINGECKO: &str = "coingecko";

/// Cliente CoinGecko thread-safe con URL base y API Key configurables en tiempo de ejecución.
pub struct CoinGeckoProvider {
    base_url: RwLock<String>,
    api_key: RwLock<String>,
    client: Client,
}

impl CoinGeckoProvider {
    /// Crea un nuevo proveedor CoinGecko con timeout HTTP conservador (15 s).
    pub fn new(api_key: impl Into<String>) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent("CryptoSeguimiento/0.1")
            .build()
            .unwrap_or_else(|_| Client::new());

        Self {
            base_url: RwLock::new(DEFAULT_COINGECKO_BASE_URL.to_string()),
            api_key: RwLock::new(api_key.into().trim().to_string()),
            client,
        }
    }

    /// Sobrescribe la URL base (utilizado en pruebas contra servidor HTTP local).
    pub fn set_base_url(&self, base_url: impl Into<String>) {
        if let Ok(mut guard) = self.base_url.write() {
            *guard = base_url.into().trim_end_matches('/').to_string();
        }
    }

    /// Actualiza la API Key gratuita (Demo) de CoinGecko sin reiniciar la app.
    pub fn set_api_key(&self, api_key: impl Into<String>) {
        if let Ok(mut guard) = self.api_key.write() {
            *guard = api_key.into().trim().to_string();
        }
    }

    fn current_base_url(&self) -> String {
        self.base_url
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| DEFAULT_COINGECKO_BASE_URL.to_string())
    }

    fn current_api_key(&self) -> String {
        self.api_key.read().map(|g| g.clone()).unwrap_or_default()
    }
}

#[derive(Debug, Deserialize)]
struct SimplePriceEntry {
    clp: Option<f64>,
    usd: Option<f64>,
    clp_24h_change: Option<f64>,
    usd_24h_change: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    coins: Vec<SearchCoinItem>,
}

#[derive(Debug, Deserialize)]
struct SearchCoinItem {
    id: String,
    name: String,
    symbol: String,
    market_cap_rank: Option<u32>,
}

impl PriceProvider for CoinGeckoProvider {
    fn name(&self) -> &str {
        PROVIDER_COINGECKO
    }

    fn fetch_prices(&self, assets: &[Asset]) -> Result<HashMap<String, PriceQuote>, ProviderError> {
        let ids: Vec<String> = assets
            .iter()
            .map(|a| a.id.trim().to_lowercase())
            .filter(|id| !id.is_empty())
            .collect();

        if ids.is_empty() {
            return Ok(HashMap::new());
        }

        let url = format!("{}/simple/price", self.current_base_url());
        let mut req = self.client.get(&url).query(&[
            ("ids", ids.join(",")),
            ("vs_currencies", "clp,usd".to_string()),
            ("include_24hr_change", "true".to_string()),
        ]);

        let api_key = self.current_api_key();
        if !api_key.is_empty() {
            req = req.header("x-cg-demo-api-key", api_key);
        }

        let resp = req.send().map_err(|source| ProviderError::Http {
            provider: PROVIDER_COINGECKO.to_string(),
            source,
        })?;

        if resp.status() == StatusCode::TOO_MANY_REQUESTS {
            return Err(ProviderError::RateLimited {
                provider: PROVIDER_COINGECKO.to_string(),
            });
        }
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let body = resp.text().unwrap_or_default();
            return Err(ProviderError::UnexpectedStatus {
                provider: PROVIDER_COINGECKO.to_string(),
                status,
                body: body.chars().take(240).collect(),
            });
        }

        let payload: HashMap<String, SimplePriceEntry> =
            resp.json().map_err(|err| ProviderError::InvalidResponse {
                provider: PROVIDER_COINGECKO.to_string(),
                message: err.to_string(),
            })?;

        let now = Utc::now();
        let mut out = HashMap::with_capacity(payload.len());
        for (asset_id, item) in payload {
            let price_clp = f64_to_decimal(item.clp.unwrap_or(0.0));
            let price_usd = f64_to_decimal(item.usd.unwrap_or(0.0));
            if price_clp <= Decimal::ZERO && price_usd <= Decimal::ZERO {
                continue;
            }
            let change = item.clp_24h_change.or(item.usd_24h_change).unwrap_or(0.0);
            let clean_id = asset_id.to_lowercase();
            out.insert(
                clean_id.clone(),
                PriceQuote {
                    asset_id: clean_id,
                    price_clp,
                    price_usd,
                    change_24h_pct: f64_to_decimal(change),
                    provider: PROVIDER_COINGECKO.to_string(),
                    fetched_at: now,
                },
            );
        }

        Ok(out)
    }

    fn search_assets(&self, query: &str) -> Result<Vec<AssetSearchResult>, ProviderError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }

        let url = format!("{}/search", self.current_base_url());
        let mut req = self.client.get(&url).query(&[("query", trimmed)]);

        let api_key = self.current_api_key();
        if !api_key.is_empty() {
            req = req.header("x-cg-demo-api-key", api_key);
        }

        let resp = req.send().map_err(|source| ProviderError::Http {
            provider: PROVIDER_COINGECKO.to_string(),
            source,
        })?;

        if resp.status() == StatusCode::TOO_MANY_REQUESTS {
            return Err(ProviderError::RateLimited {
                provider: PROVIDER_COINGECKO.to_string(),
            });
        }
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let body = resp.text().unwrap_or_default();
            return Err(ProviderError::UnexpectedStatus {
                provider: PROVIDER_COINGECKO.to_string(),
                status,
                body: body.chars().take(240).collect(),
            });
        }

        let parsed: SearchResponse = resp.json().map_err(|err| ProviderError::InvalidResponse {
            provider: PROVIDER_COINGECKO.to_string(),
            message: err.to_string(),
        })?;

        Ok(parsed
            .coins
            .into_iter()
            .take(15)
            .map(|c| AssetSearchResult {
                id: c.id.to_lowercase(),
                symbol: c.symbol.to_uppercase(),
                name: c.name,
                market_cap_rank: c.market_cap_rank,
            })
            .collect())
    }
}

fn f64_to_decimal(v: f64) -> Decimal {
    if !v.is_finite() {
        return Decimal::ZERO;
    }
    Decimal::from_f64_retain(v)
        .map(|d| d.round_dp(8).normalize())
        .unwrap_or(Decimal::ZERO)
}
