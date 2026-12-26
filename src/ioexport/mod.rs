//! Exportación e importación de transacciones del portafolio en formatos CSV y JSON.

use std::io::{Read, Write};
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::domain::{Transaction, TransactionType};

/// Estructura versionada para respaldos JSON portables.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportPayload {
    pub version: String,
    pub exported_at: DateTime<Utc>,
    pub transactions: Vec<Transaction>,
}

#[derive(Debug, Serialize, Deserialize)]
struct CsvTxRow {
    occurred_at: String,
    asset_id: String,
    #[serde(default)]
    symbol: String,
    #[serde(rename = "type")]
    tx_type: String,
    quantity: String,
    #[serde(default)]
    unit_price_clp: String,
    #[serde(default)]
    total_clp: String,
    #[serde(default)]
    fee_clp: String,
    #[serde(default)]
    unit_price_usd: String,
    #[serde(default)]
    usd_clp_rate: String,
    #[serde(default)]
    notes: String,
}

/// Exporta transacciones a CSV UTF-8 con encabezados claros, compatible con Excel.
pub fn export_csv<W: Write>(writer: W, txs: &[Transaction]) -> Result<(), String> {
    let mut wtr = csv::Writer::from_writer(writer);
    for tx in txs {
        let row = CsvTxRow {
            occurred_at: tx.occurred_at.to_rfc3339(),
            asset_id: tx.asset_id.clone(),
            symbol: tx.symbol.clone(),
            tx_type: tx.tx_type.as_str().to_string(),
            quantity: tx.quantity.to_string(),
            unit_price_clp: tx.unit_price_clp.to_string(),
            total_clp: tx.total_clp.to_string(),
            fee_clp: tx.fee_clp.to_string(),
            unit_price_usd: tx.unit_price_usd.to_string(),
            usd_clp_rate: tx.usd_clp_rate.to_string(),
            notes: tx.notes.clone(),
        };
        wtr.serialize(row)
            .map_err(|e| format!("error al escribir fila CSV: {e}"))?;
    }
    wtr.flush()
        .map_err(|e| format!("error al finalizar CSV: {e}"))?;
    Ok(())
}

/// Importa y valida transacciones desde un archivo CSV.
pub fn import_csv<R: Read>(reader: R) -> Result<Vec<Transaction>, String> {
    let mut rdr = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(reader);

    let mut out = Vec::new();
    for (idx, record) in rdr.deserialize::<CsvTxRow>().enumerate() {
        let line = idx + 2;
        let row = record.map_err(|e| format!("línea {line} del CSV inválida: {e}"))?;
        let tx = convert_csv_row(row).map_err(|e| format!("línea {line}: {e}"))?;
        out.push(tx);
    }

    if out.is_empty() {
        return Err("el archivo CSV no contiene transacciones".to_string());
    }
    Ok(out)
}

/// Exporta transacciones en formato JSON indentado y versionado.
pub fn export_json<W: Write>(writer: W, txs: &[Transaction]) -> Result<(), String> {
    let payload = ExportPayload {
        version: "1.0".to_string(),
        exported_at: Utc::now(),
        transactions: txs.to_vec(),
    };
    serde_json::to_writer_pretty(writer, &payload)
        .map_err(|e| format!("error al serializar JSON: {e}"))
}

/// Importa transacciones desde un JSON generado por `export_json` o desde un arreglo JSON plano.
pub fn import_json<R: Read>(mut reader: R) -> Result<Vec<Transaction>, String> {
    let mut raw = String::new();
    reader
        .read_to_string(&mut raw)
        .map_err(|e| format!("error al leer archivo JSON: {e}"))?;

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("el archivo JSON está vacío".to_string());
    }

    let mut txs: Vec<Transaction> = if trimmed.starts_with('[') {
        serde_json::from_str(trimmed).map_err(|e| format!("JSON de arreglo inválido: {e}"))?
    } else {
        let payload: ExportPayload =
            serde_json::from_str(trimmed).map_err(|e| format!("respaldo JSON inválido: {e}"))?;
        payload.transactions
    };

    if txs.is_empty() {
        return Err("el archivo JSON no contiene transacciones".to_string());
    }

    for (idx, tx) in txs.iter_mut().enumerate() {
        normalize_and_validate(tx).map_err(|e| format!("registro #{}: {e}", idx + 1))?;
    }
    Ok(txs)
}

/// Límite máximo permitido al leer un respaldo cifrado (mitigación DoS por memoria).
pub const MAX_ENCRYPTED_BACKUP_BYTES: usize = 32 * 1024 * 1024;

