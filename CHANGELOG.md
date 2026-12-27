# Changelog

Resumen de cambios por versión de **Crypto Seguimiento**.

## [0.3.2] - 2026-12-27
### Mejorado
- Al pulsar **Quitar** en una criptomoneda en **Ajustes → Criptomonedas en seguimiento**, ahora se muestra un diálogo de advertencia y confirmación detallando que se eliminarán sus transacciones, alertas, histórico de precios y simulaciones guardadas antes de continuar.

## [0.3.1] - 2026-12-26
### Agregado
- Indicadores de color (`🟢` ganancia, `🔴` pérdida, `⚪` equilibrio) junto a la ganancia/pérdida no realizada (`G/P`) en el tooltip de la bandeja del sistema.

### Corregido
- Se desactivó la apertura del menú contextual con clic izquierdo en el ícono de la bandeja del sistema (`with_menu_on_left_click(false)`), evitando que el menú se abra y cierre al instante al enfocar la ventana.

## [0.3.0] - 2026-12-26
### Agregado
- Backend multiplataforma Unix (`src/platform/unix.rs`) para compatibilidad *best-effort* con **Linux** y **macOS**:
  - Instancia única inter-proceso mediante `flock` + socket Unix local.
  - Bloqueo de memoria sensible (`mlock`/`munlock`) y endurecimiento de proceso (`PR_SET_DUMPABLE` en Linux, `PT_DENY_ATTACH` en macOS release).
  - Notificaciones de escritorio (`notify-send` en Linux, `osascript` en macOS).
  - Inicio automático (`.desktop` XDG en Linux, `LaunchAgent` `.plist` en macOS) con etiquetas adaptadas en Ajustes.
  - Ícono nativo en la barra de menú de macOS (`tray-icon`) y degradación limpia en Linux para evitar ocultar la ventana sin bandeja disponible.
- Historial persistente de simulaciones de venta en SQLite (`sale_simulations`) filtrado por criptomoneda, con botón **Guardar simulación**, acciones **Cargar** / **Eliminar** por fila y botón **Eliminar historial de {moneda}** para comparar escenarios fácilmente.
- Archivo `LICENSE` (MIT) y capturas/badges actualizados en `README.md`.
- Nota explícita de compatibilidad: el desarrollo principal se enfoca en **Windows**; Linux y macOS se mantienen compatibles en modo *best-effort* sin garantía de funcionamiento completo.

### Cambiado
- Ícono actualizado (migrado a `assets/icon.ico`).

### Corregido
- Diseño del **Simulador de Venta** alineado con **Resumen** y **Portafolio**, corrigiendo el apilado vertical de las tarjetas métricas (`metric_cards_grid`) para evitar desbordamientos horizontales.

## [0.2.2] - 2026-12-26
### Corregido
- Se eliminó el congelamiento (deadlock) al cerrar la aplicación desde **"Salir"** en el ícono de la bandeja del sistema en Windows, usando `ShowWindowAsync`, difiriendo la destrucción del `TrayController` a `on_exit` y evitando bloqueos entre el tooltip del poller y el cierre del ícono.

## [0.2.1] - 2026-12-26
### Agregado
- Ganancia/pérdida no realizada (`G/P`) en el tooltip de la bandeja del sistema y en las notificaciones Toast de alertas cuando el usuario posee tenencias (`holdings > 0`) de esa criptomoneda.

### Corregido
- Persistencia atómica más resiliente al eliminar alertas en Windows (reintentos ante bloqueos transitorios de archivo, volcado de cambios pendientes al bloquear/cerrar, limpieza transaccional de eventos y protección contra disparos concurrentes).

## [0.2.0] - 2026-12-26
### Agregado
- Bóveda local cifrada con contraseña maestra opcional (Argon2id + XChaCha20-Poly1305) y protección local con Windows DPAPI.
- Indicador de versión en la barra de título y en **Ajustes → Acerca de**, junto al enlace al repositorio.
- Aviso en tiempo real de coincidencia de contraseñas al configurar o cambiar la contraseña maestra.

### Corregido
- Diseño centrado y legible de la pantalla de desbloqueo por contraseña.

## [0.1.1] - 2026-12-25
### Agregado
- Ícono embebido para el ejecutable, bandeja del sistema y notificaciones Toast de Windows.
- Control de tamaño de fuente / escala de interfaz en Ajustes.
- Cálculo automático de cantidad de criptomoneda a partir del monto en CLP y precio unitario en el formulario de Portafolio.

### Corregido
- Restauración y cierre correcto de la ventana oculta en bandeja mediante Win32 `HWND`.
- Aplicación de escala de interfaz solo al soltar el deslizador para evitar saltos bruscos.
- Control de instancia única en Windows y activación inmediata de minimizar a bandeja.

## [0.1.0] - 2026-12-25
### Agregado
- Primera versión de escritorio para Windows en Rust + `egui`/`eframe`: seguimiento de precios en CLP/USD con CoinGecko, portafolio DCA, alertas configurables, simulador de venta, historial, exportación/importación e ícono en la bandeja del sistema.
