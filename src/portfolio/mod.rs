//! Motor de cálculo de portafolio por Costo Promedio Ponderado (DCA) y simulador de venta en CLP.
//!
//! Todas las operaciones utilizan [`rust_decimal::Decimal`] para evitar imprecisiones
//! acumulativas de punto flotante en montos en pesos chilenos y fracciones de tokens.

use std::collections::HashMap;

use rust_decimal::Decimal;

use crate::domain::{
    Asset, AssetPosition, Currency, PortfolioSummary, PriceSnapshot, SaleSimulationInput,
    SaleSimulationResult, Transaction, TransactionType,
};

/// Calcula las posiciones individuales y totales del portafolio en CLP y USD.
pub fn calculate(
    assets: &[Asset],
    txs: &[Transaction],
    latest_prices: &HashMap<String, PriceSnapshot>,
) -> PortfolioSummary {
    let mut sorted_txs = txs.to_vec();
    sorted_txs.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.id.cmp(&b.id)));

    let mut by_asset: HashMap<&str, Vec<&Transaction>> = HashMap::new();
    for tx in &sorted_txs {
        by_asset.entry(tx.asset_id.as_str()).or_default().push(tx);
    }

    let mut summary = PortfolioSummary {
        positions: Vec::with_capacity(assets.len()),
        ..PortfolioSummary::default()
    };

    let hundred = Decimal::from(100);

    for asset in assets {
        let asset_txs = by_asset
            .get(asset.id.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let pos = calculate_asset_position(asset, asset_txs, latest_prices.get(&asset.id));

        summary.total_invested_clp += pos.total_invested_clp;
        summary.total_current_value_clp += pos.current_value_clp;
        summary.total_current_value_usd += pos.current_value_usd;
        summary.total_unrealized_pnl_clp += pos.unrealized_pnl_clp;
        summary.total_realized_pnl_clp += pos.realized_pnl_clp;

        summary.positions.push(pos);
    }

    if summary.total_invested_clp > Decimal::ZERO {
        summary.total_unrealized_pnl_pct =
            (summary.total_unrealized_pnl_clp / summary.total_invested_clp) * hundred;
    }
    summary.total_net_pnl_clp = summary.total_unrealized_pnl_clp + summary.total_realized_pnl_clp;

    summary
}

