//! Capa de persistencia local sobre SQLite embebido (`rusqlite` con `bundled` y `serialize`).
//!
//! En modo bóveda cifrada (`OsProtected` o `PasswordProtected`), la base de datos SQLite
//! vive únicamente en memoria durante la sesión desbloqueada y se serializa/cifra en disco
//! con `XChaCha20-Poly1305` (y `Argon2id` cuando usa contraseña maestra) tras cada escritura.

use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use directories::ProjectDirs;
use rusqlite::{Connection, DatabaseName, OptionalExtension, params};
use rust_decimal::Decimal;
use secrecy::SecretString;
use thiserror::Error;
use zeroize::Zeroizing;

use crate::domain::{
    AlertEvent, AlertRule, Asset, Currency, PriceQuote, PriceSnapshot, ReferenceMode, RuleType,
    SavedSimulation, Settings, Transaction, TransactionType,
};
use crate::security::{self, EnvelopePurpose, KdfParams, MasterKey, SALT_LEN, SecurityError};

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("error de SQLite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("error de sistema de archivos: {0}")]
    Io(#[from] std::io::Error),
    #[error("error de seguridad: {0}")]
    Security(#[from] SecurityError),
    #[error("datos inválidos: {0}")]
    Validation(String),
    #[error("la bóveda está bloqueada")]
    VaultLocked,
    #[error("contraseña maestra incorrecta")]
    WrongPassword,
    #[error("el lock interno de la base de datos fue envenenado")]
    LockPoisoned,
}

/// Modo de protección activo del repositorio actual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultMode {
    InMemory,
    Plaintext,
    OsProtected,
    PasswordProtected,
}

/// Estado detectado del archivo cifrado `data.db.enc` en disco.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultFileStatus {
    Missing,
    OsProtected,
    PasswordProtected,
}

enum VaultBackend {
    Password {
        path: PathBuf,
        key: MasterKey,
        salt: [u8; SALT_LEN],
        params: KdfParams,
    },
    OsKey {
        path: PathBuf,
        key: MasterKey,
    },
}

impl VaultBackend {
    fn mode(&self) -> VaultMode {
        match self {
            Self::Password { .. } => VaultMode::PasswordProtected,
            Self::OsKey { .. } => VaultMode::OsProtected,
        }
    }

    fn path(&self) -> &Path {
        match self {
            Self::Password { path, .. } | Self::OsKey { path, .. } => path,
        }
    }
}

struct StoreInner {
    conn: Connection,
    vault: Option<VaultBackend>,
    plaintext_disk: bool,
    locked: bool,
    dirty: bool,
}

/// Repositorio principal respaldado por SQLite y clonable de forma segura entre hilos.
#[derive(Clone)]
pub struct Store {
    inner: Arc<Mutex<StoreInner>>,
}

impl Store {
    /// Resuelve y protege el directorio estándar de datos por usuario.
    /// En Windows corresponde a `%APPDATA%\CryptoSeguimiento`.
    pub fn default_data_dir() -> Result<PathBuf, StorageError> {
        let dir =
            if let Some(proj) = ProjectDirs::from("cl", "CryptoSeguimiento", "CryptoSeguimiento") {
                proj.data_dir().to_path_buf()
            } else {
                std::env::current_dir()?.join("data")
            };
        fs::create_dir_all(&dir)?;
        let _ = crate::platform::restrict_path_owner_only(&dir);
        Ok(dir)
    }

    /// Resuelve la ruta heredada en texto plano (`data.db`).
    pub fn default_db_path() -> Result<PathBuf, StorageError> {
        Ok(Self::default_data_dir()?.join("data.db"))
    }

    /// Resuelve la ruta estándar de la bóveda cifrada (`data.db.enc`).
    pub fn default_vault_path() -> Result<PathBuf, StorageError> {
        Ok(Self::default_data_dir()?.join("data.db.enc"))
    }

    /// Resuelve la ruta del archivo de clave maestra protegido por Windows DPAPI (`vault.key`).
    pub fn default_os_key_path() -> Result<PathBuf, StorageError> {
        Ok(Self::default_data_dir()?.join("vault.key"))
    }

    /// Inspecciona el encabezado de un archivo de bóveda cifrada sin intentar descifrarlo.
    pub fn inspect_vault(vault_path: &Path) -> Result<VaultFileStatus, StorageError> {
        if !vault_path.exists() {
            return Ok(VaultFileStatus::Missing);
        }
        let blob = fs::read(vault_path)?;
        match security::inspect_envelope_purpose(&blob)? {
            EnvelopePurpose::VaultDbOsKey => Ok(VaultFileStatus::OsProtected),
            EnvelopePurpose::VaultDbPassword => Ok(VaultFileStatus::PasswordProtected),
            _ => Err(StorageError::Security(SecurityError::WrongPurpose)),
        }
    }

