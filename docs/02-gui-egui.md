# ADR-02: Interfaz Gráfica con `egui` (`eframe`)

- **Estado:** Aceptada
- **Fecha:** 2026-12-25

## Contexto

Definido Rust como lenguaje, se evaluó qué biblioteca gráfica utilizar para construir la interfaz de escritorio en Windows: tablas de precios, formularios de compra/venta, configuración de alertas, simulador de venta, histórico y ajustes.

## Alternativas evaluadas

1. **Tauri v2 (Rust + WebView2 + HTML/CSS/JS)**
   - *Ventajas:* UI muy pulida y moderna, binario muy pequeño (~5–10 MB) al reutilizar Edge WebView2.
   - *Desventajas:* Introduce un segundo stack tecnológico (HTML/CSS/TypeScript/Node) y capa IPC entre frontend y backend.
2. **`iced` (100% Rust, arquitectura Elm)**
   - *Ventajas:* UI declarativa moderna en Rust puro.
   - *Desventajas:* Ecosistema más cambiante entre versiones y mayor cantidad de código repetitivo para formularios y tablas densas de datos financieros.
3. **`egui` / `eframe` + `egui_extras` (100% Rust, modo inmediato)**
   - *Ventajas:* Un solo lenguaje sin capa web ni Node.js; excelente productividad para paneles con KPIs, formularios reactivos y tablas redimensionables (`TableBuilder`); consumo mínimo cuando la ventana está oculta; control directo del viewport (`ViewportCommand::Visible(false)` / `CancelClose`) para minimizar a la bandeja del sistema.
   - *Desventajas:* Su estética es propia (estilo herramienta técnica moderna) y no imita controles nativos WinUI.

## Decisión

Se selecciona **`egui` (`eframe`)** junto con **`egui_extras`** para tablas y **`rfd`** para diálogos nativos de abrir/guardar archivos de Windows.

## Justificación

- Mantiene el repositorio **100% en Rust** (un solo `Cargo.toml`, un solo comando `cargo build`), cumpliendo la preferencia por evitar stacks web intermedios.
- Para una herramienta orientada a datos (precios, portafolio, historial y simulador en tiempo real), el paradigma de modo inmediato de `egui` elimina desincronizaciones de estado: el simulador de venta recalcula y muestra resultados instantáneamente mientras el usuario escribe.
- Se desacopla la lectura de SQLite del ciclo de renderizado (`update()`): el estado se mantiene cacheado en `CryptoApp` y solo se recarga cuando ocurre un cambio de usuario o llega un `PollUpdate` por canal `mpsc`, evitando consultas a disco por frame.

## Consecuencias

- Se aplica `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` en `src/main.rs` para que las compilaciones `--release` en Windows no abran consola de comandos.
- El cierre de ventana (`X`) se intercepta mediante `ViewportCommand::CancelClose` + `ViewportCommand::Visible(false)` cuando "Minimizar a bandeja" está habilitado.
