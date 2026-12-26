//! Integración multiplataforma para sistemas Unix (Linux y macOS — soporte best-effort):
//! - Instancia única inter-proceso vía `flock(LOCK_EX | LOCK_NB)` + socket Unix para enfocar la ventana existente.
//! - Bloqueo de páginas de memoria sensible vía `mlock` / `munlock`.
//! - Endurecimiento de proceso (`PR_SET_DUMPABLE` en Linux, `PT_DENY_ATTACH` en macOS release).
//! - Permisos restrictivos por propietario (`0o700` directorios, `0o600` archivos).
//! - Inicio automático (`.desktop` XDG en Linux, `LaunchAgent` `.plist` en macOS).
//! - Notificaciones de escritorio (`notify-send` en Linux, `osascript` en macOS).
//! - Barra de menú nativa en macOS (`tray-icon`) y degradación limpia en Linux sin daemon de bandeja.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};

use raw_window_handle::HasWindowHandle;
use zeroize::Zeroizing;

const DEFAULT_INSTANCE_KEY: &str = "CryptoSeguimiento_v1";

fn active_locks() -> &'static Mutex<HashSet<String>> {
    static LOCKS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn sanitize_instance_key(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn instance_paths(key: &str) -> (PathBuf, PathBuf) {
    let base_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let clean = sanitize_instance_key(key);
    let lock_path = base_dir.join(format!("crypto_seguimiento_{clean}.lock"));
    let sock_path = base_dir.join(format!("crypto_seguimiento_{clean}.sock"));
    (lock_path, sock_path)
}

/// Endurece el proceso reduciendo la exposición de memoria ante volcados o `ptrace`.
pub fn harden_process() {
    #[cfg(target_os = "linux")]
    // SAFETY: `prctl(PR_SET_DUMPABLE, 0)` es una llamada estándar del kernel Linux sin punteros.
    unsafe {
        let _ = libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }

    #[cfg(all(target_os = "macos", not(debug_assertions)))]
    // SAFETY: `ptrace(PT_DENY_ATTACH, ...)` es una llamada estándar de macOS en builds release.
    unsafe {
        let _ = libc::ptrace(libc::PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0);
    }
}

/// Fija en RAM física un bloque de memoria sensible para reducir riesgo de volcado a swap (`mlock`).
pub fn lock_memory(ptr: *const u8, len: usize) -> bool {
    if ptr.is_null() || len == 0 {
        return false;
    }
    // SAFETY: El llamador garantiza que `[ptr, ptr + len)` es un buffer válido y asignado.
    unsafe { libc::mlock(ptr.cast(), len) == 0 }
}

/// Libera el bloqueo de memoria previamente aplicado con [`lock_memory`].
pub fn unlock_memory(ptr: *const u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    // SAFETY: Corresponde a un bloque previamente fijado con `mlock`.
    unsafe {
        let _ = libc::munlock(ptr.cast(), len);
    }
}

/// En Unix (Linux/macOS) no existe DPAPI de Windows; la bóveda usa contraseña maestra obligatoria.
pub fn dpapi_supported() -> bool {
    false
}

pub fn protect_local_secret(_plaintext: &[u8], _purpose: &str) -> Result<Vec<u8>, String> {
    Err("DPAPI solo está disponible en Windows; usa la bóveda con contraseña maestra".to_string())
}

pub fn unprotect_local_secret(
    _ciphertext: &[u8],
    _purpose: &str,
) -> Result<Zeroizing<Vec<u8>>, String> {
    Err("DPAPI solo está disponible en Windows; usa la bóveda con contraseña maestra".to_string())
}

/// Aplica permisos estrictos al propietario actual (`0o700` en carpetas, `0o600` en archivos).
pub fn restrict_path_owner_only(path: &Path) -> Result<(), String> {
    let meta = fs::metadata(path)
        .map_err(|e| format!("no se pudo inspeccionar '{}': {e}", path.display()))?;
    let mode = if meta.is_dir() { 0o700 } else { 0o600 };
    let perms = fs::Permissions::from_mode(mode);
    fs::set_permissions(path, perms)
        .map_err(|e| format!("no se pudo aplicar permisos a '{}': {e}", path.display()))
}

/// Handle portable de ventana en Unix (las operaciones de foco/cierre se canalizan vía `eframe`).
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

/// Guardia de instancia única en Unix respaldada por `flock(LOCK_EX | LOCK_NB)` + socket local.
pub struct SingleInstanceGuard {
    key: String,
    _lock_file: File,
    sock_path: PathBuf,
    stop_flag: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl SingleInstanceGuard {
    pub fn acquire() -> Result<Option<Self>, String> {
        Self::acquire_named(DEFAULT_INSTANCE_KEY)
    }

    pub fn acquire_named(key: &str) -> Result<Option<Self>, String> {
        let mut in_proc = active_locks()
            .lock()
            .map_err(|_| "lock de instancia única envenenado".to_string())?;
        if in_proc.contains(key) {
            return Ok(None);
        }

        let (lock_path, sock_path) = instance_paths(key);
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("no se pudo abrir archivo de bloqueo: {e}"))?;
        let _ = restrict_path_owner_only(&lock_path);

        // SAFETY: `lock_file.as_raw_fd()` es un descriptor válido propiedad de este proceso.
        let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK)
                || err.raw_os_error() == Some(libc::EAGAIN)
            {
                // Señalizar a la instancia activa que muestre/enfoque su ventana.
                if let Ok(mut stream) = UnixStream::connect(&sock_path) {
                    let _ = stream.write_all(b"SHOW\n");
                }
                return Ok(None);
            }
            return Err(format!("error al adquirir flock de instancia única: {err}"));
        }

        in_proc.insert(key.to_string());
        Ok(Some(Self {
            key: key.to_string(),
            _lock_file: lock_file,
            sock_path,
            stop_flag: Arc::new(AtomicBool::new(false)),
            listener: None,
        }))
    }

    /// Inicia un hilo liviano escuchando en un socket Unix local para despertar la ventana existente.
    pub fn start_show_listener(&mut self, on_show: Arc<dyn Fn() + Send + Sync>) {
        if self.listener.is_some() {
            return;
        }
        let _ = fs::remove_file(&self.sock_path);
        let Ok(listener) = UnixListener::bind(&self.sock_path) else {
            return;
        };
        let _ = restrict_path_owner_only(&self.sock_path);

        let stop = Arc::clone(&self.stop_flag);
        let handle = thread::Builder::new()
            .name("single-instance-listener".to_string())
            .spawn(move || {
                for conn in listener.incoming() {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if let Ok(mut stream) = conn {
                        let mut buf = [0u8; 16];
                        if let Ok(n) = stream.read(&mut buf) {
                            let msg = &buf[..n];
                            if msg.starts_with(b"STOP") {
                                break;
                            }
                            if msg.starts_with(b"SHOW") {
                                on_show();
                            }
                        }
                    }
                }
            })
            .ok();

        self.listener = handle;
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if self.listener.is_some() {
            if let Ok(mut stream) = UnixStream::connect(&self.sock_path) {
                let _ = stream.write_all(b"STOP\n");
            }
            if let Some(handle) = self.listener.take() {
                let _ = handle.join();
            }
            let _ = fs::remove_file(&self.sock_path);
        }
        if let Ok(mut guard) = active_locks().lock() {
            guard.remove(&self.key);
        }
    }
}

