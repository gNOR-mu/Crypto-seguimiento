//! Interfaz gráfica de escritorio en `egui` (`eframe`) organizada por pestañas y
//! conectada al poller en segundo plano y al System Tray de Windows.

mod alerts_tab;
mod dashboard;
mod history_tab;
mod portfolio_tab;
mod settings_tab;
mod simulator_tab;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};

use chrono::{DateTime, Local, Utc};
use eframe::egui;
use rust_decimal::Decimal;

use crate::domain::{
    AlertEvent, AlertRule, Asset, AssetSearchResult, Currency, MAX_UI_SCALE_PCT, MIN_UI_SCALE_PCT,
    PortfolioSummary, PriceSnapshot, ReferenceMode, RuleType, Settings, Transaction,
    TransactionType,
};
use crate::platform::tooltip::format_tray_tooltip;
use crate::platform::{
    NativeWindowHandle, SingleInstanceGuard, TrayAction, TrayController, load_app_icon_rgba_resized,
};
use crate::poller::{PollUpdate, PollerCommand, PollerHandle, PollerStatus};
use crate::portfolio;
use crate::provider::ProviderRegistry;
use crate::provider::coingecko::CoinGeckoProvider;
use crate::storage::Store;

/// Colores semánticos consistentes en toda la aplicación.
pub(crate) const COLOR_POSITIVE: egui::Color32 = egui::Color32::from_rgb(56, 211, 159);
pub(crate) const COLOR_NEGATIVE: egui::Color32 = egui::Color32::from_rgb(244, 102, 102);
pub(crate) const COLOR_WARNING: egui::Color32 = egui::Color32::from_rgb(245, 194, 87);
pub(crate) const COLOR_MUTED: egui::Color32 = egui::Color32::from_rgb(155, 164, 181);
pub(crate) const COLOR_ACCENT: egui::Color32 = egui::Color32::from_rgb(112, 168, 255);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveTab {
    Dashboard,
    Portfolio,
    Alerts,
    Simulator,
    History,
    Settings,
}

impl ActiveTab {
    const ALL: [ActiveTab; 6] = [
        ActiveTab::Dashboard,
        ActiveTab::Portfolio,
        ActiveTab::Alerts,
        ActiveTab::Simulator,
        ActiveTab::History,
        ActiveTab::Settings,
    ];

    fn label(&self) -> &'static str {
        match self {
            Self::Dashboard => "Resumen",
            Self::Portfolio => "Portafolio",
            Self::Alerts => "Alertas",
            Self::Simulator => "Simulador de Venta",
            Self::History => "Historial",
            Self::Settings => "Ajustes",
        }
    }
}

pub(crate) struct TxFormState {
    pub asset_id: String,
    pub tx_type: TransactionType,
    pub date_str: String,
    pub quantity_str: String,
    pub unit_clp_str: String,
    pub total_clp_str: String,
    pub fee_clp_str: String,
    pub unit_usd_str: String,
    pub notes: String,
    pub replace_on_import: bool,
}

impl Default for TxFormState {
    fn default() -> Self {
        Self {
            asset_id: "uniswap".to_string(),
            tx_type: TransactionType::Buy,
            date_str: Local::now().format("%Y-%m-%d").to_string(),
            quantity_str: String::new(),
            unit_clp_str: String::new(),
            total_clp_str: String::new(),
            fee_clp_str: "0".to_string(),
            unit_usd_str: String::new(),
            notes: String::new(),
            replace_on_import: false,
        }
    }
}

pub(crate) struct AlertFormState {
    pub asset_id: String,
    pub name: String,
    pub rule_type: RuleType,
    pub currency: Currency,
    pub reference_mode: ReferenceMode,
    pub reference_price_str: String,
    pub threshold_str: String,
    pub cooldown_str: String,
    pub one_shot: bool,
}