/// Exporta las transacciones como un archivo binario cifrado y autenticado (`CSGV` v1,
/// `Argon2id` + `XChaCha20-Poly1305`) vinculado al dominio [`EnvelopePurpose::BackupJson`].
pub fn export_encrypted_backup<W: Write>(
    mut writer: W,
    txs: &[Transaction],
    passphrase: &secrecy::SecretString,
    params: crate::security::KdfParams,
) -> Result<(), String> {
    use secrecy::ExposeSecret;

    crate::security::validate_passphrase(passphrase.expose_secret()).map_err(|e| e.to_string())?;

    let payload = ExportPayload {
        version: "1.0".to_string(),
        exported_at: Utc::now(),
        transactions: txs.to_vec(),
    };
    let plain = zeroize::Zeroizing::new(
        serde_json::to_vec(&payload).map_err(|e| format!("error al serializar respaldo: {e}"))?,
    );
    let sealed = crate::security::seal_with_password(
        &plain,
        passphrase,
        crate::security::EnvelopePurpose::BackupJson,
        params,
    )
    .map_err(|e| e.to_string())?;

    writer
        .write_all(&sealed)
        .map_err(|e| format!("error al escribir respaldo cifrado: {e}"))?;
    writer
        .flush()
        .map_err(|e| format!("error al finalizar respaldo cifrado: {e}"))?;
    Ok(())
}

/// Descifra, autentica e importa transacciones desde un respaldo cifrado `.csgvault`.
pub fn import_encrypted_backup<R: Read>(
    reader: R,
    passphrase: &secrecy::SecretString,
) -> Result<Vec<Transaction>, String> {
    let mut blob = Vec::new();
    reader
        .take((MAX_ENCRYPTED_BACKUP_BYTES + 1) as u64)
        .read_to_end(&mut blob)
        .map_err(|e| format!("error al leer respaldo cifrado: {e}"))?;

    if blob.len() > MAX_ENCRYPTED_BACKUP_BYTES {
        return Err(format!(
            "el archivo de respaldo supera el límite máximo permitido ({} MiB)",
            MAX_ENCRYPTED_BACKUP_BYTES / (1024 * 1024)
        ));
    }

    let (plain, _key, _header) = crate::security::open_with_password(
        &blob,
        passphrase,
        crate::security::EnvelopePurpose::BackupJson,
    )
    .map_err(|e| e.to_string())?;

    import_json(std::io::Cursor::new(&plain[..]))
}

fn convert_csv_row(row: CsvTxRow) -> Result<Transaction, String> {
    let occurred_at = parse_flexible_date(&row.occurred_at)?;
    let tx_type = TransactionType::from_str(&row.tx_type)?;
    let quantity = parse_optional_decimal(&row.quantity)?;
    let unit_price_clp = parse_optional_decimal(&row.unit_price_clp)?;
    let total_clp = parse_optional_decimal(&row.total_clp)?;
    let fee_clp = parse_optional_decimal(&row.fee_clp)?;
    let unit_price_usd = parse_optional_decimal(&row.unit_price_usd)?;
    let usd_clp_rate = parse_optional_decimal(&row.usd_clp_rate)?;

    let mut tx = Transaction {
        id: 0,
        asset_id: row.asset_id,
        symbol: row.symbol,
        tx_type,
        quantity,
        unit_price_clp,
        unit_price_usd,
        total_clp,
        fee_clp,
        usd_clp_rate,
        notes: row.notes,
        occurred_at,
        created_at: Utc::now(),
    };
    normalize_and_validate(&mut tx)?;
    Ok(tx)
}

fn normalize_and_validate(tx: &mut Transaction) -> Result<(), String> {
    tx.asset_id = tx.asset_id.trim().to_lowercase();
    tx.symbol = tx.symbol.trim().to_uppercase();
    tx.notes = tx.notes.trim().to_string();

    if tx.asset_id.is_empty() {
        return Err("asset_id vacío".to_string());
    }
    if tx.quantity <= Decimal::ZERO {
        return Err("quantity debe ser mayor a 0".to_string());
    }
    if tx.total_clp < Decimal::ZERO
        || tx.fee_clp < Decimal::ZERO
        || tx.unit_price_clp < Decimal::ZERO
        || tx.unit_price_usd < Decimal::ZERO
    {
        return Err("los montos no pueden ser negativos".to_string());
    }

    if tx.total_clp.is_zero() && tx.unit_price_clp > Decimal::ZERO {
        tx.total_clp = tx.unit_price_clp * tx.quantity;
    }
    if tx.unit_price_clp.is_zero() && tx.total_clp > Decimal::ZERO {
        tx.unit_price_clp = tx.total_clp / tx.quantity;
    }

    Ok(())
}

fn parse_optional_decimal(raw: &str) -> Result<Decimal, String> {
    let clean = raw.trim();
    if clean.is_empty() {
        return Ok(Decimal::ZERO);
    }
    Decimal::from_str(clean).map_err(|_| format!("valor decimal inválido: '{raw}'"))
}

fn parse_flexible_date(raw: &str) -> Result<DateTime<Utc>, String> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.with_timezone(&Utc));
    }
    for fmt in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Ok(ndt.and_utc());
        }
    }
    for fmt in ["%Y-%m-%d", "%d-%m-%Y", "%d/%m/%Y"] {
        if let Ok(nd) = NaiveDate::parse_from_str(trimmed, fmt)
            && let Some(ndt) = nd.and_hms_opt(12, 0, 0)
        {
            return Ok(ndt.and_utc());
        }
    }
    Err(format!(
        "fecha no reconocida '{raw}' (usa RFC3339 o YYYY-MM-DD)"
    ))
}
