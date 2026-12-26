//! Implementación stub/portable para sistemas distintos de Windows (permite ejecutar pruebas
//! unitarias y compilación local en Linux/macOS sin dependencias GTK/WinRT).

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use raw_window_handle::HasWindowHandle;

use crate::platform::TrayAction;

const DEFAULT_INSTANCE_KEY: &str = "CryptoSeguimiento_v1";

fn active_locks() -> &'static Mutex<HashSet<String>> {
    static LOCKS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Stub multiplataforma de handle de ventana nativa.
#[derive(Debug, Clone, Copy, Default)]
pub struct NativeWindowHandle;

impl NativeWindowHandle {
    pub fn from_creation_context<H: HasWindowHandle>(_source: &H) -> Option<Self> {
        Some(Self)
    }

    pub fn hide(&self) {}

    pub fn show_and_focus(&self) {}

    pub fn request_close(&self) {}
}

/// Guardia de instancia única portable utilizada fuera de Windows y en pruebas unitarias.
pub struct SingleInstanceGuard {
    key: String,
}

impl SingleInstanceGuard {
    pub fn acquire() -> Result<Option<Self>, String> {
        Self::acquire_named(DEFAULT_INSTANCE_KEY)
    }

    pub fn acquire_named(key: &str) -> Result<Option<Self>, String> {
        let mut guard = active_locks()
            .lock()
            .map_err(|_| "lock de instancia única envenenado".to_string())?;
        if !guard.insert(key.to_string()) {
            return Ok(None);
        }
        Ok(Some(Self {
            key: key.to_string(),
        }))
    }

    pub fn start_show_listener(&mut self, _on_show: Arc<dyn Fn() + Send + Sync>) {}
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = active_locks().lock() {
            guard.remove(&self.key);
        }
    }
}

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

/// Manejador stub para actualizar el tooltip del tray en sistemas distintos de Windows.
#[derive(Clone, Default)]
pub struct TrayTooltipHandle {
    last_tooltip: Arc<Mutex<String>>,
}

impl TrayTooltipHandle {
    pub fn set_tooltip(&self, text: &str) {
        if let Ok(mut guard) = self.last_tooltip.lock() {
            *guard = text.to_string();
        }
    }

    pub fn last_tooltip(&self) -> String {
        self.last_tooltip
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

/// Stub sin efectos visuales del System Tray fuera de Windows.
pub struct TrayController {
    last_tooltip: Arc<Mutex<String>>,
}

impl TrayController {
    pub fn new(
        initial_tooltip: &str,
        _alerts_paused: bool,
        _on_wake: Arc<dyn Fn(TrayAction) + Send + Sync>,
    ) -> Result<Self, String> {
        Ok(Self {
            last_tooltip: Arc::new(Mutex::new(initial_tooltip.to_string())),
        })
    }

    pub fn tooltip_handle(&self) -> TrayTooltipHandle {
        TrayTooltipHandle {
            last_tooltip: Arc::clone(&self.last_tooltip),
        }
    }

    pub fn set_tooltip(&self, text: &str) {
        self.tooltip_handle().set_tooltip(text);
    }

    pub fn set_alerts_paused(&self, _paused: bool) {}

    pub fn poll_actions(&self) -> Vec<TrayAction> {
        Vec::new()
    }
}
