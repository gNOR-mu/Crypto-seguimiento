//! Interfaz gráfica de escritorio en `egui` (`eframe`) organizada por pestañas,
//! conectada al poller en segundo plano, al System Tray de Windows y al bloqueo
//! criptográfico de la bóveda local.

mod alerts_tab;
mod dashboard;
mod history_tab;
pub mod lifecycle;
mod portfolio_tab;
mod settings_tab;
mod simulator_tab;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use eframe::egui;
use rust_decimal::Decimal;
use secrecy::SecretString;
use zeroize::Zeroize;

use crate::domain::{
    AlertEvent, AlertRule, Asset, AssetSearchResult, Currency, MAX_UI_SCALE_PCT, MIN_UI_SCALE_PCT,
    PortfolioSummary, PriceSnapshot, ReferenceMode, RuleType, SavedSimulation, Settings,
    Transaction, TransactionType,
};
use crate::platform::tooltip::format_tray_tooltip_with_positions;
use crate::platform::{
    self, NativeWindowHandle, SingleInstanceGuard, TrayAction, TrayController,
    load_app_icon_rgba_resized,
};
use crate::poller::{PollUpdate, PollerCommand, PollerHandle, PollerStatus};
use crate::portfolio;
use crate::provider::ProviderRegistry;
use crate::provider::coingecko::CoinGeckoProvider;
use crate::security::{self, KdfParams};
use crate::storage::{StorageError, Store, VaultMode};

/// Nombre del secreto DPAPI donde se guarda la API Key opcional de CoinGecko.
pub(crate) const COINGECKO_SECRET_NAME: &str = "coingecko_api_key";

/// Colores semánticos consistentes en toda la aplicación.
pub(crate) const COLOR_POSITIVE: egui::Color32 = egui::Color32::from_rgb(56, 211, 159);
pub(crate) const COLOR_NEGATIVE: egui::Color32 = egui::Color32::from_rgb(244, 102, 102);
pub(crate) const COLOR_WARNING: egui::Color32 = egui::Color32::from_rgb(245, 194, 87);
pub(crate) const COLOR_MUTED: egui::Color32 = egui::Color32::from_rgb(155, 164, 181);
pub(crate) const COLOR_ACCENT: egui::Color32 = egui::Color32::from_rgb(112, 168, 255);

/// Estado inicial de la bóveda determinado antes de abrir la interfaz gráfica.
pub enum StartupState {
    Unlocked {
        store: Store,
        data_dir: PathBuf,
        vault_path: PathBuf,
    },
    LockedPassword {
        data_dir: PathBuf,
        vault_path: PathBuf,
    },
    NeedsInitialPassword {
        data_dir: PathBuf,
        vault_path: PathBuf,
        legacy_db_path: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VaultScreen {
    Unlocked,
    LockedPassword,
    InitialSetup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncryptedBackupMode {
    Export,
    Import,
}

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
    pub backup_mode: Option<EncryptedBackupMode>,
    pub backup_password: String,
    pub backup_confirm_password: String,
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
            backup_mode: None,
            backup_password: String::new(),
            backup_confirm_password: String::new(),
        }
    }
}

