//! Evaluador determinista de alertas de precio y variación porcentual con soporte
//! de enfriamiento (*cooldown*) anti-spam y reglas de disparo único (*one-shot*).

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;

use crate::domain::format::{format_clp, format_signed_clp, format_signed_pct, format_usd};
use crate::domain::{
    AlertRule, Asset, AssetPosition, Currency, PriceQuote, ReferenceMode, RuleType,
};

/// Resultado de una regla que cumplió su condición en el ciclo actual.
#[derive(Debug, Clone, PartialEq)]
pub struct TriggeredAlert {
    pub rule: AlertRule,
    pub quote: PriceQuote,
    pub title: String,
    pub message: String,
    pub should_disable: bool,
}

/// Evalúa todas las reglas habilitadas contra las cotizaciones recién obtenidas.
/// Es una función pura sin efectos secundarios para facilitar pruebas deterministas.
pub fn evaluate(
    rules: &[AlertRule],
    quotes: &HashMap<String, PriceQuote>,
    positions: &HashMap<String, AssetPosition>,
    assets: &HashMap<String, Asset>,
    now: DateTime<Utc>,
) -> Vec<TriggeredAlert> {
    let mut triggered = Vec::new();

    for rule in rules {
        if !rule.enabled {
            continue;
        }
        let Some(quote) = quotes.get(&rule.asset_id) else {
            continue;
        };
        if in_cooldown(rule, now) {
            continue;
        }

        let current_price = match rule.currency {
            Currency::Clp => quote.price_clp,
            Currency::Usd => quote.price_usd,
        };
        if current_price <= Decimal::ZERO {
            continue;
        }

        let symbol = assets
            .get(&rule.asset_id)
            .map(|a| a.symbol.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&rule.asset_id)
            .to_uppercase();

        let pos = positions.get(&rule.asset_id);
        if let Some(mut detail) = match_rule(rule, current_price, pos, &symbol) {
            if let Some(p) = pos
                && p.holdings > Decimal::ZERO
            {
                detail.push_str(&format!(
                    " | G/P no realizada: {} ({})",
                    format_signed_clp(p.unrealized_pnl_clp),
                    format_signed_pct(p.unrealized_pnl_pct)
                ));
            }
            triggered.push(TriggeredAlert {
                title: format!("Alerta {symbol}: {}", rule.name),
                message: detail,
                should_disable: rule.one_shot,
                rule: rule.clone(),
                quote: quote.clone(),
            });
        }
    }

    triggered
}

fn in_cooldown(rule: &AlertRule, now: DateTime<Utc>) -> bool {
    let Some(last) = rule.last_triggered_at else {
        return false;
    };
    if rule.cooldown_minutes <= 0 {
        return false;
    }
    now.signed_duration_since(last) < Duration::minutes(rule.cooldown_minutes)
}

fn format_currency(currency: Currency, val: Decimal) -> String {
    match currency {
        Currency::Clp => format_clp(val),
        Currency::Usd => format_usd(val),
    }
}

fn resolve_reference_price(rule: &AlertRule, pos: Option<&AssetPosition>) -> Decimal {
    match rule.reference_mode {
        ReferenceMode::Manual => rule.reference_price,
        ReferenceMode::AvgBuyPrice => pos
            .map(|p| match rule.currency {
                Currency::Clp => p.avg_cost_clp,
                Currency::Usd => p.avg_cost_usd,
            })
            .unwrap_or(Decimal::ZERO),
    }
}

fn match_rule(
    rule: &AlertRule,
    current_price: Decimal,
    pos: Option<&AssetPosition>,
    symbol: &str,
) -> Option<String> {
    let fmt = |v: Decimal| format_currency(rule.currency, v);

    match rule.rule_type {
        RuleType::PriceAbove => (current_price >= rule.threshold_value).then(|| {
            format!(
                "{symbol} subió a {} (umbral: {})",
                fmt(current_price),
                fmt(rule.threshold_value)
            )
        }),
        RuleType::PriceBelow => (current_price <= rule.threshold_value).then(|| {
            format!(
                "{symbol} bajó a {} (umbral: {})",
                fmt(current_price),
                fmt(rule.threshold_value)
            )
        }),
        RuleType::PctChangeUp | RuleType::PctChangeDown | RuleType::PctChangeAbs => {
            let ref_price = resolve_reference_price(rule, pos);
            if ref_price <= Decimal::ZERO {
                return None;
            }
            let pct_change = ((current_price - ref_price) / ref_price) * Decimal::from(100);
            let threshold = rule.threshold_value.abs();

            match rule.rule_type {
                RuleType::PctChangeUp => (pct_change >= threshold).then(|| {
                    format!(
                        "{symbol} en {} ({} vs referencia {})",
                        fmt(current_price),
                        format_signed_pct(pct_change),
                        fmt(ref_price)
                    )
                }),
                RuleType::PctChangeDown => (pct_change <= -threshold).then(|| {
                    format!(
                        "{symbol} en {} ({} vs referencia {})",
                        fmt(current_price),
                        format_signed_pct(pct_change),
                        fmt(ref_price)
                    )
                }),
                RuleType::PctChangeAbs => (pct_change.abs() >= threshold).then(|| {
                    format!(
                        "{symbol} varió {} hasta {} (referencia {})",
                        format_signed_pct(pct_change),
                        fmt(current_price),
                        fmt(ref_price)
                    )
                }),
                _ => None,
            }
        }
    }
}
