//! Pestaña **Simulador de Venta**: calcula en vivo el retorno neto y ganancia/pérdida
//! en CLP al vender una cantidad determinada a un precio objetivo, con historial
//! persistente por criptomoneda para comparar escenarios.

use chrono::{Local, Utc};
use eframe::egui;
use egui_extras::{Column, TableBuilder};
use rust_decimal::Decimal;

use crate::domain::format::{
    format_clp, format_qty, format_signed_pct, format_usd, parse_decimal_input,
};
use crate::domain::{Currency, SaleSimulationInput, SavedSimulation};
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

    let Some(pos) = pos else {
        ui.label("Selecciona una moneda válida.");
        return;
    };

    // Evaluar simulación actual en vivo.
    let sim_eval = evaluate_current_simulation(app, &pos);

    // 2. Encabezado de resultado + botón Guardar simulación.
    let mut save_candidate: Option<SavedSimulation> = None;
    ui.horizontal(|ui| {
        ui.heading("Resultado estimado");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let can_save = matches!(sim_eval, Some(Ok(_)));
            if ui
                .add_enabled(can_save, egui::Button::new("Guardar simulación"))
                .on_hover_text("Guarda este escenario en el historial para compararlo después.")
                .clicked()
                && let Some(Ok((ref input, ref res))) = sim_eval
            {
                save_candidate = Some(SavedSimulation {
                    id: 0,
                    asset_id: pos.asset.id.clone(),
                    symbol: pos.asset.symbol.clone(),
                    quantity_to_sell: res.quantity_to_sell,
                    target_price: input.target_price,
                    price_currency: input.price_currency,
                    effective_price_clp: res.effective_price_clp,
                    fee_percent: input.fee_percent,
                    fee_fixed_clp: input.fee_fixed_clp,
                    gross_proceeds_clp: res.gross_proceeds_clp,
                    estimated_fee_clp: res.estimated_fee_clp,
                    net_proceeds_clp: res.net_proceeds_clp,
                    proportional_cost_clp: res.proportional_cost_clp,
                    net_profit_clp: res.net_profit_clp,
                    net_profit_pct: res.net_profit_pct,
                    remaining_holdings: res.remaining_holdings,
                    created_at: Utc::now(),
                });
            }
        });
    });
    ui.add_space(6.0);

    if let Some(sim) = save_candidate {
        let res = app.store.as_ref().map(|s| s.create_saved_simulation(&sim));
        match res {
            Some(Ok(_)) => {
                app.reload_from_store();
                app.set_info(format!(
                    "Simulación de {} guardada en el historial.",
                    sim.symbol
                ));
            }
            Some(Err(err)) => app.set_error(format!("No se pudo guardar la simulación: {err}")),
            None => app.set_error("La bóveda está bloqueada."),
        }
    }

    match sim_eval {
        None => {
            ui.label(
                egui::RichText::new(
                    "Ingresa una cantidad y un precio objetivo para ver el resultado estimado en CLP.",
                )
                .color(COLOR_MUTED),
            );
        }
        Some(Ok((_input, res))) => {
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
        Some(Err(err)) => {
            ui.label(egui::RichText::new(err).color(COLOR_WARNING));
        }
    }

    // 3. Historial de simulaciones filtrado por la criptomoneda seleccionada + botón eliminar por criptomoneda.
    ui.add_space(14.0);
    show_simulation_history(app, ui, &pos.asset.id, &pos.asset.symbol);
}

fn evaluate_current_simulation(
    app: &CryptoApp,
    pos: &crate::domain::AssetPosition,
) -> Option<Result<(SaleSimulationInput, crate::domain::SaleSimulationResult), String>> {
    if app.sim_form.quantity_str.trim().is_empty()
        || app.sim_form.target_price_str.trim().is_empty()
    {
        return None;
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
            Some(portfolio::simulate_sale(pos, &input).map(|res| (input, res)))
        }
        _ => Some(Err(
            "Revisa que los valores ingresados sean números válidos.".to_string(),
        )),
    }
}