impl TxFormState {
    pub(crate) fn clear_backup_secrets(&mut self) {
        self.backup_password.zeroize();
        self.backup_confirm_password.zeroize();
        self.backup_mode = None;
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
    pub minimize_to_tray: bool,
    pub autostart_windows: bool,
    pub ui_scale_pct: u16,
    pub auto_lock_str: String,
    pub api_key_input: String,
    pub current_password: String,
    pub new_password: String,
    pub confirm_password: String,
    pub search_query: String,
    pub search_in_progress: bool,
    pub search_results: Vec<AssetSearchResult>,
    pub search_error: Option<String>,
    pub search_rx: Option<Receiver<Result<Vec<AssetSearchResult>, String>>>,
    pub manual_id: String,
    pub manual_symbol: String,
    pub manual_name: String,
    /// Moneda pendiente de confirmación para eliminar: `(id, symbol, name)`.
    pub pending_delete_asset: Option<(String, String, String)>,
}

impl SettingsFormState {
    pub(crate) fn clear_sensitive_fields(&mut self) {
        self.api_key_input.zeroize();
        self.current_password.zeroize();
        self.new_password.zeroize();
        self.confirm_password.zeroize();
        self.pending_delete_asset = None;
    }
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
    pub(crate) store: Option<Store>,
    pub(crate) data_dir: PathBuf,
    pub(crate) vault_path: PathBuf,
    legacy_db_path: Option<PathBuf>,
    pub(crate) registry: ProviderRegistry,
    pub(crate) coingecko: Arc<CoinGeckoProvider>,
    pub(crate) poller: Option<PollerHandle>,
    poll_rx: Option<Receiver<PollUpdate>>,
    tray_store_slot: Arc<Mutex<Option<Store>>>,
    poller_cmd_slot: Arc<Mutex<Option<Sender<PollerCommand>>>>,
    tray: Option<TrayController>,
    single_instance: Option<SingleInstanceGuard>,
    native_window: Option<NativeWindowHandle>,
    app_icon_tex: Option<egui::TextureHandle>,
    force_close: Arc<AtomicBool>,
    allow_close: bool,
    shutdown_done: bool,

    vault_screen: VaultScreen,
    unlock_password: String,
    setup_password: String,
    setup_confirm_password: String,
    vault_error: Option<String>,
    last_activity_at: Instant,

