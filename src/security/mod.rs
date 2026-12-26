//! Primitivas criptográficas y manejo seguro de archivos/claves en memoria.
//!
//! Usa exclusivamente crates de RustCrypto (`argon2`, `chacha20poly1305`, `getrandom`,
//! `zeroize`, `secrecy`) con formato binario autenticado `CSGV` v1 donde todo el encabezado
//! se vincula como AAD (*Additional Authenticated Data*).

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use secrecy::{ExposeSecret, SecretString};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

/// Identificador mágico del formato autenticado de Crypto Seguimiento.
pub const ENVELOPE_MAGIC: &[u8; 4] = b"CSGV";
/// Versión actual del formato binario `CSGV`.
pub const ENVELOPE_VERSION: u8 = 1;
/// Largo del encabezado para sobre protegido con contraseña (Argon2id + XChaCha20-Poly1305).
pub const PASSWORD_HEADER_LEN: usize = 58;
/// Largo del encabezado para sobre protegido con clave directa / OS-protected.
pub const KEY_HEADER_LEN: usize = 30;
/// Largo del salt Argon2id (128 bits).
pub const SALT_LEN: usize = 16;
/// Largo del nonce XChaCha20-Poly1305 (192 bits).
pub const NONCE_LEN: usize = 24;
/// Largo del tag Poly1305 (128 bits).
pub const TAG_LEN: usize = 16;
/// Longitud mínima aceptada para contraseñas maestras y respaldos cifrados.
pub const MIN_PASSPHRASE_CHARS: usize = 10;

// Límites de validación para parámetros Argon2id leídos desde archivos externos (mitigación DoS).
const MIN_M_COST_KIB: u32 = 4_096;
const MAX_M_COST_KIB: u32 = 1_048_576;
const MIN_T_COST: u32 = 1;
const MAX_T_COST: u32 = 32;
const MIN_P_COST: u32 = 1;
const MAX_P_COST: u32 = 16;

#[derive(Debug, Error)]
pub enum SecurityError {
    #[error("error al obtener entropía criptográfica del sistema operativo")]
    RandomFailed,
    #[error("error al derivar clave con Argon2id: {0}")]
    KdfFailed(String),
    #[error("formato de sobre cifrado inválido: {0}")]
    InvalidFormat(String),
    #[error("el archivo cifrado no corresponde al propósito esperado")]
    WrongPurpose,
    #[error("falló la autenticación criptográfica (contraseña incorrecta o datos alterados)")]
    AuthenticationFailed,
    #[error("contraseña demasiado débil: {0}")]
    WeakPassphrase(String),
    #[error("error de E/S segura: {0}")]
    Io(#[from] std::io::Error),
}

/// Propósito de dominio embebido en el encabezado AAD para impedir intercambio de sobres.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EnvelopePurpose {
    VaultDbPassword = 1,
    BackupJson = 2,
    VaultDbOsKey = 3,
}

impl EnvelopePurpose {
    fn from_byte(byte: u8) -> Result<Self, SecurityError> {
        match byte {
            1 => Ok(Self::VaultDbPassword),
            2 => Ok(Self::BackupJson),
            3 => Ok(Self::VaultDbOsKey),
            other => Err(SecurityError::InvalidFormat(format!(
                "propósito desconocido: {other}"
            ))),
        }
    }
}

/// Parámetros de costo para Argon2id v0x13.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl KdfParams {
    /// Parámetros recomendados por OWASP (64 MiB, 3 iteraciones, 1 carril).
    pub const fn owasp_default() -> Self {
        Self {
            m_cost_kib: 65_536,
            t_cost: 3,
            p_cost: 1,
        }
    }

    /// Parámetros livianos únicamente para acelerar suites de pruebas.
    pub const fn fast_for_test() -> Self {
        Self {
            m_cost_kib: 4_096,
            t_cost: 1,
            p_cost: 1,
        }
    }

    /// Valida que los parámetros estén dentro de límites seguros y acotados.
    pub fn validate(&self) -> Result<(), SecurityError> {
        if !(MIN_M_COST_KIB..=MAX_M_COST_KIB).contains(&self.m_cost_kib) {
            return Err(SecurityError::InvalidFormat(format!(
                "m_cost_kib fuera de rango seguro: {}",
                self.m_cost_kib
            )));
        }
        if !(MIN_T_COST..=MAX_T_COST).contains(&self.t_cost) {
            return Err(SecurityError::InvalidFormat(format!(
                "t_cost fuera de rango seguro: {}",
                self.t_cost
            )));
        }
        if !(MIN_P_COST..=MAX_P_COST).contains(&self.p_cost) {
            return Err(SecurityError::InvalidFormat(format!(
                "p_cost fuera de rango seguro: {}",
                self.p_cost
            )));
        }
        Ok(())
    }
}