fn show_simulation_history(app: &mut CryptoApp, ui: &mut egui::Ui, asset_id: &str, symbol: &str) {
    let asset_sims: Vec<SavedSimulation> = app
        .saved_simulations
        .iter()
        .filter(|s| s.asset_id == asset_id)
        .cloned()
        .collect();

    let mut delete_all_for_asset = false;
    ui.horizontal(|ui| {
        ui.heading(format!(
            "Historial de simulaciones — {symbol} ({})",
            asset_sims.len()
        ));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled(
                    !asset_sims.is_empty(),
                    egui::Button::new(format!("Eliminar historial de {symbol}")),
                )
                .on_hover_text(format!(
                    "Elimina todas las simulaciones guardadas para {symbol}."
                ))
                .clicked()
            {
                delete_all_for_asset = true;
            }
        });
    });
    ui.add_space(6.0);

    if delete_all_for_asset {
        let res = app
            .store
            .as_ref()
            .map(|s| s.delete_saved_simulations_by_asset(asset_id));
        match res {
            Some(Ok(count)) => {
                app.reload_from_store();
                app.set_info(format!("Se eliminaron {count} simulación(es) de {symbol}."));
            }
            Some(Err(err)) => app.set_error(format!(
                "No se pudo eliminar el historial de {symbol}: {err}"
            )),
            None => app.set_error("La bóveda está bloqueada."),
        }
        return;
    }

    if asset_sims.is_empty() {
        ui.label(
            egui::RichText::new(format!(
                "Aún no has guardado simulaciones para {symbol}. Pulsa \"Guardar simulación\" para comparar escenarios."
            ))
            .color(COLOR_MUTED),
        );
        return;
    }

    let mut load_sim: Option<SavedSimulation> = None;
    let mut delete_one: Option<i64> = None;
    let available_height = ui.available_height().max(160.0);

    TableBuilder::new(ui)
        .id_salt("saved_simulations_table")
        .striped(true)
        .resizable(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .min_scrolled_height(0.0)
        .max_scroll_height(available_height)
        .column(Column::initial(95.0).at_least(80.0)) // Fecha
        .column(Column::initial(120.0).at_least(90.0)) // Cantidad
        .column(Column::initial(125.0).at_least(95.0)) // Precio objetivo
        .column(Column::initial(110.0).at_least(85.0)) // Comisión
        .column(Column::initial(125.0).at_least(95.0)) // Neto CLP
        .column(Column::initial(165.0).at_least(120.0)) // G/P Neta
        .column(Column::initial(110.0).at_least(85.0)) // Restante
        .column(Column::remainder().at_least(120.0)) // Acciones
        .header(24.0, |mut header| {
            header.col(|ui| {
                ui.strong("Fecha");
            });
            header.col(|ui| {
                ui.strong("Cantidad");
            });
            header.col(|ui| {
                ui.strong("Precio objetivo");
            });
            header.col(|ui| {
                ui.strong("Comisión");
            });
            header.col(|ui| {
                ui.strong("Neto CLP");
            });
            header.col(|ui| {
                ui.strong("G/P Neta");
            });
            header.col(|ui| {
                ui.strong("Restante");
            });
            header.col(|ui| {
                ui.strong("Acciones");
            });
        })
        .body(|mut body| {
            for sim in &asset_sims {
                body.row(24.0, |mut row| {
                    row.col(|ui| {
                        ui.label(
                            egui::RichText::new(
                                sim.created_at
                                    .with_timezone(&Local)
                                    .format("%d/%m %H:%M")
                                    .to_string(),
                            )
                            .color(COLOR_MUTED)
                            .small(),
                        );
                    });
                    row.col(|ui| {
                        ui.label(format!(
                            "{} {}",
                            format_qty(sim.quantity_to_sell),
                            sim.symbol
                        ));
                    });
                    row.col(|ui| {
                        let target_txt = match sim.price_currency {
                            Currency::Clp => format_clp(sim.target_price),
                            Currency::Usd => format_usd(sim.target_price),
                        };
                        ui.label(target_txt);
                    });
                    row.col(|ui| {
                        ui.label(format_clp(sim.estimated_fee_clp));
                    });
                    row.col(|ui| {
                        ui.label(
                            egui::RichText::new(format_clp(sim.net_proceeds_clp))
                                .color(COLOR_ACCENT),
                        );
                    });
                    row.col(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} ({})",
                                format_clp(sim.net_profit_clp),
                                format_signed_pct(sim.net_profit_pct)
                            ))
                            .color(pnl_color(sim.net_profit_clp)),
                        );
                    });
                    row.col(|ui| {
                        ui.label(format!(
                            "{} {}",
                            format_qty(sim.remaining_holdings),
                            sim.symbol
                        ));
                    });
                    row.col(|ui| {
                        ui.push_id(sim.id, |ui| {
                            if ui.small_button("Cargar").clicked() {
                                load_sim = Some(sim.clone());
                            }
                            if ui.small_button("Eliminar").clicked() {
                                delete_one = Some(sim.id);
                            }
                        });
                    });
                });
            }
        });

    if let Some(sim) = load_sim {
        app.sim_form.asset_id = sim.asset_id;
        app.sim_form.quantity_str = format_qty(sim.quantity_to_sell);
        app.sim_form.target_price_str = sim.target_price.normalize().to_string();
        app.sim_form.currency = sim.price_currency;
        app.sim_form.fee_percent_str = sim.fee_percent.normalize().to_string();
        app.sim_form.fee_fixed_clp_str = sim.fee_fixed_clp.normalize().to_string();
        app.set_info(format!(
            "Simulación de {} cargada en el formulario.",
            sim.symbol
        ));
    }

    if let Some(id) = delete_one {
        let res = app.store.as_ref().map(|s| s.delete_saved_simulation(id));
        match res {
            Some(Ok(())) => {
                app.reload_from_store();
                app.set_info("Simulación eliminada del historial.");
            }
            Some(Err(err)) => app.set_error(format!("No se pudo eliminar la simulación: {err}")),
            None => app.set_error("La bóveda está bloqueada."),
        }
    }
}