    pub(crate) active_tab: ActiveTab,
    pub(crate) settings: Settings,
    pub(crate) poller_status: PollerStatus,
    pub(crate) assets: Vec<Asset>,
    pub(crate) latest_prices: HashMap<String, PriceSnapshot>,
    pub(crate) transactions: Vec<Transaction>,
    pub(crate) summary: PortfolioSummary,
    pub(crate) alert_rules: Vec<AlertRule>,
    pub(crate) alert_events: Vec<AlertEvent>,
    pub(crate) saved_simulations: Vec<SavedSimulation>,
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
    /// Inicializa la aplicación según el estado de cifrado de la bóveda determinado al arranque.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        startup: StartupState,
        registry: ProviderRegistry,
        coingecko: Arc<CoinGeckoProvider>,
        mut single_instance: Option<SingleInstanceGuard>,
    ) -> Self {
        configure_visuals(&cc.egui_ctx);

        let native_window = NativeWindowHandle::from_creation_context(cc);

        let app_icon_tex = load_app_icon_rgba_resized(64).map(|(rgba, w, h)| {
            let color_img =
                egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            cc.egui_ctx
                .load_texture("app_icon", color_img, egui::TextureOptions::LINEAR)
        });

        let force_close = Arc::new(AtomicBool::new(false));
        let tray_store_slot: Arc<Mutex<Option<Store>>> = Arc::new(Mutex::new(None));
        let poller_cmd_slot: Arc<Mutex<Option<Sender<PollerCommand>>>> = Arc::new(Mutex::new(None));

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
        let tray_store_ref = Arc::clone(&tray_store_slot);
        let tray = TrayController::new(
            "Crypto Seguimiento - Iniciando...",
            false,
            Arc::new(move |action| {
                let wake_ops = EguiWindowWakeOps {
                    ctx: &tray_ctx,
                    native: native_window,
                };
                match action {
                    TrayAction::ToggleAlerts => {
                        if let Ok(guard) = tray_store_ref.lock()
                            && let Some(ref store) = *guard
                        {
                            lifecycle::handle_tray_callback(
                                action,
                                &wake_ops,
                                &tray_force_close,
                                store,
                                &|_| {},
                            );
                            return;
                        }
                        tray_ctx.request_repaint();
                    }
                    TrayAction::OpenWindow | TrayAction::RefreshNow | TrayAction::Quit => {
                        if let Ok(guard) = tray_store_ref.lock()
                            && let Some(ref store) = *guard
                        {
                            lifecycle::handle_tray_callback(
                                action,
                                &wake_ops,
                                &tray_force_close,
                                store,
                                &|cmd| {
                                    if let Ok(cmd_guard) = tray_poller_cmd.lock()
                                        && let Some(ref tx) = *cmd_guard
                                    {
                                        let _ = tx.send(cmd);
                                    }
                                },
                            );
                            return;
                        }
                        // Bóveda bloqueada: permitir abrir ventana o salir limpiamente.
                        match action {
                            TrayAction::OpenWindow => {
                                lifecycle::WindowWakeOps::show_and_focus(&wake_ops);
                            }
                            TrayAction::Quit => {
                                tray_force_close.store(true, Ordering::SeqCst);
                                if let Ok(cmd_guard) = tray_poller_cmd.lock()
                                    && let Some(ref tx) = *cmd_guard
                                {
                                    let _ = tx.send(PollerCommand::Stop);
                                }
                                lifecycle::WindowWakeOps::request_close(&wake_ops);
                            }
                            _ => {}
                        }
                        tray_ctx.request_repaint();
                    }
                }
            }),
        )
        .ok();

        let (initial_store, data_dir, vault_path, legacy_db_path, vault_screen) = match startup {
            StartupState::Unlocked {
                store,
                data_dir,
                vault_path,
            } => (
                Some(store),
                data_dir,
                vault_path,
                None,
                VaultScreen::Unlocked,
            ),
            StartupState::LockedPassword {
                data_dir,
                vault_path,
            } => (
                None,
                data_dir,
                vault_path,
                None,
                VaultScreen::LockedPassword,
            ),
            StartupState::NeedsInitialPassword {
                data_dir,
                vault_path,
                legacy_db_path,
            } => (
                None,
                data_dir,
                vault_path,
                Some(legacy_db_path),
                VaultScreen::InitialSetup,
            ),
        };

        let settings = initial_store
            .as_ref()
            .and_then(|s| s.get_settings().ok())
            .unwrap_or_default();
        let settings_form = SettingsFormState {
            poll_interval_str: settings.poll_interval_minutes.to_string(),
            provider_name: settings.provider_name.clone(),
            minimize_to_tray: settings.minimize_to_tray,
            autostart_windows: settings.autostart_windows,
            ui_scale_pct: settings.ui_scale_pct,
            auto_lock_str: settings.auto_lock_minutes.to_string(),
            api_key_input: String::new(),
            current_password: String::new(),
            new_password: String::new(),
            confirm_password: String::new(),
            search_query: String::new(),
            search_in_progress: false,
            search_results: Vec::new(),
            search_error: None,
            search_rx: None,
            manual_id: String::new(),
            manual_symbol: String::new(),
            manual_name: String::new(),
            pending_delete_asset: None,
        };

        let mut app = Self {
            store: None,
            data_dir,
            vault_path,
            legacy_db_path,
            registry,
            coingecko,
            poller: None,
            poll_rx: None,
            tray_store_slot,
            poller_cmd_slot,
            tray,
            single_instance,
            native_window,
            app_icon_tex,
            force_close,
            allow_close: false,
            shutdown_done: false,
            vault_screen,
            unlock_password: String::new(),
            setup_password: String::new(),
            setup_confirm_password: String::new(),
            vault_error: None,
            last_activity_at: Instant::now(),
            active_tab: ActiveTab::Dashboard,
            poller_status: PollerStatus::new(settings.poll_interval_minutes),
            settings,
            assets: Vec::new(),
            latest_prices: HashMap::new(),
            transactions: Vec::new(),
            summary: PortfolioSummary::default(),
            alert_rules: Vec::new(),
            alert_events: Vec::new(),
            saved_simulations: Vec::new(),
            price_history: Vec::new(),
            current_tooltip: String::new(),
            status_banner: None,
            tx_form: TxFormState::default(),
            alert_form: AlertFormState::default(),
            sim_form: SimulatorFormState::default(),
            settings_form,
            history_filter: HistoryFilterState::default(),
        };

        if let Some(store) = initial_store {
            app.activate_unlocked_store(&cc.egui_ctx, store);
        } else {
            let locked_tip = "Crypto Seguimiento — Bóveda bloqueada";
            app.current_tooltip = locked_tip.to_string();
            if let Some(ref tray) = app.tray {
                tray.set_tooltip(locked_tip);
            }
        }

        app
    }

