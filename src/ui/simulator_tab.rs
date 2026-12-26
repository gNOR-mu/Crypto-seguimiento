//! Pestaña **Simulador de Venta**: calcula en vivo el retorno neto y ganancia/pérdida
//! en CLP al vender una cantidad determinada a un precio objetivo.

use eframe::egui;
use rust_decimal::Decimal;

use crate::domain::format::{
    format_clp, format_qty, format_signed_pct, format_usd, parse_decimal_input,
};
use crate::domain::{Currency, SaleSimulationInput};
use crate::portfolio;
use crate::ui::{
    COLOR_ACCENT, COLOR_MUTED, COLOR_WARNING, CryptoApp, metric_cards_grid, pnl_color,
};

pub(crate) fn show(app: &mut CryptoApp, ui: &mut egui::Ui) {
    let pos = app
        .summary
        .positions
        .iter()
        .find(|p| p.asset.id == app.sim_form.asset_id)
        .cloned();

    // 1. Panel de parámetros (mismo estilo de encabezado ancho completo que Portafolio y Alertas).
    egui::Frame::group(ui.style())
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Simulador de venta");
                ui.label(
                    egui::RichText::new("(\"¿Cuánto gano en CLP si vendo a precio X?\")")
                        .color(COLOR_MUTED)
                        .small(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(ref p) = pos {
                        ui.label(
                            egui::RichText::new(format!(
                                "Saldo actual: {} {} | Costo prom: {}",
                                format_qty(p.holdings),
                                p.asset.symbol,
                                format_clp(p.avg_cost_clp)
                            ))
                            .color(COLOR_MUTED)
                            .small(),
                        );
                    }
                });
            });

            ui.add_space(6.0);
            egui::Grid::new("simulator_grid")
                .num_columns(6)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Moneda:");
                    let selected_label = app.asset_label(&app.sim_form.asset_id);
                    egui::ComboBox::from_id_salt("sim_asset_combo")
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for asset in &app.assets {
                                ui.selectable_value(
                                    &mut app.sim_form.asset_id,
                                    asset.id.clone(),
                                    format!("{} ({})", asset.symbol, asset.name),
                                );
                            }
                        });

                    ui.label("Cantidad a vender:");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut app.sim_form.quantity_str)
                                .hint_text("ej. 10")
                                .desired_width(110.0),
                        );
                        if let Some(ref p) = pos
                            && p.holdings > Decimal::ZERO
                        {
                            for (label, pct) in [("25%", 25), ("50%", 50), ("100%", 100)] {
                                if ui.small_button(label).clicked() {
                                    let q = (p.holdings * Decimal::from(pct) / Decimal::from(100))
                                        .round_dp(8)
                                        .normalize();
                                    app.sim_form.quantity_str = q.to_string();
                                }
                            }
                        }
                    });

                    ui.label("Precio objetivo:");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut app.sim_form.target_price_str)
                                .hint_text("ej. 8500")
                                .desired_width(105.0),
                        );
                        ui.selectable_value(&mut app.sim_form.currency, Currency::Clp, "CLP");
                        ui.selectable_value(&mut app.sim_form.currency, Currency::Usd, "USD");
                        if let Some(ref p) = pos
                            && p.has_price
                            && ui.small_button("Actual").clicked()
                        {
                            let v = match app.sim_form.currency {
                                Currency::Clp => p.current_price_clp.round_dp(2),
                                Currency::Usd => p.current_price_usd.round_dp(4),
                            };
                            app.sim_form.target_price_str = v.to_string();
                        }
                    });
                    ui.end_row();

                    ui.label("Comisión (%):");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.sim_form.fee_percent_str)
                            .hint_text("0.5")
                            .desired_width(90.0),
                    );

                    ui.label("Comisión fija CLP:");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.sim_form.fee_fixed_clp_str)
                            .hint_text("0")
                            .desired_width(110.0),
                    );

                    if app.sim_form.currency == Currency::Usd {
                        ui.label("Tipo cambio USD/CLP:");
                        ui.add(
                            egui::TextEdit::singleline(&mut app.sim_form.usd_clp_rate_str)
                                .hint_text("auto desde última cotización")
                                .desired_width(150.0),
                        );
                    } else {
                        ui.label("");
                        ui.label("");
                    }
                    ui.end_row();
                });
        });

    ui.add_space(12.0);
    ui.heading("Resultado estimado");
    ui.add_space(6.0);

    let Some(pos) = pos else {
        ui.label("Selecciona una moneda válida.");
        return;
    };

    if app.sim_form.quantity_str.trim().is_empty()
        || app.sim_form.target_price_str.trim().is_empty()
    {
        ui.label(
            egui::RichText::new(
                "Ingresa una cantidad y un precio objetivo para ver el resultado estimado en CLP.",
            )
            .color(COLOR_MUTED),
        );
        return;
    }

    let qty = parse_decimal_input(&app.sim_form.quantity_str);
    let target = parse_decimal_input(&app.sim_form.target_price_str);
    let fee_pct = if app.sim_form.fee_percent_str.trim().is_empty() {
        Ok(Decimal::ZERO)
    } else {
        parse_decimal_input(&app.sim_form.fee_percent_str)
    };
    let fee_fixed = if app.sim_form.fee_fixed_clp_str.trim().is_empty() {
        Ok(Decimal::ZERO)
    } else {
        parse_decimal_input(&app.sim_form.fee_fixed_clp_str)
    };
    let rate = if app.sim_form.usd_clp_rate_str.trim().is_empty() {
        Ok(Decimal::ZERO)
    } else {
        parse_decimal_input(&app.sim_form.usd_clp_rate_str)
    };

    match (qty, target, fee_pct, fee_fixed, rate) {
        (Ok(q), Ok(t), Ok(fp), Ok(ff), Ok(r)) => {
            let input = SaleSimulationInput {
                asset_id: pos.asset.id.clone(),
                quantity_to_sell: q,
                target_price: t,
                price_currency: app.sim_form.currency,
                usd_clp_rate: r,
                fee_percent: fp,
                fee_fixed_clp: ff,
            };
            match portfolio::simulate_sale(&pos, &input) {
                Ok(res) => {
                    if res.exceeds_holdings {
                        ui.label(
                            egui::RichText::new(format!(
                                "Aviso: la cantidad simulada ({}) supera tu saldo actual ({} {}).",
                                format_qty(res.quantity_to_sell),
                                format_qty(pos.holdings),
                                pos.asset.symbol
                            ))
                            .color(COLOR_WARNING),
                        );
                        ui.add_space(6.0);
                    }

                    let cards = [
                        (
                            "Neto a Recibir en CLP",
                            format_clp(res.net_proceeds_clp),
                            format!(
                                "Bruto: {} | Comisión: {}",
                                format_clp(res.gross_proceeds_clp),
                                format_clp(res.estimated_fee_clp)
                            ),
                            COLOR_ACCENT,
                        ),
                        (
                            "Ganancia / Pérdida Neta Estimada",
                            format_clp(res.net_profit_clp),
                            format_signed_pct(res.net_profit_pct),
                            pnl_color(res.net_profit_clp),
                        ),
                        (
                            "Costo Proporcional (DCA)",
                            format_clp(res.proportional_cost_clp),
                            format!("Precio simulado: {}", format_clp(res.effective_price_clp)),
                            egui::Color32::WHITE,
                        ),
                        (
                            "Saldo Restante Tras Venta",
                            format!(
                                "{} {}",
                                format_qty(res.remaining_holdings),
                                pos.asset.symbol
                            ),
                            format!(
                                "Precio actual: {}",
                                if pos.has_price {
                                    format!(
                                        "{} ({})",
                                        format_clp(pos.current_price_clp),
                                        format_usd(pos.current_price_usd)
                                    )
                                } else {
                                    "Sin cotización".to_string()
                                }
                            ),
                            COLOR_MUTED,
                        ),
                    ];
                    metric_cards_grid(ui, &cards);
                }
                Err(err) => {
                    ui.label(egui::RichText::new(err).color(COLOR_WARNING));
                }
            }
        }
        _ => {
            ui.label(
                egui::RichText::new("Revisa que los valores ingresados sean números válidos.")
                    .color(COLOR_WARNING),
            );
        }
    }
}
