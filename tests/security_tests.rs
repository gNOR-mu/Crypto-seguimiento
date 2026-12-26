use std::fs;
use std::io::{Cursor, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use chrono::Utc;
use rusqlite::Connection;
use rust_decimal::Decimal;
use secrecy::SecretString;

use crypto_seguimiento::domain::{Asset, Transaction, TransactionType};
use crypto_seguimiento::ioexport;
use crypto_seguimiento::provider::coingecko::{CoinGeckoProvider, MAX_RESPONSE_BYTES};
use crypto_seguimiento::provider::{PriceProvider, ProviderError};
use crypto_seguimiento::security::{
    self, EnvelopePurpose, KdfParams, MasterKey, PASSWORD_HEADER_LEN, SecurityError,
};
use crypto_seguimiento::storage::{StorageError, Store, VaultFileStatus, VaultMode};
use crypto_seguimiento::ui::lifecycle::{
    PasswordConfirmStatus, evaluate_password_confirmation, should_auto_lock,
};

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "crypto_seg_sec_test_{prefix}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("crear directorio temporal");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn secret(s: &str) -> SecretString {
    SecretString::from(s.to_string())
}

fn sample_tx() -> Transaction {
    let now = Utc::now();
    Transaction {
        id: 0,
        asset_id: "uniswap".into(),
        symbol: "UNI".into(),
        tx_type: TransactionType::Buy,
        quantity: Decimal::from_str("10.5").unwrap(),
        unit_price_clp: Decimal::from_str("6500").unwrap(),
        unit_price_usd: Decimal::from_str("6.8").unwrap(),
        total_clp: Decimal::from_str("68250").unwrap(),
        fee_clp: Decimal::from_str("250").unwrap(),
        usd_clp_rate: Decimal::from_str("955").unwrap(),
        notes: "Compra confidencial".into(),
        occurred_at: now,
        created_at: now,
    }
}

#[test]
fn argon2id_xchacha20_roundtrip_and_owasp_defaults() {
    let owasp = KdfParams::owasp_default();
    assert_eq!(owasp.m_cost_kib, 65_536);
    assert_eq!(owasp.t_cost, 3);
    assert_eq!(owasp.p_cost, 1);

    let pass = secret("frase-maestra-segura-2026!");
    let plaintext = b"datos sensibles de portafolio CLP";

    let sealed =
        security::seal_with_password(plaintext, &pass, EnvelopePurpose::VaultDbPassword, owasp)
            .expect("seal con parámetros OWASP");

    assert_eq!(&sealed[0..4], security::ENVELOPE_MAGIC);
    assert_eq!(
        security::inspect_envelope_purpose(&sealed).unwrap(),
        EnvelopePurpose::VaultDbPassword
    );
    assert!(
        !sealed
            .windows(plaintext.len())
            .any(|window| window == plaintext),
        "el texto plano no debe aparecer en el sobre cifrado"
    );

    let (opened, _key, header) =
        security::open_with_password(&sealed, &pass, EnvelopePurpose::VaultDbPassword)
            .expect("open con parámetros OWASP");
    assert_eq!(opened.as_slice(), plaintext);
    assert_eq!(header.params, owasp);
    assert_eq!(header.purpose, EnvelopePurpose::VaultDbPassword);

    // Contraseñas débiles deben rechazarse.
    assert!(matches!(
        security::validate_passphrase("corta"),
        Err(SecurityError::WeakPassphrase(_))
    ));
    assert!(matches!(
        security::validate_passphrase("              "),
        Err(SecurityError::WeakPassphrase(_))
    ));
}

#[test]
fn envelope_rejects_wrong_password_tampered_header_tampered_ciphertext_and_wrong_purpose() {
    let pass = secret("clave-correcta-larga-123");
    let wrong = secret("clave-incorrecta-larga-456");
    let plaintext = b"contenido autenticado";

    let sealed = security::seal_with_password(
        plaintext,
        &pass,
        EnvelopePurpose::VaultDbPassword,
        KdfParams::fast_for_test(),
    )
    .unwrap();

    // Contraseña incorrecta.
    assert!(matches!(
        security::open_with_password(&sealed, &wrong, EnvelopePurpose::VaultDbPassword),
        Err(SecurityError::AuthenticationFailed)
    ));

    // Separación de dominios: VaultDbPassword != BackupJson.
    assert!(matches!(
        security::open_with_password(&sealed, &pass, EnvelopePurpose::BackupJson),
        Err(SecurityError::WrongPurpose)
    ));

    // Manipular un bit en cada región crítica del encabezado AAD y del ciphertext/tag.
    for idx in [
        0usize,
        4,
        6,
        10,
        14,
        18,
        34,
        PASSWORD_HEADER_LEN,
        sealed.len() - 1,
    ] {
        let mut tampered = sealed.clone();
        tampered[idx] ^= 0x01;
        assert!(
            security::open_with_password(&tampered, &pass, EnvelopePurpose::VaultDbPassword)
                .is_err(),
            "debe rechazar alteración en byte {idx}"
        );
    }

    // Cambiar el byte de propósito en el encabezado debe fallar por WrongPurpose o validación.
    let mut swapped_purpose = sealed.clone();
    swapped_purpose[5] = EnvelopePurpose::BackupJson as u8;
    assert!(
        security::open_with_password(&swapped_purpose, &pass, EnvelopePurpose::BackupJson).is_err()
    );
}