    /// Retorna el modo de cifrado actual de la bóveda (`OsProtected`, `PasswordProtected`, etc.).
    pub(crate) fn vault_mode(&self) -> VaultMode {
        self.store
            .as_ref()
            .map(Store::vault_mode)
            .unwrap_or(VaultMode::PasswordProtected)
    }

    fn activate_unlocked_store(&mut self, ctx: &egui::Context, store: Store) {
        let settings = store.get_settings().unwrap_or_default();
        ctx.set_zoom_factor(settings.ui_scale_factor());

        if platform::dpapi_supported()
            && !self.coingecko.has_api_key()
            && let Ok(Some(saved_key)) =
                platform::load_named_secret(&self.data_dir, COINGECKO_SECRET_NAME)
        {
            self.coingecko.set_api_key(Some(saved_key));
        }

        if let Ok(mut guard) = self.tray_store_slot.lock() {
            *guard = Some(store.clone());
        }
        if let Some(ref tray) = self.tray {
            tray.set_alerts_paused(settings.alerts_paused);
        }

        let (poll_tx, poll_rx) = mpsc::channel();
        let tooltip_handle = self.tray.as_ref().map(TrayController::tooltip_handle);
        let wake_ctx = ctx.clone();
        let poller = PollerHandle::start(
            store.clone(),
            self.registry.clone(),
            settings.poll_interval_minutes,
            poll_tx,
            tooltip_handle,
            Arc::new(move || wake_ctx.request_repaint()),
        );
        if let Ok(mut cmd_guard) = self.poller_cmd_slot.lock() {
            *cmd_guard = Some(poller.command_sender());
        }

        self.settings_form.poll_interval_str = settings.poll_interval_minutes.to_string();
        self.settings_form.provider_name = settings.provider_name.clone();
        self.settings_form.minimize_to_tray = settings.minimize_to_tray;
        self.settings_form.autostart_windows = settings.autostart_windows;
        self.settings_form.ui_scale_pct = settings.ui_scale_pct;
        self.settings_form.auto_lock_str = settings.auto_lock_minutes.to_string();

        self.poller_status = poller.status();
        self.settings = settings;
        self.store = Some(store);
        self.poller = Some(poller);
        self.poll_rx = Some(poll_rx);
        self.vault_screen = VaultScreen::Unlocked;
        self.vault_error = None;
        self.last_activity_at = Instant::now();

        self.reload_from_store();
    }

    /// Bloquea la bóveda, borra las claves y datos sensibles de RAM y oculta la interfaz.
    pub(crate) fn lock_vault(&mut self) {
        if let Ok(mut cmd_guard) = self.poller_cmd_slot.lock() {
            *cmd_guard = None;
        }
        if let Ok(mut store_guard) = self.tray_store_slot.lock() {
            *store_guard = None;
        }
        if let Some(poller) = self.poller.take() {
            poller.stop_nonblocking();
        }
        self.poll_rx = None;
        if let Some(store) = self.store.take() {
            store.lock_and_wipe();
        }
        self.coingecko.clear_api_key();

        self.assets.clear();
        self.latest_prices.clear();
        self.transactions.clear();
        self.summary = PortfolioSummary::default();
        self.alert_rules.clear();
        self.alert_events.clear();
        self.saved_simulations.clear();
        self.price_history.clear();
        self.status_banner = None;

        self.settings_form.clear_sensitive_fields();
        self.tx_form.clear_backup_secrets();
        self.unlock_password.zeroize();
        self.setup_password.zeroize();
        self.setup_confirm_password.zeroize();
        self.vault_error = None;
        self.vault_screen = VaultScreen::LockedPassword;

        let tip = "Crypto Seguimiento — Bóveda bloqueada";
        self.current_tooltip = tip.to_string();
        if let Some(ref tray) = self.tray {
            tray.set_tooltip(tip);
        }
    }

