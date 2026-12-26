//! Pestaña **Portafolio**: ingreso de compras/ventas, métricas DCA / break-even,
//! libro de movimientos y exportación/importación CSV y JSON.

use std::fs::File;
use std::io::{BufReader, BufWriter};

use chrono::{Local, NaiveDate, Utc};
use eframe::egui;
use egui_extras::{Column, TableBuilder};
use rust_decimal::Decimal;

use crate::domain::format::{
    format_clp, format_qty, format_signed_pct, format_usd, parse_decimal_input,
};
use crate::domain::{Transaction, TransactionType};
use crate::ioexport;
use crate::ui::{COLOR_MUTED, COLOR_NEGATIVE, COLOR_POSITIVE, CryptoApp, pnl_color};

pub(crate) fn show(app: &mut CryptoApp, ui: &mut egui::Ui) {
    // 1. Formulario de registro de operación + Exportar/Importar.
    egui::Frame::group(ui.style())
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Registrar compra o venta");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Exportar CSV").clicked() {
                        handle_export_csv(app);
                    }
                    if ui.button("Exportar JSON").clicked() {
                        handle_export_json(app);
                    }
                    if ui.button("Importar CSV").clicked() {
                        handle_import_csv(app);
                    }
                    if ui.button("Importar JSON").clicked() {
                        handle_import_json(app);
                    }
                    ui.checkbox(&mut app.tx_form.replace_on_import, "Reemplazar al importar");
                });
            });

            ui.add_space(6.0);
            egui::Grid::new("tx_form_grid")
                .num_columns(6)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Moneda:");
                    let selected_label = app.asset_label(&app.tx_form.asset_id);
                    egui::ComboBox::from_id_salt("tx_asset_combo")
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for asset in &app.assets {
                                ui.selectable_value(
                                    &mut app.tx_form.asset_id,
                                    asset.id.clone(),
                                    format!("{} ({})", asset.symbol, asset.name),
                                );
                            }
                        });

                    ui.label("Tipo:");
                    ui.horizontal(|ui| {
                        ui.selectable_value(
                            &mut app.tx_form.tx_type,
                            TransactionType::Buy,
                            "Compra",
                        );
                        ui.selectable_value(
                            &mut app.tx_form.tx_type,
                            TransactionType::Sell,
                            "Venta",
                        );
                    });

                    ui.label("Fecha (YYYY-MM-DD):");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.tx_form.date_str).desired_width(110.0),
                    );
                    ui.end_row();

                    ui.label("Cantidad:");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.tx_form.quantity_str)
                            .hint_text("ej. 15.5")
                            .desired_width(110.0),
                    );

                    ui.label("Monto Total CLP:");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut app.tx_form.total_clp_str)
                                .hint_text("ej. 100000")
                                .desired_width(110.0),
                        );
                        if ui
                            .small_button("Autocompletar")
                            .on_hover_text(
                                "Calcula el total en CLP usando el último precio conocido",
                            )
                            .clicked()
                        {
                            autocomplete_total_from_latest(app);
                        }
                    });

                    ui.label("Comisión CLP:");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.tx_form.fee_clp_str)
                            .hint_text("0")
                            .desired_width(90.0),
                    );
                    ui.end_row();

                    ui.label("Precio Unit. USD (opc.):");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.tx_form.unit_usd_str)
                            .hint_text("auto")
                            .desired_width(110.0),
                    );

                    ui.label("Notas:");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.tx_form.notes)
                            .hint_text("Exchange, comentario...")
                            .desired_width(220.0),
                    );

                    ui.label("");
                    if ui.button("Guardar operación").clicked() {
                        submit_transaction(app);
                    }
                    ui.end_row();
                });
        });

    ui.add_space(10.0);

    // 2. Resumen de posiciones (DCA y Break-even).
    ui.strong("Detalle de posiciones (Costo Promedio Ponderado y Break-Even)");
    ui.add_space(4.0);
    egui::ScrollArea::horizontal()
        .id_salt("positions_scroll")
        .show(ui, |ui| {
            egui::Grid::new("positions_summary_grid")
                .striped(true)
                .spacing([14.0, 4.0])
                .show(ui, |ui| {
                    for h in [
                        "Moneda",
                        "Saldo",
                        "Costo Prom. CLP",
                        "Break-Even CLP",
                        "Break-Even USD",
                        "P&L No Realizado",
                        "P&L Realizado",
                        "Comisiones",
                    ] {
                        ui.strong(h);
                    }
                    ui.end_row();

                    for pos in &app.summary.positions {
                        if pos.total_bought_qty.is_zero() && pos.total_sold_qty.is_zero() {
                            continue;
                        }
                        ui.label(&pos.asset.symbol);
                        ui.label(format_qty(pos.holdings));
                        ui.label(format_clp(pos.avg_cost_clp));
                        ui.label(format_clp(pos.break_even_clp));
                        ui.label(if pos.break_even_usd > Decimal::ZERO {
                            format_usd(pos.break_even_usd)
                        } else {
                            "—".to_string()
                        });
                        ui.label(
                            egui::RichText::new(format!(
                                "{} ({})",
                                format_clp(pos.unrealized_pnl_clp),
                                format_signed_pct(pos.unrealized_pnl_pct)
                            ))
                            .color(pnl_color(pos.unrealized_pnl_clp)),
                        );
                        ui.label(
                            egui::RichText::new(format_clp(pos.realized_pnl_clp))
                                .color(pnl_color(pos.realized_pnl_clp)),
                        );
                        ui.label(format_clp(pos.total_fees_clp));
                        ui.end_row();
                    }
                });
        });

    ui.add_space(12.0);
    ui.strong(format!(
        "Historial de movimientos ({})",
        app.transactions.len()
    ));
    ui.add_space(4.0);

    let mut delete_id: Option<i64> = None;
    let available = ui.available_height().max(180.0);

    TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .min_scrolled_height(0.0)
        .max_scroll_height(available)
        .column(Column::initial(110.0)) // Fecha
        .column(Column::initial(75.0)) // Moneda
        .column(Column::initial(75.0)) // Tipo
        .column(Column::initial(95.0)) // Cantidad
        .column(Column::initial(115.0)) // Precio Unit CLP
        .column(Column::initial(115.0)) // Total CLP
        .column(Column::initial(95.0)) // Comisión CLP
        .column(Column::remainder().at_least(120.0)) // Notas
        .column(Column::initial(70.0)) // Acción
        .header(22.0, |mut header| {
            for col in [
                "Fecha",
                "Moneda",
                "Tipo",
                "Cantidad",
                "Precio Unit.",
                "Total CLP",
                "Comisión",
                "Notas",
                "",
            ] {
                header.col(|ui| {
                    ui.strong(col);
                });
            }
        })
        .body(|mut body| {
            for tx in &app.transactions {
                body.row(24.0, |mut row| {
                    row.col(|ui| {
                        ui.label(
                            tx.occurred_at
                                .with_timezone(&Local)
                                .format("%Y-%m-%d")
                                .to_string(),
                        );
                    });
                    row.col(|ui| {
                        ui.label(&tx.symbol);
                    });
                    row.col(|ui| {
                        let color = match tx.tx_type {
                            TransactionType::Buy => COLOR_POSITIVE,
                            TransactionType::Sell => COLOR_NEGATIVE,
                        };
                        ui.label(egui::RichText::new(tx.tx_type.label_es()).color(color));
                    });
                    row.col(|ui| {
                        ui.label(format_qty(tx.quantity));
                    });
                    row.col(|ui| {
                        ui.label(format_clp(tx.unit_price_clp));
                    });
                    row.col(|ui| {
                        ui.label(format_clp(tx.total_clp));
                    });
                    row.col(|ui| {
                        ui.label(format_clp(tx.fee_clp));
                    });
                    row.col(|ui| {
                        ui.label(egui::RichText::new(&tx.notes).color(COLOR_MUTED));
                    });
                    row.col(|ui| {
                        if ui.small_button("Eliminar").clicked() {
                            delete_id = Some(tx.id);
                        }
                    });
                });
            }
        });

    if let Some(id) = delete_id {
        match app.store.delete_transaction(id) {
            Ok(()) => {
                app.reload_from_store();
                app.set_info("Operación eliminada.");
            }
            Err(err) => app.set_error(format!("No se pudo eliminar la operación: {err}")),
        }
    }
}