#[test]
fn envelope_generates_unique_random_nonces() {
    let pass = secret("clave-nonces-unicos-12345");
    let key = MasterKey::generate_random().unwrap();
    let salt = security::random_bytes::<16>().unwrap();
    let params = KdfParams::fast_for_test();

    let s1 = security::seal_with_derived_key(
        b"mismo texto",
        &key,
        &salt,
        params,
        EnvelopePurpose::VaultDbPassword,
    )
    .unwrap();
    let s2 = security::seal_with_derived_key(
        b"mismo texto",
        &key,
        &salt,
        params,
        EnvelopePurpose::VaultDbPassword,
    )
    .unwrap();

    let h1 = security::parse_password_header(&s1).unwrap();
    let h2 = security::parse_password_header(&s2).unwrap();
    assert_ne!(h1.nonce, h2.nonce);
    assert_ne!(s1, s2);

    let p1 =
        security::seal_with_password(b"mismo texto", &pass, EnvelopePurpose::BackupJson, params)
            .unwrap();
    let p2 =
        security::seal_with_password(b"mismo texto", &pass, EnvelopePurpose::BackupJson, params)
            .unwrap();
    assert_ne!(p1, p2);
}

#[test]
fn encrypted_sqlite_vault_password_roundtrip_rekey_and_tamper_rejection() {
    let dir = TempDir::new("vault_pw");
    let vault_path = dir.path.join("data.db.enc");
    let pass1 = secret("contrasena-inicial-segura!");
    let pass2 = secret("contrasena-rotada-segura!!");

    let store =
        Store::open_encrypted_with_password(&vault_path, &pass1, KdfParams::fast_for_test())
            .unwrap();
    assert_eq!(store.vault_mode(), VaultMode::PasswordProtected);
    assert_eq!(
        Store::inspect_vault(&vault_path).unwrap(),
        VaultFileStatus::PasswordProtected
    );

    store.create_transaction(&sample_tx()).unwrap();

    // El archivo en disco no debe contener SQLite ni datos en texto plano.
    let raw = fs::read(&vault_path).unwrap();
    assert!(!raw.starts_with(b"SQLite format 3"));
    assert!(!raw.windows(19).any(|w| w == b"Compra confidencial"));

    // Verificar contraseña actual.
    assert!(store.verify_master_password(&pass1).unwrap());
    assert!(!store.verify_master_password(&pass2).unwrap());

    // Rekey a nueva contraseña maestra.
    store
        .set_master_password(&pass2, KdfParams::fast_for_test())
        .unwrap();
    assert!(matches!(
        Store::open_encrypted_with_password(&vault_path, &pass1, KdfParams::fast_for_test()),
        Err(StorageError::WrongPassword)
    ));

    let reopened =
        Store::open_encrypted_with_password(&vault_path, &pass2, KdfParams::fast_for_test())
            .unwrap();
    let txs = reopened.list_transactions(None, true).unwrap();
    assert_eq!(txs.len(), 1);
    assert_eq!(txs[0].notes, "Compra confidencial");

    // Manipular un bit del archivo cifrado -> debe fallar al abrir.
    let mut tampered = fs::read(&vault_path).unwrap();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x80;
    fs::write(&vault_path, &tampered).unwrap();
    assert!(
        Store::open_encrypted_with_password(&vault_path, &pass2, KdfParams::fast_for_test())
            .is_err()
    );
}

