//! Formateador del *tooltip* del ícono en la bandeja del sistema (System Tray).
//!
//! En Windows, `NOTIFYICONDATAW.szTip` admite un máximo de **127 unidades UTF-16**
//! (128 incluyendo el carácter nulo final). Este módulo garantiza que el texto con
//! los últimos precios siempre quepa sin truncamientos rotos.

use std::collections::HashMap;

use chrono::{DateTime, Local, Utc};
use rust_decimal::Decimal;

use crate::domain::format::{
    format_clp, format_clp_compact, format_signed_clp_compact, format_signed_pct,
    format_usd_compact,
};
use crate::domain::{Asset, AssetPosition, PriceSnapshot};

/// Límite máximo de unidades UTF-16 soportado por `NOTIFYICONDATAW.szTip` en Windows.
pub const MAX_WINDOWS_TOOLTIP_UTF16: usize = 127;

/// Construye el texto del tooltip al pasar el mouse sobre el ícono de la bandeja del sistema,
/// mostrando los últimos precios obtenidos de las monedas activas y la hora de actualización.
pub fn format_tray_tooltip(
    assets: &[Asset],
    latest: &HashMap<String, PriceSnapshot>,
    updated_at: Option<DateTime<Utc>>,
) -> String {
    format_tray_tooltip_with_positions(assets, latest, &[], updated_at)
}

/// Construye el texto del tooltip de la bandeja del sistema incluyendo la ganancia/pérdida
/// no realizada de cada criptomoneda que el usuario posea (`holdings > 0`), respetando
/// estrictamente el límite de 127 unidades UTF-16 de Windows.
pub fn format_tray_tooltip_with_positions(
    assets: &[Asset],
    latest: &HashMap<String, PriceSnapshot>,
    positions: &[AssetPosition],
    updated_at: Option<DateTime<Utc>>,
) -> String {
    let pos_by_asset: HashMap<&str, &AssetPosition> = positions
        .iter()
        .filter(|p| p.holdings > Decimal::ZERO)
        .map(|p| (p.asset.id.as_str(), p))
        .collect();

    let mut detailed_lines = Vec::new();
    let mut compact_pnl_lines = Vec::new();
    let mut compact_lines = Vec::new();
    let mut newest_ts: Option<DateTime<Utc>> = None;

    for asset in assets.iter().filter(|a| a.enabled) {
        let Some(snap) = latest.get(&asset.id) else {
            continue;
        };
        if snap.price_clp <= Decimal::ZERO && snap.price_usd <= Decimal::ZERO {
            continue;
        }
        if newest_ts.is_none_or(|prev| snap.fetched_at > prev) {
            newest_ts = Some(snap.fetched_at);
        }

        let pnl_suffix = pos_by_asset.get(asset.id.as_str()).map(|pos| {
            let indicator = if pos.unrealized_pnl_clp > Decimal::ZERO {
                "🟢"
            } else if pos.unrealized_pnl_clp < Decimal::ZERO {
                "🔴"
            } else {
                "⚪"
            };
            format!(
                "{indicator} G/P {} ({})",
                format_signed_clp_compact(pos.unrealized_pnl_clp),
                format_signed_pct(pos.unrealized_pnl_pct)
            )
        });

        let price_detailed = if snap.price_usd > Decimal::ZERO {
            format!(
                "{}: {} ({})",
                asset.symbol,
                format_clp(snap.price_clp),
                format_usd_compact(snap.price_usd)
            )
        } else {
            format!("{}: {}", asset.symbol, format_clp(snap.price_clp))
        };

        let price_compact = format!("{}: {}", asset.symbol, format_clp_compact(snap.price_clp));

        if let Some(ref pnl) = pnl_suffix {
            detailed_lines.push(format!("{price_detailed} | {pnl}"));
            compact_pnl_lines.push(format!("{price_compact} | {pnl}"));
        } else {
            detailed_lines.push(price_detailed);
            compact_pnl_lines.push(price_compact.clone());
        }

        compact_lines.push(price_compact);
    }

    if detailed_lines.is_empty() {
        return "Crypto Seguimiento - Esperando precios...".to_string();
    }

    let footer = updated_at
        .or(newest_ts)
        .map(|ts| format!("Act: {}", ts.with_timezone(&Local).format("%H:%M")));

    // 1. Formato completo (CLP + USD + G/P no realizada) si cabe íntegro.
    let full = join_lines(&detailed_lines, footer.as_deref(), 0);
    if utf16_len(&full) <= MAX_WINDOWS_TOOLTIP_UTF16 {
        return full;
    }

    // 2. Formato compacto con G/P no realizada (CLP + G/P) si cabe íntegro.
    let compact_pnl = join_lines(&compact_pnl_lines, footer.as_deref(), 0);
    if utf16_len(&compact_pnl) <= MAX_WINDOWS_TOOLTIP_UTF16 {
        return compact_pnl;
    }

    // 3. Formato compacto (solo CLP) para mostrar todas las monedas a la vez.
    let compact = join_lines(&compact_lines, footer.as_deref(), 0);
    if utf16_len(&compact) <= MAX_WINDOWS_TOOLTIP_UTF16 {
        return compact;
    }

    // 4. Recorte limpio indicando cuántas monedas adicionales hay en seguimiento.
    for take in (1..compact_lines.len()).rev() {
        let remaining = compact_lines.len() - take;
        let candidate = join_lines(&compact_lines[..take], footer.as_deref(), remaining);
        if utf16_len(&candidate) <= MAX_WINDOWS_TOOLTIP_UTF16 {
            return candidate;
        }
    }

    truncate_utf16(&compact_lines[0], MAX_WINDOWS_TOOLTIP_UTF16)
}

/// Calcula el largo en unidades UTF-16 (equivalente a `WCHAR` en Win32).
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Trunca una cadena para que no exceda `max_units` unidades UTF-16.
pub fn truncate_utf16(s: &str, max_units: usize) -> String {
    if utf16_len(s) <= max_units {
        return s.to_string();
    }
    let budget = max_units.saturating_sub(3);
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let len = ch.len_utf16();
        if used + len > budget {
            break;
        }
        out.push(ch);
        used += len;
    }
    out.push_str("...");
    out
}

fn join_lines(lines: &[String], footer: Option<&str>, extra_count: usize) -> String {
    let mut parts = Vec::with_capacity(lines.len() + 2);
    for l in lines {
        parts.push(l.as_str());
    }
    let extra_str;
    if extra_count > 0 {
        extra_str = format!("(+{extra_count} más)");
        parts.push(extra_str.as_str());
    }
    if let Some(f) = footer {
        parts.push(f);
    }
    parts.join("\n")
}