impl Default for AlertFormState {
    fn default() -> Self {
        Self {
            asset_id: "uniswap".to_string(),
            name: String::new(),
            rule_type: RuleType::PctChangeAbs,
            currency: Currency::Clp,
            reference_mode: ReferenceMode::Manual,
            reference_price_str: String::new(),
            threshold_str: "5".to_string(),
            cooldown_str: "60".to_string(),
            one_shot: false,
        }
    }
}

pub(crate) struct SimulatorFormState {
    pub asset_id: String,
    pub quantity_str: String,
    pub target_price_str: String,
    pub currency: Currency,
    pub usd_clp_rate_str: String,
    pub fee_percent_str: String,
    pub fee_fixed_clp_str: String,
}

impl Default for SimulatorFormState {
    fn default() -> Self {
        Self {
            asset_id: "uniswap".to_string(),
            quantity_str: String::new(),
            target_price_str: String::new(),
            currency: Currency::Clp,
            usd_clp_rate_str: String::new(),
            fee_percent_str: "0.5".to_string(),
            fee_fixed_clp_str: "0".to_string(),
        }
    }
}

pub(crate) struct SettingsFormState {
    pub poll_interval_str: String,
    pub provider_name: String,
    pub coingecko_api_key: String,
    pub minimize_to_tray: bool,
    pub autostart_windows: bool,
    pub ui_scale_pct: u16,
    pub search_query: String,
    pub search_in_progress: bool,
    pub search_results: Vec<AssetSearchResult>,
    pub search_error: Option<String>,
    pub search_rx: Option<Receiver<Result<Vec<AssetSearchResult>, String>>>,
    pub manual_id: String,
    pub manual_symbol: String,
    pub manual_name: String,
}

pub(crate) struct HistoryFilterState {
    pub asset_id: String, // vacío = todas
    pub limit: usize,
}

impl Default for HistoryFilterState {
    fn default() -> Self {
        Self {
            asset_id: String::new(),
            limit: 100,
        }
    }
}

/// Estado principal de la aplicación de escritorio `eframe::App`.
pub struct CryptoApp {
    pub(crate) store: Store,
    pub(crate) registry: ProviderRegistry,
    pub(crate) coingecko: Arc<CoinGeckoProvider>,
    pub(crate) poller: PollerHandle,
    poll_rx: Receiver<PollUpdate>,
    tray: Option<TrayController>,
    single_instance: Option<SingleInstanceGuard>,
    native_window: Option<NativeWindowHandle>,
    app_icon_tex: Option<egui::TextureHandle>,
    force_close: Arc<AtomicBool>,
    allow_close: bool,

    pub(crate) active_tab: ActiveTab,
    pub(crate) settings: Settings,
    pub(crate) poller_status: PollerStatus,
    pub(crate) assets: Vec<Asset>,
    pub(crate) latest_prices: HashMap<String, PriceSnapshot>,
    pub(crate) transactions: Vec<Transaction>,
    pub(crate) summary: PortfolioSummary,
    pub(crate) alert_rules: Vec<AlertRule>,
    pub(crate) alert_events: Vec<AlertEvent>,
    pub(crate) price_history: Vec<PriceSnapshot>,
    pub(crate) current_tooltip: String,

    pub(crate) status_banner: Option<(String, bool)>, // (mensaje, es_error)

    pub(crate) tx_form: TxFormState,
    pub(crate) alert_form: AlertFormState,
    pub(crate) sim_form: SimulatorFormState,
    pub(crate) settings_form: SettingsFormState,
    pub(crate) history_filter: HistoryFilterState,
}