#[test]
fn encrypted_sqlite_vault_os_key_roundtrip_and_lock_and_wipe() {
    let dir = TempDir::new("vault_os");
    let vault_path = dir.path.join("data.db.enc");
    let key = MasterKey::generate_random().unwrap();
    let key_copy = key.clone_key();
    let wrong_key = MasterKey::generate_random().unwrap();

    // Debug de MasterKey debe estar redactado.
    assert_eq!(format!("{key:?}"), "MasterKey([REDACTED])");

    let store = Store::open_encrypted_with_key(&vault_path, key).unwrap();
    assert_eq!(store.vault_mode(), VaultMode::OsProtected);
    assert_eq!(
        Store::inspect_vault(&vault_path).unwrap(),
        VaultFileStatus::OsProtected
    );
    store.create_transaction(&sample_tx()).unwrap();

    // Clave equivocada debe fallar.
    assert!(Store::open_encrypted_with_key(&vault_path, wrong_key).is_err());

    // Bloqueo explícito impide lecturas y escrituras posteriores.
    store.lock_and_wipe();
    assert!(matches!(
        store.list_transactions(None, true),
        Err(StorageError::VaultLocked)
    ));
    assert!(matches!(
        store.create_transaction(&sample_tx()),
        Err(StorageError::VaultLocked)
    ));

    // Reabrir con la clave válida recupera la transacción.
    let reopened = Store::open_encrypted_with_key(&vault_path, key_copy).unwrap();
    let txs = reopened.list_transactions(None, true).unwrap();
    assert_eq!(txs.len(), 1);
    assert_eq!(txs[0].asset_id, "uniswap");
}

#[test]
fn legacy_plaintext_db_migration_encrypts_scrubs_api_key_and_wipes_old_files() {
    let dir = TempDir::new("legacy_mig");
    let legacy_path = dir.path.join("data.db");
    let wal_path = dir.path.join("data.db-wal");
    let shm_path = dir.path.join("data.db-shm");
    let vault_path = dir.path.join("data.db.enc");

    // Crear DB heredada en texto plano con una transacción y coingecko_api_key.
    {
        let legacy_store = Store::open(&legacy_path).unwrap();
        legacy_store.create_transaction(&sample_tx()).unwrap();
        drop(legacy_store);

        let conn = Connection::open(&legacy_path).unwrap();
        let _ = conn.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        );
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES ('coingecko_api_key', 'CG-legacy-secret')",
            [],
        )
        .unwrap();
    }
    assert!(
        wal_path.exists(),
        "data.db-wal debe existir antes de migrar"
    );
    assert!(
        shm_path.exists(),
        "data.db-shm debe existir antes de migrar"
    );

    let pass = secret("contrasena-migracion-2026!");
    let (migrated, extracted_key) = Store::migrate_legacy_plaintext_with_password(
        &legacy_path,
        &vault_path,
        &pass,
        KdfParams::fast_for_test(),
    )
    .unwrap();

    // La API Key heredada fue extraída y eliminada de la DB cifrada.
    use secrecy::ExposeSecret;
    assert_eq!(
        extracted_key.as_ref().map(ExposeSecret::expose_secret),
        Some("CG-legacy-secret")
    );
    assert!(migrated.take_legacy_api_key().unwrap().is_none());

    // Archivos heredados en texto plano eliminados.
    assert!(!legacy_path.exists());
    assert!(!wal_path.exists());
    assert!(!shm_path.exists());
    assert!(vault_path.exists());

    // La bóveda cifrada conserva la transacción y no contiene el secreto en texto plano.
    let raw = fs::read(&vault_path).unwrap();
    assert!(!raw.windows(16).any(|w| w == b"CG-legacy-secret"));
    let txs = migrated.list_transactions(None, true).unwrap();
    assert_eq!(txs.len(), 1);
    assert_eq!(txs[0].notes, "Compra confidencial");
    drop(migrated);

    // Reabrir desde disco confirma que el encabezado WAL normalizado persiste correctamente.
    let reopened =
        Store::open_encrypted_with_password(&vault_path, &pass, KdfParams::fast_for_test())
            .unwrap();
    let reopened_txs = reopened.list_transactions(None, true).unwrap();
    assert_eq!(reopened_txs.len(), 1);
    assert_eq!(reopened_txs[0].notes, "Compra confidencial");
}

