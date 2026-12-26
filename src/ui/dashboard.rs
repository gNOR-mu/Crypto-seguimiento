//! Pestaña principal (**Resumen**): tarjetas de balance en CLP/USD y tabla de monedas seguidas.

use chrono::Local;
use eframe::egui;
use egui_extras::{Column, TableBuilder};

use crate::domain::format::{format_clp, format_qty, format_signed_pct, format_usd};
use crate::ui::{
    COLOR_ACCENT, COLOR_MUTED, COLOR_NEGATIVE, COLOR_WARNING, CryptoApp, metric_card, pnl_color,
};

pub(crate) fn show(app: &mut CryptoApp, ui: &mut egui::Ui) {
    // Banner de error de red/API si el último ciclo falló.
    if let Some(ref err) = app.poller_status.last_error {
        egui::Frame::group(ui.style())
            .fill(egui::Color32::from_rgb(72, 28, 32))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(format!("Último error de consulta: {err}"))
                        .color(COLOR_NEGATIVE),
                );
            });
        ui.add_space(8.0);
    }

    // Tarjetas resumen del portafolio en CLP y USD.
    ui.horizontal_wrapped(|ui| {
        metric_card(
            ui,
            "Valor Actual del Portafolio",
            &format_clp(app.summary.total_current_value_clp),
            &format_usd(app.summary.total_current_value_usd),
            COLOR_ACCENT,
        );
        metric_card(
            ui,
            "Capital Invertido (En cartera)",
            &format_clp(app.summary.total_invested_clp),
            "Costo acumulado + comisiones",
            egui::Color32::WHITE,
        );
        metric_card(
            ui,
            "Ganancia / Pérdida No Realizada",
            &format_clp(app.summary.total_unrealized_pnl_clp),
            &format_signed_pct(app.summary.total_unrealized_pnl_pct),
            pnl_color(app.summary.total_unrealized_pnl_clp),
        );
        metric_card(
            ui,
            "Ganancia / Pérdida Realizada",
            &format_clp(app.summary.total_realized_pnl_clp),
            &format!(
                "P&L Neto Total: {}",
                format_clp(app.summary.total_net_pnl_clp)
            ),
            pnl_color(app.summary.total_realized_pnl_clp),
        );
    });

    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.heading("Criptomonedas en seguimiento");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(next) = app.poller_status.next_run_at {
                ui.label(
                    egui::RichText::new(format!(
                        "Próxima consulta: {}",
                        next.with_timezone(&Local).format("%H:%M:%S")
                    ))
                    .color(COLOR_MUTED)
                    .small(),
                );
            }
        });
    });
    ui.add_space(6.0);

    if app.summary.positions.is_empty() {
        ui.label("No hay monedas configuradas. Agrega una desde la pestaña Ajustes.");
        return;
    }

    let available_height = ui.available_height().max(240.0);
    TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .min_scrolled_height(0.0)
        .max_scroll_height(available_height)
        .column(Column::initial(150.0).at_least(110.0)) // Moneda
        .column(Column::initial(125.0).at_least(95.0)) // Precio CLP
        .column(Column::initial(105.0).at_least(85.0)) // Precio USD
        .column(Column::initial(80.0).at_least(65.0)) // 24h %
        .column(Column::initial(105.0).at_least(80.0)) // Saldo
        .column(Column::initial(120.0).at_least(95.0)) // Costo Prom CLP
        .column(Column::initial(125.0).at_least(95.0)) // Valor Actual CLP
        .column(Column::initial(145.0).at_least(110.0)) // P&L No Realizado
        .column(Column::remainder().at_least(90.0)) // Actualización
        .header(24.0, |mut header| {
            for title in [
                "Moneda",
                "Precio CLP",
                "Precio USD",
                "Var. 24h",
                "Saldo",
                "Costo Prom.",
                "Valor Actual",
                "P&L No Realizado",
                "Actualizado",
            ] {
                header.col(|ui| {
                    ui.strong(title);
                });
            }
        })
        .body(|mut body| {
            for pos in &app.summary.positions {
                body.row(28.0, |mut row| {
                    row.col(|ui| {
                        let status_tag = if pos.asset.enabled { "" } else { " [inactiva]" };
                        ui.label(format!(
                            "{} — {}{}",
                            pos.asset.symbol, pos.asset.name, status_tag
                        ));
                    });
                    row.col(|ui| {
                        if pos.has_price {
                            ui.label(format_clp(pos.current_price_clp));
                        } else {
                            ui.label(egui::RichText::new("Sin datos").color(COLOR_MUTED));
                        }
                    });
                    row.col(|ui| {
                        if pos.has_price {
                            ui.label(format_usd(pos.current_price_usd));
                        } else {
                            ui.label(egui::RichText::new("—").color(COLOR_MUTED));
                        }
                    });
                    row.col(|ui| {
                        if pos.has_price {
                            ui.label(
                                egui::RichText::new(format_signed_pct(pos.change_24h_pct))
                                    .color(pnl_color(pos.change_24h_pct)),
                            );
                        } else {
                            ui.label("—");
                        }
                    });
                    row.col(|ui| {
                        let txt = format!("{} {}", format_qty(pos.holdings), pos.asset.symbol);
                        if pos.oversold_warning {
                            ui.label(
                                egui::RichText::new(format!("{txt} (!)")).color(COLOR_WARNING),
                            )
                            .on_hover_text("Se registraron ventas superiores al saldo acumulado.");
                        } else {
                            ui.label(txt);
                        }
                    });
                    row.col(|ui| {
                        if !pos.avg_cost_clp.is_zero() {
                            ui.label(format_clp(pos.avg_cost_clp));
                        } else {
                            ui.label(egui::RichText::new("—").color(COLOR_MUTED));
                        }
                    });
                    row.col(|ui| {
                        if !pos.current_value_clp.is_zero() {
                            ui.label(format_clp(pos.current_value_clp));
                        } else {
                            ui.label(egui::RichText::new("$0 CLP").color(COLOR_MUTED));
                        }
                    });
                    row.col(|ui| {
                        if pos.has_price && !pos.holdings.is_zero() {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} ({})",
                                    format_clp(pos.unrealized_pnl_clp),
                                    format_signed_pct(pos.unrealized_pnl_pct)
                                ))
                                .color(pnl_color(pos.unrealized_pnl_clp)),
                            );
                        } else {
                            ui.label(egui::RichText::new("—").color(COLOR_MUTED));
                        }
                    });
                    row.col(|ui| {
                        if let Some(ts) = pos.last_updated_at {
                            ui.label(
                                egui::RichText::new(
                                    ts.with_timezone(&Local).format("%d/%m %H:%M").to_string(),
                                )
                                .color(COLOR_MUTED)
                                .small(),
                            );
                        } else {
                            ui.label(egui::RichText::new("Pendiente").color(COLOR_MUTED).small());
                        }
                    });
                });
            }
        });
}
