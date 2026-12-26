//! Servicio periódico en segundo plano (*poller*) que consulta cotizaciones a intervalos
//! configurables, guarda snapshots en SQLite, evalúa alertas y notifica a la UI y bandeja.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::alerts::{self, TriggeredAlert};
use crate::domain::{AlertEvent, PriceQuote};
use crate::platform::TrayTooltipHandle;
use crate::platform::tooltip::format_tray_tooltip_with_positions;
use crate::portfolio;
use crate::provider::ProviderRegistry;
use crate::storage::Store;

/// Estado observable del servicio de consulta periódica.
#[derive(Debug, Clone)]
pub struct PollerStatus {
    pub interval_minutes: u64,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub in_flight: bool,
}

impl PollerStatus {
    pub fn new(interval_minutes: u64) -> Self {
        Self {
            interval_minutes: interval_minutes.max(1),
            last_run_at: None,
            last_success_at: None,
            next_run_at: None,
            last_error: None,
            in_flight: false,
        }
    }
}

/// Evento emitido cada vez que concluye un ciclo de actualización.
#[derive(Debug, Clone)]
pub struct PollUpdate {
    pub status: PollerStatus,
    pub quotes: HashMap<String, PriceQuote>,
    pub triggered_alerts: Vec<TriggeredAlert>,
    pub error: Option<String>,
}

/// Comandos aceptados por el hilo del poller.
pub enum PollerCommand {
    RefreshNow,
    SetInterval(u64),
    Stop,
}

/// Manejador para controlar el poller en segundo plano y consultar su estado.
pub struct PollerHandle {
    cmd_tx: Sender<PollerCommand>,
    status: Arc<RwLock<PollerStatus>>,
    join: Option<JoinHandle<()>>,
}

impl PollerHandle {
    /// Arranca el hilo en segundo plano con un ciclo inmediato al inicio y luego cada `interval_minutes`.
    pub fn start(
        store: Store,
        registry: ProviderRegistry,
        interval_minutes: u64,
        update_tx: Sender<PollUpdate>,
        tooltip_handle: Option<TrayTooltipHandle>,
        wake_ui: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let initial_interval = interval_minutes.max(1);
        let status = Arc::new(RwLock::new(PollerStatus::new(initial_interval)));
        let status_bg = Arc::clone(&status);
        let (cmd_tx, cmd_rx) = mpsc::channel();

        let join = thread::Builder::new()
            .name("crypto-poller".to_string())
            .spawn(move || {
                poller_loop(
                    store,
                    registry,
                    initial_interval,
                    status_bg,
                    cmd_rx,
                    update_tx,
                    tooltip_handle,
                    wake_ui,
                );
            })
            .expect("no se pudo crear el hilo del poller");

        Self {
            cmd_tx,
            status,
            join: Some(join),
        }
    }

    /// Retorna un clon del canal de comandos para permitir acciones desde la bandeja aunque la ventana esté oculta.
    pub fn command_sender(&self) -> Sender<PollerCommand> {
        self.cmd_tx.clone()
    }

    /// Solicita una actualización inmediata sin esperar al próximo intervalo.
    pub fn refresh_now(&self) {
        let _ = self.cmd_tx.send(PollerCommand::RefreshNow);
    }

    /// Cambia el intervalo de actualización (en minutos) en caliente.
    pub fn set_interval(&self, minutes: u64) {
        let clean = minutes.max(1);
        if let Ok(mut guard) = self.status.write() {
            guard.interval_minutes = clean;
            guard.next_run_at = Some(Utc::now() + chrono::Duration::minutes(clean as i64));
        }
        let _ = self.cmd_tx.send(PollerCommand::SetInterval(clean));
    }

    /// Retorna una instantánea del estado actual del poller.
    pub fn status(&self) -> PollerStatus {
        self.status
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| PollerStatus::new(10))
    }

    /// Señaliza al hilo del poller que termine sin bloquear el hilo de interfaz.
    pub fn stop_nonblocking(&self) {
        let _ = self.cmd_tx.send(PollerCommand::Stop);
    }

    /// Detiene el hilo del poller de forma ordenada esperando su finalización.
    pub fn stop(&mut self) {
        let _ = self.cmd_tx.send(PollerCommand::Stop);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PollerHandle {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(PollerCommand::Stop);
    }
}

