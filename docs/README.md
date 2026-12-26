# Decisiones de Arquitectura (ADRs) — Crypto Seguimiento

Esta carpeta documenta las principales decisiones técnicas tomadas durante el diseño e implementación de **Crypto Seguimiento**, explicando el **contexto**, las **alternativas evaluadas**, la **decisión final**, su **justificación** y los **compromisos (*trade-offs*)** asumidos.

## Índice de documentos

| Documento | Tema | Resumen de la decisión |
| :--- | :--- | :--- |
| [01-rust-vs-go.md](./01-rust-vs-go.md) | Lenguaje principal | Elegir **Rust** sobre Go para minimizar consumo en segundo plano, obtener aritmética decimal exacta e integración nativa con Windows. |
| [02-gui-egui.md](./02-gui-egui.md) | Framework de escritorio (GUI) | Elegir **`egui` (`eframe`)** para mantener el proyecto 100% en Rust sin capa web y ofrecer tablas rápidas para seguimiento financiero. |
| [03-proveedor-precios.md](./03-proveedor-precios.md) | Proveedor de precios | Abstraer mediante el trait **`PriceProvider`** e iniciar con **CoinGecko API** (`CLP` + `USD` directos), dejando la puerta abierta a Binance. |
| [04-almacenamiento-sqlite.md](./04-almacenamiento-sqlite.md) | Persistencia local | Usar **SQLite embebido (`rusqlite` bundled)** en `%APPDATA%` con modo WAL y columnas numéricas financieras en `TEXT`. |
| [05-portafolio-dca-decimal.md](./05-portafolio-dca-decimal.md) | Portafolio, DCA y simulador | Aplicar **Costo Promedio Ponderado (DCA)** en CLP y USD con **`rust_decimal::Decimal`** y soporte de comisiones y simulador de venta. |
| [06-windows-tray-notificaciones.md](./06-windows-tray-notificaciones.md) | Experiencia nativa Windows | Combinar **`tray-icon`** (tooltip dinámico acotado a 127 UTF-16), **`winrt-notification`** (Toast) y **`winreg`** (autostart HKCU). |

## Principios transversales aplicados

1. **Separación por capas:** el dominio (`src/domain`), el cálculo financiero (`src/portfolio`), las alertas (`src/alerts`) y el formateo del tooltip (`src/platform/tooltip.rs`) son funciones puras sin efectos secundarios, lo que permite probarlos de manera determinista sin interfaz gráfica ni red.
2. **Aislamiento de plataforma:** las dependencias exclusivas de Windows (`tray-icon`, `winrt-notification`, `winreg`) se declaran bajo `[target.'cfg(windows)'.dependencies]` y se exponen detrás de una interfaz común en `src/platform`, manteniendo `cargo test` y `cargo clippy` funcionales en cualquier sistema operativo.
3. **Cero dependencias externas en tiempo de ejecución:** el ejecutable final (`.exe`) incluye SQLite compilado estáticamente (`bundled`), TLS puro en Rust (`rustls-tls`) e ícono embebido (`include_bytes!`).