fn calculate_asset_position(
    asset: &Asset,
    txs: &[&Transaction],
    latest: Option<&PriceSnapshot>,
) -> AssetPosition {
    let mut holdings = Decimal::ZERO;
    let mut remaining_cost_clp = Decimal::ZERO;
    let mut remaining_cost_usd = Decimal::ZERO;
    let mut realized_pnl_clp = Decimal::ZERO;
    let mut total_bought_qty = Decimal::ZERO;
    let mut total_sold_qty = Decimal::ZERO;
    let mut total_fees_clp = Decimal::ZERO;
    let mut oversold_warning = false;

    for tx in txs {
        total_fees_clp += tx.fee_clp;

        match tx.tx_type {
            TransactionType::Buy => {
                total_bought_qty += tx.quantity;
                let cost_clp = tx.total_clp + tx.fee_clp;
                remaining_cost_clp += cost_clp;

                let usd_cost = if tx.unit_price_usd > Decimal::ZERO {
                    tx.unit_price_usd * tx.quantity
                } else if tx.usd_clp_rate > Decimal::ZERO {
                    cost_clp / tx.usd_clp_rate
                } else {
                    Decimal::ZERO
                };
                remaining_cost_usd += usd_cost;
                holdings += tx.quantity;
            }
            TransactionType::Sell => {
                total_sold_qty += tx.quantity;
                let net_proceeds_clp = tx.total_clp - tx.fee_clp;

                if holdings <= Decimal::ZERO {
                    oversold_warning = true;
                    realized_pnl_clp += net_proceeds_clp;
                    continue;
                }

                let qty_for_basis = if tx.quantity > holdings {
                    oversold_warning = true;
                    holdings
                } else {
                    tx.quantity
                };

                let avg_cost_clp = remaining_cost_clp / holdings;
                let avg_cost_usd = remaining_cost_usd / holdings;

                let cost_sold_clp = avg_cost_clp * qty_for_basis;
                let cost_sold_usd = avg_cost_usd * qty_for_basis;

                realized_pnl_clp += net_proceeds_clp - cost_sold_clp;
                remaining_cost_clp -= cost_sold_clp;
                remaining_cost_usd -= cost_sold_usd;
                holdings -= qty_for_basis;

                if holdings <= Decimal::new(1, 10) {
                    holdings = Decimal::ZERO;
                    remaining_cost_clp = Decimal::ZERO;
                    remaining_cost_usd = Decimal::ZERO;
                }
            }
        }
    }

    let (avg_cost_clp, avg_cost_usd, break_even_clp) = if holdings > Decimal::ZERO {
        let avg_clp = remaining_cost_clp / holdings;
        let avg_usd = remaining_cost_usd / holdings;
        (avg_clp, avg_usd, avg_clp)
    } else {
        (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)
    };

    let mut pos = AssetPosition {
        asset: asset.clone(),
        holdings,
        avg_cost_clp,
        avg_cost_usd,
        total_invested_clp: remaining_cost_clp,
        current_price_clp: Decimal::ZERO,
        current_price_usd: Decimal::ZERO,
        current_value_clp: Decimal::ZERO,
        current_value_usd: Decimal::ZERO,
        unrealized_pnl_clp: Decimal::ZERO,
        unrealized_pnl_pct: Decimal::ZERO,
        realized_pnl_clp,
        break_even_clp,
        break_even_usd: avg_cost_usd,
        change_24h_pct: Decimal::ZERO,
        has_price: false,
        last_updated_at: None,
        total_bought_qty,
        total_sold_qty,
        total_fees_clp,
        oversold_warning,
    };

    if let Some(snap) = latest
        && (snap.price_clp > Decimal::ZERO || snap.price_usd > Decimal::ZERO)
    {
        pos.has_price = true;
        pos.current_price_clp = snap.price_clp;
        pos.current_price_usd = snap.price_usd;
        pos.change_24h_pct = snap.change_24h_pct;
        pos.last_updated_at = Some(snap.fetched_at);

        pos.current_value_clp = holdings * snap.price_clp;
        pos.current_value_usd = holdings * snap.price_usd;

        if holdings > Decimal::ZERO {
            pos.unrealized_pnl_clp = pos.current_value_clp - remaining_cost_clp;
            if remaining_cost_clp > Decimal::ZERO {
                pos.unrealized_pnl_pct =
                    (pos.unrealized_pnl_clp / remaining_cost_clp) * Decimal::from(100);
            }
            if snap.price_clp > Decimal::ZERO && snap.price_usd > Decimal::ZERO {
                let implied_rate = snap.price_clp / snap.price_usd;
                pos.break_even_usd = pos.break_even_clp / implied_rate;
            }
        }
    }

    pos
}

