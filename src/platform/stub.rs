//! Implementación stub para sistemas distintos de Windows (permite ejecutar pruebas
//! unitarias y compilación local en Linux/macOS sin dependencias GTK/WinRT).

use std::sync::Arc;

use crate::platform::TrayAction;

pub fn autostart_supported() -> bool {
    false
}

pub fn set_autostart(_enabled: bool) -> Result<(), String> {
    Ok(())
}

pub fn is_autostart_enabled() -> Result<bool, String> {
    Ok(false)
}

pub fn send_notification(_title: &str, _body: &str) -> Result<(), String> {
    Ok(())
}

/// Stub sin efectos visuales del System Tray fuera de Windows.
pub struct TrayController {
    last_tooltip: std::sync::Mutex<String>,
}

impl TrayController {
    pub fn new(
        initial_tooltip: &str,
        _alerts_paused: bool,
        _on_wake: Arc<dyn Fn(TrayAction) + Send + Sync>,
    ) -> Result<Self, String> {
        Ok(Self {
            last_tooltip: std::sync::Mutex::new(initial_tooltip.to_string()),
        })
    }

    pub fn set_tooltip(&self, text: &str) {
        if let Ok(mut guard) = self.last_tooltip.lock() {
            *guard = text.to_string();
        }
    }

    pub fn set_alerts_paused(&self, _paused: bool) {}

    pub fn poll_actions(&self) -> Vec<TrayAction> {
        Vec::new()
    }
}
