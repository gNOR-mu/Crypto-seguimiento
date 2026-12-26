#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs;
use std::path::Path;
use std::sync::Arc;

use crypto_seguimiento::platform::{
    self, SingleInstanceGuard, load_app_icon_rgba_resized, load_named_secret, protect_local_secret,
    save_named_secret, unprotect_local_secret,
};
use crypto_seguimiento::provider::ProviderRegistry;
use crypto_seguimiento::provider::coingecko::CoinGeckoProvider;
use crypto_seguimiento::security::{self, MasterKey};
use crypto_seguimiento::storage::{Store, VaultFileStatus};
use crypto_seguimiento::ui::{CryptoApp, StartupState};
use eframe::egui;
use secrecy::SecretString;

const OS_KEY_PURPOSE: &str = "vault_master_key";
const COINGECKO_SECRET_NAME: &str = "coingecko_api_key";

fn main() -> eframe::Result<()> {
    // Mitigar DLL Hijacking antes de cargar bibliotecas dinámicas adicionales.
    platform::harden_process();

    // Garantizar una sola instancia en ejecución. Si ya existe una instancia activa,
    // se le envía una señal para traer su ventana al frente y este proceso sale limpio.
    let single_instance = match SingleInstanceGuard::acquire() {
        Ok(Some(guard)) => Some(guard),
        Ok(None) => return Ok(()),
        Err(_) => None,
    };

    let data_dir =
        Store::default_data_dir().expect("no se pudo resolver la carpeta de datos local");
    let vault_path = Store::default_vault_path().expect("no se pudo resolver la ruta de la bóveda");
    let legacy_db_path =
        Store::default_db_path().expect("no se pudo resolver la ruta de datos heredada");
    let os_key_path =
        Store::default_os_key_path().expect("no se pudo resolver la ruta de la clave local");

    let startup = resolve_startup_state(&data_dir, &vault_path, &legacy_db_path, &os_key_path);

    let initial_api_key =
        if matches!(startup, StartupState::Unlocked { .. }) && platform::dpapi_supported() {
            load_named_secret(&data_dir, COINGECKO_SECRET_NAME)
                .ok()
                .flatten()
        } else {
            None
        };

    let coingecko = Arc::new(CoinGeckoProvider::new(initial_api_key));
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
                startup,
                registry,
                coingecko,
                single_instance,
            )))
        }),
    )
}

fn resolve_startup_state(
    data_dir: &Path,
    vault_path: &Path,
    legacy_db_path: &Path,
    os_key_path: &Path,
) -> StartupState {
    let status = Store::inspect_vault(vault_path)
        .expect("no se pudo inspeccionar el encabezado de la bóveda cifrada");

    match status {
        VaultFileStatus::PasswordProtected => StartupState::LockedPassword {
            data_dir: data_dir.to_path_buf(),
            vault_path: vault_path.to_path_buf(),
        },
        VaultFileStatus::OsProtected => {
            if !platform::dpapi_supported() {
                panic!("la bóveda requiere Windows DPAPI para descifrarse");
            }
            let enc_key =
                fs::read(os_key_path).expect("no se pudo leer el archivo de clave local vault.key");
            let raw_key = unprotect_local_secret(&enc_key, OS_KEY_PURPOSE)
                .expect("no se pudo descifrar vault.key con Windows DPAPI");
            let key_bytes: [u8; 32] = raw_key
                .as_slice()
                .try_into()
                .expect("la clave maestra local tiene longitud inválida");
            let key = MasterKey::from_bytes(key_bytes);

            let store = Store::open_encrypted_with_key(vault_path, key)
                .expect("no se pudo abrir la bóveda cifrada local");
            if let Ok(Some(leftover_key)) = store.take_legacy_api_key() {
                let _ = save_named_secret(data_dir, COINGECKO_SECRET_NAME, &leftover_key);
            }

            StartupState::Unlocked {
                store,
                data_dir: data_dir.to_path_buf(),
                vault_path: vault_path.to_path_buf(),
            }
        }
        VaultFileStatus::Missing => {
            if platform::dpapi_supported() {
                let key = MasterKey::generate_random()
                    .expect("no se pudo generar entropía para la clave local");
                let protected = protect_local_secret(key.expose_bytes(), OS_KEY_PURPOSE)
                    .expect("no se pudo proteger la clave local con Windows DPAPI");
                security::write_file_atomic_restricted(os_key_path, &protected)
                    .expect("no se pudo guardar vault.key");

                let (store, legacy_api_key): (Store, Option<SecretString>) =
                    if legacy_db_path.exists() {
                        Store::migrate_legacy_plaintext_with_key(legacy_db_path, vault_path, key)
                            .expect("no se pudo migrar data.db a la bóveda cifrada")
                    } else {
                        let s = Store::open_encrypted_with_key(vault_path, key)
                            .expect("no se pudo crear la bóveda cifrada local");
                        (s, None)
                    };

                if let Some(api_key) = legacy_api_key {
                    let _ = save_named_secret(data_dir, COINGECKO_SECRET_NAME, &api_key);
                }

                StartupState::Unlocked {
                    store,
                    data_dir: data_dir.to_path_buf(),
                    vault_path: vault_path.to_path_buf(),
                }
            } else {
                StartupState::NeedsInitialPassword {
                    data_dir: data_dir.to_path_buf(),
                    vault_path: vault_path.to_path_buf(),
                    legacy_db_path: legacy_db_path.to_path_buf(),
                }
            }
        }
    }
}