fn autocomplete_total_from_latest(app: &mut CryptoApp) {
    let Ok(qty) = parse_decimal_input(&app.tx_form.quantity_str) else {
        app.set_error("Ingresa primero una cantidad válida para autocompletar.");
        return;
    };
    if qty <= Decimal::ZERO {
        app.set_error("La cantidad debe ser mayor a 0.");
        return;
    }
    let Some(snap) = app.latest_prices.get(&app.tx_form.asset_id) else {
        app.set_error("Aún no hay precio reciente para esta moneda.");
        return;
    };
    let total = (qty * snap.price_clp).round_dp(2);
    app.tx_form.total_clp_str = total.to_string();
    if snap.price_usd > Decimal::ZERO {
        app.tx_form.unit_usd_str = snap.price_usd.round_dp(4).to_string();
    }
    app.set_info("Monto autocompletado usando la última cotización disponible.");
}

fn submit_transaction(app: &mut CryptoApp) {
    let qty = match parse_decimal_input(&app.tx_form.quantity_str) {
        Ok(v) if v > Decimal::ZERO => v,
        _ => {
            app.set_error("Ingresa una cantidad válida mayor a 0.");
            return;
        }
    };
    let total_clp = match parse_decimal_input(&app.tx_form.total_clp_str) {
        Ok(v) if v >= Decimal::ZERO => v,
        _ => {
            app.set_error("Ingresa un monto total en CLP válido.");
            return;
        }
    };
    let fee_clp = if app.tx_form.fee_clp_str.trim().is_empty() {
        Decimal::ZERO
    } else {
        match parse_decimal_input(&app.tx_form.fee_clp_str) {
            Ok(v) if v >= Decimal::ZERO => v,
            _ => {
                app.set_error("La comisión CLP debe ser un número mayor o igual a 0.");
                return;
            }
        }
    };

    let occurred_at = match NaiveDate::parse_from_str(app.tx_form.date_str.trim(), "%Y-%m-%d") {
        Ok(d) => d
            .and_hms_opt(12, 0, 0)
            .map(|ndt| ndt.and_utc())
            .unwrap_or_else(Utc::now),
        Err(_) => {
            app.set_error("Fecha inválida. Usa el formato YYYY-MM-DD (ej. 2026-12-25).");
            return;
        }
    };

    let unit_price_clp = total_clp / qty;
    let mut unit_price_usd = if app.tx_form.unit_usd_str.trim().is_empty() {
        Decimal::ZERO
    } else {
        parse_decimal_input(&app.tx_form.unit_usd_str).unwrap_or(Decimal::ZERO)
    };
    let mut usd_clp_rate = Decimal::ZERO;

    if let Some(snap) = app.latest_prices.get(&app.tx_form.asset_id)
        && snap.price_clp > Decimal::ZERO
        && snap.price_usd > Decimal::ZERO
    {
        usd_clp_rate = (snap.price_clp / snap.price_usd).round_dp(4);
        if unit_price_usd.is_zero() && !usd_clp_rate.is_zero() {
            unit_price_usd = (unit_price_clp / usd_clp_rate).round_dp(6);
        }
    }

    let tx = Transaction {
        id: 0,
        asset_id: app.tx_form.asset_id.clone(),
        symbol: app.asset_symbol(&app.tx_form.asset_id),
        tx_type: app.tx_form.tx_type,
        quantity: qty,
        unit_price_clp,
        unit_price_usd,
        total_clp,
        fee_clp,
        usd_clp_rate,
        notes: app.tx_form.notes.clone(),
        occurred_at,
        created_at: Utc::now(),
    };

    match app.store.create_transaction(&tx) {
        Ok(_) => {
            app.tx_form.quantity_str.clear();
            app.tx_form.total_clp_str.clear();
            app.tx_form.fee_clp_str = "0".to_string();
            app.tx_form.unit_usd_str.clear();
            app.tx_form.notes.clear();
            app.reload_from_store();
            app.set_info("Operación registrada en el portafolio.");
        }
        Err(err) => app.set_error(format!("No se pudo guardar la operación: {err}")),
    }
}

