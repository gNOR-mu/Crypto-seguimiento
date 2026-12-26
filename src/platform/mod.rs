//! Abstracciones específicas de sistema operativo para Windows (instancia única,
//! bandeja del sistema, tooltip dinámico, notificaciones Toast y registro de inicio automático).

pub mod tooltip;

use std::path::PathBuf;

use directories::ProjectDirs;
use image::imageops::FilterType;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{
    NativeWindowHandle, SingleInstanceGuard, TrayController, TrayTooltipHandle,
    autostart_supported, is_autostart_enabled, send_notification, set_autostart,
};

#[cfg(not(target_os = "windows"))]
mod stub;
#[cfg(not(target_os = "windows"))]
pub use stub::{
    NativeWindowHandle, SingleInstanceGuard, TrayController, TrayTooltipHandle,
    autostart_supported, is_autostart_enabled, send_notification, set_autostart,
};

/// Acciones disparadas por el usuario desde el ícono o menú del System Tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    OpenWindow,
    RefreshNow,
    ToggleAlerts,
    Quit,
}

/// Ícono PNG optimizado (256×256) generado por `build.rs` a partir de `assets/icon.png`.
pub const APP_ICON_PNG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/app_icon_runtime.png"));

/// Decodifica el ícono PNG embebido a píxeles RGBA8 en su resolución original.
pub fn load_app_icon_rgba() -> Option<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Some((img.into_raw(), w, h))
}

/// Decodifica el ícono PNG embebido y lo redimensiona de forma nítida (`Lanczos3`)
/// a un cuadrado de `size × size` píxeles (ideal para System Tray, ventana y cabecera UI).
pub fn load_app_icon_rgba_resized(size: u32) -> Option<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?;
    let rgba = if img.width() == size && img.height() == size {
        img.into_rgba8()
    } else {
        img.resize_exact(size, size, FilterType::Lanczos3)
            .into_rgba8()
    };
    let (w, h) = rgba.dimensions();
    Some((rgba.into_raw(), w, h))
}

/// Sincroniza `assets/icon.png` embebido en el directorio de datos local del usuario
/// para que las notificaciones Toast de Windows puedan mostrar el ícono de la aplicación.
pub fn ensure_notification_icon_path() -> Option<PathBuf> {
    let dir = ProjectDirs::from("cl", "CryptoSeguimiento", "CryptoSeguimiento")?
        .data_dir()
        .to_path_buf();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("app_icon.png");

    let needs_write = match std::fs::read(&path) {
        Ok(existing) => existing != APP_ICON_PNG,
        Err(_) => true,
    };
    if needs_write {
        std::fs::write(&path, APP_ICON_PNG).ok()?;
    }
    Some(path)
}
