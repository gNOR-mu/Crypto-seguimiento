//! Integración nativa para Windows 10/11:
//! - Instancia única vía Named Mutex + Named Event Win32 (trae al frente la ventana existente).
//! - Control directo del `HWND` Win32 para restaurar/cerrar la ventana incluso cuando está `SW_HIDE`.
//! - Bandeja del sistema (`tray-icon`) con *tooltip* dinámico actualizable desde segundo plano.
//! - Notificaciones Toast nativas (`winrt-notification`).
//! - Inicio automático por usuario vía Registro `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (`winreg`).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
    WaitForMultipleObjects,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, PostMessageW, SW_HIDE, SW_RESTORE,
    SW_SHOW, SW_SHOWNOACTIVATE, SetForegroundWindow, ShowWindow, WM_CLOSE,
};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;
use winrt_notification::{Duration as ToastDuration, IconCrop, Sound, Toast};

use crate::platform::tooltip::{MAX_WINDOWS_TOOLTIP_UTF16, truncate_utf16};
use crate::platform::{TrayAction, ensure_notification_icon_path, load_app_icon_rgba_resized};

const RUN_REG_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_VALUE_NAME: &str = "CryptoSeguimiento";
const DEFAULT_INSTANCE_KEY: &str = "CryptoSeguimiento_v1";

/// Referencia segura entre hilos al `HWND` nativo de la ventana principal en Windows.
///
/// Permite ocultar, restaurar/enfocar o solicitar el cierre directamente vía Win32,
/// evitando el bloqueo de `eframe`/`winit` donde una ventana oculta (`SW_HIDE`) deja de
/// recibir `WM_PAINT` y nunca procesa `ViewportCommand::Visible(true)` o `Close`.
#[derive(Debug, Clone, Copy, Default)]
pub struct NativeWindowHandle(isize);

