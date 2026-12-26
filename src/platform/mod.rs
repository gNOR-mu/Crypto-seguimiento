//! Abstracciones específicas de sistema operativo para Windows (bandeja del sistema,
//! tooltip dinámico, notificaciones Toast y registro de inicio automático).

pub mod tooltip;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{
    SingleInstanceGuard, TrayController, autostart_supported, is_autostart_enabled,
    send_notification, set_autostart,
};

#[cfg(not(target_os = "windows"))]
mod stub;
#[cfg(not(target_os = "windows"))]
pub use stub::{
    SingleInstanceGuard, TrayController, autostart_supported, is_autostart_enabled,
    send_notification, set_autostart,
};

/// Acciones disparadas por el usuario desde el ícono o menú del System Tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    OpenWindow,
    RefreshNow,
    ToggleAlerts,
    Quit,
}

/// Ícono PNG embebido en el ejecutable para la ventana y la bandeja del sistema.
pub const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");

/// Decodifica el ícono PNG embebido a píxeles RGBA8 + dimensiones `(width, height)`.
pub fn load_app_icon_rgba() -> Option<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Some((img.into_raw(), w, h))
}
