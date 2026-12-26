# ADR-01: Elección de Rust frente a Go

- **Estado:** Aceptada
- **Fecha:** 2026-12-25

## Contexto

La aplicación está diseñada como una herramienta de escritorio para **Windows 10/11** que corre de forma continua en segundo plano desde la bandeja del sistema (*System Tray*), consultando precios cada 10 minutos (configurable), mostrando los últimos precios en el *tooltip* al pasar el mouse, disparando notificaciones de escritorio ante umbrales configurables y llevando el balance del portafolio en CLP.

Inicialmente se evaluó implementar el proyecto en **Go** (con Fyne) y luego se comparó de forma explícita frente a **Rust**.

## Alternativas evaluadas

1. **Go + Fyne**
   - *Ventajas:* Sintaxis sencilla, compilación muy rápida (segundos), fácil mantenimiento para equipos familiarizados con Go.
   - *Desventajas:* Mayor consumo de memoria en segundo plano por el recolector de basura (GC) y el runtime de Fyne (~35–70 MB RAM y binario ~25–35 MB); Fyne requiere CGO + MinGW en Windows y no expone soporte nativo para *tooltip* del System Tray en su interfaz `desktop.App` (obligando a usar un *workaround* llamando directamente a `fyne.io/systray.SetTooltip`).
2. **Rust + `egui` (`eframe`)**
   - *Ventajas:* Sin recolector de basura, menor consumo de memoria y tamaño de binario en segundo plano, aritmética decimal exacta nativa (`rust_decimal`), sistema de tipos con `enum` exhaustivos para reglas de alerta y ecosistema de integración con Windows de primer nivel (`tray-icon`, `winrt-notification`, `winreg`).
   - *Desventajas:* Curva de aprendizaje más exigente (*ownership* y *borrow checker*) y tiempos de compilación inicial mayores.

## Decisión

Se selecciona **Rust** como lenguaje principal del proyecto.

## Justificación

1. **Aplicación residente en bandeja 24/7:** al ser una utilidad que permanece abierta todo el día junto al reloj de Windows, minimizar el consumo de RAM y evitar pausas de GC aporta un beneficio directo y permanente.
2. **Integración superior con APIs nativas de Windows:** los crates `tray-icon`, `winrt-notification` y `winreg` permiten implementar el *tooltip* dinámico al pasar el mouse, notificaciones Toast reales de Windows 10/11 y autostart en Registro sin *workarounds* ni dependencias externas.
3. **Seguridad y precisión financiera:** `rust_decimal` elimina errores binarios de punto flotante (`f64`) al acumular compras, ventas, comisiones y P&L en CLP, mientras los `enum` exhaustivos de Rust previenen omitir casos en las reglas de alerta o tipos de transacción.

## Consecuencias

- Se requiere `rustup` y un toolchain de compilación (`msvc` en Windows o `x86_64-pc-windows-gnu` para cross-compile desde Linux).
- El perfil `[profile.release]` se configura con `opt-level = "s"`, `lto = true` y `strip = true` para producir un `.exe` compacto y optimizado.