fn handle_export_csv(app: &mut CryptoApp) {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("CSV", &["csv"])
        .set_file_name("crypto-transacciones.csv")
        .save_file()
    else {
        return;
    };

    match File::create(&path)
        .map_err(|e| e.to_string())
        .and_then(|f| ioexport::export_csv(BufWriter::new(f), &app.transactions))
    {
        Ok(()) => app.set_info(format!("Transacciones exportadas a {}", path.display())),
        Err(err) => app.set_error(format!("Error al exportar CSV: {err}")),
    }
}

fn handle_export_json(app: &mut CryptoApp) {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("JSON", &["json"])
        .set_file_name("crypto-transacciones.json")
        .save_file()
    else {
        return;
    };

    match File::create(&path)
        .map_err(|e| e.to_string())
        .and_then(|f| ioexport::export_json(BufWriter::new(f), &app.transactions))
    {
        Ok(()) => app.set_info(format!("Respaldo JSON guardado en {}", path.display())),
        Err(err) => app.set_error(format!("Error al exportar JSON: {err}")),
    }
}

fn handle_import_csv(app: &mut CryptoApp) {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("CSV", &["csv"])
        .pick_file()
    else {
        return;
    };

    let parsed = File::open(&path)
        .map_err(|e| e.to_string())
        .and_then(|f| ioexport::import_csv(BufReader::new(f)));

    match parsed {
        Ok(txs) => match app
            .store
            .import_transactions(&txs, app.tx_form.replace_on_import)
        {
            Ok(n) => {
                app.reload_from_store();
                app.set_info(format!("Se importaron {n} transacción(es) desde CSV."));
            }
            Err(err) => app.set_error(format!("Error al guardar CSV importado: {err}")),
        },
        Err(err) => app.set_error(format!("Error al leer CSV: {err}")),
    }
}

fn handle_import_json(app: &mut CryptoApp) {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("JSON", &["json"])
        .pick_file()
    else {
        return;
    };

    let parsed = File::open(&path)
        .map_err(|e| e.to_string())
        .and_then(|f| ioexport::import_json(BufReader::new(f)));

    match parsed {
        Ok(txs) => match app
            .store
            .import_transactions(&txs, app.tx_form.replace_on_import)
        {
            Ok(n) => {
                app.reload_from_store();
                app.set_info(format!("Se importaron {n} transacción(es) desde JSON."));
            }
            Err(err) => app.set_error(format!("Error al guardar JSON importado: {err}")),
        },
        Err(err) => app.set_error(format!("Error al leer JSON: {err}")),
    }
}
