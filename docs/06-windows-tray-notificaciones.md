# ADR-06: Integración Nativa Windows (System Tray con Tooltip Dinámico, Toast y Autostart)

- **Estado:** Aceptada
- **Fecha:** 2026-12-25

## Contexto

La aplicación debe operar cómodamente en el escritorio de Windows:
- Continuar monitoreando precios en segundo plano desde la **bandeja del sistema (System Tray)** cuando el usuario cierra la ventana.
- Mostrar los **últimos precios obtenidos de las monedas en seguimiento al posicionar el mouse sobre el ícono de la bandeja**.
- Enviar **notificaciones de escritorio** cuando una moneda cruza un umbral configurado, sin generar spam repetitivo cada 10 minutos.
- Permitir activar el **inicio automático al encender Windows** sin exigir permisos de administrador.

## Decisiones técnicas y justificación

### 1. System Tray y Tooltip dinámico (`tray-icon` + `src/platform/tooltip.rs`)
- Se utiliza el crate **`tray-icon`** (mantenido por el equipo de Tauri) que encapsula directamente la API Win32 `Shell_NotifyIconW`.
- **Restricción crítica de Windows (`NOTIFYICONDATAW.szTip`):** el buffer de tooltip del área de notificación de Windows tiene un límite estricto de **128 unidades UTF-16** (127 útiles + carácter nulo final).
- Para garantizar legibilidad sin errores silenciosos, `format_tray_tooltip` aplica una degradación progresiva:
  1. Si caben todas las monedas con formato completo (`UNI: $6.450 CLP ($6.82)` + `Act: HH:MM`), lo muestra íntegro.
  2. Si hay varias monedas, cambia a formato compacto (`UNI: $6.450`) para mostrar más activos a la vez.
  3. Si aún excede 127 unidades UTF-16, muestra las primeras monedas seguidas de `(+N más)` y la hora de actualización.
- El *tooltip* se actualiza automáticamente al iniciar la aplicación, tras cada ciclo del *poller*, tras una actualización manual o al habilitar/deshabilitar monedas.

### 2. Notificaciones de escritorio desde hilo de fondo (`winrt-notification`)
- Se utiliza **`winrt-notification`** para emitir notificaciones Toast nativas de Windows 10/11 con sonido estándar.
- **Despacho directo desde el poller:** las notificaciones Toast se disparan directamente desde el hilo del poller (`poller_loop`) apenas se detecta una alerta, en lugar de depender de un ciclo de repintado de la ventana gráfica. Así, las alertas llegan puntualmente incluso si la ventana permanece oculta en la bandeja durante horas.
- **Prevención de spam:** cada regla admite `cooldown_minutes` (60 min por defecto) y modo `one_shot` (desactiva la regla tras dispararse una vez), además de una pausa global accesible tanto desde la UI como desde el menú contextual del System Tray.

### 3. Inicio automático sin privilegios de administrador (`winreg`)
- Se gestiona la clave de usuario actual `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` bajo el nombre `CryptoSeguimiento`, apuntando entre comillas a `std::env::current_exe()`.
- Al usar `HKEY_CURRENT_USER` en vez de `HKEY_LOCAL_MACHINE`, el usuario puede activar o desactivar el arranque automático libremente sin diálogos UAC ni permisos de administrador.

### 4. Instancia única y comportamiento al cerrar (`windows-sys`)
- **Instancia única:** Al iniciar `main()`, se crea un *Named Mutex* de sesión (`Local\CryptoSeguimiento_v1_SingleInstance` vía `CreateMutexW`). Si Windows responde `ERROR_ALREADY_EXISTS`, la segunda ejecución señaliza un *Named Event* (`Local\CryptoSeguimiento_v1_ShowWindow`) para que la instancia ya abierta restaure y enfoque su ventana (incluso si estaba oculta en la bandeja) y termina inmediatamente sin abrir procesos ni íconos duplicados.
- **Seguir ejecutando al cerrar:** Activado por defecto (`minimize_to_tray = true`) y persistido inmediatamente al cambiarlo en *Ajustes*. Si el usuario lo desactiva, cerrar la ventana (`X`) libera explícitamente el ícono de la bandeja, detiene el poller, libera el mutex y termina el proceso por completo.

## Consecuencias

- Las dependencias específicas de Windows están aisladas en `src/platform/windows.rs` mediante `#[cfg(target_os = "windows")]`, con un módulo equivalente `src/platform/stub.rs` para pruebas y desarrollo en otros sistemas operativos.
- El formateador del *tooltip* (`src/platform/tooltip.rs`) es 100% independiente de Win32 y está cubierto por pruebas unitarias que verifican el límite de 127 unidades UTF-16.
