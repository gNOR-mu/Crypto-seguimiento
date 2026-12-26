//! Modelos de dominio puros, tipos de valor y utilidades de formateo compartidas
//! entre las capas de almacenamiento, proveedores, lógica de negocio e interfaz.

pub mod format;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Tipo de operación registrada en el portafolio del usuario.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TransactionType {
    Buy,
    Sell,
}

impl TransactionType {
    /// Representación canónica usada en SQLite y CSV.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Buy => "BUY",
            Self::Sell => "SELL",
        }
    }

    /// Etiqueta legible en español para la interfaz gráfica.
    pub fn label_es(&self) -> &'static str {
        match self {
            Self::Buy => "Compra",
            Self::Sell => "Venta",
        }
    }
}

impl FromStr for TransactionType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_uppercase().as_str() {
            "BUY" | "COMPRA" => Ok(Self::Buy),
            "SELL" | "VENTA" => Ok(Self::Sell),
            other => Err(format!("tipo de transacción inválido: {other}")),
        }
    }
}

/// Moneda en la que se evalúa un umbral de alerta o una simulación.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Currency {
    Clp,
    Usd,
}

impl Currency {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Clp => "CLP",
            Self::Usd => "USD",
        }
    }
}

impl FromStr for Currency {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_uppercase().as_str() {
            "CLP" => Ok(Self::Clp),
            "USD" => Ok(Self::Usd),
            other => Err(format!("moneda inválida: {other}")),
        }
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Tipo de condición evaluada por una regla de alerta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RuleType {
    PriceAbove,
    PriceBelow,
    PctChangeUp,
    PctChangeDown,
    PctChangeAbs,
}

impl RuleType {
    pub const ALL: [RuleType; 5] = [
        RuleType::PriceAbove,
        RuleType::PriceBelow,
        RuleType::PctChangeUp,
        RuleType::PctChangeDown,
        RuleType::PctChangeAbs,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PriceAbove => "PRICE_ABOVE",
            Self::PriceBelow => "PRICE_BELOW",
            Self::PctChangeUp => "PCT_CHANGE_UP",
            Self::PctChangeDown => "PCT_CHANGE_DOWN",
            Self::PctChangeAbs => "PCT_CHANGE_ABS",
        }
    }

    pub fn label_es(&self) -> &'static str {
        match self {
            Self::PriceAbove => "Precio sube sobre",
            Self::PriceBelow => "Precio baja de",
            Self::PctChangeUp => "Variación +% sobre referencia",
            Self::PctChangeDown => "Variación -% bajo referencia",
            Self::PctChangeAbs => "Variación ±% respecto a referencia",
        }
    }

    /// Indica si la regla requiere un precio de referencia base para calcular porcentaje.
    pub fn is_percentage(&self) -> bool {
        matches!(
            self,
            Self::PctChangeUp | Self::PctChangeDown | Self::PctChangeAbs
        )
    }
}

impl FromStr for RuleType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_uppercase().as_str() {
            "PRICE_ABOVE" => Ok(Self::PriceAbove),
            "PRICE_BELOW" => Ok(Self::PriceBelow),
            "PCT_CHANGE_UP" => Ok(Self::PctChangeUp),
            "PCT_CHANGE_DOWN" => Ok(Self::PctChangeDown),
            "PCT_CHANGE_ABS" => Ok(Self::PctChangeAbs),
            other => Err(format!("tipo de regla inválido: {other}")),
        }
    }
}

/// Origen del precio base para reglas porcentuales.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReferenceMode {
    Manual,
    AvgBuyPrice,
}

impl ReferenceMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Manual => "MANUAL",
            Self::AvgBuyPrice => "AVG_BUY_PRICE",
        }
    }

    pub fn label_es(&self) -> &'static str {
        match self {
            Self::Manual => "Precio de referencia manual",
            Self::AvgBuyPrice => "Mi precio promedio de compra (DCA)",
        }
    }
}

impl FromStr for ReferenceMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_uppercase().as_str() {
            "MANUAL" => Ok(Self::Manual),
            "AVG_BUY_PRICE" => Ok(Self::AvgBuyPrice),
            other => Err(format!("modo de referencia inválido: {other}")),
        }
    }
}

/// Criptomoneda seguida por la aplicación.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub id: String,
    pub symbol: String,
    pub name: String,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
}

/// Cotización puntual obtenida desde un proveedor externo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceQuote {
    pub asset_id: String,
    pub price_clp: Decimal,
    pub price_usd: Decimal,
    pub change_24h_pct: Decimal,
    pub provider: String,
    pub fetched_at: DateTime<Utc>,
}

/// Registro histórico persistido de una cotización.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceSnapshot {
    pub id: i64,
    pub asset_id: String,
    pub price_clp: Decimal,
    pub price_usd: Decimal,
    pub change_24h_pct: Decimal,
    pub provider: String,
    pub fetched_at: DateTime<Utc>,
}

/// Movimiento de compra o venta ingresado por el usuario.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transaction {
    pub id: i64,
    pub asset_id: String,
    #[serde(default)]
    pub symbol: String,
    pub tx_type: TransactionType,
    pub quantity: Decimal,
    pub unit_price_clp: Decimal,
    pub unit_price_usd: Decimal,
    pub total_clp: Decimal,
    pub fee_clp: Decimal,
    pub usd_clp_rate: Decimal,
    pub notes: String,
    pub occurred_at: DateTime<Utc>,
    #[serde(default = "Utc::now")]
    pub created_at: DateTime<Utc>,
}