/// Metadatos extraídos del encabezado de un sobre protegido con contraseña.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordHeader {
    pub purpose: EnvelopePurpose,
    pub params: KdfParams,
    pub salt: [u8; SALT_LEN],
    pub nonce: [u8; NONCE_LEN],
}

/// Clave maestra simétrica de 256 bits con bloqueo best-effort en RAM y zeroizado al liberarse.
pub struct MasterKey {
    bytes: Box<[u8; 32]>,
    locked_in_ram: bool,
}

impl MasterKey {
    /// Envuelve 32 bytes existentes en una [`MasterKey`] intentando bloquear su página en RAM.
    pub fn from_bytes(raw: [u8; 32]) -> Self {
        let bytes = Box::new(raw);
        let locked_in_ram = crate::platform::lock_memory(bytes.as_ptr(), bytes.len());
        Self {
            bytes,
            locked_in_ram,
        }
    }

    /// Genera una nueva clave aleatoria de 256 bits usando el CSPRNG del sistema operativo.
    pub fn generate_random() -> Result<Self, SecurityError> {
        let mut raw = random_bytes::<32>()?;
        let key = Self::from_bytes(raw);
        raw.zeroize();
        Ok(key)
    }

    /// Expone la clave de 256 bits únicamente para operaciones criptográficas puntuales.
    pub fn expose_bytes(&self) -> &[u8; 32] {
        &self.bytes
    }

    /// Crea una copia explícita con su propia región de memoria protegida.
    pub fn clone_key(&self) -> Self {
        Self::from_bytes(*self.bytes)
    }
}

impl Drop for MasterKey {
    fn drop(&mut self) {
        self.bytes.zeroize();
        if self.locked_in_ram {
            crate::platform::unlock_memory(self.bytes.as_ptr(), self.bytes.len());
            self.locked_in_ram = false;
        }
    }
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey([REDACTED])")
    }
}

/// Obtiene `N` bytes aleatorios desde el CSPRNG del sistema operativo (`getrandom`).
pub fn random_bytes<const N: usize>() -> Result<[u8; N], SecurityError> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|_| SecurityError::RandomFailed)?;
    Ok(buf)
}

/// Verifica que la contraseña tenga una longitud mínima razonable y no sea solo espacios.
pub fn validate_passphrase(passphrase: &str) -> Result<(), SecurityError> {
    if passphrase.trim().is_empty() {
        return Err(SecurityError::WeakPassphrase(
            "no puede estar vacía ni contener solo espacios".to_string(),
        ));
    }
    if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(SecurityError::WeakPassphrase(format!(
            "debe tener al menos {MIN_PASSPHRASE_CHARS} caracteres"
        )));
    }
    Ok(())
}

/// Deriva una clave maestra de 256 bits con Argon2id v0x13.
pub fn derive_key(
    passphrase: &SecretString,
    salt: &[u8; SALT_LEN],
    params: KdfParams,
) -> Result<MasterKey, SecurityError> {
    params.validate()?;
    let argon_params = Params::new(params.m_cost_kib, params.t_cost, params.p_cost, Some(32))
        .map_err(|e| SecurityError::KdfFailed(e.to_string()))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, argon_params);

    let mut out = [0u8; 32];
    argon2
        .hash_password_into(passphrase.expose_secret().as_bytes(), salt, &mut out)
        .map_err(|e| SecurityError::KdfFailed(e.to_string()))?;

    let key = MasterKey::from_bytes(out);
    out.zeroize();
    Ok(key)
}

/// Inspecciona el encabezado de un sobre `CSGV` v1 y retorna su propósito de dominio.
pub fn inspect_envelope_purpose(blob: &[u8]) -> Result<EnvelopePurpose, SecurityError> {
    if blob.len() < 6 {
        return Err(SecurityError::InvalidFormat(
            "sobre demasiado corto".to_string(),
        ));
    }
    if &blob[0..4] != ENVELOPE_MAGIC {
        return Err(SecurityError::InvalidFormat(
            "firma mágica CSGV ausente".to_string(),
        ));
    }
    if blob[4] != ENVELOPE_VERSION {
        return Err(SecurityError::InvalidFormat(format!(
            "versión no soportada: {}",
            blob[4]
        )));
    }
    EnvelopePurpose::from_byte(blob[5])
}

