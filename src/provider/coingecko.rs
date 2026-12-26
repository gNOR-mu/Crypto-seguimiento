//! Implementación de [`PriceProvider`] sobre la API REST v3 de CoinGecko.
//!
//! Endurecida con HTTPS obligatorio, TLS 1.2+, límites estrictos de redirecciones
//! y tamaño máximo de respuesta, validación de IDs/cotizaciones y secreto en memoria
//! con [`SecretString`] (redactado en `Debug`).

use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::sync::RwLock;
use std::time::Duration;

use chrono::Utc;
use reqwest::StatusCode;
use reqwest::Url;
use reqwest::blocking::{Client, Response};
use reqwest::redirect::Policy;
use rust_decimal::Decimal;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::domain::{Asset, AssetSearchResult, PriceQuote};
use crate::provider::{PriceProvider, ProviderError};

/// Endpoint público por defecto de CoinGecko v3.
pub const DEFAULT_COINGECKO_BASE_URL: &str = "https://api.coingecko.com/api/v3";
/// Nombre registrado del proveedor.
pub const PROVIDER_COINGECKO: &str = "coingecko";
/// Límite máximo de lectura por respuesta HTTP (2 MiB) para mitigar DoS por memoria.
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// Límite superior conservador para validar precios reportados.
const MAX_VALID_PRICE: f64 = 1e15;

/// Cliente CoinGecko thread-safe con URL base y API Key protegida en memoria.
pub struct CoinGeckoProvider {
    base_url: RwLock<String>,
    api_key: RwLock<Option<SecretString>>,
    client: Client,
}

impl fmt::Debug for CoinGeckoProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoinGeckoProvider")
            .field("base_url", &self.current_base_url())
            .field(
                "api_key",
                &if self.has_api_key() {
                    "[REDACTED]"
                } else {
                    "<unset>"
                },
            )
            .finish()
    }
}

impl CoinGeckoProvider {
    /// Crea un nuevo proveedor CoinGecko con HTTPS obligatorio y TLS 1.2+.
    pub fn new(api_key: Option<SecretString>) -> Self {
        let client = build_client(true);
        Self {
            base_url: RwLock::new(DEFAULT_COINGECKO_BASE_URL.to_string()),
            api_key: RwLock::new(sanitize_api_key(api_key)),
            client,
        }
    }

    /// Constructor exclusivo para servidores locales de prueba en loopback (`127.0.0.1`, `localhost`, `::1`).
    /// Rechaza cualquier otro host que no utilice HTTPS.
    pub fn new_for_local_test(
        base_url: impl Into<String>,
        api_key: Option<SecretString>,
    ) -> Result<Self, ProviderError> {
        let raw = base_url.into();
        let trimmed = raw.trim().trim_end_matches('/');
        let parsed = Url::parse(trimmed).map_err(|e| ProviderError::InvalidResponse {
            provider: PROVIDER_COINGECKO.to_string(),
            message: format!("URL inválida: {e}"),
        })?;

        let is_https = parsed.scheme() == "https";
        let is_loopback_http = parsed.scheme() == "http"
            && matches!(
                parsed.host_str(),
                Some("127.0.0.1") | Some("localhost") | Some("::1") | Some("[::1]")
            );

        if !is_https && !is_loopback_http {
            return Err(ProviderError::InsecureEndpoint(trimmed.to_string()));
        }

        let client = build_client(!is_loopback_http);
        Ok(Self {
            base_url: RwLock::new(trimmed.to_string()),
            api_key: RwLock::new(sanitize_api_key(api_key)),
            client,
        })
    }

    /// Actualiza la URL base exigiendo estrictamente esquema `https://`.
    pub fn set_base_url(&self, base_url: impl Into<String>) -> Result<(), ProviderError> {
        let raw = base_url.into();
        let trimmed = raw.trim().trim_end_matches('/');
        let parsed = Url::parse(trimmed).map_err(|e| ProviderError::InvalidResponse {
            provider: PROVIDER_COINGECKO.to_string(),
            message: format!("URL inválida: {e}"),
        })?;
        if parsed.scheme() != "https" || parsed.host_str().is_none() {
            return Err(ProviderError::InsecureEndpoint(trimmed.to_string()));
        }
        if let Ok(mut guard) = self.base_url.write() {
            *guard = trimmed.to_string();
        }
        Ok(())
    }

    /// Actualiza o elimina la API Key gratuita (Demo) de CoinGecko en tiempo de ejecución.
    pub fn set_api_key(&self, api_key: Option<SecretString>) {
        if let Ok(mut guard) = self.api_key.write() {
            *guard = sanitize_api_key(api_key);
        }
    }

