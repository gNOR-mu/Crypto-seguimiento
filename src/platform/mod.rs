//! Abstracciones específicas de sistema operativo para Windows (instancia única,
//! endurecimiento de proceso, ACLs, DPAPI, bandeja del sistema, tooltip dinámico,
//! notificaciones Toast y registro de inicio automático).

pub mod tooltip;

use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use image::imageops::FilterType;
use secrecy::{ExposeSecret, SecretString};
use zeroize::Zeroizing;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{
    NativeWindowHandle, SingleInstanceGuard, TrayController, TrayTooltipHandle,
    autostart_supported, dpapi_supported, harden_process, is_autostart_enabled, lock_memory,
    protect_local_secret, restrict_path_owner_only, send_notification, set_autostart,
    unlock_memory, unprotect_local_secret,
};

#[cfg(unix)]
pub mod unix;
#[cfg(unix)]
pub use unix::{
    NativeWindowHandle, SingleInstanceGuard, TrayController, TrayTooltipHandle,
    autostart_supported, dpapi_supported, harden_process, is_autostart_enabled, lock_memory,
    protect_local_secret, restrict_path_owner_only, send_notification, set_autostart,
    unlock_memory, unprotect_local_secret,
};

#[cfg(all(not(target_os = "windows"), not(unix)))]
mod stub;
#[cfg(all(not(target_os = "windows"), not(unix)))]
pub use stub::{
    NativeWindowHandle, SingleInstanceGuard, TrayController, TrayTooltipHandle,
    autostart_supported, dpapi_supported, harden_process, is_autostart_enabled, lock_memory,
    protect_local_secret, restrict_path_owner_only, send_notification, set_autostart,
    unlock_memory, unprotect_local_secret,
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
    fs::create_dir_all(&dir).ok()?;
    let _ = restrict_path_owner_only(&dir);
    let path = dir.join("app_icon.png");

    let needs_write = match fs::read(&path) {
        Ok(existing) => existing != APP_ICON_PNG,
        Err(_) => true,
    };
    if needs_write {
        fs::write(&path, APP_ICON_PNG).ok()?;
    }
    Some(path)
}

fn secret_file_path(data_dir: &Path, name: &str) -> Result<PathBuf, String> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(format!("nombre de secreto inválido: '{name}'"));
    }
    Ok(data_dir.join("secrets").join(format!("{name}.dpapi")))
}

/// Guarda un secreto protegido con DPAPI en `<data_dir>/secrets/<name>.dpapi`.
pub fn save_named_secret(data_dir: &Path, name: &str, secret: &SecretString) -> Result<(), String> {
    let path = secret_file_path(data_dir, name)?;
    let protected = protect_local_secret(secret.expose_secret().as_bytes(), name)?;
    crate::security::write_file_atomic_restricted(&path, &protected).map_err(|e| e.to_string())
}

/// Carga un secreto previamente guardado con [`save_named_secret`], si existe.
pub fn load_named_secret(data_dir: &Path, name: &str) -> Result<Option<SecretString>, String> {
    let path = secret_file_path(data_dir, name)?;
    if !path.exists() {
        return Ok(None);
    }
    let ciphertext =
        fs::read(&path).map_err(|e| format!("no se pudo leer secreto '{name}': {e}"))?;
    let plain: Zeroizing<Vec<u8>> = unprotect_local_secret(&ciphertext, name)?;
    let text = Zeroizing::new(
        String::from_utf8(plain.to_vec())
            .map_err(|_| format!("el secreto '{name}' no es UTF-8 válido"))?,
    );
    Ok(Some(SecretString::from(text.as_str().to_string())))
}

/// Elimina de forma segura un secreto guardado en `<data_dir>/secrets/<name>.dpapi`.
pub fn delete_named_secret(data_dir: &Path, name: &str) -> Result<(), String> {
    let path = secret_file_path(data_dir, name)?;
    crate::security::secure_delete_file(&path).map_err(|e| e.to_string())
}