#[test]
fn encrypted_backup_roundtrip_wrong_password_tamper_and_domain_separation() {
    let pass = secret("respaldo-cifrado-seguro-99");
    let wrong = secret("otra-clave-respaldo-00000");
    let txs = vec![sample_tx()];

    let mut encrypted = Vec::new();
    ioexport::export_encrypted_backup(&mut encrypted, &txs, &pass, KdfParams::fast_for_test())
        .unwrap();

    assert_eq!(
        security::inspect_envelope_purpose(&encrypted).unwrap(),
        EnvelopePurpose::BackupJson
    );
    assert!(!encrypted.windows(19).any(|w| w == b"Compra confidencial"));

    let restored = ioexport::import_encrypted_backup(Cursor::new(&encrypted), &pass).unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].notes, "Compra confidencial");
    assert_eq!(restored[0].total_clp, Decimal::from_str("68250").unwrap());

    // Contraseña errónea.
    assert!(ioexport::import_encrypted_backup(Cursor::new(&encrypted), &wrong).is_err());

    // Tamper de 1 bit.
    let mut tampered = encrypted.clone();
    let idx = tampered.len() - 5;
    tampered[idx] ^= 0x40;
    assert!(ioexport::import_encrypted_backup(Cursor::new(&tampered), &pass).is_err());

    // Un sobre VaultDbPassword no debe aceptarse como BackupJson.
    let db_envelope = security::seal_with_password(
        b"{}",
        &pass,
        EnvelopePurpose::VaultDbPassword,
        KdfParams::fast_for_test(),
    )
    .unwrap();
    assert!(ioexport::import_encrypted_backup(Cursor::new(&db_envelope), &pass).is_err());
}

#[test]
fn coingecko_enforces_https_rejects_non_loopback_http_caps_body_size_and_redacts_debug() {
    let secret_key = "CG-super-secret-value-42";
    let provider = CoinGeckoProvider::new(Some(secret(secret_key)));

    // Debug jamás debe filtrar la API Key.
    let dbg = format!("{provider:?}");
    assert!(
        !dbg.contains(secret_key),
        "Debug de CoinGeckoProvider no debe exponer la API Key: {dbg}"
    );
    assert!(dbg.contains("[REDACTED]"));

    // Rechazar endpoints HTTP no cifrados.
    assert!(matches!(
        provider.set_base_url("http://example.com/api/v3"),
        Err(ProviderError::InsecureEndpoint(_))
    ));
    assert!(matches!(
        CoinGeckoProvider::new_for_local_test("http://example.com/api/v3", None),
        Err(ProviderError::InsecureEndpoint(_))
    ));

    // Servidor loopback que devuelve un cuerpo mayor a MAX_RESPONSE_BYTES (2 MiB).
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut req_buf = [0u8; 1024];
        let _ = stream.read(&mut req_buf);
        let oversized = vec![b'a'; MAX_RESPONSE_BYTES + 1024];
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            oversized.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&oversized);
    });

    let local = CoinGeckoProvider::new_for_local_test(format!("http://{addr}"), None).unwrap();
    let uni = Asset {
        id: "uniswap".into(),
        symbol: "UNI".into(),
        name: "Uniswap".into(),
        enabled: true,
        created_at: Utc::now(),
    };
    let err = local.fetch_prices(&[uni]).unwrap_err();
    assert!(
        matches!(err, ProviderError::ResponseTooLarge { .. }),
        "se esperaba ResponseTooLarge, recibido: {err:?}"
    );

    handle.join().unwrap();
}

#[test]
fn secure_delete_file_wipes_and_removes_file() {
    let dir = TempDir::new("sec_del");
    let target = dir.path.join("secret.bin");
    fs::write(&target, vec![0xAA; 128 * 1024]).unwrap();
    assert!(target.exists());

    security::secure_delete_file(&target).unwrap();
    assert!(!target.exists());

    // Llamarlo sobre un archivo inexistente es idempotente.
    security::secure_delete_file(&target).unwrap();
}

#[test]
fn auto_lock_decision_logic() {
    // Bóveda sin contraseña maestra: nunca auto-bloquea.
    assert!(!should_auto_lock(false, false, 1, 9999));
    // Ya bloqueada: no vuelve a disparar bloqueo.
    assert!(!should_auto_lock(true, true, 1, 9999));
    // auto_lock_minutes == 0: desactivado.
    assert!(!should_auto_lock(true, false, 0, 9999));
    // Antes del umbral: sigue desbloqueada.
    assert!(!should_auto_lock(true, false, 15, 14 * 60 + 59));
    // Al alcanzar o superar el umbral: bloquea.
    assert!(should_auto_lock(true, false, 15, 15 * 60));
    assert!(should_auto_lock(true, false, 15, 20 * 60));
}