impl NativeWindowHandle {
    /// Extrae el `HWND` desde cualquier contexto que implemente [`HasWindowHandle`] (como `eframe::CreationContext`).
    pub fn from_creation_context<H: HasWindowHandle>(source: &H) -> Option<Self> {
        let handle = source.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(win32) => Some(Self(win32.hwnd.get())),
            _ => None,
        }
    }

    /// Oculta la ventana principal de la pantalla y de la barra de tareas (`SW_HIDE`).
    pub fn hide(&self) {
        if self.0 == 0 {
            return;
        }
        // SAFETY: `self.0` es un HWND válido perteneciente a este proceso.
        unsafe {
            ShowWindow(self.0 as HWND, SW_HIDE);
        }
    }

    /// Muestra la ventana si estaba oculta en la bandeja, la restaura si estaba minimizada
    /// y la trae al primer plano, disparando `WM_PAINT` para despertar a `eframe`.
    pub fn show_and_focus(&self) {
        if self.0 == 0 {
            return;
        }
        // SAFETY: Llamadas Win32 estándar sobre el HWND de la ventana principal.
        unsafe {
            let hwnd = self.0 as HWND;
            ShowWindow(hwnd, SW_SHOW);
            ShowWindow(hwnd, SW_RESTORE);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    /// Despierta una ventana oculta sin robar foco y le envía `WM_CLOSE` para cerrar limpiamente.
    pub fn request_close(&self) {
        if self.0 == 0 {
            return;
        }
        // SAFETY: PostMessageW es thread-safe y encola WM_CLOSE en el bucle de mensajes del HWND.
        unsafe {
            let hwnd = self.0 as HWND;
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}

/// Guardia de instancia única en Windows basada en un *Named Mutex* de sesión (`Local\...`).
///
/// Si ya existe un proceso activo, señala el *Named Event* de la primera instancia para
/// restaurar su ventana y retorna `Ok(None)` para que el proceso duplicado termine de inmediato.
pub struct SingleInstanceGuard {
    mutex_handle: usize,
    show_event_handle: usize,
    stop_event_handle: usize,
    listener: Option<JoinHandle<()>>,
}

impl SingleInstanceGuard {
    /// Adquiere el bloqueo global de instancia única por defecto de la aplicación.
    pub fn acquire() -> Result<Option<Self>, String> {
        Self::acquire_named(DEFAULT_INSTANCE_KEY)
    }

    /// Adquiere un bloqueo de instancia única con un identificador específico.
    pub fn acquire_named(key: &str) -> Result<Option<Self>, String> {
        let mutex_name = to_wide_null(&format!("Local\\{key}_SingleInstance"));
        let event_name = to_wide_null(&format!("Local\\{key}_ShowWindow"));

        // SAFETY: Llamadas Win32 estándar con cadenas UTF-16 terminadas en nulo.
        unsafe {
            let mutex: HANDLE = CreateMutexW(ptr::null(), 0, mutex_name.as_ptr());
            if mutex.is_null() {
                return Err(format!(
                    "no se pudo crear el mutex de instancia única (Win32 error {})",
                    GetLastError()
                ));
            }

            if GetLastError() == ERROR_ALREADY_EXISTS {
                // Otra instancia ya está corriendo: ceder permiso de primer plano, avisarle y salir.
                CloseHandle(mutex);
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let existing_ev = OpenEventW(EVENT_MODIFY_STATE, 0, event_name.as_ptr());
                if !existing_ev.is_null() {
                    SetEvent(existing_ev);
                    CloseHandle(existing_ev);
                }
                return Ok(None);
            }

            // Auto-reset event para escuchar solicitudes de mostrar ventana de futuras ejecuciones.
            let show_ev = CreateEventW(ptr::null(), 0, 0, event_name.as_ptr());
            // Manual-reset event sin nombre para detener ordenadamente el hilo de escucha.
            let stop_ev = CreateEventW(ptr::null(), 1, 0, ptr::null());

            Ok(Some(Self {
                mutex_handle: mutex as usize,
                show_event_handle: show_ev as usize,
                stop_event_handle: stop_ev as usize,
                listener: None,
            }))
        }
    }

    /// Inicia un hilo liviano que despierta la ventana principal cuando el usuario vuelve a
    /// ejecutar el `.exe` mientras esta instancia sigue abierta o minimizada en la bandeja.
    pub fn start_show_listener(&mut self, on_show: Arc<dyn Fn() + Send + Sync>) {
        if self.listener.is_some() || self.show_event_handle == 0 || self.stop_event_handle == 0 {
            return;
        }
        let stop_h = self.stop_event_handle;
        let show_h = self.show_event_handle;

        let handle = thread::Builder::new()
            .name("single-instance-listener".to_string())
            .spawn(move || {
                let handles = [stop_h as HANDLE, show_h as HANDLE];
                loop {
                    // SAFETY: Ambos handles permanecen válidos hasta que Drop señaliza stop_h y hace join.
                    let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                    if wait == WAIT_OBJECT_0 {
                        break;
                    }
                    if wait == WAIT_OBJECT_0 + 1 {
                        on_show();
                    } else {
                        break;
                    }
                }
            })
            .ok();

        self.listener = handle;
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        // SAFETY: Señalizamos stop_event y esperamos al hilo antes de cerrar los handles Win32.
        unsafe {
            if self.stop_event_handle != 0 {
                SetEvent(self.stop_event_handle as HANDLE);
            }
            if let Some(handle) = self.listener.take() {
                let _ = handle.join();
            }
            if self.stop_event_handle != 0 {
                CloseHandle(self.stop_event_handle as HANDLE);
                self.stop_event_handle = 0;
            }
            if self.show_event_handle != 0 {
                CloseHandle(self.show_event_handle as HANDLE);
                self.show_event_handle = 0;
            }
            if self.mutex_handle != 0 {
                CloseHandle(self.mutex_handle as HANDLE);
                self.mutex_handle = 0;
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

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

/// Envía una notificación Toast nativa de Windows 10/11 con el ícono de la aplicación.
/// Es seguro llamarla desde cualquier hilo, incluso cuando la ventana está oculta en la bandeja.
pub fn send_notification(title: &str, body: &str) -> Result<(), String> {
    let mut toast = Toast::new(Toast::POWERSHELL_APP_ID)
        .title(title)
        .text1(body)
        .sound(Some(Sound::Default))
        .duration(ToastDuration::Short);

    if let Some(icon_path) = ensure_notification_icon_path() {
        toast = toast.icon(&icon_path, IconCrop::Square, "Crypto Seguimiento");
    }

    toast
        .show()
        .map_err(|e| format!("error al mostrar notificación de Windows: {e}"))
}

/// Envoltorio interno para permitir actualizar el tooltip vía `Shell_NotifyIconW` / `SendMessageW`
/// desde el hilo del poller mientras `TrayController` garantiza que `Drop` siempre corre en el hilo principal.
struct SendTrayIcon(TrayIcon);

// SAFETY: En Windows `TrayIcon::set_tooltip` únicamente invoca `Shell_NotifyIconW` y `SendMessageW`
// (ambas seguras entre hilos en Win32). La destrucción (`Drop`) siempre ocurre en el hilo principal
// desde `TrayController::drop`.
unsafe impl Send for SendTrayIcon {}

/// Manejador liviano clonable para actualizar el tooltip del System Tray desde el hilo del poller
/// incluso cuando la ventana principal está oculta (`SW_HIDE`).
#[derive(Clone)]
pub struct TrayTooltipHandle {
    tray: Arc<Mutex<Option<SendTrayIcon>>>,
}

impl TrayTooltipHandle {
    pub fn set_tooltip(&self, text: &str) {
        let safe = truncate_utf16(text, MAX_WINDOWS_TOOLTIP_UTF16);
        if let Ok(guard) = self.tray.lock()
            && let Some(ref tray) = *guard
        {
            let _ = tray.0.set_tooltip(Some(safe));
        }
    }
}

/// Controlador del ícono y menú contextual en la bandeja del sistema de Windows.
pub struct TrayController {
    tray: Arc<Mutex<Option<SendTrayIcon>>>,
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

        let (rgba, w, h) = load_app_icon_rgba_resized(64)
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

        // Handler para eventos del menú contextual (se ejecuta en el bucle Win32 aunque la ventana esté SW_HIDE).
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
            tray: Arc::new(Mutex::new(Some(SendTrayIcon(tray)))),
            alerts_item,
            action_rx,
        })
    }

    /// Retorna un manejador seguro entre hilos para actualizar el tooltip desde el poller en segundo plano.
    pub fn tooltip_handle(&self) -> TrayTooltipHandle {
        TrayTooltipHandle {
            tray: Arc::clone(&self.tray),
        }
    }

    /// Actualiza dinámicamente el tooltip al pasar el mouse sobre el ícono en la bandeja.
    pub fn set_tooltip(&self, text: &str) {
        self.tooltip_handle().set_tooltip(text);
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

impl Drop for TrayController {
    fn drop(&mut self) {
        // Desregistrar handlers y destruir el TrayIcon siempre en el hilo principal.
        MenuEvent::set_event_handler::<fn(MenuEvent)>(None);
        TrayIconEvent::set_event_handler::<fn(TrayIconEvent)>(None);
        if let Ok(mut guard) = self.tray.lock() {
            let _ = guard.take();
        }
    }
}
