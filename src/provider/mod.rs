//! Abstracción intercambiable de proveedores de precios (`PriceProvider`) y registro
//! de implementaciones disponibles.

pub mod coingecko;

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use thiserror::Error;

use crate::domain::{Asset, AssetSearchResult, PriceQuote};

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("error de red al consultar {provider}: {source}")]
    Http {
        provider: String,
        #[source]
        source: reqwest::Error,
    },
    #[error(
        "límite de consultas alcanzado en {provider} (HTTP 429); intenta en unos minutos o configura una API Key gratuita en Ajustes"
    )]
    RateLimited { provider: String },
    #[error("{provider} respondió HTTP {status}: {body}")]
    UnexpectedStatus {
        provider: String,
        status: u16,
        body: String,
    },
    #[error("respuesta inválida de {provider}: {message}")]
    InvalidResponse { provider: String, message: String },
    #[error("endpoint inseguro rechazado para {0}: se requiere HTTPS")]
    InsecureEndpoint(String),
    #[error("respuesta de {provider} excede el límite máximo permitido ({max_bytes} bytes)")]
    ResponseTooLarge { provider: String, max_bytes: usize },
    #[error("proveedor de precios no registrado: {0}")]
    NotFound(String),
}

/// Contrato común para cualquier fuente externa de cotizaciones de criptomonedas.
///
/// Permite añadir futuros proveedores (por ejemplo `BinanceProvider` + tasa USD/CLP)
/// sin modificar el almacenamiento, el poller ni la interfaz gráfica.
pub trait PriceProvider: Send + Sync {
    /// Identificador estable del proveedor (ej. `"coingecko"`).
    fn name(&self) -> &str;

    /// Obtiene cotizaciones en CLP y USD para las monedas solicitadas.
    fn fetch_prices(&self, assets: &[Asset]) -> Result<HashMap<String, PriceQuote>, ProviderError>;

    /// Busca criptomonedas por nombre o símbolo en el catálogo del proveedor.
    fn search_assets(&self, query: &str) -> Result<Vec<AssetSearchResult>, ProviderError>;
}

/// Registro thread-safe de proveedores de precios disponibles en tiempo de ejecución.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    providers: Arc<RwLock<HashMap<String, Arc<dyn PriceProvider>>>>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, provider: Arc<dyn PriceProvider>) {
        if let Ok(mut guard) = self.providers.write() {
            guard.insert(provider.name().to_string(), provider);
        }
    }

    pub fn get(&self, name: &str) -> Result<Arc<dyn PriceProvider>, ProviderError> {
        let guard = self
            .providers
            .read()
            .map_err(|_| ProviderError::NotFound(name.to_string()))?;
        guard
            .get(name)
            .cloned()
            .ok_or_else(|| ProviderError::NotFound(name.to_string()))
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .providers
            .read()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default();
        names.sort();
        names
    }
}