#[allow(clippy::too_many_arguments)]
fn poller_loop(
    store: Store,
    registry: ProviderRegistry,
    mut interval_minutes: u64,
    status: Arc<RwLock<PollerStatus>>,
    cmd_rx: Receiver<PollerCommand>,
    update_tx: Sender<PollUpdate>,
    tooltip_handle: Option<TrayTooltipHandle>,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
) {
    // Primera actualización inmediata al arrancar la app.
    let first = execute_cycle(&store, &registry, interval_minutes, &status);
    dispatch_notifications(&first);
    sync_background_tooltip(&store, &first, tooltip_handle.as_ref());
    let _ = update_tx.send(first);
    wake_ui();

    loop {
        let wait = Duration::from_secs(interval_minutes.max(1) * 60);
        match cmd_rx.recv_timeout(wait) {
            Ok(PollerCommand::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(PollerCommand::SetInterval(new_min)) => {
                interval_minutes = new_min.max(1);
                if let Ok(mut guard) = status.write() {
                    guard.interval_minutes = interval_minutes;
                    guard.next_run_at =
                        Some(Utc::now() + chrono::Duration::minutes(interval_minutes as i64));
                }
                wake_ui();
            }
            Ok(PollerCommand::RefreshNow) | Err(RecvTimeoutError::Timeout) => {
                let update = execute_cycle(&store, &registry, interval_minutes, &status);
                dispatch_notifications(&update);
                sync_background_tooltip(&store, &update, tooltip_handle.as_ref());
                let _ = update_tx.send(update);
                wake_ui();
            }
        }
    }
}

fn sync_background_tooltip(
    store: &Store,
    update: &PollUpdate,
    tooltip_handle: Option<&TrayTooltipHandle>,
) {
    let Some(handle) = tooltip_handle else {
        return;
    };
    if let (Ok(assets), Ok(latest)) = (store.list_assets(false), store.get_latest_prices()) {
        let txs = store.list_transactions(None, true).unwrap_or_default();
        let summary = portfolio::calculate(&assets, &txs, &latest);
        let tip = format_tray_tooltip_with_positions(
            &assets,
            &latest,
            &summary.positions,
            update.status.last_success_at,
        );
        handle.set_tooltip(&tip);
    }
}

fn dispatch_notifications(update: &PollUpdate) {
    for alert in &update.triggered_alerts {
        let _ = crate::platform::send_notification(&alert.title, &alert.message);
    }
}

/// Ejecuta un ciclo completo síncrono (consultar → persistir → evaluar alertas).
/// Expuesto públicamente para pruebas deterministas de integración.
pub fn run_once(store: &Store, registry: &ProviderRegistry, interval_minutes: u64) -> PollUpdate {
    let status = Arc::new(RwLock::new(PollerStatus::new(interval_minutes)));
    execute_cycle(store, registry, interval_minutes, &status)
}

fn execute_cycle(
    store: &Store,
    registry: &ProviderRegistry,
    interval_minutes: u64,
    status: &Arc<RwLock<PollerStatus>>,
) -> PollUpdate {
    if let Ok(mut guard) = status.write() {
        guard.in_flight = true;
        guard.last_run_at = Some(Utc::now());
        guard.interval_minutes = interval_minutes.max(1);
    }

    let outcome = run_cycle_inner(store, registry);
    let now = Utc::now();

    let (quotes, triggered_alerts, error) = match outcome {
        Ok((quotes, alerts)) => (quotes, alerts, None),
        Err(err) => (HashMap::new(), Vec::new(), Some(err)),
    };

    let snapshot_status = if let Ok(mut guard) = status.write() {
        guard.in_flight = false;
        guard.next_run_at = Some(now + chrono::Duration::minutes(interval_minutes.max(1) as i64));
        if let Some(ref err_msg) = error {
            guard.last_error = Some(err_msg.clone());
        } else {
            guard.last_error = None;
            guard.last_success_at = Some(now);
        }
        guard.clone()
    } else {
        PollerStatus::new(interval_minutes)
    };

    PollUpdate {
        status: snapshot_status,
        quotes,
        triggered_alerts,
        error,
    }
}

fn run_cycle_inner(
    store: &Store,
    registry: &ProviderRegistry,
) -> Result<(HashMap<String, PriceQuote>, Vec<TriggeredAlert>), String> {
    let settings = store
        .get_settings()
        .map_err(|e| format!("error al leer configuración: {e}"))?;
    let provider = registry
        .get(&settings.provider_name)
        .map_err(|e| e.to_string())?;
    let enabled_assets = store
        .list_assets(true)
        .map_err(|e| format!("error al listar monedas activas: {e}"))?;

    if enabled_assets.is_empty() {
        return Ok((HashMap::new(), Vec::new()));
    }

    let quotes = provider
        .fetch_prices(&enabled_assets)
        .map_err(|e| e.to_string())?;

    let batch: Vec<PriceQuote> = quotes.values().cloned().collect();
    store
        .save_price_snapshots(&batch)
        .map_err(|e| format!("error al guardar histórico de precios: {e}"))?;

    let triggered = if settings.alerts_paused {
        Vec::new()
    } else {
        evaluate_and_persist_alerts(store, &quotes)?
    };

    Ok((quotes, triggered))
}

fn evaluate_and_persist_alerts(
    store: &Store,
    quotes: &HashMap<String, PriceQuote>,
) -> Result<Vec<TriggeredAlert>, String> {
    let rules = store
        .list_alert_rules(true)
        .map_err(|e| format!("error al leer alertas: {e}"))?;
    if rules.is_empty() {
        return Ok(Vec::new());
    }

    let all_assets = store
        .list_assets(false)
        .map_err(|e| format!("error al listar activos: {e}"))?;
    let txs = store
        .list_transactions(None, true)
        .map_err(|e| format!("error al listar transacciones: {e}"))?;
    let latest = store
        .get_latest_prices()
        .map_err(|e| format!("error al leer últimos precios: {e}"))?;

    let summary = portfolio::calculate(&all_assets, &txs, &latest);
    let pos_map: HashMap<String, _> = summary
        .positions
        .into_iter()
        .map(|p| (p.asset.id.clone(), p))
        .collect();
    let asset_map: HashMap<String, _> = all_assets.into_iter().map(|a| (a.id.clone(), a)).collect();

    let now = Utc::now();
    let triggered = alerts::evaluate(&rules, quotes, &pos_map, &asset_map, now);

    let mut confirmed = Vec::with_capacity(triggered.len());
    for item in triggered {
        let still_exists = store
            .mark_alert_rule_triggered(item.rule.id, now, item.should_disable)
            .map_err(|e| format!("error al actualizar estado de alerta: {e}"))?;
        if !still_exists {
            continue;
        }
        let event = AlertEvent {
            id: 0,
            rule_id: item.rule.id,
            asset_id: item.rule.asset_id.clone(),
            triggered_price_clp: item.quote.price_clp,
            triggered_price_usd: item.quote.price_usd,
            message: item.message.clone(),
            triggered_at: now,
        };
        store
            .create_alert_event(&event)
            .map_err(|e| format!("error al guardar evento de alerta: {e}"))?;
        confirmed.push(item);
    }

    Ok(confirmed)
}
