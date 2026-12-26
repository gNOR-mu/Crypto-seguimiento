//! Capa de persistencia local sobre SQLite embebido (`rusqlite` con feature `bundled`).
//!
//! Mantiene un único archivo local en `%APPDATA%\CryptoSeguimiento\data.db` (en Windows),
//! protegido por un `Mutex<Connection>` para acceso seguro desde la UI y el hilo del poller.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use directories::ProjectDirs;
use rusqlite::{Connection, OptionalExtension, params};
use rust_decimal::Decimal;
use thiserror::Error;

use crate::domain::{
    AlertEvent, AlertRule, Asset, Currency, PriceQuote, PriceSnapshot, ReferenceMode, RuleType,
    Settings, Transaction, TransactionType,
};

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("error de SQLite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("error de sistema de archivos: {0}")]
    Io(#[from] std::io::Error),
    #[error("datos inválidos: {0}")]
    Validation(String),
    #[error("el lock interno de la base de datos fue envenenado")]
    LockPoisoned,
}

/// Repositorio principal respaldado por SQLite y clonable de forma segura entre hilos.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    /// Resuelve la ruta estándar por usuario para `data.db`.
    /// En Windows corresponde a `%APPDATA%\CryptoSeguimiento\data.db`.
    pub fn default_db_path() -> Result<PathBuf, StorageError> {
        let dir =
            if let Some(proj) = ProjectDirs::from("cl", "CryptoSeguimiento", "CryptoSeguimiento") {
                proj.data_dir().to_path_buf()
            } else {
                std::env::current_dir()?.join("data")
            };
        std::fs::create_dir_all(&dir)?;
        Ok(dir.join("data.db"))
    }

    /// Abre o crea la base de datos en la ruta indicada, aplica pragmas, migraciones y semilla inicial.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, StorageError> {
        if let Some(parent) = path.as_ref().parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// Crea una base de datos SQLite en memoria aislada para pruebas unitarias.
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, StorageError> {
        conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            PRAGMA journal_mode = WAL;
            ",
        )?;

        conn.execute_batch(SCHEMA_SQL)?;

        let asset_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))?;
        if asset_count == 0 {
            conn.execute(
                "INSERT INTO assets (id, symbol, name, enabled, created_at) VALUES (?1, ?2, ?3, 1, ?4)",
                params!["uniswap", "UNI", "Uniswap", Utc::now().to_rfc3339()],
            )?;
        }

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn with_conn<T, F>(&self, f: F) -> Result<T, StorageError>
    where
        F: FnOnce(&mut Connection) -> Result<T, StorageError>,
    {
        let mut guard = self.conn.lock().map_err(|_| StorageError::LockPoisoned)?;
        f(&mut guard)
    }

    // -------------------------------------------------------------------------
    // Assets
    // -------------------------------------------------------------------------

    /// Lista criptomonedas configuradas, opcionalmente filtrando solo las activas.
    pub fn list_assets(&self, only_enabled: bool) -> Result<Vec<Asset>, StorageError> {
        self.with_conn(|conn| {
            let sql = if only_enabled {
                "SELECT id, symbol, name, enabled, created_at FROM assets WHERE enabled = 1 ORDER BY symbol ASC"
            } else {
                "SELECT id, symbol, name, enabled, created_at FROM assets ORDER BY enabled DESC, symbol ASC"
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], |row| {
                let enabled_int: i64 = row.get(3)?;
                let created_raw: String = row.get(4)?;
                Ok(Asset {
                    id: row.get(0)?,
                    symbol: row.get(1)?,
                    name: row.get(2)?,
                    enabled: enabled_int != 0,
                    created_at: parse_dt(&created_raw),
                })
            })?;

            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Inserta o actualiza una criptomoneda seguida.
    pub fn upsert_asset(&self, asset: &Asset) -> Result<(), StorageError> {
        let id = asset.id.trim().to_lowercase();
        let symbol = asset.symbol.trim().to_uppercase();
        let name = asset.name.trim().to_string();
        if id.is_empty() || symbol.is_empty() || name.is_empty() {
            return Err(StorageError::Validation(
                "id, símbolo y nombre de la moneda son obligatorios".to_string(),
            ));
        }
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO assets (id, symbol, name, enabled, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET
                    symbol = excluded.symbol,
                    name = excluded.name,
                    enabled = excluded.enabled",
                params![
                    id,
                    symbol,
                    name,
                    bool_to_int(asset.enabled),
                    asset.created_at.to_rfc3339()
                ],
            )?;
            Ok(())
        })
    }

    /// Habilita o deshabilita el seguimiento periódico de una criptomoneda.
    pub fn set_asset_enabled(&self, asset_id: &str, enabled: bool) -> Result<(), StorageError> {
        let id = asset_id.trim().to_lowercase();
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE assets SET enabled = ?1 WHERE id = ?2",
                params![bool_to_int(enabled), id],
            )?;
            Ok(())
        })
    }

    /// Elimina una criptomoneda y sus registros asociados por cascada.
    pub fn delete_asset(&self, asset_id: &str) -> Result<(), StorageError> {
        let id = asset_id.trim().to_lowercase();
        self.with_conn(|conn| {
            conn.execute("DELETE FROM assets WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    // -------------------------------------------------------------------------
    // Price Snapshots
    // -------------------------------------------------------------------------

    /// Persiste un lote de cotizaciones en una sola transacción SQLite.
    pub fn save_price_snapshots(&self, quotes: &[PriceQuote]) -> Result<(), StorageError> {
        if quotes.is_empty() {
            return Ok(());
        }
        self.with_conn(|conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO price_snapshots
                        (asset_id, price_clp, price_usd, change_24h_pct, provider, fetched_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                for q in quotes {
                    stmt.execute(params![
                        q.asset_id,
                        q.price_clp.to_string(),
                        q.price_usd.to_string(),
                        q.change_24h_pct.to_string(),
                        q.provider,
                        q.fetched_at.to_rfc3339(),
                    ])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Retorna la cotización más reciente disponible por cada criptomoneda.
    pub fn get_latest_prices(&self) -> Result<HashMap<String, PriceSnapshot>, StorageError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT p.id, p.asset_id, p.price_clp, p.price_usd, p.change_24h_pct, p.provider, p.fetched_at
                 FROM price_snapshots p
                 INNER JOIN (
                     SELECT asset_id, MAX(id) AS max_id
                     FROM price_snapshots
                     GROUP BY asset_id
                 ) latest ON p.id = latest.max_id",
            )?;
            let rows = stmt.query_map([], map_snapshot)?;
            let mut out = HashMap::new();
            for row in rows {
                let snap = row?;
                out.insert(snap.asset_id.clone(), snap);
            }
            Ok(out)
        })
    }

    /// Lista snapshots históricos ordenados del más reciente al más antiguo.
    pub fn list_price_history(
        &self,
        asset_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<PriceSnapshot>, StorageError> {
        let cap = limit.max(1) as i64;
        self.with_conn(|conn| {
            let mut out = Vec::new();
            match asset_id.filter(|s| !s.trim().is_empty()) {
                Some(id) => {
                    let mut stmt = conn.prepare(
                        "SELECT id, asset_id, price_clp, price_usd, change_24h_pct, provider, fetched_at
                         FROM price_snapshots
                         WHERE asset_id = ?1
                         ORDER BY fetched_at DESC, id DESC
                         LIMIT ?2",
                    )?;
                    let rows = stmt.query_map(params![id.to_lowercase(), cap], map_snapshot)?;
                    for row in rows {
                        out.push(row?);
                    }
                }
                None => {
                    let mut stmt = conn.prepare(
                        "SELECT id, asset_id, price_clp, price_usd, change_24h_pct, provider, fetched_at
                         FROM price_snapshots
                         ORDER BY fetched_at DESC, id DESC
                         LIMIT ?1",
                    )?;
                    let rows = stmt.query_map(params![cap], map_snapshot)?;
                    for row in rows {
                        out.push(row?);
                    }
                }
            }
            Ok(out)
        })
    }

    // -------------------------------------------------------------------------
    // Transactions
    // -------------------------------------------------------------------------

    /// Valida e inserta una nueva compra o venta en el portafolio.
    pub fn create_transaction(&self, tx: &Transaction) -> Result<i64, StorageError> {
        let asset_id = tx.asset_id.trim().to_lowercase();
        if asset_id.is_empty() {
            return Err(StorageError::Validation("asset_id requerido".to_string()));
        }
        if tx.quantity <= Decimal::ZERO {
            return Err(StorageError::Validation(
                "la cantidad debe ser mayor a 0".to_string(),
            ));
        }
        if tx.total_clp < Decimal::ZERO || tx.fee_clp < Decimal::ZERO {
            return Err(StorageError::Validation(
                "los montos en CLP no pueden ser negativos".to_string(),
            ));
        }

        let total_clp = if tx.total_clp.is_zero() && tx.unit_price_clp > Decimal::ZERO {
            tx.unit_price_clp * tx.quantity
        } else {
            tx.total_clp
        };
        let unit_price_clp = if tx.unit_price_clp.is_zero() && total_clp > Decimal::ZERO {
            total_clp / tx.quantity
        } else {
            tx.unit_price_clp
        };

        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO transactions (
                    asset_id, type, quantity, unit_price_clp, unit_price_usd,
                    total_clp, fee_clp, usd_clp_rate, notes, occurred_at, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    asset_id,
                    tx.tx_type.as_str(),
                    tx.quantity.to_string(),
                    unit_price_clp.to_string(),
                    tx.unit_price_usd.to_string(),
                    total_clp.to_string(),
                    tx.fee_clp.to_string(),
                    tx.usd_clp_rate.to_string(),
                    tx.notes.trim(),
                    tx.occurred_at.to_rfc3339(),
                    tx.created_at.to_rfc3339(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Lista transacciones con el símbolo de la moneda asociada.
    pub fn list_transactions(
        &self,
        asset_id: Option<&str>,
        chronological: bool,
    ) -> Result<Vec<Transaction>, StorageError> {
        let order = if chronological {
            "t.occurred_at ASC, t.id ASC"
        } else {
            "t.occurred_at DESC, t.id DESC"
        };

        self.with_conn(|conn| {
            let mut out = Vec::new();
            match asset_id.filter(|s| !s.trim().is_empty()) {
                Some(id) => {
                    let sql = format!(
                        "SELECT t.id, t.asset_id, a.symbol, t.type, t.quantity,
                                t.unit_price_clp, t.unit_price_usd, t.total_clp, t.fee_clp,
                                t.usd_clp_rate, t.notes, t.occurred_at, t.created_at
                         FROM transactions t
                         INNER JOIN assets a ON a.id = t.asset_id
                         WHERE t.asset_id = ?1
                         ORDER BY {order}"
                    );
                    let mut stmt = conn.prepare(&sql)?;
                    let rows = stmt.query_map(params![id.to_lowercase()], map_transaction)?;
                    for row in rows {
                        out.push(row?);
                    }
                }
                None => {
                    let sql = format!(
                        "SELECT t.id, t.asset_id, a.symbol, t.type, t.quantity,
                                t.unit_price_clp, t.unit_price_usd, t.total_clp, t.fee_clp,
                                t.usd_clp_rate, t.notes, t.occurred_at, t.created_at
                         FROM transactions t
                         INNER JOIN assets a ON a.id = t.asset_id
                         ORDER BY {order}"
                    );
                    let mut stmt = conn.prepare(&sql)?;
                    let rows = stmt.query_map([], map_transaction)?;
                    for row in rows {
                        out.push(row?);
                    }
                }
            }
            Ok(out)
        })
    }

    /// Elimina una transacción por ID.
    pub fn delete_transaction(&self, id: i64) -> Result<(), StorageError> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM transactions WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    /// Importa un conjunto de transacciones creando automáticamente los activos faltantes.
    /// Si `replace_existing` es `true`, reemplaza el historial completo de forma atómica.
    pub fn import_transactions(
        &self,
        txs: &[Transaction],
        replace_existing: bool,
    ) -> Result<usize, StorageError> {
        self.with_conn(|conn| {
            let db_tx = conn.transaction()?;
            if replace_existing {
                db_tx.execute("DELETE FROM transactions", [])?;
            }

            for tx in txs {
                let asset_id = tx.asset_id.trim().to_lowercase();
                let symbol = if tx.symbol.trim().is_empty() {
                    asset_id.to_uppercase()
                } else {
                    tx.symbol.trim().to_uppercase()
                };
                db_tx.execute(
                    "INSERT OR IGNORE INTO assets (id, symbol, name, enabled, created_at)
                     VALUES (?1, ?2, ?3, 1, ?4)",
                    params![asset_id, symbol, symbol, Utc::now().to_rfc3339()],
                )?;

                db_tx.execute(
                    "INSERT INTO transactions (
                        asset_id, type, quantity, unit_price_clp, unit_price_usd,
                        total_clp, fee_clp, usd_clp_rate, notes, occurred_at, created_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        asset_id,
                        tx.tx_type.as_str(),
                        tx.quantity.to_string(),
                        tx.unit_price_clp.to_string(),
                        tx.unit_price_usd.to_string(),
                        tx.total_clp.to_string(),
                        tx.fee_clp.to_string(),
                        tx.usd_clp_rate.to_string(),
                        tx.notes.trim(),
                        tx.occurred_at.to_rfc3339(),
                        tx.created_at.to_rfc3339(),
                    ],
                )?;
            }

            db_tx.commit()?;
            Ok(txs.len())
        })
    }

    // -------------------------------------------------------------------------
    // Alert Rules & Events
    // -------------------------------------------------------------------------

    /// Crea una nueva regla de alerta y retorna su ID.
    pub fn create_alert_rule(&self, rule: &AlertRule) -> Result<i64, StorageError> {
        let asset_id = rule.asset_id.trim().to_lowercase();
        if asset_id.is_empty() {
            return Err(StorageError::Validation("asset_id requerido".to_string()));
        }
        let name = if rule.name.trim().is_empty() {
            format!("{} {}", asset_id.to_uppercase(), rule.rule_type.label_es())
        } else {
            rule.name.trim().to_string()
        };
        let cooldown = rule.cooldown_minutes.max(0);

        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO alert_rules (
                    asset_id, name, rule_type, currency, reference_mode, reference_price,
                    threshold_value, cooldown_minutes, one_shot, enabled, last_triggered_at, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11)",
                params![
                    asset_id,
                    name,
                    rule.rule_type.as_str(),
                    rule.currency.as_str(),
                    rule.reference_mode.as_str(),
                    rule.reference_price.to_string(),
                    rule.threshold_value.to_string(),
                    cooldown,
                    bool_to_int(rule.one_shot),
                    bool_to_int(rule.enabled),
                    rule.created_at.to_rfc3339(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Lista reglas de alerta configuradas.
    pub fn list_alert_rules(&self, only_enabled: bool) -> Result<Vec<AlertRule>, StorageError> {
        let sql = if only_enabled {
            "SELECT id, asset_id, name, rule_type, currency, reference_mode, reference_price,
                    threshold_value, cooldown_minutes, one_shot, enabled, last_triggered_at, created_at
             FROM alert_rules WHERE enabled = 1 ORDER BY id DESC"
        } else {
            "SELECT id, asset_id, name, rule_type, currency, reference_mode, reference_price,
                    threshold_value, cooldown_minutes, one_shot, enabled, last_triggered_at, created_at
             FROM alert_rules ORDER BY enabled DESC, id DESC"
        };

        self.with_conn(|conn| {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], map_alert_rule)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Activa o desactiva una regla de alerta existente.
    pub fn set_alert_rule_enabled(&self, id: i64, enabled: bool) -> Result<(), StorageError> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE alert_rules SET enabled = ?1 WHERE id = ?2",
                params![bool_to_int(enabled), id],
            )?;
            Ok(())
        })
    }

    /// Registra el instante de disparo de una regla y la desactiva si es `one_shot`.
    pub fn mark_alert_rule_triggered(
        &self,
        id: i64,
        triggered_at: DateTime<Utc>,
        disable: bool,
    ) -> Result<(), StorageError> {
        self.with_conn(|conn| {
            if disable {
                conn.execute(
                    "UPDATE alert_rules SET last_triggered_at = ?1, enabled = 0 WHERE id = ?2",
                    params![triggered_at.to_rfc3339(), id],
                )?;
            } else {
                conn.execute(
                    "UPDATE alert_rules SET last_triggered_at = ?1 WHERE id = ?2",
                    params![triggered_at.to_rfc3339(), id],
                )?;
            }
            Ok(())
        })
    }

    /// Elimina una regla de alerta por ID.
    pub fn delete_alert_rule(&self, id: i64) -> Result<(), StorageError> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM alert_rules WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    /// Registra un evento de alerta disparada en el historial.
    pub fn create_alert_event(&self, event: &AlertEvent) -> Result<i64, StorageError> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO alert_events
                    (rule_id, asset_id, triggered_price_clp, triggered_price_usd, message, triggered_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    event.rule_id,
                    event.asset_id,
                    event.triggered_price_clp.to_string(),
                    event.triggered_price_usd.to_string(),
                    event.message,
                    event.triggered_at.to_rfc3339(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Retorna los eventos de alertas recientes, del más nuevo al más antiguo.
    pub fn list_alert_events(&self, limit: usize) -> Result<Vec<AlertEvent>, StorageError> {
        let cap = limit.max(1) as i64;
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, rule_id, asset_id, triggered_price_clp, triggered_price_usd, message, triggered_at
                 FROM alert_events
                 ORDER BY triggered_at DESC, id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![cap], |row| {
                let clp_raw: String = row.get(3)?;
                let usd_raw: String = row.get(4)?;
                let ts_raw: String = row.get(6)?;
                Ok(AlertEvent {
                    id: row.get(0)?,
                    rule_id: row.get(1)?,
                    asset_id: row.get(2)?,
                    triggered_price_clp: parse_dec(&clp_raw),
                    triggered_price_usd: parse_dec(&usd_raw),
                    message: row.get(5)?,
                    triggered_at: parse_dt(&ts_raw),
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    // -------------------------------------------------------------------------
    // Settings
    // -------------------------------------------------------------------------

    /// Obtiene la configuración persistida aplicando valores por defecto si faltan claves.
    pub fn get_settings(&self) -> Result<Settings, StorageError> {
        self.with_conn(|conn| {
            let mut cfg = Settings::default();
            let mut stmt = conn.prepare("SELECT key, value FROM settings")?;
            let rows = stmt.query_map([], |row| {
                let k: String = row.get(0)?;
                let v: String = row.get(1)?;
                Ok((k, v))
            })?;

            for row in rows {
                let (k, v) = row?;
                match k.as_str() {
                    "poll_interval_minutes" => {
                        if let Ok(n) = v.parse::<u64>()
                            && n >= 1
                        {
                            cfg.poll_interval_minutes = n;
                        }
                    }
                    "provider_name" => {
                        if !v.is_empty() {
                            cfg.provider_name = v;
                        }
                    }
                    "coingecko_api_key" => cfg.coingecko_api_key = v,
                    "autostart_windows" => cfg.autostart_windows = v == "true",
                    "minimize_to_tray" => cfg.minimize_to_tray = v == "true",
                    "alerts_paused" => cfg.alerts_paused = v == "true",
                    "ui_scale_pct" => {
                        if let Ok(pct) = v.parse::<u16>() {
                            cfg.ui_scale_pct = pct.clamp(
                                crate::domain::MIN_UI_SCALE_PCT,
                                crate::domain::MAX_UI_SCALE_PCT,
                            );
                        }
                    }
                    _ => {}
                }
            }
            Ok(cfg)
        })
    }

    /// Guarda todas las preferencias del usuario de forma atómica.
    pub fn save_settings(&self, cfg: &Settings) -> Result<(), StorageError> {
        let interval = cfg.poll_interval_minutes.max(1);
        let ui_scale_pct = cfg.ui_scale_pct.clamp(
            crate::domain::MIN_UI_SCALE_PCT,
            crate::domain::MAX_UI_SCALE_PCT,
        );
        let provider = if cfg.provider_name.trim().is_empty() {
            "coingecko"
        } else {
            cfg.provider_name.trim()
        };

        let pairs = [
            ("poll_interval_minutes", interval.to_string()),
            ("provider_name", provider.to_string()),
            (
                "coingecko_api_key",
                cfg.coingecko_api_key.trim().to_string(),
            ),
            ("autostart_windows", cfg.autostart_windows.to_string()),
            ("minimize_to_tray", cfg.minimize_to_tray.to_string()),
            ("alerts_paused", cfg.alerts_paused.to_string()),
            ("ui_scale_pct", ui_scale_pct.to_string()),
        ];

        self.with_conn(|conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )?;
                for (k, v) in &pairs {
                    stmt.execute(params![k, v])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Obtiene un activo individual por ID si existe.
    pub fn get_asset(&self, id: &str) -> Result<Option<Asset>, StorageError> {
        let clean = id.trim().to_lowercase();
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT id, symbol, name, enabled, created_at FROM assets WHERE id = ?1",
                params![clean],
                |row| {
                    let enabled_int: i64 = row.get(3)?;
                    let created_raw: String = row.get(4)?;
                    Ok(Asset {
                        id: row.get(0)?,
                        symbol: row.get(1)?,
                        name: row.get(2)?,
                        enabled: enabled_int != 0,
                        created_at: parse_dt(&created_raw),
                    })
                },
            )
            .optional()
            .map_err(StorageError::from)
        })
    }
}

fn map_snapshot(row: &rusqlite::Row<'_>) -> rusqlite::Result<PriceSnapshot> {
    let clp_raw: String = row.get(2)?;
    let usd_raw: String = row.get(3)?;
    let chg_raw: String = row.get(4)?;
    let ts_raw: String = row.get(6)?;
    Ok(PriceSnapshot {
        id: row.get(0)?,
        asset_id: row.get(1)?,
        price_clp: parse_dec(&clp_raw),
        price_usd: parse_dec(&usd_raw),
        change_24h_pct: parse_dec(&chg_raw),
        provider: row.get(5)?,
        fetched_at: parse_dt(&ts_raw),
    })
}

fn map_transaction(row: &rusqlite::Row<'_>) -> rusqlite::Result<Transaction> {
    let type_raw: String = row.get(3)?;
    let qty_raw: String = row.get(4)?;
    let uclp_raw: String = row.get(5)?;
    let uusd_raw: String = row.get(6)?;
    let total_raw: String = row.get(7)?;
    let fee_raw: String = row.get(8)?;
    let rate_raw: String = row.get(9)?;
    let occ_raw: String = row.get(11)?;
    let cre_raw: String = row.get(12)?;

    Ok(Transaction {
        id: row.get(0)?,
        asset_id: row.get(1)?,
        symbol: row.get(2)?,
        tx_type: TransactionType::from_str(&type_raw).unwrap_or(TransactionType::Buy),
        quantity: parse_dec(&qty_raw),
        unit_price_clp: parse_dec(&uclp_raw),
        unit_price_usd: parse_dec(&uusd_raw),
        total_clp: parse_dec(&total_raw),
        fee_clp: parse_dec(&fee_raw),
        usd_clp_rate: parse_dec(&rate_raw),
        notes: row.get(10)?,
        occurred_at: parse_dt(&occ_raw),
        created_at: parse_dt(&cre_raw),
    })
}

fn map_alert_rule(row: &rusqlite::Row<'_>) -> rusqlite::Result<AlertRule> {
    let rt_raw: String = row.get(3)?;
    let cur_raw: String = row.get(4)?;
    let ref_mode_raw: String = row.get(5)?;
    let ref_price_raw: String = row.get(6)?;
    let thresh_raw: String = row.get(7)?;
    let one_shot_int: i64 = row.get(9)?;
    let enabled_int: i64 = row.get(10)?;
    let last_trig: Option<String> = row.get(11)?;
    let created_raw: String = row.get(12)?;

    Ok(AlertRule {
        id: row.get(0)?,
        asset_id: row.get(1)?,
        name: row.get(2)?,
        rule_type: RuleType::from_str(&rt_raw).unwrap_or(RuleType::PriceAbove),
        currency: Currency::from_str(&cur_raw).unwrap_or(Currency::Clp),
        reference_mode: ReferenceMode::from_str(&ref_mode_raw).unwrap_or(ReferenceMode::Manual),
        reference_price: parse_dec(&ref_price_raw),
        threshold_value: parse_dec(&thresh_raw),
        cooldown_minutes: row.get(8)?,
        one_shot: one_shot_int != 0,
        enabled: enabled_int != 0,
        last_triggered_at: last_trig.filter(|s| !s.is_empty()).map(|s| parse_dt(&s)),
        created_at: parse_dt(&created_raw),
    })
}

fn bool_to_int(v: bool) -> i64 {
    if v { 1 } else { 0 }
}

fn parse_dec(raw: &str) -> Decimal {
    Decimal::from_str(raw.trim()).unwrap_or(Decimal::ZERO)
}

fn parse_dt(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS assets (
    id TEXT PRIMARY KEY,
    symbol TEXT NOT NULL,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS price_snapshots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    asset_id TEXT NOT NULL,
    price_clp TEXT NOT NULL,
    price_usd TEXT NOT NULL,
    change_24h_pct TEXT NOT NULL DEFAULT '0',
    provider TEXT NOT NULL,
    fetched_at TEXT NOT NULL,
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_price_snapshots_asset_time
    ON price_snapshots(asset_id, fetched_at DESC);

CREATE TABLE IF NOT EXISTS transactions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    asset_id TEXT NOT NULL,
    type TEXT NOT NULL CHECK(type IN ('BUY', 'SELL')),
    quantity TEXT NOT NULL,
    unit_price_clp TEXT NOT NULL DEFAULT '0',
    unit_price_usd TEXT NOT NULL DEFAULT '0',
    total_clp TEXT NOT NULL,
    fee_clp TEXT NOT NULL DEFAULT '0',
    usd_clp_rate TEXT NOT NULL DEFAULT '0',
    notes TEXT NOT NULL DEFAULT '',
    occurred_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_transactions_asset_occurred
    ON transactions(asset_id, occurred_at ASC);

CREATE TABLE IF NOT EXISTS alert_rules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    asset_id TEXT NOT NULL,
    name TEXT NOT NULL,
    rule_type TEXT NOT NULL,
    currency TEXT NOT NULL CHECK(currency IN ('CLP', 'USD')),
    reference_mode TEXT NOT NULL DEFAULT 'MANUAL',
    reference_price TEXT NOT NULL DEFAULT '0',
    threshold_value TEXT NOT NULL,
    cooldown_minutes INTEGER NOT NULL DEFAULT 60,
    one_shot INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    last_triggered_at TEXT,
    created_at TEXT NOT NULL,
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_alert_rules_asset
    ON alert_rules(asset_id);

CREATE TABLE IF NOT EXISTS alert_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    rule_id INTEGER NOT NULL,
    asset_id TEXT NOT NULL,
    triggered_price_clp TEXT NOT NULL,
    triggered_price_usd TEXT NOT NULL,
    message TEXT NOT NULL,
    triggered_at TEXT NOT NULL,
    FOREIGN KEY(rule_id) REFERENCES alert_rules(id) ON DELETE CASCADE,
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_alert_events_time
    ON alert_events(triggered_at DESC);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;
