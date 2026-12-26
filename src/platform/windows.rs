//! Integración nativa para Windows 10/11:
//! - Bandeja del sistema (`tray-icon`) con *tooltip* dinámico de precios al pasar el mouse.
//! - Notificaciones Toast nativas (`winrt-notification`).
//! - Inicio automático por usuario vía Registro `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (`winreg`).

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;
use winrt_notification::{Duration as ToastDuration, Sound, Toast};

use crate::platform::tooltip::{MAX_WINDOWS_TOOLTIP_UTF16, truncate_utf16};
use crate::platform::{TrayAction, load_app_icon_rgba};

const RUN_REG_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_VALUE_NAME: &str = "CryptoSeguimiento";

/// Indica que el inicio automático nativo está soportado en Windows.
pub fn autostart_supported() -> bool {
    true
}

/// Activa o desactiva el arranque automático con Windows sin requerir permisos de administrador.
pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey(RUN_REG_PATH)
        .map_err(|e| format!("no se pudo abrir el Registro de Windows: {e}"))?;

    if !enabled {
        match key.delete_value(AUTOSTART_VALUE_NAME) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(format!("no se pudo eliminar el autostart: {err}")),
        }
    }

    let exe = std::env::current_exe()
        .map_err(|e| format!("no se pudo resolver la ruta del ejecutable: {e}"))?;
    let cmd = format!("\"{}\"", exe.display());
    key.set_value(AUTOSTART_VALUE_NAME, &cmd)
        .map_err(|e| format!("no se pudo escribir el autostart en el Registro: {e}"))?;
    Ok(())
}

/// Consulta si la entrada de inicio automático existe actualmente en el Registro de Windows.
pub fn is_autostart_enabled() -> Result<bool, String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey(RUN_REG_PATH) else {
        return Ok(false);
    };
    let val: Result<String, _> = key.get_value(AUTOSTART_VALUE_NAME);
    Ok(matches!(val, Ok(s) if !s.trim().is_empty()))
}

/// Envía una notificación Toast nativa de Windows 10/11.
/// Es seguro llamarla desde cualquier hilo, incluso cuando la ventana está oculta en la bandeja.
pub fn send_notification(title: &str, body: &str) -> Result<(), String> {
    Toast::new(Toast::POWERSHELL_APP_ID)
        .title(title)
        .text1(body)
        .sound(Some(Sound::Default))
        .duration(ToastDuration::Short)
        .show()
        .map_err(|e| format!("error al mostrar notificación de Windows: {e}"))
}

/// Controlador del ícono y menú contextual en la bandeja del sistema de Windows.
pub struct TrayController {
    tray: TrayIcon,
    alerts_item: MenuItem,
    action_rx: Receiver<TrayAction>,
}

impl TrayController {
    /// Crea el ícono en la bandeja del sistema con menú contextual y tooltip inicial.
    pub fn new(
        initial_tooltip: &str,
        alerts_paused: bool,
        on_wake: Arc<dyn Fn(TrayAction) + Send + Sync>,
    ) -> Result<Self, String> {
        let open_id = MenuId::new("open");
        let refresh_id = MenuId::new("refresh");
        let toggle_alerts_id = MenuId::new("toggle_alerts");
        let quit_id = MenuId::new("quit");

        let open_item = MenuItem::with_id(open_id.clone(), "Abrir Crypto Seguimiento", true, None);
        let refresh_item =
            MenuItem::with_id(refresh_id.clone(), "Actualizar precios ahora", true, None);
        let alerts_label = if alerts_paused {
            "Reanudar alertas"
        } else {
            "Pausar alertas"
        };
        let alerts_item = MenuItem::with_id(toggle_alerts_id.clone(), alerts_label, true, None);
        let quit_item = MenuItem::with_id(quit_id.clone(), "Salir", true, None);

        let menu = Menu::new();
        menu.append_items(&[
            &open_item,
            &refresh_item,
            &alerts_item,
            &PredefinedMenuItem::separator(),
            &quit_item,
        ])
        .map_err(|e| format!("error al construir menú del System Tray: {e}"))?;

        let (rgba, w, h) = load_app_icon_rgba()
            .ok_or_else(|| "no se pudo decodificar el ícono embebido".to_string())?;
        let icon = Icon::from_rgba(rgba, w, h)
            .map_err(|e| format!("error al crear ícono del System Tray: {e}"))?;

        let safe_tip = truncate_utf16(initial_tooltip, MAX_WINDOWS_TOOLTIP_UTF16);
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(safe_tip)
            .with_icon(icon)
            .build()
            .map_err(|e| format!("error al registrar el System Tray de Windows: {e}"))?;

        let (action_tx, action_rx) = mpsc::channel();

        // Handler para eventos del menú contextual (dispara incluso con ventana oculta).
        let tx_menu = action_tx.clone();
        let wake_menu = Arc::clone(&on_wake);
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let action = if event.id == open_id {
                Some(TrayAction::OpenWindow)
            } else if event.id == refresh_id {
                Some(TrayAction::RefreshNow)
            } else if event.id == toggle_alerts_id {
                Some(TrayAction::ToggleAlerts)
            } else if event.id == quit_id {
                Some(TrayAction::Quit)
            } else {
                None
            };
            if let Some(act) = action {
                let _ = tx_menu.send(act);
                wake_menu(act);
            }
        }));

        // Clic izquierdo o doble clic en el ícono abre la ventana principal.
        let tx_icon = action_tx;
        let wake_icon = on_wake;
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            let should_open = matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            );
            if should_open {
                let _ = tx_icon.send(TrayAction::OpenWindow);
                wake_icon(TrayAction::OpenWindow);
            }
        }));

        Ok(Self {
            tray,
            alerts_item,
            action_rx,
        })
    }

    /// Actualiza dinámicamente el tooltip al pasar el mouse sobre el ícono en la bandeja.
    pub fn set_tooltip(&self, text: &str) {
        let safe = truncate_utf16(text, MAX_WINDOWS_TOOLTIP_UTF16);
        let _ = self.tray.set_tooltip(Some(safe));
    }

    /// Actualiza la etiqueta del ítem de pausa/reanudación de alertas en el menú contextual.
    pub fn set_alerts_paused(&self, paused: bool) {
        self.alerts_item.set_text(if paused {
            "Reanudar alertas"
        } else {
            "Pausar alertas"
        });
    }

    /// Extrae todas las acciones pendientes del System Tray sin bloquear.
    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(act) = self.action_rx.try_recv() {
            actions.push(act);
        }
        actions
    }
}