impl CryptoApp {
    /// Inicializa la aplicación, carga el estado desde SQLite, registra el System Tray,
    /// escucha solicitudes de instancia única y arranca el hilo periódico de actualización.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        store: Store,
        registry: ProviderRegistry,
        coingecko: Arc<CoinGeckoProvider>,
        mut single_instance: Option<SingleInstanceGuard>,
    ) -> Self {
        configure_visuals(&cc.egui_ctx);

        let settings = store.get_settings().unwrap_or_default();
        cc.egui_ctx.set_zoom_factor(settings.ui_scale_factor());

        let native_window = NativeWindowHandle::from_creation_context(cc);

        let app_icon_tex = load_app_icon_rgba_resized(64).map(|(rgba, w, h)| {
            let color_img =
                egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            cc.egui_ctx
                .load_texture("app_icon", color_img, egui::TextureOptions::LINEAR)
        });

        let (poll_tx, poll_rx) = mpsc::channel();
        let force_close = Arc::new(AtomicBool::new(false));
        let poller_cmd_slot: Arc<OnceLock<Sender<PollerCommand>>> = Arc::new(OnceLock::new());

        // Si el usuario abre el .exe nuevamente mientras ya corre (incluso oculto en bandeja),
        // restaurar y enfocar esta ventana directamente vía Win32 HWND + egui.
        if let Some(ref mut guard) = single_instance {
            let show_ctx = cc.egui_ctx.clone();
            guard.start_show_listener(Arc::new(move || {
                if let Some(hwnd) = native_window {
                    hwnd.show_and_focus();
                }
                show_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                show_ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                show_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                show_ctx.request_repaint();
            }));
        }

        let tray_ctx = cc.egui_ctx.clone();
        let tray_force_close = Arc::clone(&force_close);
        let tray_poller_cmd = Arc::clone(&poller_cmd_slot);
        let tray_store = store.clone();
        let tray = TrayController::new(
            "Crypto Seguimiento - Iniciando...",
            settings.alerts_paused,
            Arc::new(move |action| {
                match action {
                    TrayAction::OpenWindow => {
                        if let Some(hwnd) = native_window {
                            hwnd.show_and_focus();
                        }
                        tray_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        tray_ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        tray_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    TrayAction::RefreshNow => {
                        if let Some(tx) = tray_poller_cmd.get() {
                            let _ = tx.send(PollerCommand::RefreshNow);
                        }
                    }
                    TrayAction::ToggleAlerts => {
                        if let Ok(mut cfg) = tray_store.get_settings() {
                            cfg.alerts_paused = !cfg.alerts_paused;
                            let _ = tray_store.save_settings(&cfg);
                        }
                    }
                    TrayAction::Quit => {
                        tray_force_close.store(true, Ordering::SeqCst);
                        if let Some(tx) = tray_poller_cmd.get() {
                            let _ = tx.send(PollerCommand::Stop);
                        }
                        if let Some(hwnd) = native_window {
                            hwnd.request_close();
                        }
                        tray_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                tray_ctx.request_repaint();
            }),
        )
        .ok();

        let tooltip_handle = tray.as_ref().map(TrayController::tooltip_handle);
        let wake_ctx = cc.egui_ctx.clone();
        let poller = PollerHandle::start(
            store.clone(),
            registry.clone(),
            settings.poll_interval_minutes,
            poll_tx,
            tooltip_handle,
            Arc::new(move || wake_ctx.request_repaint()),
        );
        let _ = poller_cmd_slot.set(poller.command_sender());

        let poller_status = poller.status();
        let settings_form = SettingsFormState {
            poll_interval_str: settings.poll_interval_minutes.to_string(),
            provider_name: settings.provider_name.clone(),
            coingecko_api_key: settings.coingecko_api_key.clone(),
            minimize_to_tray: settings.minimize_to_tray,
            autostart_windows: settings.autostart_windows,
            ui_scale_pct: settings.ui_scale_pct,
            search_query: String::new(),
            search_in_progress: false,
            search_results: Vec::new(),
            search_error: None,
            search_rx: None,
            manual_id: String::new(),
            manual_symbol: String::new(),
            manual_name: String::new(),
        };

        let mut app = Self {
            store,
            registry,
            coingecko,
            poller,
            poll_rx,
            tray,
            single_instance,
            native_window,
            app_icon_tex,
            force_close,
            allow_close: false,
            active_tab: ActiveTab::Dashboard,
            settings,
            poller_status,
            assets: Vec::new(),
            latest_prices: HashMap::new(),
            transactions: Vec::new(),
            summary: PortfolioSummary::default(),
            alert_rules: Vec::new(),
            alert_events: Vec::new(),
            price_history: Vec::new(),
            current_tooltip: String::new(),
            status_banner: None,
            tx_form: TxFormState::default(),
            alert_form: AlertFormState::default(),
            sim_form: SimulatorFormState::default(),
            settings_form,
            history_filter: HistoryFilterState::default(),
        };

        app.reload_from_store();
        app
    }

    /// Aplica inmediatamente el porcentaje de tamaño de fuente / escala y lo guarda en SQLite.
    pub(crate) fn apply_ui_scale(&mut self, ctx: &egui::Context, pct: u16) {
        let clamped = pct.clamp(MIN_UI_SCALE_PCT, MAX_UI_SCALE_PCT);
        self.settings.ui_scale_pct = clamped;
        self.settings_form.ui_scale_pct = clamped;
        ctx.set_zoom_factor(self.settings.ui_scale_factor());
        if let Err(err) = self.store.save_settings(&self.settings) {
            self.set_error(format!("No se pudo guardar el tamaño de fuente: {err}"));
        } else {
            self.set_info(format!("Tamaño de fuente ajustado a {clamped}%."));
        }
    }

    /// Recarga en memoria todos los datos desde SQLite y actualiza el tooltip del System Tray.
    pub(crate) fn reload_from_store(&mut self) {
        self.assets = self.store.list_assets(false).unwrap_or_default();
        self.latest_prices = self.store.get_latest_prices().unwrap_or_default();
        self.transactions = self
            .store
            .list_transactions(None, false)
            .unwrap_or_default();
        self.summary = portfolio::calculate(&self.assets, &self.transactions, &self.latest_prices);
        self.alert_rules = self.store.list_alert_rules(false).unwrap_or_default();
        self.alert_events = self.store.list_alert_events(100).unwrap_or_default();
        self.reload_price_history();

        // Garantizar que los selectores apunten a un activo existente.
        if let Some(first) = self.assets.first() {
            if !self.assets.iter().any(|a| a.id == self.tx_form.asset_id) {
                self.tx_form.asset_id = first.id.clone();
            }
            if !self.assets.iter().any(|a| a.id == self.alert_form.asset_id) {
                self.alert_form.asset_id = first.id.clone();
            }
            if !self.assets.iter().any(|a| a.id == self.sim_form.asset_id) {
                self.sim_form.asset_id = first.id.clone();
            }
        }

        self.sync_tray_tooltip(self.poller_status.last_success_at);
    }

    pub(crate) fn reload_price_history(&mut self) {
        let filter = if self.history_filter.asset_id.is_empty() {
            None
        } else {
            Some(self.history_filter.asset_id.as_str())
        };
        self.price_history = self
            .store
            .list_price_history(filter, self.history_filter.limit)
            .unwrap_or_default();
    }

    pub(crate) fn set_info(&mut self, msg: impl Into<String>) {
        self.status_banner = Some((msg.into(), false));
    }

    pub(crate) fn set_error(&mut self, msg: impl Into<String>) {
        self.status_banner = Some((msg.into(), true));
    }

    pub(crate) fn sync_tray_tooltip(&mut self, updated_at: Option<DateTime<Utc>>) {
        let tip = format_tray_tooltip(&self.assets, &self.latest_prices, updated_at);
        self.current_tooltip = tip.clone();
        if let Some(ref tray) = self.tray {
            tray.set_tooltip(&tip);
        }
    }

    pub(crate) fn toggle_alerts_paused(&mut self) {
        self.settings.alerts_paused = !self.settings.alerts_paused;
        if let Err(err) = self.store.save_settings(&self.settings) {
            self.set_error(format!("No se pudo guardar estado de alertas: {err}"));
            return;
        }
        if let Some(ref tray) = self.tray {
            tray.set_alerts_paused(self.settings.alerts_paused);
        }
        if self.settings.alerts_paused {
            self.set_info("Alertas pausadas globalmente.");
        } else {
            self.set_info("Alertas reanudadas.");
        }
    }

    pub(crate) fn asset_label(&self, asset_id: &str) -> String {
        self.assets
            .iter()
            .find(|a| a.id == asset_id)
            .map(|a| format!("{} ({})", a.symbol, a.name))
            .unwrap_or_else(|| asset_id.to_uppercase())
    }

    pub(crate) fn asset_symbol(&self, asset_id: &str) -> String {
        self.assets
            .iter()
            .find(|a| a.id == asset_id)
            .map(|a| a.symbol.clone())
            .unwrap_or_else(|| asset_id.to_uppercase())
    }

    fn drain_background_events(&mut self, ctx: &egui::Context) {
        let mut received_poll = false;
        let mut last_err: Option<String> = None;
        let mut triggered_count = 0usize;

        while let Ok(update) = self.poll_rx.try_recv() {
            received_poll = true;
            self.poller_status = update.status;
            triggered_count += update.triggered_alerts.len();
            if let Some(err) = update.error {
                last_err = Some(err);
            }
        }

        if received_poll {
            self.reload_from_store();
            if let Some(err) = last_err {
                self.set_error(format!("Error al actualizar precios: {err}"));
            } else if triggered_count > 0 {
                self.set_info(format!(
                    "Precios actualizados — {triggered_count} alerta(s) disparada(s)."
                ));
            } else {
                self.set_info("Precios actualizados correctamente.");
            }
        }

        // Eventos provenientes de la búsqueda asíncrona en Ajustes.
        if let Some(ref rx) = self.settings_form.search_rx
            && let Ok(res) = rx.try_recv()
        {
            self.settings_form.search_in_progress = false;
            self.settings_form.search_rx = None;
            match res {
                Ok(items) => {
                    self.settings_form.search_results = items;
                    self.settings_form.search_error = None;
                }
                Err(err) => {
                    self.settings_form.search_error = Some(err);
                }
            }
        }

        // Eventos del System Tray de Windows.
        let tray_actions = self
            .tray
            .as_ref()
            .map(TrayController::poll_actions)
            .unwrap_or_default();
        for action in tray_actions {
            match action {
                TrayAction::OpenWindow => {
                    if let Some(hwnd) = self.native_window {
                        hwnd.show_and_focus();
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayAction::RefreshNow => {
                    self.set_info("Actualizando precios...");
                }
                TrayAction::ToggleAlerts => {
                    if let Ok(cfg) = self.store.get_settings() {
                        self.settings.alerts_paused = cfg.alerts_paused;
                    }
                    if let Some(ref tray) = self.tray {
                        tray.set_alerts_paused(self.settings.alerts_paused);
                    }
                    if self.settings.alerts_paused {
                        self.set_info("Alertas pausadas globalmente.");
                    } else {
                        self.set_info("Alertas reanudadas.");
                    }
                }
                TrayAction::Quit => {
                    self.shutdown_resources();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn shutdown_resources(&mut self) {
        self.allow_close = true;
        self.force_close.store(true, Ordering::SeqCst);
        self.poller.stop_nonblocking();
        self.tray = None;
        self.single_instance = None;
    }

    fn handle_close_intercept(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let exiting = self.allow_close
            || self.force_close.load(Ordering::SeqCst)
            || !self.settings.minimize_to_tray
            || self.tray.is_none();

        if exiting {
            self.shutdown_resources();
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if let Some(hwnd) = self.native_window {
                hwnd.hide();
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
    }
}

impl eframe::App for CryptoApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown_resources();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_background_events(ctx);
        self.handle_close_intercept(ctx);
        self.poller_status = self.poller.status();

        // Barra superior: navegación + estado del poller + acción rápida.
        egui::TopBottomPanel::top("top_nav").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if let Some(ref tex) = self.app_icon_tex {
                    ui.add(egui::Image::new((tex.id(), egui::vec2(22.0, 22.0))));
                }
                ui.heading("Crypto Seguimiento");
                ui.separator();

                for tab in ActiveTab::ALL {
                    let selected = self.active_tab == tab;
                    if ui.selectable_label(selected, tab.label()).clicked() {
                        self.active_tab = tab;
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let refresh_label = if self.poller_status.in_flight {
                        "Actualizando..."
                    } else {
                        "Actualizar ahora"
                    };
                    if ui
                        .add_enabled(
                            !self.poller_status.in_flight,
                            egui::Button::new(refresh_label),
                        )
                        .clicked()
                    {
                        self.poller.refresh_now();
                        self.set_info("Consultando precios...");
                    }

                    let pause_btn = if self.settings.alerts_paused {
                        "Alertas: PAUSADAS"
                    } else {
                        "Alertas: Activas"
                    };
                    if ui.button(pause_btn).clicked() {
                        self.toggle_alerts_paused();
                    }

                    if let Some(ts) = self.poller_status.last_success_at {
                        ui.label(
                            egui::RichText::new(format!(
                                "Últ. act: {} (cada {} min)",
                                ts.with_timezone(&Local).format("%H:%M:%S"),
                                self.poller_status.interval_minutes
                            ))
                            .color(COLOR_MUTED)
                            .small(),
                        );
                    } else {
                        ui.label(
                            egui::RichText::new(format!(
                                "Cada {} min",
                                self.poller_status.interval_minutes
                            ))
                            .color(COLOR_MUTED)
                            .small(),
                        );
                    }
                });
            });
            ui.add_space(4.0);
        });

        // Barra inferior: estado, mensajes y vista previa del tooltip de la bandeja.
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some((ref msg, is_err)) = self.status_banner {
                    let color = if is_err {
                        COLOR_NEGATIVE
                    } else {
                        COLOR_POSITIVE
                    };
                    ui.label(egui::RichText::new(msg).color(color).small());
                } else {
                    let idle_msg = if self.settings.minimize_to_tray {
                        "Listo. Al cerrar (X), la app seguirá ejecutándose en la bandeja del sistema."
                    } else {
                        "Listo. Al cerrar (X), la aplicación terminará el proceso por completo."
                    };
                    ui.label(egui::RichText::new(idle_msg).color(COLOR_MUTED).small());
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let preview = self.current_tooltip.replace('\n', " | ");
                    ui.label(
                        egui::RichText::new(format!("Tooltip bandeja: {preview}"))
                            .color(COLOR_MUTED)
                            .small(),
                    );
                });
            });
        });

        // Contenido principal según pestaña activa.
        egui::CentralPanel::default().show(ctx, |ui| match self.active_tab {
            ActiveTab::Dashboard => dashboard::show(self, ui),
            ActiveTab::Portfolio => portfolio_tab::show(self, ui),
            ActiveTab::Alerts => alerts_tab::show(self, ui),
            ActiveTab::Simulator => simulator_tab::show(self, ui),
            ActiveTab::History => history_tab::show(self, ui),
            ActiveTab::Settings => settings_tab::show(self, ui),
        });
    }
}

pub(crate) fn pnl_color(val: Decimal) -> egui::Color32 {
    if val > Decimal::ZERO {
        COLOR_POSITIVE
    } else if val < Decimal::ZERO {
        COLOR_NEGATIVE
    } else {
        COLOR_MUTED
    }
}

pub(crate) fn metric_card(
    ui: &mut egui::Ui,
    title: &str,
    primary: &str,
    secondary: &str,
    accent: egui::Color32,
) {
    egui::Frame::group(ui.style())
        .inner_margin(egui::Margin::same(10))
        .corner_radius(egui::CornerRadius::same(6))
        .show(ui, |ui| {
            ui.set_min_width(210.0);
            ui.label(egui::RichText::new(title).color(COLOR_MUTED).small());
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new(primary)
                    .size(18.0)
                    .strong()
                    .color(accent),
            );
            if !secondary.is_empty() {
                ui.label(egui::RichText::new(secondary).color(COLOR_MUTED).small());
            }
        });
}

fn configure_visuals(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_corner_radius = egui::CornerRadius::same(8);
    ctx.set_visuals(visuals);
}