/// Regla configurable de alerta de precio o variación porcentual.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertRule {
    pub id: i64,
    pub asset_id: String,
    pub name: String,
    pub rule_type: RuleType,
    pub currency: Currency,
    pub reference_mode: ReferenceMode,
    pub reference_price: Decimal,
    pub threshold_value: Decimal,
    pub cooldown_minutes: i64,
    pub one_shot: bool,
    pub enabled: bool,
    pub last_triggered_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Registro histórico de una alerta disparada.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertEvent {
    pub id: i64,
    pub rule_id: i64,
    pub asset_id: String,
    pub triggered_price_clp: Decimal,
    pub triggered_price_usd: Decimal,
    pub message: String,
    pub triggered_at: DateTime<Utc>,
}

/// Límites permitidos para el porcentaje de tamaño de fuente / escala de interfaz.
pub const MIN_UI_SCALE_PCT: u16 = 80;
pub const MAX_UI_SCALE_PCT: u16 = 200;

/// Preferencias persistentes del usuario (libre de secretos en texto plano).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub poll_interval_minutes: u64,
    pub provider_name: String,
    pub autostart_windows: bool,
    pub minimize_to_tray: bool,
    pub alerts_paused: bool,
    pub ui_scale_pct: u16,
    /// Minutos de inactividad para auto-bloqueo cuando la bóveda usa contraseña maestra (`0` = desactivado).
    pub auto_lock_minutes: u64,
}

impl Settings {
    /// Retorna el factor de zoom de `egui` acotado al rango válido (`0.80` – `2.00`).
    pub fn ui_scale_factor(&self) -> f32 {
        f32::from(self.ui_scale_pct.clamp(MIN_UI_SCALE_PCT, MAX_UI_SCALE_PCT)) / 100.0
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            poll_interval_minutes: 10,
            provider_name: "coingecko".to_string(),
            autostart_windows: false,
            minimize_to_tray: true,
            alerts_paused: false,
            ui_scale_pct: 100,
            auto_lock_minutes: 15,
        }
    }
}

/// Resultado de búsqueda de criptomonedas en un proveedor externo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetSearchResult {
    pub id: String,
    pub symbol: String,
    pub name: String,
    pub market_cap_rank: Option<u32>,
}

/// Posición calculada para un activo individual usando Costo Promedio Ponderado (DCA).
#[derive(Debug, Clone, PartialEq)]
pub struct AssetPosition {
    pub asset: Asset,
    pub holdings: Decimal,
    pub avg_cost_clp: Decimal,
    pub avg_cost_usd: Decimal,
    pub total_invested_clp: Decimal,
    pub current_price_clp: Decimal,
    pub current_price_usd: Decimal,
    pub current_value_clp: Decimal,
    pub current_value_usd: Decimal,
    pub unrealized_pnl_clp: Decimal,
    pub unrealized_pnl_pct: Decimal,
    pub realized_pnl_clp: Decimal,
    pub break_even_clp: Decimal,
    pub break_even_usd: Decimal,
    pub change_24h_pct: Decimal,
    pub has_price: bool,
    pub last_updated_at: Option<DateTime<Utc>>,
    pub total_bought_qty: Decimal,
    pub total_sold_qty: Decimal,
    pub total_fees_clp: Decimal,
    pub oversold_warning: bool,
}

/// Resumen agregado de todo el portafolio del usuario.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PortfolioSummary {
    pub positions: Vec<AssetPosition>,
    pub total_invested_clp: Decimal,
    pub total_current_value_clp: Decimal,
    pub total_current_value_usd: Decimal,
    pub total_unrealized_pnl_clp: Decimal,
    pub total_unrealized_pnl_pct: Decimal,
    pub total_realized_pnl_clp: Decimal,
    pub total_net_pnl_clp: Decimal,
}

/// Parámetros de entrada para el simulador de venta ("¿qué pasa si vendo a X?").
#[derive(Debug, Clone, PartialEq)]
pub struct SaleSimulationInput {
    pub asset_id: String,
    pub quantity_to_sell: Decimal,
    pub target_price: Decimal,
    pub price_currency: Currency,
    pub usd_clp_rate: Decimal,
    pub fee_percent: Decimal,
    pub fee_fixed_clp: Decimal,
}

/// Resultado proyectado de una venta simulada en CLP.
#[derive(Debug, Clone, PartialEq)]
pub struct SaleSimulationResult {
    pub asset_id: String,
    pub quantity_to_sell: Decimal,
    pub effective_price_clp: Decimal,
    pub gross_proceeds_clp: Decimal,
    pub estimated_fee_clp: Decimal,
    pub net_proceeds_clp: Decimal,
    pub proportional_cost_clp: Decimal,
    pub net_profit_clp: Decimal,
    pub net_profit_pct: Decimal,
    pub remaining_holdings: Decimal,
    pub exceeds_holdings: bool,
}

/// Simulación de venta guardada en el historial para comparar escenarios por criptomoneda.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedSimulation {
    pub id: i64,
    pub asset_id: String,
    pub symbol: String,
    pub quantity_to_sell: Decimal,
    pub target_price: Decimal,
    pub price_currency: Currency,
    pub effective_price_clp: Decimal,
    pub fee_percent: Decimal,
    pub fee_fixed_clp: Decimal,
    pub gross_proceeds_clp: Decimal,
    pub estimated_fee_clp: Decimal,
    pub net_proceeds_clp: Decimal,
    pub proportional_cost_clp: Decimal,
    pub net_profit_clp: Decimal,
    pub net_profit_pct: Decimal,
    pub remaining_holdings: Decimal,
    pub created_at: DateTime<Utc>,
}