/// Parsea y valida el encabezado de un sobre protegido con contraseña.
pub fn parse_password_header(blob: &[u8]) -> Result<PasswordHeader, SecurityError> {
    if blob.len() < PASSWORD_HEADER_LEN + TAG_LEN {
        return Err(SecurityError::InvalidFormat(
            "sobre con contraseña truncado".to_string(),
        ));
    }
    let purpose = inspect_envelope_purpose(blob)?;
    let m_cost_kib = u32::from_le_bytes(blob[6..10].try_into().unwrap());
    let t_cost = u32::from_le_bytes(blob[10..14].try_into().unwrap());
    let p_cost = u32::from_le_bytes(blob[14..18].try_into().unwrap());
    let params = KdfParams {
        m_cost_kib,
        t_cost,
        p_cost,
    };
    params.validate()?;

    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&blob[18..34]);
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&blob[34..58]);

    Ok(PasswordHeader {
        purpose,
        params,
        salt,
        nonce,
    })
}

/// Sella datos con contraseña derivando una nueva clave Argon2id y un nonce aleatorio único.
pub fn seal_with_password(
    plaintext: &[u8],
    passphrase: &SecretString,
    purpose: EnvelopePurpose,
    params: KdfParams,
) -> Result<Vec<u8>, SecurityError> {
    validate_passphrase(passphrase.expose_secret())?;
    let salt = random_bytes::<SALT_LEN>()?;
    let key = derive_key(passphrase, &salt, params)?;
    seal_with_derived_key(plaintext, &key, &salt, params, purpose)
}