    fn unlock_with_password(&mut self, ctx: &egui::Context) {
        let secret = SecretString::from(self.unlock_password.clone());
        self.unlock_password.zeroize();

        match Store::open_encrypted_with_password(
            &self.vault_path,
            &secret,
            KdfParams::owasp_default(),
        ) {
            Ok(store) => {
                self.activate_unlocked_store(ctx, store);
                self.set_info("Bóveda desbloqueada correctamente.");
            }
            Err(StorageError::WrongPassword) => {
                self.vault_error = Some("Contraseña maestra incorrecta.".to_string());
            }
            Err(err) => {
                self.vault_error = Some(format!("No se pudo desbloquear la bóveda: {err}"));
            }
        }
    }

    fn setup_initial_password(&mut self, ctx: &egui::Context) {
        if self.setup_password != self.setup_confirm_password {
            self.setup_password.zeroize();
            self.setup_confirm_password.zeroize();
            self.vault_error = Some("Las contraseñas no coinciden.".to_string());
            return;
        }
        if let Err(err) = security::validate_passphrase(&self.setup_password) {
            self.setup_password.zeroize();
            self.setup_confirm_password.zeroize();
            self.vault_error = Some(err.to_string());
            return;
        }

        let secret = SecretString::from(self.setup_password.clone());
        self.setup_password.zeroize();
        self.setup_confirm_password.zeroize();

        let result = if let Some(ref legacy) = self.legacy_db_path
            && legacy.exists()
        {
            Store::migrate_legacy_plaintext_with_password(
                legacy,
                &self.vault_path,
                &secret,
                KdfParams::owasp_default(),
            )
        } else {
            Store::open_encrypted_with_password(
                &self.vault_path,
                &secret,
                KdfParams::owasp_default(),
            )
            .map(|s| (s, None))
        };

        match result {
            Ok((store, legacy_api_key)) => {
                if let Some(api_key) = legacy_api_key {
                    self.coingecko.set_api_key(Some(api_key));
                }
                self.legacy_db_path = None;
                self.activate_unlocked_store(ctx, store);
                self.set_info("Bóveda cifrada creada con Argon2id + XChaCha20-Poly1305.");
            }
            Err(err) => {
                self.vault_error = Some(format!("No se pudo crear la bóveda cifrada: {err}"));
            }
        }
    }

    /// Aplica inmediatamente el porcentaje de tamaño de fuente / escala y lo guarda en SQLite.
    pub(crate) fn apply_ui_scale(&mut self, ctx: &egui::Context, pct: u16) {
        let clamped = pct.clamp(MIN_UI_SCALE_PCT, MAX_UI_SCALE_PCT);
        self.settings.ui_scale_pct = clamped;
        self.settings_form.ui_scale_pct = clamped;
        ctx.set_zoom_factor(self.settings.ui_scale_factor());
        if let Some(ref store) = self.store {
            if let Err(err) = store.save_settings(&self.settings) {
                self.set_error(format!("No se pudo guardar el tamaño de fuente: {err}"));
            } else {
                self.set_info(format!("Tamaño de fuente ajustado a {clamped}%."));
            }
        }
    }

    /// Recarga en memoria todos los datos desde SQLite y actualiza el tooltip del System Tray.
    pub(crate) fn reload_from_store(&mut self) {
        let Some(ref store) = self.store else {
            return;
        };
        self.assets = store.list_assets(false).unwrap_or_default();
        self.latest_prices = store.get_latest_prices().unwrap_or_default();
        self.transactions = store.list_transactions(None, false).unwrap_or_default();
        self.summary = portfolio::calculate(&self.assets, &self.transactions, &self.latest_prices);
        self.alert_rules = store.list_alert_rules(false).unwrap_or_default();
        self.alert_events = store.list_alert_events(100).unwrap_or_default();
        self.saved_simulations = store.list_saved_simulations(None, 200).unwrap_or_default();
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
        let Some(ref store) = self.store else {
            return;
        };
        let filter = if self.history_filter.asset_id.is_empty() {
            None
        } else {
            Some(self.history_filter.asset_id.as_str())
        };
        self.price_history = store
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
        let tip = if self.vault_screen == VaultScreen::Unlocked {
            format_tray_tooltip_with_positions(
                &self.assets,
                &self.latest_prices,
                &self.summary.positions,
                updated_at,
            )
        } else {
            "Crypto Seguimiento — Bóveda bloqueada".to_string()
        };
        self.current_tooltip = tip.clone();
        if let Some(ref tray) = self.tray {
            tray.set_tooltip(&tip);
        }
    }

