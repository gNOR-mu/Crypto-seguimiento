//! Librería principal de **Crypto Seguimiento**: aplicación de escritorio en Windows
//! escrita en Rust + `egui` para el seguimiento periódico de criptomonedas, alertas
//! de escritorio y portafolio en CLP.

/// Versión actual de la aplicación leída desde `Cargo.toml`.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod alerts;
pub mod domain;
pub mod ioexport;
pub mod platform;
pub mod poller;
pub mod portfolio;
pub mod provider;
pub mod security;
pub mod storage;
pub mod ui;