    /// Abre o crea una base de datos SQLite sin cifrar (usada para migración/compatibilidad).
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, StorageError> {
        if let Some(parent) = path.as_ref().parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::init_conn(&conn, true)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(StoreInner {
                conn,
                vault: None,
                plaintext_disk: true,
                locked: false,
                dirty: false,
            })),
        })
    }

    /// Crea una base de datos SQLite en memoria aislada para pruebas unitarias.
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        Self::init_conn(&conn, false)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(StoreInner {
                conn,
                vault: None,
                plaintext_disk: false,
                locked: false,
                dirty: false,
            })),
        })
    }

    /// Abre o crea una bóveda cifrada con clave directa de 256 bits (protegida por DPAPI en Windows).
    pub fn open_encrypted_with_key(
        vault_path: &Path,
        key: MasterKey,
    ) -> Result<Self, StorageError> {
        let mut conn = Connection::open_in_memory()?;
        if vault_path.exists() {
            let blob = fs::read(vault_path)?;
            let mut plain = security::open_with_key(&blob, &key, EnvelopePurpose::VaultDbOsKey)?;
            if plain.is_empty() {
                return Err(StorageError::Security(SecurityError::InvalidFormat(
                    "base de datos descifrada vacía".to_string(),
                )));
            }
            normalize_sqlite_header_for_memdb(&mut plain);
            conn.deserialize_read_exact(
                DatabaseName::Main,
                Cursor::new(&plain[..]),
                plain.len(),
                false,
            )?;
            // `sqlite3_deserialize` reemplaza `main`, por lo que siempre hay que re-aplicar pragmas.
            Self::init_conn(&conn, false)?;
            Ok(Self {
                inner: Arc::new(Mutex::new(StoreInner {
                    conn,
                    vault: Some(VaultBackend::OsKey {
                        path: vault_path.to_path_buf(),
                        key,
                    }),
                    plaintext_disk: false,
                    locked: false,
                    dirty: false,
                })),
            })
        } else {
            Self::init_conn(&conn, false)?;
            let backend = VaultBackend::OsKey {
                path: vault_path.to_path_buf(),
                key,
            };
            persist_vault_locked(&conn, &backend)?;
            Ok(Self {
                inner: Arc::new(Mutex::new(StoreInner {
                    conn,
                    vault: Some(backend),
                    plaintext_disk: false,
                    locked: false,
                    dirty: false,
                })),
            })
        }
    }

    /// Abre o crea una bóveda cifrada con contraseña maestra (Argon2id + XChaCha20-Poly1305).
    pub fn open_encrypted_with_password(
        vault_path: &Path,
        passphrase: &SecretString,
        params: KdfParams,
    ) -> Result<Self, StorageError> {
        let mut conn = Connection::open_in_memory()?;
        if vault_path.exists() {
            let blob = fs::read(vault_path)?;
            let (mut plain, key, header) =
                security::open_with_password(&blob, passphrase, EnvelopePurpose::VaultDbPassword)
                    .map_err(|err| match err {
                    SecurityError::AuthenticationFailed => StorageError::WrongPassword,
                    other => StorageError::Security(other),
                })?;
            if plain.is_empty() {
                return Err(StorageError::Security(SecurityError::InvalidFormat(
                    "base de datos descifrada vacía".to_string(),
                )));
            }
            normalize_sqlite_header_for_memdb(&mut plain);
            conn.deserialize_read_exact(
                DatabaseName::Main,
                Cursor::new(&plain[..]),
                plain.len(),
                false,
            )?;
            Self::init_conn(&conn, false)?;
            Ok(Self {
                inner: Arc::new(Mutex::new(StoreInner {
                    conn,
                    vault: Some(VaultBackend::Password {
                        path: vault_path.to_path_buf(),
                        key,
                        salt: header.salt,
                        params: header.params,
                    }),
                    plaintext_disk: false,
                    locked: false,
                    dirty: false,
                })),
            })
        } else {
            security::validate_passphrase(secrecy::ExposeSecret::expose_secret(passphrase))?;
            let salt = security::random_bytes::<SALT_LEN>()?;
            let key = security::derive_key(passphrase, &salt, params)?;
            Self::init_conn(&conn, false)?;
            let backend = VaultBackend::Password {
                path: vault_path.to_path_buf(),
                key,
                salt,
                params,
            };
            persist_vault_locked(&conn, &backend)?;
            Ok(Self {
                inner: Arc::new(Mutex::new(StoreInner {
                    conn,
                    vault: Some(backend),
                    plaintext_disk: false,
                    locked: false,
                    dirty: false,
                })),
            })
        }
    }

    /// Migra un `data.db` heredado en texto plano hacia una bóveda cifrada con clave OS,
    /// extrae y elimina cualquier `coingecko_api_key` heredada y borra de forma segura los archivos antiguos.
    pub fn migrate_legacy_plaintext_with_key(
        legacy_path: &Path,
        vault_path: &Path,
        key: MasterKey,
    ) -> Result<(Self, Option<SecretString>), StorageError> {
        let plain_bytes = read_legacy_sqlite_bytes(legacy_path)?;
        let mut conn = Connection::open_in_memory()?;
        conn.deserialize_read_exact(
            DatabaseName::Main,
            Cursor::new(&plain_bytes[..]),
            plain_bytes.len(),
            false,
        )?;
        Self::init_conn(&conn, false)?;
        let legacy_api_key = extract_and_delete_legacy_api_key(&conn)?;

        let backend = VaultBackend::OsKey {
            path: vault_path.to_path_buf(),
            key,
        };
        persist_vault_locked(&conn, &backend)?;

        // Verificar lectura/autenticación del archivo cifrado antes de eliminar el original.
        let verify_blob = fs::read(vault_path)?;
        if let VaultBackend::OsKey { ref key, .. } = backend {
            let _ = security::open_with_key(&verify_blob, key, EnvelopePurpose::VaultDbOsKey)?;
        }

        wipe_legacy_sqlite_files(legacy_path)?;
        Ok((
            Self {
                inner: Arc::new(Mutex::new(StoreInner {
                    conn,
                    vault: Some(backend),
                    plaintext_disk: false,
                    locked: false,
                    dirty: false,
                })),
            },
            legacy_api_key,
        ))
    }

    /// Migra un `data.db` heredado en texto plano hacia una bóveda cifrada con contraseña maestra.
    pub fn migrate_legacy_plaintext_with_password(
        legacy_path: &Path,
        vault_path: &Path,
        passphrase: &SecretString,
        params: KdfParams,
    ) -> Result<(Self, Option<SecretString>), StorageError> {
        security::validate_passphrase(secrecy::ExposeSecret::expose_secret(passphrase))?;
        let plain_bytes = read_legacy_sqlite_bytes(legacy_path)?;
        let mut conn = Connection::open_in_memory()?;
        conn.deserialize_read_exact(
            DatabaseName::Main,
            Cursor::new(&plain_bytes[..]),
            plain_bytes.len(),
            false,
        )?;
        Self::init_conn(&conn, false)?;
        let legacy_api_key = extract_and_delete_legacy_api_key(&conn)?;

        let salt = security::random_bytes::<SALT_LEN>()?;
        let key = security::derive_key(passphrase, &salt, params)?;
        let backend = VaultBackend::Password {
            path: vault_path.to_path_buf(),
            key,
            salt,
            params,
        };
        persist_vault_locked(&conn, &backend)?;

        // Verificar lectura/autenticación del archivo cifrado antes de eliminar el original.
        let verify_blob = fs::read(vault_path)?;
        let _ = security::open_with_password(
            &verify_blob,
            passphrase,
            EnvelopePurpose::VaultDbPassword,
        )?;

        wipe_legacy_sqlite_files(legacy_path)?;
        Ok((
            Self {
                inner: Arc::new(Mutex::new(StoreInner {
                    conn,
                    vault: Some(backend),
                    plaintext_disk: false,
                    locked: false,
                    dirty: false,
                })),
            },
            legacy_api_key,
        ))
    }

    /// Retorna el modo de cifrado actual de la base de datos.
    pub fn vault_mode(&self) -> VaultMode {
        let Ok(guard) = self.inner.lock() else {
            return VaultMode::InMemory;
        };
        if let Some(ref v) = guard.vault {
            v.mode()
        } else if guard.plaintext_disk {
            VaultMode::Plaintext
        } else {
            VaultMode::InMemory
        }
    }

    /// Verifica si `passphrase` coincide con la contraseña maestra actual de la bóveda en disco.
    pub fn verify_master_password(&self, passphrase: &SecretString) -> Result<bool, StorageError> {
        let vault_path = {
            let guard = self.inner.lock().map_err(|_| StorageError::LockPoisoned)?;
            if guard.locked {
                return Err(StorageError::VaultLocked);
            }
            match guard.vault {
                Some(VaultBackend::Password { ref path, .. }) => path.clone(),
                _ => return Ok(false),
            }
        };

        let blob = fs::read(vault_path)?;
        match security::open_with_password(&blob, passphrase, EnvelopePurpose::VaultDbPassword) {
            Ok(_) => Ok(true),
            Err(SecurityError::AuthenticationFailed) => Ok(false),
            Err(other) => Err(StorageError::Security(other)),
        }
    }

    /// Establece o cambia la contraseña maestra, derivando un nuevo salt y recifrando la bóveda.
    pub fn set_master_password(
        &self,
        new_passphrase: &SecretString,
        params: KdfParams,
    ) -> Result<(), StorageError> {
        security::validate_passphrase(secrecy::ExposeSecret::expose_secret(new_passphrase))?;
        let mut guard = self.inner.lock().map_err(|_| StorageError::LockPoisoned)?;
        if guard.locked {
            return Err(StorageError::VaultLocked);
        }
        let path = match guard.vault {
            Some(ref v) => v.path().to_path_buf(),
            None => {
                return Err(StorageError::Validation(
                    "el repositorio actual no está respaldado por una bóveda cifrada".to_string(),
                ));
            }
        };

        let salt = security::random_bytes::<SALT_LEN>()?;
        let key = security::derive_key(new_passphrase, &salt, params)?;
        let new_backend = VaultBackend::Password {
            path,
            key,
            salt,
            params,
        };
        persist_vault_locked(&guard.conn, &new_backend)?;
        guard.vault = Some(new_backend);
        Ok(())
    }

    /// Cambia la protección de la bóveda a clave local OS (DPAPI) y recifra el archivo en disco.
    pub fn switch_to_os_key(&self, key: MasterKey) -> Result<(), StorageError> {
        let mut guard = self.inner.lock().map_err(|_| StorageError::LockPoisoned)?;
        if guard.locked {
            return Err(StorageError::VaultLocked);
        }
        let path = match guard.vault {
            Some(ref v) => v.path().to_path_buf(),
            None => {
                return Err(StorageError::Validation(
                    "el repositorio actual no está respaldado por una bóveda cifrada".to_string(),
                ));
            }
        };

        let new_backend = VaultBackend::OsKey { path, key };
        persist_vault_locked(&guard.conn, &new_backend)?;
        guard.vault = Some(new_backend);
        Ok(())
    }

    /// Lee y elimina cualquier fila heredada `coingecko_api_key` de la tabla `settings`.
    pub fn take_legacy_api_key(&self) -> Result<Option<SecretString>, StorageError> {
        self.with_conn_write(|conn| extract_and_delete_legacy_api_key(conn))
    }

    /// Bloquea la bóveda, intenta persistir cualquier cambio pendiente, borra la clave maestra de RAM y reemplaza la DB por una vacía.
    pub fn lock_and_wipe(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            if !guard.locked
                && guard.dirty
                && let Some(ref vault) = guard.vault
                && persist_vault_locked(&guard.conn, vault).is_ok()
            {
                guard.dirty = false;
            }
            guard.locked = true;
            // Descartar `VaultBackend` dispara Drop -> zeroize + VirtualUnlock en MasterKey.
            guard.vault = None;
            guard.dirty = false;
            if let Ok(empty) = Connection::open_in_memory() {
                guard.conn = empty;
            }
        }
    }

    fn init_conn(conn: &Connection, use_wal: bool) -> Result<(), StorageError> {
        if use_wal {
            conn.execute_batch(
                "
                PRAGMA foreign_keys = ON;
                PRAGMA busy_timeout = 5000;
                PRAGMA journal_mode = WAL;
                ",
            )?;
        } else {
            conn.execute_batch(
                "
                PRAGMA foreign_keys = ON;
                PRAGMA busy_timeout = 5000;
                ",
            )?;
        }

        conn.execute_batch(SCHEMA_SQL)?;

        let asset_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))?;
        if asset_count == 0 {
            conn.execute(
                "INSERT INTO assets (id, symbol, name, enabled, created_at) VALUES (?1, ?2, ?3, 1, ?4)",
                params!["uniswap", "UNI", "Uniswap", Utc::now().to_rfc3339()],
            )?;
        }
        Ok(())
    }

    fn with_conn_read<T, F>(&self, f: F) -> Result<T, StorageError>
    where
        F: FnOnce(&Connection) -> Result<T, StorageError>,
    {
        let guard = self.inner.lock().map_err(|_| StorageError::LockPoisoned)?;
        if guard.locked {
            return Err(StorageError::VaultLocked);
        }
        f(&guard.conn)
    }

    fn with_conn_write<T, F>(&self, f: F) -> Result<T, StorageError>
    where
        F: FnOnce(&mut Connection) -> Result<T, StorageError>,
    {
        let mut guard = self.inner.lock().map_err(|_| StorageError::LockPoisoned)?;
        if guard.locked {
            return Err(StorageError::VaultLocked);
        }
        let result = f(&mut guard.conn)?;
        if guard.vault.is_some() {
            guard.dirty = true;
        }
        if let Some(ref vault) = guard.vault {
            persist_vault_locked(&guard.conn, vault)?;
            guard.dirty = false;
        }
        Ok(result)
    }

    // -------------------------------------------------------------------------
    // Assets
    // -------------------------------------------------------------------------

    /// Lista criptomonedas configuradas, opcionalmente filtrando solo las activas.
    pub fn list_assets(&self, only_enabled: bool) -> Result<Vec<Asset>, StorageError> {
        self.with_conn_read(|conn| {
            let sql = if only_enabled {
                "SELECT id, symbol, name, enabled, created_at FROM assets WHERE enabled = 1 ORDER BY symbol ASC"
            } else {
                "SELECT id, symbol, name, enabled, created_at FROM assets ORDER BY enabled DESC, symbol ASC"
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], |row| {
                let enabled_int: i64 = row.get(3)?;
                let created_raw: String = row.get(4)?;
                Ok(Asset {
                    id: row.get(0)?,
                    symbol: row.get(1)?,
                    name: row.get(2)?,
                    enabled: enabled_int != 0,
                    created_at: parse_dt(&created_raw),
                })
            })?;

            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Inserta o actualiza una criptomoneda seguida.
    pub fn upsert_asset(&self, asset: &Asset) -> Result<(), StorageError> {
        let id = asset.id.trim().to_lowercase();
        let symbol = asset.symbol.trim().to_uppercase();
        let name = asset.name.trim().to_string();
        if id.is_empty() || symbol.is_empty() || name.is_empty() {
            return Err(StorageError::Validation(
                "id, símbolo y nombre de la moneda son obligatorios".to_string(),
            ));
        }
        self.with_conn_write(|conn| {
            conn.execute(
                "INSERT INTO assets (id, symbol, name, enabled, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET
                    symbol = excluded.symbol,
                    name = excluded.name,
                    enabled = excluded.enabled",
                params![
                    id,
                    symbol,
                    name,
                    bool_to_int(asset.enabled),
                    asset.created_at.to_rfc3339()
                ],
            )?;
            Ok(())
        })
    }

    /// Habilita o deshabilita el seguimiento periódico de una criptomoneda.
    pub fn set_asset_enabled(&self, asset_id: &str, enabled: bool) -> Result<(), StorageError> {
        let id = asset_id.trim().to_lowercase();
        self.with_conn_write(|conn| {
            conn.execute(
                "UPDATE assets SET enabled = ?1 WHERE id = ?2",
                params![bool_to_int(enabled), id],
            )?;
            Ok(())
        })
    }

    /// Elimina una criptomoneda y sus registros asociados por cascada.
    pub fn delete_asset(&self, asset_id: &str) -> Result<(), StorageError> {
        let id = asset_id.trim().to_lowercase();
        self.with_conn_write(|conn| {
            conn.execute("DELETE FROM assets WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    // -------------------------------------------------------------------------
    // Price Snapshots
    // -------------------------------------------------------------------------

    /// Persiste un lote de cotizaciones en una sola transacción SQLite.
    pub fn save_price_snapshots(&self, quotes: &[PriceQuote]) -> Result<(), StorageError> {
        if quotes.is_empty() {
            return Ok(());
        }
        self.with_conn_write(|conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO price_snapshots
                        (asset_id, price_clp, price_usd, change_24h_pct, provider, fetched_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                for q in quotes {
                    stmt.execute(params![
                        q.asset_id,
                        q.price_clp.to_string(),
                        q.price_usd.to_string(),
                        q.change_24h_pct.to_string(),
                        q.provider,
                        q.fetched_at.to_rfc3339(),
                    ])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Retorna la cotización más reciente disponible por cada criptomoneda.
    pub fn get_latest_prices(&self) -> Result<HashMap<String, PriceSnapshot>, StorageError> {
        self.with_conn_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT p.id, p.asset_id, p.price_clp, p.price_usd, p.change_24h_pct, p.provider, p.fetched_at
                 FROM price_snapshots p
                 INNER JOIN (
                     SELECT asset_id, MAX(id) AS max_id
                     FROM price_snapshots
                     GROUP BY asset_id
                 ) latest ON p.id = latest.max_id",
            )?;
            let rows = stmt.query_map([], map_snapshot)?;
            let mut out = HashMap::new();
            for row in rows {
                let snap = row?;
                out.insert(snap.asset_id.clone(), snap);
            }
            Ok(out)
        })
    }

    /// Lista snapshots históricos ordenados del más reciente al más antiguo.
    pub fn list_price_history(
        &self,
        asset_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<PriceSnapshot>, StorageError> {
        let cap = limit.max(1) as i64;
        self.with_conn_read(|conn| {
            let mut out = Vec::new();
            match asset_id.filter(|s| !s.trim().is_empty()) {
                Some(id) => {
                    let mut stmt = conn.prepare(
                        "SELECT id, asset_id, price_clp, price_usd, change_24h_pct, provider, fetched_at
                         FROM price_snapshots
                         WHERE asset_id = ?1
                         ORDER BY fetched_at DESC, id DESC
                         LIMIT ?2",
                    )?;
                    let rows = stmt.query_map(params![id.to_lowercase(), cap], map_snapshot)?;
                    for row in rows {
                        out.push(row?);
                    }
                }
                None => {
                    let mut stmt = conn.prepare(
                        "SELECT id, asset_id, price_clp, price_usd, change_24h_pct, provider, fetched_at
                         FROM price_snapshots
                         ORDER BY fetched_at DESC, id DESC
                         LIMIT ?1",
                    )?;
                    let rows = stmt.query_map(params![cap], map_snapshot)?;
                    for row in rows {
                        out.push(row?);
                    }
                }
            }
            Ok(out)
        })
    }

    // -------------------------------------------------------------------------
    // Transactions
    // -------------------------------------------------------------------------

    /// Valida e inserta una nueva compra o venta en el portafolio.
    pub fn create_transaction(&self, tx: &Transaction) -> Result<i64, StorageError> {
        let asset_id = tx.asset_id.trim().to_lowercase();
        if asset_id.is_empty() {
            return Err(StorageError::Validation("asset_id requerido".to_string()));
        }
        if tx.quantity <= Decimal::ZERO {
            return Err(StorageError::Validation(
                "la cantidad debe ser mayor a 0".to_string(),
            ));
        }
        if tx.total_clp < Decimal::ZERO || tx.fee_clp < Decimal::ZERO {
            return Err(StorageError::Validation(
                "los montos en CLP no pueden ser negativos".to_string(),
            ));
        }

        let total_clp = if tx.total_clp.is_zero() && tx.unit_price_clp > Decimal::ZERO {
            tx.unit_price_clp * tx.quantity
        } else {
            tx.total_clp
        };
        let unit_price_clp = if tx.unit_price_clp.is_zero() && total_clp > Decimal::ZERO {
            total_clp / tx.quantity
        } else {
            tx.unit_price_clp
        };

        self.with_conn_write(|conn| {
            conn.execute(
                "INSERT INTO transactions (
                    asset_id, type, quantity, unit_price_clp, unit_price_usd,
                    total_clp, fee_clp, usd_clp_rate, notes, occurred_at, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    asset_id,
                    tx.tx_type.as_str(),
                    tx.quantity.to_string(),
                    unit_price_clp.to_string(),
                    tx.unit_price_usd.to_string(),
                    total_clp.to_string(),
                    tx.fee_clp.to_string(),
                    tx.usd_clp_rate.to_string(),
                    tx.notes.trim(),
                    tx.occurred_at.to_rfc3339(),
                    tx.created_at.to_rfc3339(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Lista transacciones con el símbolo de la moneda asociada.
    pub fn list_transactions(
        &self,
        asset_id: Option<&str>,
        chronological: bool,
    ) -> Result<Vec<Transaction>, StorageError> {
        let order = if chronological {
            "t.occurred_at ASC, t.id ASC"
        } else {
            "t.occurred_at DESC, t.id DESC"
        };

        self.with_conn_read(|conn| {
            let mut out = Vec::new();
            match asset_id.filter(|s| !s.trim().is_empty()) {
                Some(id) => {
                    let sql = format!(
                        "SELECT t.id, t.asset_id, a.symbol, t.type, t.quantity,
                                t.unit_price_clp, t.unit_price_usd, t.total_clp, t.fee_clp,
                                t.usd_clp_rate, t.notes, t.occurred_at, t.created_at
                         FROM transactions t
                         INNER JOIN assets a ON a.id = t.asset_id
                         WHERE t.asset_id = ?1
                         ORDER BY {order}"
                    );
                    let mut stmt = conn.prepare(&sql)?;
                    let rows = stmt.query_map(params![id.to_lowercase()], map_transaction)?;
                    for row in rows {
                        out.push(row?);
                    }
                }
                None => {
                    let sql = format!(
                        "SELECT t.id, t.asset_id, a.symbol, t.type, t.quantity,
                                t.unit_price_clp, t.unit_price_usd, t.total_clp, t.fee_clp,
                                t.usd_clp_rate, t.notes, t.occurred_at, t.created_at
                         FROM transactions t
                         INNER JOIN assets a ON a.id = t.asset_id
                         ORDER BY {order}"
                    );
                    let mut stmt = conn.prepare(&sql)?;
                    let rows = stmt.query_map([], map_transaction)?;
                    for row in rows {
                        out.push(row?);
                    }
                }
            }
            Ok(out)
        })
    }

    /// Elimina una transacción por ID.
    pub fn delete_transaction(&self, id: i64) -> Result<(), StorageError> {
        self.with_conn_write(|conn| {
            conn.execute("DELETE FROM transactions WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    /// Importa un conjunto de transacciones creando automáticamente los activos faltantes.
    /// Si `replace_existing` es `true`, reemplaza el historial completo de forma atómica.
    pub fn import_transactions(
        &self,
        txs: &[Transaction],
        replace_existing: bool,
    ) -> Result<usize, StorageError> {
        self.with_conn_write(|conn| {
            let db_tx = conn.transaction()?;
            if replace_existing {
                db_tx.execute("DELETE FROM transactions", [])?;
            }

            for tx in txs {
                let asset_id = tx.asset_id.trim().to_lowercase();
                let symbol = if tx.symbol.trim().is_empty() {
                    asset_id.to_uppercase()
                } else {
                    tx.symbol.trim().to_uppercase()
                };
                db_tx.execute(
                    "INSERT OR IGNORE INTO assets (id, symbol, name, enabled, created_at)
                     VALUES (?1, ?2, ?3, 1, ?4)",
                    params![asset_id, symbol, symbol, Utc::now().to_rfc3339()],
                )?;

                db_tx.execute(
                    "INSERT INTO transactions (
                        asset_id, type, quantity, unit_price_clp, unit_price_usd,
                        total_clp, fee_clp, usd_clp_rate, notes, occurred_at, created_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        asset_id,
                        tx.tx_type.as_str(),
                        tx.quantity.to_string(),
                        tx.unit_price_clp.to_string(),
                        tx.unit_price_usd.to_string(),
                        tx.total_clp.to_string(),
                        tx.fee_clp.to_string(),
                        tx.usd_clp_rate.to_string(),
                        tx.notes.trim(),
                        tx.occurred_at.to_rfc3339(),
                        tx.created_at.to_rfc3339(),
                    ],
                )?;
            }

            db_tx.commit()?;
            Ok(txs.len())
        })
    }

    // -------------------------------------------------------------------------
    // Alert Rules & Events
    // -------------------------------------------------------------------------

    /// Crea una nueva regla de alerta y retorna su ID.
    pub fn create_alert_rule(&self, rule: &AlertRule) -> Result<i64, StorageError> {
        let asset_id = rule.asset_id.trim().to_lowercase();
        if asset_id.is_empty() {
            return Err(StorageError::Validation("asset_id requerido".to_string()));
        }
        let name = if rule.name.trim().is_empty() {
            format!("{} {}", asset_id.to_uppercase(), rule.rule_type.label_es())
        } else {
            rule.name.trim().to_string()
        };
        let cooldown = rule.cooldown_minutes.max(0);

        self.with_conn_write(|conn| {
            conn.execute(
                "INSERT INTO alert_rules (
                    asset_id, name, rule_type, currency, reference_mode, reference_price,
                    threshold_value, cooldown_minutes, one_shot, enabled, last_triggered_at, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11)",
                params![
                    asset_id,
                    name,
                    rule.rule_type.as_str(),
                    rule.currency.as_str(),
                    rule.reference_mode.as_str(),
                    rule.reference_price.to_string(),
                    rule.threshold_value.to_string(),
                    cooldown,
                    bool_to_int(rule.one_shot),
                    bool_to_int(rule.enabled),
                    rule.created_at.to_rfc3339(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Lista reglas de alerta configuradas.
    pub fn list_alert_rules(&self, only_enabled: bool) -> Result<Vec<AlertRule>, StorageError> {
        let sql = if only_enabled {
            "SELECT id, asset_id, name, rule_type, currency, reference_mode, reference_price,
                    threshold_value, cooldown_minutes, one_shot, enabled, last_triggered_at, created_at
             FROM alert_rules WHERE enabled = 1 ORDER BY id DESC"
        } else {
            "SELECT id, asset_id, name, rule_type, currency, reference_mode, reference_price,
                    threshold_value, cooldown_minutes, one_shot, enabled, last_triggered_at, created_at
             FROM alert_rules ORDER BY enabled DESC, id DESC"
        };

        self.with_conn_read(|conn| {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], map_alert_rule)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Activa o desactiva una regla de alerta existente.
    pub fn set_alert_rule_enabled(&self, id: i64, enabled: bool) -> Result<(), StorageError> {
        self.with_conn_write(|conn| {
            conn.execute(
                "UPDATE alert_rules SET enabled = ?1 WHERE id = ?2",
                params![bool_to_int(enabled), id],
            )?;
            Ok(())
        })
    }

    /// Registra el instante de disparo de una regla y la desactiva si es `one_shot`.
    /// Retorna `Ok(true)` si la regla todavía existía y fue actualizada, o `Ok(false)` si ya había sido eliminada.
    pub fn mark_alert_rule_triggered(
        &self,
        id: i64,
        triggered_at: DateTime<Utc>,
        disable: bool,
    ) -> Result<bool, StorageError> {
        self.with_conn_write(|conn| {
            let affected = if disable {
                conn.execute(
                    "UPDATE alert_rules SET last_triggered_at = ?1, enabled = 0 WHERE id = ?2",
                    params![triggered_at.to_rfc3339(), id],
                )?
            } else {
                conn.execute(
                    "UPDATE alert_rules SET last_triggered_at = ?1 WHERE id = ?2",
                    params![triggered_at.to_rfc3339(), id],
                )?
            };
            Ok(affected > 0)
        })
    }

    /// Elimina una regla de alerta por ID junto con sus eventos históricos asociados.
    pub fn delete_alert_rule(&self, id: i64) -> Result<(), StorageError> {
        self.with_conn_write(|conn| {
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM alert_events WHERE rule_id = ?1", params![id])?;
            tx.execute("DELETE FROM alert_rules WHERE id = ?1", params![id])?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Registra un evento de alerta disparada en el historial.
    pub fn create_alert_event(&self, event: &AlertEvent) -> Result<i64, StorageError> {
        self.with_conn_write(|conn| {
            conn.execute(
                "INSERT INTO alert_events
                    (rule_id, asset_id, triggered_price_clp, triggered_price_usd, message, triggered_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    event.rule_id,
                    event.asset_id,
                    event.triggered_price_clp.to_string(),
                    event.triggered_price_usd.to_string(),
                    event.message,
                    event.triggered_at.to_rfc3339(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Retorna los eventos de alertas recientes, del más nuevo al más antiguo.
    pub fn list_alert_events(&self, limit: usize) -> Result<Vec<AlertEvent>, StorageError> {
        let cap = limit.max(1) as i64;
        self.with_conn_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, rule_id, asset_id, triggered_price_clp, triggered_price_usd, message, triggered_at
                 FROM alert_events
                 ORDER BY triggered_at DESC, id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![cap], |row| {
                let clp_raw: String = row.get(3)?;
                let usd_raw: String = row.get(4)?;
                let ts_raw: String = row.get(6)?;
                Ok(AlertEvent {
                    id: row.get(0)?,
                    rule_id: row.get(1)?,
                    asset_id: row.get(2)?,
                    triggered_price_clp: parse_dec(&clp_raw),
                    triggered_price_usd: parse_dec(&usd_raw),
                    message: row.get(5)?,
                    triggered_at: parse_dt(&ts_raw),
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    // -------------------------------------------------------------------------
    // Sale Simulations History
    // -------------------------------------------------------------------------

    /// Guarda una simulación de venta en el historial local para comparación futura.
    pub fn create_saved_simulation(&self, sim: &SavedSimulation) -> Result<i64, StorageError> {
        let asset_id = sim.asset_id.trim().to_lowercase();
        if asset_id.is_empty() {
            return Err(StorageError::Validation("asset_id requerido".to_string()));
        }
        let symbol = if sim.symbol.trim().is_empty() {
            asset_id.to_uppercase()
        } else {
            sim.symbol.trim().to_uppercase()
        };

        self.with_conn_write(|conn| {
            conn.execute(
                "INSERT INTO sale_simulations (
                    asset_id, symbol, quantity_to_sell, target_price, price_currency,
                    effective_price_clp, fee_percent, fee_fixed_clp, gross_proceeds_clp,
                    estimated_fee_clp, net_proceeds_clp, proportional_cost_clp,
                    net_profit_clp, net_profit_pct, remaining_holdings, created_at
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16
                 )",
                params![
                    asset_id,
                    symbol,
                    sim.quantity_to_sell.to_string(),
                    sim.target_price.to_string(),
                    sim.price_currency.as_str(),
                    sim.effective_price_clp.to_string(),
                    sim.fee_percent.to_string(),
                    sim.fee_fixed_clp.to_string(),
                    sim.gross_proceeds_clp.to_string(),
                    sim.estimated_fee_clp.to_string(),
                    sim.net_proceeds_clp.to_string(),
                    sim.proportional_cost_clp.to_string(),
                    sim.net_profit_clp.to_string(),
                    sim.net_profit_pct.to_string(),
                    sim.remaining_holdings.to_string(),
                    sim.created_at.to_rfc3339(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Lista el historial de simulaciones guardadas, opcionalmente filtrado por criptomoneda.
    pub fn list_saved_simulations(
        &self,
        asset_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SavedSimulation>, StorageError> {
        let cap = limit.max(1) as i64;
        self.with_conn_read(|conn| {
            let mut out = Vec::new();
            if let Some(aid) = asset_id {
                let mut stmt = conn.prepare(
                    "SELECT id, asset_id, symbol, quantity_to_sell, target_price, price_currency,
                            effective_price_clp, fee_percent, fee_fixed_clp, gross_proceeds_clp,
                            estimated_fee_clp, net_proceeds_clp, proportional_cost_clp,
                            net_profit_clp, net_profit_pct, remaining_holdings, created_at
                     FROM sale_simulations
                     WHERE asset_id = ?1
                     ORDER BY created_at DESC, id DESC
                     LIMIT ?2",
                )?;
                let rows =
                    stmt.query_map(params![aid.trim().to_lowercase(), cap], map_simulation)?;
                for row in rows {
                    out.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, asset_id, symbol, quantity_to_sell, target_price, price_currency,
                            effective_price_clp, fee_percent, fee_fixed_clp, gross_proceeds_clp,
                            estimated_fee_clp, net_proceeds_clp, proportional_cost_clp,
                            net_profit_clp, net_profit_pct, remaining_holdings, created_at
                     FROM sale_simulations
                     ORDER BY created_at DESC, id DESC
                     LIMIT ?1",
                )?;
                let rows = stmt.query_map(params![cap], map_simulation)?;
                for row in rows {
                    out.push(row?);
                }
            }
            Ok(out)
        })
    }

    /// Elimina una simulación individual por ID.
    pub fn delete_saved_simulation(&self, id: i64) -> Result<(), StorageError> {
        self.with_conn_write(|conn| {
            conn.execute("DELETE FROM sale_simulations WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    /// Elimina todas las simulaciones guardadas asociadas a una criptomoneda y retorna cuántas se borraron.
    pub fn delete_saved_simulations_by_asset(&self, asset_id: &str) -> Result<usize, StorageError> {
        let clean = asset_id.trim().to_lowercase();
        self.with_conn_write(|conn| {
            let deleted = conn.execute(
                "DELETE FROM sale_simulations WHERE asset_id = ?1",
                params![clean],
            )?;
            Ok(deleted)
        })
    }

    // -------------------------------------------------------------------------
    // Settings
    // -------------------------------------------------------------------------

    /// Obtiene la configuración persistida aplicando valores por defecto si faltan claves.
    /// Nunca almacena ni devuelve secretos (`coingecko_api_key`).
    pub fn get_settings(&self) -> Result<Settings, StorageError> {
        self.with_conn_read(|conn| {
            let mut cfg = Settings::default();
            let mut stmt = conn.prepare("SELECT key, value FROM settings")?;
            let rows = stmt.query_map([], |row| {
                let k: String = row.get(0)?;
                let v: String = row.get(1)?;
                Ok((k, v))
            })?;

            for row in rows {
                let (k, v) = row?;
                match k.as_str() {
                    "poll_interval_minutes" => {
                        if let Ok(n) = v.parse::<u64>()
                            && n >= 1
                        {
                            cfg.poll_interval_minutes = n;
                        }
                    }
                    "provider_name" => {
                        if !v.is_empty() {
                            cfg.provider_name = v;
                        }
                    }
                    "autostart_windows" => cfg.autostart_windows = v == "true",
                    "minimize_to_tray" => cfg.minimize_to_tray = v == "true",
                    "alerts_paused" => cfg.alerts_paused = v == "true",
                    "ui_scale_pct" => {
                        if let Ok(pct) = v.parse::<u16>() {
                            cfg.ui_scale_pct = pct.clamp(
                                crate::domain::MIN_UI_SCALE_PCT,
                                crate::domain::MAX_UI_SCALE_PCT,
                            );
                        }
                    }
                    "auto_lock_minutes" => {
                        if let Ok(mins) = v.parse::<u64>() {
                            cfg.auto_lock_minutes = mins;
                        }
                    }
                    _ => {}
                }
            }
            Ok(cfg)
        })
    }

    /// Guarda todas las preferencias no sensibles del usuario de forma atómica.
    pub fn save_settings(&self, cfg: &Settings) -> Result<(), StorageError> {
        let interval = cfg.poll_interval_minutes.max(1);
        let ui_scale_pct = cfg.ui_scale_pct.clamp(
            crate::domain::MIN_UI_SCALE_PCT,
            crate::domain::MAX_UI_SCALE_PCT,
        );
        let provider = if cfg.provider_name.trim().is_empty() {
            "coingecko"
        } else {
            cfg.provider_name.trim()
        };

        let pairs = [
            ("poll_interval_minutes", interval.to_string()),
            ("provider_name", provider.to_string()),
            ("autostart_windows", cfg.autostart_windows.to_string()),
            ("minimize_to_tray", cfg.minimize_to_tray.to_string()),
            ("alerts_paused", cfg.alerts_paused.to_string()),
            ("ui_scale_pct", ui_scale_pct.to_string()),
            ("auto_lock_minutes", cfg.auto_lock_minutes.to_string()),
        ];

        self.with_conn_write(|conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )?;
                for (k, v) in &pairs {
                    stmt.execute(params![k, v])?;
                }
                // Garantizar que nunca quede una API Key en texto plano dentro de SQLite.
                tx.execute("DELETE FROM settings WHERE key = 'coingecko_api_key'", [])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Obtiene un activo individual por ID si existe.
    pub fn get_asset(&self, id: &str) -> Result<Option<Asset>, StorageError> {
        let clean = id.trim().to_lowercase();
        self.with_conn_read(|conn| {
            conn.query_row(
                "SELECT id, symbol, name, enabled, created_at FROM assets WHERE id = ?1",
                params![clean],
                |row| {
                    let enabled_int: i64 = row.get(3)?;
                    let created_raw: String = row.get(4)?;
                    Ok(Asset {
                        id: row.get(0)?,
                        symbol: row.get(1)?,
                        name: row.get(2)?,
                        enabled: enabled_int != 0,
                        created_at: parse_dt(&created_raw),
                    })
                },
            )
            .optional()
            .map_err(StorageError::from)
        })
    }
}

fn persist_vault_locked(conn: &Connection, vault: &VaultBackend) -> Result<(), StorageError> {
    let serialized = conn.serialize(DatabaseName::Main)?;
    let sealed = match vault {
        VaultBackend::Password {
            key, salt, params, ..
        } => security::seal_with_derived_key(
            &serialized,
            key,
            salt,
            *params,
            EnvelopePurpose::VaultDbPassword,
        )?,
        VaultBackend::OsKey { key, .. } => {
            security::seal_with_key(&serialized, key, EnvelopePurpose::VaultDbOsKey)?
        }
    };
    security::write_file_atomic_restricted(vault.path(), &sealed)?;
    Ok(())
}

/// Fuerza el encabezado SQLite de modo WAL (versión 2) a modo rollback (versión 1)
/// antes de `sqlite3_deserialize`, ya que el VFS `memdb` no soporta WAL.
fn normalize_sqlite_header_for_memdb(bytes: &mut [u8]) {
    if bytes.len() >= 100 && &bytes[0..16] == b"SQLite format 3\0" {
        bytes[18] = 1;
        bytes[19] = 1;
    }
}

fn read_legacy_sqlite_bytes(legacy_path: &Path) -> Result<Zeroizing<Vec<u8>>, StorageError> {
    let conn = Connection::open(legacy_path)?;
    // Evitar mutar data.db o eliminar -wal/-shm al cerrar; el borrado seguro ocurre
    // solo después de verificar la lectura/autenticación de la nueva bóveda cifrada.
    let _ = conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    );
    let data = conn.serialize(DatabaseName::Main)?;
    let mut bytes = Zeroizing::new(data.to_vec());
    normalize_sqlite_header_for_memdb(&mut bytes);
    Ok(bytes)
}

fn extract_and_delete_legacy_api_key(
    conn: &Connection,
) -> Result<Option<SecretString>, StorageError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'coingecko_api_key'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    conn.execute("DELETE FROM settings WHERE key = 'coingecko_api_key'", [])?;

    Ok(raw
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(SecretString::from))
}

fn wipe_legacy_sqlite_files(legacy_path: &Path) -> Result<(), StorageError> {
    let file_name = legacy_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("data.db");
    let wal_path = legacy_path.with_file_name(format!("{file_name}-wal"));
    let shm_path = legacy_path.with_file_name(format!("{file_name}-shm"));

    security::secure_delete_file(legacy_path)?;
    let _ = security::secure_delete_file(&wal_path);
    let _ = security::secure_delete_file(&shm_path);
    Ok(())
}

fn map_snapshot(row: &rusqlite::Row<'_>) -> rusqlite::Result<PriceSnapshot> {
    let clp_raw: String = row.get(2)?;
    let usd_raw: String = row.get(3)?;
    let chg_raw: String = row.get(4)?;
    let ts_raw: String = row.get(6)?;
    Ok(PriceSnapshot {
        id: row.get(0)?,
        asset_id: row.get(1)?,
        price_clp: parse_dec(&clp_raw),
        price_usd: parse_dec(&usd_raw),
        change_24h_pct: parse_dec(&chg_raw),
        provider: row.get(5)?,
        fetched_at: parse_dt(&ts_raw),
    })
}

fn map_transaction(row: &rusqlite::Row<'_>) -> rusqlite::Result<Transaction> {
    let type_raw: String = row.get(3)?;
    let qty_raw: String = row.get(4)?;
    let uclp_raw: String = row.get(5)?;
    let uusd_raw: String = row.get(6)?;
    let total_raw: String = row.get(7)?;
    let fee_raw: String = row.get(8)?;
    let rate_raw: String = row.get(9)?;
    let occ_raw: String = row.get(11)?;
    let cre_raw: String = row.get(12)?;

    Ok(Transaction {
        id: row.get(0)?,
        asset_id: row.get(1)?,
        symbol: row.get(2)?,
        tx_type: TransactionType::from_str(&type_raw).unwrap_or(TransactionType::Buy),
        quantity: parse_dec(&qty_raw),
        unit_price_clp: parse_dec(&uclp_raw),
        unit_price_usd: parse_dec(&uusd_raw),
        total_clp: parse_dec(&total_raw),
        fee_clp: parse_dec(&fee_raw),
        usd_clp_rate: parse_dec(&rate_raw),
        notes: row.get(10)?,
        occurred_at: parse_dt(&occ_raw),
        created_at: parse_dt(&cre_raw),
    })
}

fn map_alert_rule(row: &rusqlite::Row<'_>) -> rusqlite::Result<AlertRule> {
    let rt_raw: String = row.get(3)?;
    let cur_raw: String = row.get(4)?;
    let ref_mode_raw: String = row.get(5)?;
    let ref_price_raw: String = row.get(6)?;
    let thresh_raw: String = row.get(7)?;
    let one_shot_int: i64 = row.get(9)?;
    let enabled_int: i64 = row.get(10)?;
    let last_trig: Option<String> = row.get(11)?;
    let created_raw: String = row.get(12)?;

    Ok(AlertRule {
        id: row.get(0)?,
        asset_id: row.get(1)?,
        name: row.get(2)?,
        rule_type: RuleType::from_str(&rt_raw).unwrap_or(RuleType::PriceAbove),
        currency: Currency::from_str(&cur_raw).unwrap_or(Currency::Clp),
        reference_mode: ReferenceMode::from_str(&ref_mode_raw).unwrap_or(ReferenceMode::Manual),
        reference_price: parse_dec(&ref_price_raw),
        threshold_value: parse_dec(&thresh_raw),
        cooldown_minutes: row.get(8)?,
        one_shot: one_shot_int != 0,
        enabled: enabled_int != 0,
        last_triggered_at: last_trig.filter(|s| !s.is_empty()).map(|s| parse_dt(&s)),
        created_at: parse_dt(&created_raw),
    })
}

fn bool_to_int(v: bool) -> i64 {
    if v { 1 } else { 0 }
}

fn map_simulation(row: &rusqlite::Row<'_>) -> rusqlite::Result<SavedSimulation> {
    let qty_raw: String = row.get(3)?;
    let target_raw: String = row.get(4)?;
    let cur_raw: String = row.get(5)?;
    let eff_raw: String = row.get(6)?;
    let fee_pct_raw: String = row.get(7)?;
    let fee_fix_raw: String = row.get(8)?;
    let gross_raw: String = row.get(9)?;
    let est_fee_raw: String = row.get(10)?;
    let net_raw: String = row.get(11)?;
    let cost_raw: String = row.get(12)?;
    let profit_raw: String = row.get(13)?;
    let profit_pct_raw: String = row.get(14)?;
    let rem_raw: String = row.get(15)?;
    let created_raw: String = row.get(16)?;

    Ok(SavedSimulation {
        id: row.get(0)?,
        asset_id: row.get(1)?,
        symbol: row.get(2)?,
        quantity_to_sell: parse_dec(&qty_raw),
        target_price: parse_dec(&target_raw),
        price_currency: cur_raw.parse().unwrap_or(Currency::Clp),
        effective_price_clp: parse_dec(&eff_raw),
        fee_percent: parse_dec(&fee_pct_raw),
        fee_fixed_clp: parse_dec(&fee_fix_raw),
        gross_proceeds_clp: parse_dec(&gross_raw),
        estimated_fee_clp: parse_dec(&est_fee_raw),
        net_proceeds_clp: parse_dec(&net_raw),
        proportional_cost_clp: parse_dec(&cost_raw),
        net_profit_clp: parse_dec(&profit_raw),
        net_profit_pct: parse_dec(&profit_pct_raw),
        remaining_holdings: parse_dec(&rem_raw),
        created_at: parse_dt(&created_raw),
    })
}

fn parse_dec(raw: &str) -> Decimal {
    Decimal::from_str(raw.trim()).unwrap_or(Decimal::ZERO)
}

fn parse_dt(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS assets (
    id TEXT PRIMARY KEY,
    symbol TEXT NOT NULL,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS price_snapshots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    asset_id TEXT NOT NULL,
    price_clp TEXT NOT NULL,
    price_usd TEXT NOT NULL,
    change_24h_pct TEXT NOT NULL DEFAULT '0',
    provider TEXT NOT NULL,
    fetched_at TEXT NOT NULL,
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_price_snapshots_asset_time
    ON price_snapshots(asset_id, fetched_at DESC);

CREATE TABLE IF NOT EXISTS transactions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    asset_id TEXT NOT NULL,
    type TEXT NOT NULL CHECK(type IN ('BUY', 'SELL')),
    quantity TEXT NOT NULL,
    unit_price_clp TEXT NOT NULL DEFAULT '0',
    unit_price_usd TEXT NOT NULL DEFAULT '0',
    total_clp TEXT NOT NULL,
    fee_clp TEXT NOT NULL DEFAULT '0',
    usd_clp_rate TEXT NOT NULL DEFAULT '0',
    notes TEXT NOT NULL DEFAULT '',
    occurred_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_transactions_asset_occurred
    ON transactions(asset_id, occurred_at ASC);

CREATE TABLE IF NOT EXISTS alert_rules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    asset_id TEXT NOT NULL,
    name TEXT NOT NULL,
    rule_type TEXT NOT NULL,
    currency TEXT NOT NULL CHECK(currency IN ('CLP', 'USD')),
    reference_mode TEXT NOT NULL DEFAULT 'MANUAL',
    reference_price TEXT NOT NULL DEFAULT '0',
    threshold_value TEXT NOT NULL,
    cooldown_minutes INTEGER NOT NULL DEFAULT 60,
    one_shot INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    last_triggered_at TEXT,
    created_at TEXT NOT NULL,
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_alert_rules_asset
    ON alert_rules(asset_id);

CREATE TABLE IF NOT EXISTS alert_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    rule_id INTEGER NOT NULL,
    asset_id TEXT NOT NULL,
    triggered_price_clp TEXT NOT NULL,
    triggered_price_usd TEXT NOT NULL,
    message TEXT NOT NULL,
    triggered_at TEXT NOT NULL,
    FOREIGN KEY(rule_id) REFERENCES alert_rules(id) ON DELETE CASCADE,
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_alert_events_time
    ON alert_events(triggered_at DESC);

CREATE TABLE IF NOT EXISTS sale_simulations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    asset_id TEXT NOT NULL,
    symbol TEXT NOT NULL,
    quantity_to_sell TEXT NOT NULL,
    target_price TEXT NOT NULL,
    price_currency TEXT NOT NULL CHECK(price_currency IN ('CLP', 'USD')),
    effective_price_clp TEXT NOT NULL,
    fee_percent TEXT NOT NULL DEFAULT '0',
    fee_fixed_clp TEXT NOT NULL DEFAULT '0',
    gross_proceeds_clp TEXT NOT NULL,
    estimated_fee_clp TEXT NOT NULL,
    net_proceeds_clp TEXT NOT NULL,
    proportional_cost_clp TEXT NOT NULL,
    net_profit_clp TEXT NOT NULL,
    net_profit_pct TEXT NOT NULL,
    remaining_holdings TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_sale_simulations_asset_time
    ON sale_simulations(asset_id, created_at DESC);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;
