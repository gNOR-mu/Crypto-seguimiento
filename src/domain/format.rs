//! Utilidades de formateo financiero en CLP (formato chileno), USD, cantidades y porcentajes.

use rust_decimal::Decimal;

/// Formatea un monto en pesos chilenos usando `.` para miles y `,` para decimales cuando aplica.
pub fn format_clp(amount: Decimal) -> String {
    format!("{} CLP", format_clp_compact(amount))
}

/// Formatea un monto en CLP sin el sufijo `" CLP"`, útil en espacios compactos como tooltips.
pub fn format_clp_compact(amount: Decimal) -> String {
    let is_neg = amount.is_sign_negative() && !amount.is_zero();
    let abs = amount.abs();

    let decimals = if abs > Decimal::ZERO && abs < Decimal::ONE {
        4
    } else if abs > Decimal::ZERO && abs < Decimal::from(100) {
        2
    } else {
        0
    };

    let sign = if is_neg { "-" } else { "" };
    format!("{sign}${}", format_grouped(abs, decimals, '.', ','))
}

/// Formatea un monto en CLP con signo explícito (`+` para positivos) sin el sufijo `" CLP"`.
pub fn format_signed_clp_compact(amount: Decimal) -> String {
    let base = format_clp_compact(amount);
    if amount > Decimal::ZERO {
        format!("+{base}")
    } else {
        base
    }
}

/// Formatea un monto en CLP con signo explícito (`+` para positivos) y sufijo `" CLP"`.
pub fn format_signed_clp(amount: Decimal) -> String {
    format!("{} CLP", format_signed_clp_compact(amount))
}

/// Formatea un monto en dólares estadounidenses con sufijo `" USD"`.
pub fn format_usd(amount: Decimal) -> String {
    format!("{} USD", format_usd_compact(amount))
}

/// Formatea un monto en USD sin sufijo.
pub fn format_usd_compact(amount: Decimal) -> String {
    let is_neg = amount.is_sign_negative() && !amount.is_zero();
    let abs = amount.abs();

    let decimals = if abs > Decimal::ZERO && abs < Decimal::new(1, 2) {
        6
    } else if abs > Decimal::ZERO && abs < Decimal::ONE {
        4
    } else {
        2
    };

    let sign = if is_neg { "-" } else { "" };
    format!("{sign}${}", format_grouped(abs, decimals, ',', '.'))
}

/// Formatea cantidades de criptomonedas eliminando ceros innecesarios a la derecha.
pub fn format_qty(qty: Decimal) -> String {
    let normalized = qty.round_dp(8).normalize();
    if normalized.is_zero() {
        return "0".to_string();
    }
    normalized.to_string()
}

/// Formatea un porcentaje con signo explícito (`+` para positivos).
pub fn format_signed_pct(pct: Decimal) -> String {
    let rounded = pct.round_dp(2);
    if rounded > Decimal::ZERO {
        format!("+{rounded:.2}%")
    } else {
        format!("{rounded:.2}%")
    }
}

/// Parsea una entrada numérica aceptando separador decimal `.` o `,` y espacios.
pub fn parse_decimal_input(raw: &str) -> Result<Decimal, String> {
    let trimmed = raw.trim().replace(' ', "");
    if trimmed.is_empty() {
        return Err("el valor no puede estar vacío".to_string());
    }

    // Si hay tanto '.' como ',', inferir el último como separador decimal.
    let normalized = if trimmed.contains('.') && trimmed.contains(',') {
        let last_dot = trimmed.rfind('.').unwrap_or(0);
        let last_comma = trimmed.rfind(',').unwrap_or(0);
        if last_comma > last_dot {
            // Formato chileno: 1.234,56 -> 1234.56
            trimmed.replace('.', "").replace(',', ".")
        } else {
            // Formato anglosajón: 1,234.56 -> 1234.56
            trimmed.replace(',', "")
        }
    } else if trimmed.contains(',') {
        trimmed.replace(',', ".")
    } else {
        trimmed
    };

    normalized
        .parse::<Decimal>()
        .map_err(|_| format!("número inválido: '{raw}'"))
}

fn format_grouped(val: Decimal, decimals: u32, thousands_sep: char, decimal_sep: char) -> String {
    let rounded = val.round_dp(decimals);
    let raw = format!("{rounded:.prec$}", prec = decimals as usize);
    let mut parts = raw.splitn(2, '.');
    let int_part = parts.next().unwrap_or("0");
    let frac_part = parts.next();

    let mut out = String::with_capacity(raw.len() + int_part.len() / 3);
    let len = int_part.len();
    for (idx, ch) in int_part.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(thousands_sep);
        }
        out.push(ch);
    }

    if let Some(frac) = frac_part
        && decimals > 0
    {
        out.push(decimal_sep);
        out.push_str(frac);
    }
    out
}