    pub(crate) fn toggle_alerts_paused(&mut self) {
        let Some(ref store) = self.store else {
            return;
        };
        self.settings.alerts_paused = !self.settings.alerts_paused;
        if let Err(err) = store.save_settings(&self.settings) {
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
        if self.vault_screen == VaultScreen::Unlocked {
            let mut received_poll = false;
            let mut last_err: Option<String> = None;
            let mut triggered_count = 0usize;

            if let Some(ref rx) = self.poll_rx {
                while let Ok(update) = rx.try_recv() {
                    received_poll = true;
                    self.poller_status = update.status;
                    triggered_count += update.triggered_alerts.len();
                    if let Some(err) = update.error {
                        last_err = Some(err);
                    }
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
        }

        // Eventos del System Tray de Windows (siempre procesados, incluso bloqueado).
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
                    if self.vault_screen == VaultScreen::Unlocked {
                        self.set_info("Actualizando precios...");
                    }
                }
                TrayAction::ToggleAlerts => {
                    if let Some(ref store) = self.store
                        && let Ok(cfg) = store.get_settings()
                    {
                        self.settings.alerts_paused = cfg.alerts_paused;
                        if let Some(ref tray) = self.tray {
                            tray.set_alerts_paused(self.settings.alerts_paused);
                        }
                        if self.settings.alerts_paused {
                            self.set_info("Alertas pausadas globalmente.");
                        } else {
                            self.set_info("Alertas reanudadas.");
                        }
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
        if self.shutdown_done {
            return;
        }
        self.shutdown_done = true;

        if let Some(ref tray) = self.tray {
            tray.begin_shutdown();
        }
        if let Ok(mut cmd_guard) = self.poller_cmd_slot.lock() {
            *cmd_guard = None;
        }
        if let Ok(mut store_guard) = self.tray_store_slot.lock() {
            *store_guard = None;
        }
        if let Some(poller) = self.poller.take() {
            poller.stop_nonblocking();
        }
        self.poll_rx = None;
        if let Some(store) = self.store.take() {
            store.lock_and_wipe();
        }
        self.coingecko.clear_api_key();
        self.settings_form.clear_sensitive_fields();
        self.tx_form.clear_backup_secrets();
        self.unlock_password.zeroize();
        self.setup_password.zeroize();
        self.setup_confirm_password.zeroize();
    }

    fn handle_close_intercept(&mut self, ctx: &egui::Context) {
        let decision = lifecycle::resolve_close_decision(
            ctx.input(|i| i.viewport().close_requested()),
            self.allow_close,
            self.force_close.load(Ordering::SeqCst),
            self.settings.minimize_to_tray,
            self.tray.is_some(),
        );
        match decision {
            lifecycle::CloseDecision::None => {}
            lifecycle::CloseDecision::ExitProcess => {
                self.shutdown_resources();
            }
            lifecycle::CloseDecision::HideToTray => {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if let Some(hwnd) = self.native_window {
                    hwnd.hide();
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
            }
        }
    }

    fn show_unlock_screen(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let available = ui.available_size();
                let outer_width = 420.0_f32.min((available.x - 32.0).max(260.0));
                let inner_margin: i8 = 24;
                let inner_width = (outer_width - f32::from(inner_margin) * 2.0).max(200.0);
                let estimated_height = match self.vault_screen {
                    VaultScreen::LockedPassword => 270.0,
                    VaultScreen::InitialSetup => 350.0,
                    VaultScreen::Unlocked => 0.0,
                };
                let top_pad = ((available.y - estimated_height) * 0.5).max(16.0);
                ui.add_space(top_pad);

                ui.horizontal(|ui| {
                    let side_pad = ((ui.available_width() - outer_width) * 0.5
                        - ui.spacing().item_spacing.x)
                        .max(0.0);
                    if side_pad > 0.0 {
                        ui.add_space(side_pad);
                    }
                    egui::Frame::group(ui.style())
                        .inner_margin(egui::Margin::same(inner_margin))
                        .corner_radius(egui::CornerRadius::same(10))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(inner_width);
                                ui.vertical_centered(|ui| {
                                    if let Some(ref tex) = self.app_icon_tex {
                                        ui.add(egui::Image::new((
                                            tex.id(),
                                            egui::vec2(56.0, 56.0),
                                        )));
                                        ui.add_space(8.0);
                                    }
                                    ui.heading("Crypto Seguimiento");
                                    let subtitle = match self.vault_screen {
                                        VaultScreen::InitialSetup => {
                                            "Configuración inicial de bóveda cifrada"
                                        }
                                        _ => "Bóveda cifrada bloqueada",
                                    };
                                    ui.label(egui::RichText::new(subtitle).color(COLOR_MUTED));
                                });
                                ui.add_space(10.0);
                                ui.separator();
                                ui.add_space(10.0);

                                match self.vault_screen {
                                    VaultScreen::LockedPassword => {
                                        ui.label("Ingresa tu contraseña maestra para desbloquear:");
                                        ui.add_space(6.0);
                                        let resp = ui.add(
                                            egui::TextEdit::singleline(&mut self.unlock_password)
                                                .password(true)
                                                .hint_text("Contraseña maestra")
                                                .desired_width(f32::INFINITY),
                                        );
                                        ui.add_space(12.0);
                                        let btn_clicked = ui
                                            .add_sized(
                                                [inner_width, 32.0],
                                                egui::Button::new("Desbloquear"),
                                            )
                                            .clicked();
                                        let enter_pressed = resp.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                        if enter_pressed || btn_clicked {
                                            self.unlock_with_password(ctx);
                                        }
                                    }
                                    VaultScreen::InitialSetup => {
                                        ui.label(
                                            "Configura una contraseña maestra (mínimo 10 caracteres) para cifrar tu base de datos local con Argon2id + XChaCha20-Poly1305:",
                                        );
                                        ui.add_space(8.0);
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.setup_password)
                                                .password(true)
                                                .hint_text(
                                                    "Nueva contraseña maestra (mín. 10 caracteres)",
                                                )
                                                .desired_width(f32::INFINITY),
                                        );
                                        ui.add_space(6.0);
                                        let resp = ui.add(
                                            egui::TextEdit::singleline(
                                                &mut self.setup_confirm_password,
                                            )
                                            .password(true)
                                            .hint_text("Confirmar contraseña maestra")
                                            .desired_width(f32::INFINITY),
                                        );
                                        ui.add_space(4.0);
                                        show_password_match_feedback(
                                            ui,
                                            &self.setup_password,
                                            &self.setup_confirm_password,
                                        );
                                        ui.add_space(12.0);
                                        let btn_clicked = ui
                                            .add_sized(
                                                [inner_width, 32.0],
                                                egui::Button::new("Crear bóveda cifrada"),
                                            )
                                            .clicked();
                                        let enter_pressed = resp.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                        if enter_pressed || btn_clicked {
                                            self.setup_initial_password(ctx);
                                        }
                                    }
                                    VaultScreen::Unlocked => {}
                                }

                                if let Some(ref err) = self.vault_error {
                                    ui.add_space(10.0);
                                    ui.label(
                                        egui::RichText::new(err).color(COLOR_NEGATIVE).small(),
                                    );
                                }
                            });
                        });
                });
                ui.add_space(16.0);
            });
        });
    }
}