/// Indica que el inicio automático está soportado (best-effort) en Linux y macOS.
pub fn autostart_supported() -> bool {
    cfg!(any(target_os = "linux", target_os = "macos"))
}

/// Genera el contenido de un archivo Freedesktop `.desktop` para autostart en Linux.
pub fn format_linux_desktop_entry(exe_path: &Path) -> String {
    let escaped = exe_path
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!(
        "[Desktop Entry]\nType=Application\nName=Crypto Seguimiento\nExec=\"{escaped}\"\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    )
}

/// Genera el contenido de un `LaunchAgent` `.plist` para autostart en macOS.
pub fn format_macos_launch_agent_plist(exe_path: &Path) -> String {
    let escaped = exe_path
        .to_string_lossy()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n    <key>Label</key>\n    <string>cl.cryptoseguimiento.app</string>\n    <key>ProgramArguments</key>\n    <array>\n        <string>{escaped}</string>\n    </array>\n    <key>RunAtLoad</key>\n    <true/>\n</dict>\n</plist>\n"
    )
}

fn autostart_entry_path() -> Result<PathBuf, String> {
    #[cfg(target_os = "linux")]
    {
        let config_dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .ok_or_else(|| {
                "no se pudo resolver el directorio de configuración del usuario".to_string()
            })?;
        Ok(config_dir
            .join("autostart")
            .join("crypto-seguimiento.desktop"))
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| "no se pudo resolver el directorio HOME del usuario".to_string())?;
        Ok(home
            .join("Library")
            .join("LaunchAgents")
            .join("cl.cryptoseguimiento.app.plist"))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        Err("inicio automático no soportado en este sistema operativo".to_string())
    }
}