#[test]
fn password_confirmation_feedback_reports_empty_match_and_mismatch() {
    assert_eq!(
        evaluate_password_confirmation("", ""),
        PasswordConfirmStatus::Empty
    );
    assert_eq!(
        evaluate_password_confirmation("contrasena123", ""),
        PasswordConfirmStatus::Empty
    );
    assert_eq!(
        evaluate_password_confirmation("contrasena123", "contrasena"),
        PasswordConfirmStatus::Mismatch
    );
    assert_eq!(
        evaluate_password_confirmation("", "algo"),
        PasswordConfirmStatus::Mismatch
    );
    assert_eq!(
        evaluate_password_confirmation("contrasena123", "contrasena123"),
        PasswordConfirmStatus::Matches
    );
}

#[test]
fn deleted_alert_rule_persists_across_encrypted_vault_reopen_and_never_triggers() {
    use std::collections::HashMap;
    use std::sync::Arc;

    use crypto_seguimiento::domain::{
        AlertRule, AssetSearchResult, Currency, PriceQuote, ReferenceMode, RuleType,
    };
    use crypto_seguimiento::poller;
    use crypto_seguimiento::provider::ProviderRegistry;

    struct StaticPriceProvider;

    impl PriceProvider for StaticPriceProvider {
        fn name(&self) -> &'static str {
            "coingecko"
        }

        fn fetch_prices(
            &self,
            assets: &[Asset],
        ) -> Result<HashMap<String, PriceQuote>, ProviderError> {
            let now = Utc::now();
            Ok(assets
                .iter()
                .map(|a| {
                    (
                        a.id.clone(),
                        PriceQuote {
                            asset_id: a.id.clone(),
                            price_clp: Decimal::from(7000),
                            price_usd: Decimal::from(7),
                            change_24h_pct: Decimal::from(2),
                            provider: "coingecko".into(),
                            fetched_at: now,
                        },
                    )
                })
                .collect())
        }

        fn search_assets(&self, _query: &str) -> Result<Vec<AssetSearchResult>, ProviderError> {
            Ok(Vec::new())
        }
    }

    let dir = TempDir::new("deleted_alert_vault");
    let vault_path = dir.path.join("data.db.enc");
    let pass = secret("contrasena-segura-alertas-2026!");

    let registry = ProviderRegistry::new();
    registry.register(Arc::new(StaticPriceProvider));

    // 1. Abrir bóveda cifrada, crear alerta de prueba 0.01%, dispararla y luego eliminarla.
    let rule_id = {
        let store =
            Store::open_encrypted_with_password(&vault_path, &pass, KdfParams::fast_for_test())
                .unwrap();

        let id = store
            .create_alert_rule(&AlertRule {
                id: 0,
                asset_id: "uniswap".into(),
                name: "Test 0.01%".into(),
                rule_type: RuleType::PctChangeAbs,
                currency: Currency::Clp,
                reference_mode: ReferenceMode::Manual,
                reference_price: Decimal::from(6500),
                threshold_value: Decimal::from_str("0.01").unwrap(),
                cooldown_minutes: 0,
                one_shot: false,
                enabled: true,
                last_triggered_at: None,
                created_at: Utc::now(),
            })
            .unwrap();

        let first = poller::run_once(&store, &registry, 10);
        assert_eq!(first.triggered_alerts.len(), 1);
        assert_eq!(store.list_alert_events(10).unwrap().len(), 1);

        store.delete_alert_rule(id).unwrap();
        assert!(store.list_alert_rules(false).unwrap().is_empty());
        assert!(store.list_alert_events(10).unwrap().is_empty());
        assert!(
            !store
                .mark_alert_rule_triggered(id, Utc::now(), false)
                .unwrap(),
            "marcar una regla eliminada debe retornar false"
        );

        store.lock_and_wipe();
        id
    };

    // 2. Reabrir la bóveda cifrada desde disco: la alerta eliminada no debe existir ni dispararse.
    let reopened =
        Store::open_encrypted_with_password(&vault_path, &pass, KdfParams::fast_for_test())
            .unwrap();
    assert!(
        reopened.list_alert_rules(false).unwrap().is_empty(),
        "la regla eliminada ({rule_id}) no debe reaparecer tras reabrir la bóveda"
    );
    assert!(reopened.list_alert_events(10).unwrap().is_empty());

    let after_reopen = poller::run_once(&reopened, &registry, 10);
    assert!(
        after_reopen.triggered_alerts.is_empty(),
        "una alerta eliminada nunca debe dispararse al reabrir la aplicación"
    );
}
