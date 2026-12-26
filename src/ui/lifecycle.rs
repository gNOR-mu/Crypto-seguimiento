//! Lógica pura y testeable del ciclo de vida de ventana y despacho de acciones
//! del System Tray (ocultar a bandeja, restaurar ventana oculta y cierre forzado).

use std::sync::atomic::{AtomicBool, Ordering};

use crate::platform::TrayAction;
use crate::poller::PollerCommand;
use crate::storage::Store;

/// Decisión tomada cuando Windows / `eframe` solicita cerrar la ventana principal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseDecision {
    /// No hay solicitud de cierre pendiente.
    None,
    /// Cancelar cierre y ocultar la ventana en la bandeja del sistema.
    HideToTray,
    /// Liberar recursos (tray, poller, instancia única) y terminar el proceso.
    ExitProcess,
}

/// Determina si una solicitud de cierre debe ocultar la app en la bandeja o terminar el proceso.
pub fn resolve_close_decision(
    close_requested: bool,
    allow_close: bool,
    force_close: bool,
    minimize_to_tray: bool,
    has_tray: bool,
) -> CloseDecision {
    if !close_requested {
        return CloseDecision::None;
    }
    if allow_close || force_close || !minimize_to_tray || !has_tray {
        CloseDecision::ExitProcess
    } else {
        CloseDecision::HideToTray
    }
}

/// Operaciones nativas de ventana abstraídas para poder probar restauración/cierre sin GPU ni Win32.
pub trait WindowWakeOps {
    fn show_and_focus(&self);
    fn request_close(&self);
    fn request_repaint(&self);
}

/// Ejecuta de inmediato el efecto de una acción del System Tray (incluso con ventana `SW_HIDE`).
pub fn handle_tray_callback(
    action: TrayAction,
    window: &dyn WindowWakeOps,
    force_close: &AtomicBool,
    store: &Store,
    send_poller: &dyn Fn(PollerCommand),
) {
    match action {
        TrayAction::OpenWindow => {
            window.show_and_focus();
        }
        TrayAction::RefreshNow => {
            send_poller(PollerCommand::RefreshNow);
        }
        TrayAction::ToggleAlerts => {
            if let Ok(mut cfg) = store.get_settings() {
                cfg.alerts_paused = !cfg.alerts_paused;
                let _ = store.save_settings(&cfg);
            }
        }
        TrayAction::Quit => {
            force_close.store(true, Ordering::SeqCst);
            send_poller(PollerCommand::Stop);
            window.request_close();
        }
    }
    window.request_repaint();
}

/// Determina si debe aplicarse el nuevo porcentaje del deslizador de tamaño de fuente.
///
/// Mientras el usuario arrastra el deslizador (`dragged == true`), nunca se aplica el zoom
/// para evitar que el redimensionamiento desplace el widget bajo el cursor y salte al 200%.
/// Solo se aplica al soltar el arrastre (`drag_stopped`), hacer clic suelto o confirmar la edición.
pub fn should_commit_scale_slider(
    dragged: bool,
    drag_stopped: bool,
    lost_focus: bool,
    clicked: bool,
    pending_pct: u16,
    applied_pct: u16,
) -> bool {
    if dragged || pending_pct == applied_pct {
        return false;
    }
    drag_stopped || lost_focus || clicked
}

/// Determina si la bóveda protegida con contraseña debe bloquearse automáticamente por inactividad.
pub fn should_auto_lock(
    is_password_vault: bool,
    is_locked: bool,
    auto_lock_minutes: u64,
    elapsed_secs: u64,
) -> bool {
    if !is_password_vault || is_locked || auto_lock_minutes == 0 {
        return false;
    }
    elapsed_secs >= auto_lock_minutes.saturating_mul(60)
}

/// Estado en vivo de la comparación entre una contraseña nueva y su confirmación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordConfirmStatus {
    /// Campo de confirmación aún vacío (sin aviso visual todavía).
    Empty,
    /// Ambas contraseñas coinciden.
    Matches,
    /// Las contraseñas no coinciden.
    Mismatch,
}

/// Evalúa en tiempo real si la contraseña y su confirmación coinciden.
pub fn evaluate_password_confirmation(password: &str, confirm: &str) -> PasswordConfirmStatus {
    if confirm.is_empty() {
        return PasswordConfirmStatus::Empty;
    }
    if password == confirm {
        PasswordConfirmStatus::Matches
    } else {
        PasswordConfirmStatus::Mismatch
    }
}