/// Activa o desactiva el arranque automático con el sistema en Linux (`.desktop`) o macOS (`LaunchAgent`).
pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let entry_path = autostart_entry_path()?;
    if !enabled {
        match fs::remove_file(&entry_path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(format!("no se pudo desactivar el autostart: {err}")),
        }
    }

    let exe = std::env::current_exe()
        .map_err(|e| format!("no se pudo resolver la ruta del ejecutable: {e}"))?;
    if let Some(parent) = entry_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("no se pudo crear el directorio de autostart: {e}"))?;
    }

    #[cfg(target_os = "linux")]
    let content = format_linux_desktop_entry(&exe);
    #[cfg(target_os = "macos")]
    let content = format_macos_launch_agent_plist(&exe);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let content = {
        let _ = exe;
        return Err("inicio automático no soportado en este sistema operativo".to_string());
    };

    fs::write(&entry_path, content)
        .map_err(|e| format!("no se pudo guardar la entrada de autostart: {e}"))?;
    let _ = restrict_path_owner_only(&entry_path);
    Ok(())
}

/// Consulta si existe la entrada de inicio automático para el usuario actual.
pub fn is_autostart_enabled() -> Result<bool, String> {
    let entry_path = autostart_entry_path()?;
    Ok(entry_path.exists())
}

/// Escapa comillas y barras invertidas para cadenas literales en AppleScript (`osascript`).
pub fn escape_applescript_string(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\r', '\n'], " ")
}