/// Sella datos reutilizando una clave ya derivada y generando siempre un nonce aleatorio fresco.
pub fn seal_with_derived_key(
    plaintext: &[u8],
    key: &MasterKey,
    salt: &[u8; SALT_LEN],
    params: KdfParams,
    purpose: EnvelopePurpose,
) -> Result<Vec<u8>, SecurityError> {
    params.validate()?;
    let nonce_bytes = random_bytes::<NONCE_LEN>()?;

    let mut header = [0u8; PASSWORD_HEADER_LEN];
    header[0..4].copy_from_slice(ENVELOPE_MAGIC);
    header[4] = ENVELOPE_VERSION;
    header[5] = purpose as u8;
    header[6..10].copy_from_slice(&params.m_cost_kib.to_le_bytes());
    header[10..14].copy_from_slice(&params.t_cost.to_le_bytes());
    header[14..18].copy_from_slice(&params.p_cost.to_le_bytes());
    header[18..34].copy_from_slice(salt);
    header[34..58].copy_from_slice(&nonce_bytes);

    let cipher = XChaCha20Poly1305::new(key.expose_bytes().into());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce_bytes),
            Payload {
                msg: plaintext,
                aad: &header,
            },
        )
        .map_err(|_| SecurityError::AuthenticationFailed)?;

    let mut out = Vec::with_capacity(PASSWORD_HEADER_LEN + ciphertext.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Descifra y autentica un sobre protegido con contraseña validando su propósito esperado.
pub fn open_with_password(
    blob: &[u8],
    passphrase: &SecretString,
    expected_purpose: EnvelopePurpose,
) -> Result<(Zeroizing<Vec<u8>>, MasterKey, PasswordHeader), SecurityError> {
    let header = parse_password_header(blob)?;
    if header.purpose != expected_purpose {
        return Err(SecurityError::WrongPurpose);
    }

    let key = derive_key(passphrase, &header.salt, header.params)?;
    let cipher = XChaCha20Poly1305::new(key.expose_bytes().into());
    let plaintext = cipher
        .decrypt(
            XNonce::from_slice(&header.nonce),
            Payload {
                msg: &blob[PASSWORD_HEADER_LEN..],
                aad: &blob[..PASSWORD_HEADER_LEN],
            },
        )
        .map_err(|_| SecurityError::AuthenticationFailed)?;

    Ok((Zeroizing::new(plaintext), key, header))
}

/// Sella datos con una clave directa de 256 bits (por ejemplo protegida por Windows DPAPI).
pub fn seal_with_key(
    plaintext: &[u8],
    key: &MasterKey,
    purpose: EnvelopePurpose,
) -> Result<Vec<u8>, SecurityError> {
    let nonce_bytes = random_bytes::<NONCE_LEN>()?;

    let mut header = [0u8; KEY_HEADER_LEN];
    header[0..4].copy_from_slice(ENVELOPE_MAGIC);
    header[4] = ENVELOPE_VERSION;
    header[5] = purpose as u8;
    header[6..30].copy_from_slice(&nonce_bytes);

    let cipher = XChaCha20Poly1305::new(key.expose_bytes().into());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce_bytes),
            Payload {
                msg: plaintext,
                aad: &header,
            },
        )
        .map_err(|_| SecurityError::AuthenticationFailed)?;

    let mut out = Vec::with_capacity(KEY_HEADER_LEN + ciphertext.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Descifra y autentica un sobre protegido con clave directa validando su propósito esperado.
pub fn open_with_key(
    blob: &[u8],
    key: &MasterKey,
    expected_purpose: EnvelopePurpose,
) -> Result<Zeroizing<Vec<u8>>, SecurityError> {
    if blob.len() < KEY_HEADER_LEN + TAG_LEN {
        return Err(SecurityError::InvalidFormat(
            "sobre con clave truncado".to_string(),
        ));
    }
    let purpose = inspect_envelope_purpose(blob)?;
    if purpose != expected_purpose {
        return Err(SecurityError::WrongPurpose);
    }

    let nonce = XNonce::from_slice(&blob[6..30]);
    let cipher = XChaCha20Poly1305::new(key.expose_bytes().into());
    let plaintext = cipher
        .decrypt(
            nonce,
            Payload {
                msg: &blob[KEY_HEADER_LEN..],
                aad: &blob[..KEY_HEADER_LEN],
            },
        )
        .map_err(|_| SecurityError::AuthenticationFailed)?;

    Ok(Zeroizing::new(plaintext))
}

/// Escribe `data` de forma atómica (`.tmp` + `sync_all` + `rename`) aplicando ACL restrictiva
/// al propietario del archivo.
pub fn write_file_atomic_restricted(path: &Path, data: &[u8]) -> Result<(), SecurityError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
        let _ = crate::platform::restrict_path_owner_only(parent);
    }

    let tmp_name = format!(
        "{}.tmp",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("vault")
    );
    let tmp_path = path.with_file_name(tmp_name);

    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(data)?;
        file.sync_all()?;
    }

    let _ = crate::platform::restrict_path_owner_only(&tmp_path);

    // En Windows, antivirus o indexadores pueden mantener brevemente bloqueado el archivo
    // destino tras una escritura reciente; reintentar con backoff corto evita perder cambios.
    const RENAME_BACKOFF_MS: [u64; 5] = [25, 50, 100, 150, 200];
    let mut last_err = None;
    for delay_ms in RENAME_BACKOFF_MS
        .into_iter()
        .map(Some)
        .chain(std::iter::once(None))
    {
        match fs::rename(&tmp_path, path) {
            Ok(()) => {
                last_err = None;
                break;
            }
            Err(err) if delay_ms.is_some() && is_retryable_rename_error(&err) => {
                last_err = Some(err);
                if let Some(ms) = delay_ms {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
            }
            Err(err) => {
                last_err = Some(err);
                break;
            }
        }
    }
    if let Some(err) = last_err {
        let _ = fs::remove_file(&tmp_path);
        return Err(SecurityError::Io(err));
    }

    let _ = crate::platform::restrict_path_owner_only(path);
    Ok(())
}

fn is_retryable_rename_error(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        return true;
    }
    // Win32: ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33).
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

/// Sobrescribe el archivo con ceros (best-effort), sincroniza a disco, trunca y lo elimina.
pub fn secure_delete_file(path: &Path) -> Result<(), SecurityError> {
    if !path.exists() {
        return Ok(());
    }

    if let Ok(mut file) = OpenOptions::new().write(true).open(path)
        && let Ok(meta) = file.metadata()
    {
        let mut remaining = meta.len();
        let zeros = [0u8; 65_536];
        while remaining > 0 {
            let chunk = remaining.min(zeros.len() as u64) as usize;
            if file.write_all(&zeros[..chunk]).is_err() {
                break;
            }
            remaining -= chunk as u64;
        }
        let _ = file.sync_all();
        let _ = file.set_len(0);
        let _ = file.sync_all();
    }

    fs::remove_file(path)?;
    Ok(())
}
