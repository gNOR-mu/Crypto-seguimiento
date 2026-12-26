#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;

use crypto_seguimiento::platform::{SingleInstanceGuard, load_app_icon_rgba_resized};
use crypto_seguimiento::provider::ProviderRegistry;
use crypto_seguimiento::provider::coingecko::CoinGeckoProvider;
use crypto_seguimiento::storage::Store;
use crypto_seguimiento::ui::CryptoApp;
use eframe::egui;

fn main() -> eframe::Result<()> {
    // Garantizar una sola instancia en ejecución. Si ya existe una instancia activa,
    // se le envía una señal para traer su ventana al frente y este proceso sale limpio.
    let single_instance = match SingleInstanceGuard::acquire() {
        Ok(Some(guard)) => Some(guard),
        Ok(None) => return Ok(()),
        Err(_) => None,
    };

    let db_path = Store::default_db_path().expect("no se pudo resolver la ruta de datos local");
    let store = Store::open(&db_path).expect("no se pudo inicializar la base de datos SQLite");
    let settings = store.get_settings().unwrap_or_default();

    let coingecko = Arc::new(CoinGeckoProvider::new(settings.coingecko_api_key.clone()));
    let registry = ProviderRegistry::new();
    registry.register(coingecko.clone());

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Crypto Seguimiento — Precios y Portafolio CLP")
        .with_inner_size([1120.0, 740.0])
        .with_min_inner_size([880.0, 560.0]);

    if let Some((rgba, width, height)) = load_app_icon_rgba_resized(256) {
        viewport = viewport.with_icon(Arc::new(egui::IconData {
            rgba,
            width,
            height,
        }));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Crypto Seguimiento",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(CryptoApp::new(
                cc,
                store,
                registry,
                coingecko,
                single_instance,
            )))
        }),
    )
}