struct EguiWindowWakeOps<'a> {
    ctx: &'a egui::Context,
    native: Option<NativeWindowHandle>,
}

impl lifecycle::WindowWakeOps for EguiWindowWakeOps<'_> {
    fn show_and_focus(&self) {
        if let Some(hwnd) = self.native {
            hwnd.show_and_focus();
        }
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Visible(true));
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn request_close(&self) {
        if let Some(hwnd) = self.native {
            hwnd.request_close();
        }
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn request_repaint(&self) {
        self.ctx.request_repaint();
    }
}

impl eframe::App for CryptoApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown_resources();
        // Destruir el System Tray y la guardia de instancia única solo al salir del bucle
        // de eventos de winit, nunca dentro de `update()` ni de un callback de `MenuEvent`.
        self.tray = None;
        self.single_instance = None;
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_background_events(ctx);
        self.handle_close_intercept(ctx);

        if self.vault_screen != VaultScreen::Unlocked {
            self.show_unlock_screen(ctx);
            return;
        }

        // Seguimiento de actividad para auto-bloqueo cuando la bóveda usa contraseña maestra.
        let has_user_activity = ctx.input(|i| {
            i.pointer.any_click()
                || i.pointer.any_down()
                || i.pointer.delta() != egui::Vec2::ZERO
                || i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)))
        });
        if has_user_activity {
            self.last_activity_at = Instant::now();
        }

        let is_password_vault = self.vault_mode() == VaultMode::PasswordProtected;
        if is_password_vault && self.settings.auto_lock_minutes > 0 {
            if lifecycle::should_auto_lock(
                true,
                false,
                self.settings.auto_lock_minutes,
                self.last_activity_at.elapsed().as_secs(),
            ) {
                self.lock_vault();
                self.show_unlock_screen(ctx);
                return;
            }
            ctx.request_repaint_after(Duration::from_secs(30));
        }

        if let Some(ref poller) = self.poller {
            self.poller_status = poller.status();
        }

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
                    if is_password_vault && ui.button("Bloquear").clicked() {
                        self.lock_vault();
                        return;
                    }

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
                        && let Some(ref poller) = self.poller
                    {
                        poller.refresh_now();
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

        if self.vault_screen != VaultScreen::Unlocked {
            return;
        }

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
    let card_width = ui.available_width();
    egui::Frame::group(ui.style())
        .inner_margin(egui::Margin::same(10))
        .corner_radius(egui::CornerRadius::same(6))
        .show(ui, |ui| {
            ui.set_width((card_width - 22.0).max(160.0));
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(title).color(COLOR_MUTED).small());
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(primary)
                        .size(18.0)
                        .strong()
                        .color(accent),
                );
                ui.add_space(2.0);
                let sub = if secondary.is_empty() { " " } else { secondary };
                ui.label(egui::RichText::new(sub).color(COLOR_MUTED).small());
            });
        });
}