    /// Borra la API Key actualmente cargada en memoria.
    pub fn clear_api_key(&self) {
        if let Ok(mut guard) = self.api_key.write() {
            *guard = None;
        }
    }

    /// Indica si hay una API Key configurada en memoria sin exponer su valor.
    pub fn has_api_key(&self) -> bool {
        self.api_key.read().map(|g| g.is_some()).unwrap_or(false)
    }

    fn current_base_url(&self) -> String {
        self.base_url
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| DEFAULT_COINGECKO_BASE_URL.to_string())
    }

    fn current_api_key(&self) -> Option<SecretString> {
        self.api_key.read().ok().and_then(|g| g.clone())
    }
}

fn build_client(https_only: bool) -> Client {
    Client::builder()
        .https_only(https_only)
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .redirect(Policy::limited(3))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .user_agent("CryptoSeguimiento/0.1")
        .build()
        .expect("no se pudo inicializar el cliente HTTP TLS")
}

fn sanitize_api_key(api_key: Option<SecretString>) -> Option<SecretString> {
    api_key.and_then(|secret| {
        let trimmed = secret.expose_secret().trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(SecretString::from(trimmed.to_string()))
        }
    })
}

fn is_valid_asset_id(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn read_bounded_json<T: DeserializeOwned>(resp: Response) -> Result<T, ProviderError> {
    let mut body = Vec::new();
    resp.take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut body)
        .map_err(|err| ProviderError::InvalidResponse {
            provider: PROVIDER_COINGECKO.to_string(),
            message: format!("error al leer cuerpo HTTP: {err}"),
        })?;
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(ProviderError::ResponseTooLarge {
            provider: PROVIDER_COINGECKO.to_string(),
            max_bytes: MAX_RESPONSE_BYTES,
        });
    }
    serde_json::from_slice(&body).map_err(|err| ProviderError::InvalidResponse {
        provider: PROVIDER_COINGECKO.to_string(),
        message: err.to_string(),
    })
}

fn read_bounded_error_snippet(resp: Response) -> String {
    let mut snippet = Vec::new();
    let _ = resp.take(512).read_to_end(&mut snippet);
    String::from_utf8_lossy(&snippet)
        .chars()
        .take(240)
        .collect()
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
            .filter(|id| is_valid_asset_id(id))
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

        if let Some(api_key) = self.current_api_key() {
            req = req.header("x-cg-demo-api-key", api_key.expose_secret());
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
            let body = read_bounded_error_snippet(resp);
            return Err(ProviderError::UnexpectedStatus {
                provider: PROVIDER_COINGECKO.to_string(),
                status,
                body,
            });
        }

        let payload: HashMap<String, SimplePriceEntry> = read_bounded_json(resp)?;

        let now = Utc::now();
        let mut out = HashMap::with_capacity(payload.len());
        for (asset_id, item) in payload {
            let clean_id = asset_id.to_lowercase();
            if !is_valid_asset_id(&clean_id) {
                continue;
            }
            let price_clp = sanitize_price(item.clp);
            let price_usd = sanitize_price(item.usd);
            if price_clp <= Decimal::ZERO && price_usd <= Decimal::ZERO {
                continue;
            }
            let change = sanitize_pct_change(item.clp_24h_change.or(item.usd_24h_change));
            out.insert(
                clean_id.clone(),
                PriceQuote {
                    asset_id: clean_id,
                    price_clp,
                    price_usd,
                    change_24h_pct: change,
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

        if let Some(api_key) = self.current_api_key() {
            req = req.header("x-cg-demo-api-key", api_key.expose_secret());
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
            let body = read_bounded_error_snippet(resp);
            return Err(ProviderError::UnexpectedStatus {
                provider: PROVIDER_COINGECKO.to_string(),
                status,
                body,
            });
        }

        let parsed: SearchResponse = read_bounded_json(resp)?;

        Ok(parsed
            .coins
            .into_iter()
            .filter(|c| is_valid_asset_id(&c.id.to_lowercase()))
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

fn sanitize_price(raw: Option<f64>) -> Decimal {
    match raw {
        Some(v) if v.is_finite() && v > 0.0 && v <= MAX_VALID_PRICE => f64_to_decimal(v),
        _ => Decimal::ZERO,
    }
}

fn sanitize_pct_change(raw: Option<f64>) -> Decimal {
    match raw {
        Some(v) if v.is_finite() && (-100.0..=1_000_000.0).contains(&v) => f64_to_decimal(v),
        _ => Decimal::ZERO,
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