/// Simula una venta futura y calcula monto bruto, comisiones, neto a recibir y P&L en CLP.
pub fn simulate_sale(
    pos: &AssetPosition,
    input: &SaleSimulationInput,
) -> Result<SaleSimulationResult, String> {
    if input.quantity_to_sell <= Decimal::ZERO {
        return Err("la cantidad a vender debe ser mayor a 0".to_string());
    }
    if input.target_price <= Decimal::ZERO {
        return Err("el precio objetivo debe ser mayor a 0".to_string());
    }
    if input.fee_percent < Decimal::ZERO || input.fee_fixed_clp < Decimal::ZERO {
        return Err("las comisiones no pueden ser negativas".to_string());
    }

    let effective_price_clp = match input.price_currency {
        Currency::Clp => input.target_price,
        Currency::Usd => {
            let rate = if input.usd_clp_rate > Decimal::ZERO {
                input.usd_clp_rate
            } else if pos.current_price_clp > Decimal::ZERO && pos.current_price_usd > Decimal::ZERO
            {
                pos.current_price_clp / pos.current_price_usd
            } else {
                return Err(
                    "se necesita el tipo de cambio USD/CLP para simular un precio en USD"
                        .to_string(),
                );
            };
            input.target_price * rate
        }
    };

    let gross_proceeds_clp = input.quantity_to_sell * effective_price_clp;
    let estimated_fee_clp =
        gross_proceeds_clp * (input.fee_percent / Decimal::from(100)) + input.fee_fixed_clp;
    let net_proceeds_clp = gross_proceeds_clp - estimated_fee_clp;

    let proportional_cost_clp = pos.avg_cost_clp * input.quantity_to_sell;
    let net_profit_clp = net_proceeds_clp - proportional_cost_clp;
    let net_profit_pct = if proportional_cost_clp > Decimal::ZERO {
        (net_profit_clp / proportional_cost_clp) * Decimal::from(100)
    } else {
        Decimal::ZERO
    };

    let exceeds_holdings = input.quantity_to_sell > pos.holdings;
    let remaining_holdings = (pos.holdings - input.quantity_to_sell).max(Decimal::ZERO);

    Ok(SaleSimulationResult {
        asset_id: pos.asset.id.clone(),
        quantity_to_sell: input.quantity_to_sell,
        effective_price_clp,
        gross_proceeds_clp,
        estimated_fee_clp,
        net_proceeds_clp,
        proportional_cost_clp,
        net_profit_clp,
        net_profit_pct,
        remaining_holdings,
        exceeds_holdings,
    })
}

/// Resuelve `(cantidad, precio_unitario_clp, total_clp)` a partir de al menos dos de esos
/// tres valores, permitiendo ingresar una operación indicando monto en CLP y precio unitario
/// para calcular automáticamente la cantidad de criptomoneda (o viceversa).
pub fn resolve_transaction_amounts(
    quantity: Option<Decimal>,
    unit_price_clp: Option<Decimal>,
    total_clp: Option<Decimal>,
) -> Result<(Decimal, Decimal, Decimal), String> {
    if let Some(q) = quantity
        && q <= Decimal::ZERO
    {
        return Err("la cantidad debe ser mayor a 0".to_string());
    }
    if let Some(u) = unit_price_clp
        && u <= Decimal::ZERO
    {
        return Err("el precio unitario CLP debe ser mayor a 0".to_string());
    }
    if let Some(t) = total_clp
        && t < Decimal::ZERO
    {
        return Err("el monto total CLP no puede ser negativo".to_string());
    }

    match (quantity, unit_price_clp, total_clp) {
        // Caso principal: monto en CLP + precio unitario CLP -> calcular cantidad de cripto.
        (None, Some(u), Some(t)) => {
            if t <= Decimal::ZERO {
                return Err(
                    "el monto total CLP debe ser mayor a 0 para calcular la cantidad".to_string(),
                );
            }
            let qty = (t / u).round_dp(8).normalize();
            if qty <= Decimal::ZERO {
                return Err("la cantidad calculada resulta 0; revisa los montos".to_string());
            }
            Ok((qty, u, t))
        }
        // Cantidad + precio unitario CLP -> calcular monto total CLP.
        (Some(q), Some(u), None) => {
            let total = (q * u).round_dp(2).normalize();
            Ok((q, u, total))
        }
        // Cantidad + monto total CLP -> calcular precio unitario CLP.
        (Some(q), None, Some(t)) => {
            let unit = if t > Decimal::ZERO {
                (t / q).round_dp(6).normalize()
            } else {
                Decimal::ZERO
            };
            Ok((q, unit, t))
        }
        // Los tres valores ingresados explícitamente.
        (Some(q), Some(u), Some(t)) => Ok((q, u, t)),
        _ => Err(
            "ingresa al menos dos campos entre Monto Total CLP, Precio Unit. CLP y Cantidad"
                .to_string(),
        ),
    }
}