/// Dibuja una fila (o grilla 2×2 en ventanas estrechas) de tarjetas métricas de ancho uniforme,
/// evitando desbordamientos horizontales y manteniendo coherencia entre Resumen y Simulador.
pub(crate) fn metric_cards_grid(
    ui: &mut egui::Ui,
    cards: &[(&str, String, String, egui::Color32)],
) {
    if cards.is_empty() {
        return;
    }
    let cols_per_row = if ui.available_width() >= 780.0 {
        cards.len().min(4)
    } else {
        cards.len().min(2)
    };
    for (row_idx, row) in cards.chunks(cols_per_row).enumerate() {
        if row_idx > 0 {
            ui.add_space(8.0);
        }
        ui.columns(cols_per_row, |cols| {
            for (idx, (title, primary, secondary, accent)) in row.iter().enumerate() {
                metric_card(&mut cols[idx], title, primary, secondary, *accent);
            }
        });
    }
}

fn configure_visuals(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_corner_radius = egui::CornerRadius::same(8);
    ctx.set_visuals(visuals);
}

pub(crate) fn show_password_match_feedback(ui: &mut egui::Ui, password: &str, confirm: &str) {
    match lifecycle::evaluate_password_confirmation(password, confirm) {
        lifecycle::PasswordConfirmStatus::Empty => {}
        lifecycle::PasswordConfirmStatus::Matches => {
            ui.label(
                egui::RichText::new("Las contraseñas coinciden.")
                    .color(COLOR_POSITIVE)
                    .small(),
            );
        }
        lifecycle::PasswordConfirmStatus::Mismatch => {
            ui.label(
                egui::RichText::new("Las contraseñas no coinciden.")
                    .color(COLOR_NEGATIVE)
                    .small(),
            );
        }
    }
}