/// Envía una notificación de escritorio nativa en Linux (`notify-send`) o macOS (`osascript`).
pub fn send_notification(title: &str, body: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let mut cmd = Command::new("notify-send");
        cmd.arg("--app-name=Crypto Seguimiento");
        if let Some(icon_path) = crate::platform::ensure_notification_icon_path() {
            cmd.arg(format!("--icon={}", icon_path.display()));
        }
        cmd.arg("--").arg(title).arg(body);

        let status = cmd.status().map_err(|e| {
            format!("no se pudo ejecutar 'notify-send' (instala libnotify-bin si falta): {e}")
        })?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("'notify-send' terminó con código {status}"))
        }
    }

    #[cfg(target_os = "macos")]
    {
        let safe_title = escape_applescript_string(title);
        let safe_body = escape_applescript_string(body);
        let script = format!("display notification \"{safe_body}\" with title \"{safe_title}\"");
        let status = Command::new("osascript")
            .arg("-e")
            .arg(script)
            .status()
            .map_err(|e| format!("no se pudo ejecutar 'osascript': {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("'osascript' terminó con código {status}"))
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (title, body);
        Ok(())
    }
}

// -----------------------------------------------------------------------------
// System Tray: implementación nativa en macOS (`tray-icon`) y degradación limpia en Linux
// -----------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod tray_impl {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    use crate::platform::{TrayAction, load_app_icon_rgba_resized};

    struct SendTrayIcon(TrayIcon);

    // SAFETY: En macOS el tooltip se actualiza de forma protegida y `Drop` ocurre en `on_exit`.
    unsafe impl Send for SendTrayIcon {}

    #[derive(Clone, Default)]
    pub struct TrayTooltipHandle {
        tray: Arc<Mutex<Option<SendTrayIcon>>>,
        shutting_down: Arc<AtomicBool>,
        last_tooltip: Arc<Mutex<String>>,
    }

    impl TrayTooltipHandle {
        pub fn set_tooltip(&self, text: &str) {
            if let Ok(mut guard) = self.last_tooltip.lock() {
                *guard = text.to_string();
            }
            if self.shutting_down.load(Ordering::Acquire) {
                return;
            }
            if let Ok(guard) = self.tray.try_lock()
                && let Some(ref tray) = *guard
            {
                let _ = tray.0.set_tooltip(Some(text));
            }
        }

        pub fn last_tooltip(&self) -> String {
            self.last_tooltip
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default()
        }
    }

    pub struct TrayController {
        tray: Arc<Mutex<Option<SendTrayIcon>>>,
        shutting_down: Arc<AtomicBool>,
        last_tooltip: Arc<Mutex<String>>,
        alerts_item: MenuItem,
        action_rx: Receiver<TrayAction>,
    }

    impl TrayController {
        pub fn new(
            initial_tooltip: &str,
            alerts_paused: bool,
            on_wake: Arc<dyn Fn(TrayAction) + Send + Sync>,
        ) -> Result<Self, String> {
            let open_id = MenuId::new("open");
            let refresh_id = MenuId::new("refresh");
            let toggle_alerts_id = MenuId::new("toggle_alerts");
            let quit_id = MenuId::new("quit");

            let open_item =
                MenuItem::with_id(open_id.clone(), "Abrir Crypto Seguimiento", true, None);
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
            .map_err(|e| format!("error al construir menú de barra en macOS: {e}"))?;

            let (rgba, w, h) = load_app_icon_rgba_resized(64)
                .ok_or_else(|| "no se pudo decodificar el ícono embebido".to_string())?;
            let icon = Icon::from_rgba(rgba, w, h)
                .map_err(|e| format!("error al crear ícono de barra en macOS: {e}"))?;

            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_tooltip(initial_tooltip)
                .with_icon(icon)
                .build()
                .map_err(|e| format!("error al registrar el ícono en la barra de macOS: {e}"))?;

            let (action_tx, action_rx) = mpsc::channel();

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
                tray: Arc::new(Mutex::new(Some(SendTrayIcon(tray)))),
                shutting_down: Arc::new(AtomicBool::new(false)),
                last_tooltip: Arc::new(Mutex::new(initial_tooltip.to_string())),
                alerts_item,
                action_rx,
            })
        }

        pub fn begin_shutdown(&self) {
            self.shutting_down.store(true, Ordering::Release);
        }

        pub fn tooltip_handle(&self) -> TrayTooltipHandle {
            TrayTooltipHandle {
                tray: Arc::clone(&self.tray),
                shutting_down: Arc::clone(&self.shutting_down),
                last_tooltip: Arc::clone(&self.last_tooltip),
            }
        }

        pub fn set_tooltip(&self, text: &str) {
            self.tooltip_handle().set_tooltip(text);
        }

        pub fn set_alerts_paused(&self, paused: bool) {
            self.alerts_item.set_text(if paused {
                "Reanudar alertas"
            } else {
                "Pausar alertas"
            });
        }

        pub fn poll_actions(&self) -> Vec<TrayAction> {
            let mut actions = Vec::new();
            while let Ok(act) = self.action_rx.try_recv() {
                actions.push(act);
            }
            actions
        }
    }

    impl Drop for TrayController {
        fn drop(&mut self) {
            self.shutting_down.store(true, Ordering::Release);
            MenuEvent::set_event_handler::<fn(MenuEvent)>(None);
            TrayIconEvent::set_event_handler::<fn(TrayIconEvent)>(None);
            for _ in 0..10 {
                if let Ok(mut guard) = self.tray.try_lock() {
                    let _ = guard.take();
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod tray_impl {
    use std::sync::{Arc, Mutex};

    use crate::platform::TrayAction;

    /// Manejador liviano de tooltip en Linux (sin dependencia obligatoria de GTK/AppIndicator).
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

    /// Controlador de bandeja en Linux: retorna `Err` para que la app no oculte la ventana sin ícono.
    pub struct TrayController {
        last_tooltip: Arc<Mutex<String>>,
    }

    impl TrayController {
        pub fn new(
            _initial_tooltip: &str,
            _alerts_paused: bool,
            _on_wake: Arc<dyn Fn(TrayAction) + Send + Sync>,
        ) -> Result<Self, String> {
            Err("System Tray nativo no disponible en Linux sin extensión de escritorio".to_string())
        }

        pub fn begin_shutdown(&self) {}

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
}

pub use tray_impl::{TrayController, TrayTooltipHandle};
