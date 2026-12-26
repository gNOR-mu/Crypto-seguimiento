//! Pestaña **Historial**: tabla de cotizaciones capturadas periódicamente en SQLite.

use chrono::Local;
use eframe::egui;
use egui_extras::{Column, TableBuilder};

use crate::domain::format::{format_clp, format_signed_pct, format_usd};
use crate::ui::{COLOR_MUTED, CryptoApp, pnl_color};

pub(crate) fn show(app: &mut CryptoApp, ui: &mut egui::Ui) {
    let mut filter_changed = false;

    ui.horizontal(|ui| {
        ui.heading("Histórico de precios consultados");
        ui.separator();

        ui.label("Moneda:");
        let current_label = if app.history_filter.asset_id.is_empty() {
            "Todas".to_string()
        } else {
            app.asset_label(&app.history_filter.asset_id)
        };
        egui::ComboBox::from_id_salt("history_asset_filter")
            .selected_text(current_label)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_value(&mut app.history_filter.asset_id, String::new(), "Todas")
                    .changed()
                {
                    filter_changed = true;
                }
                for asset in &app.assets {
                    if ui
                        .selectable_value(
                            &mut app.history_filter.asset_id,
                            asset.id.clone(),
                            format!("{} ({})", asset.symbol, asset.name),
                        )
                        .changed()
                    {
                        filter_changed = true;
                    }
                }
            });

        ui.label("Mostrar últimos:");
        for n in [50usize, 200, 500] {
            if ui
                .selectable_value(&mut app.history_filter.limit, n, n.to_string())
                .changed()
            {
                filter_changed = true;
            }
        }
    });

    if filter_changed {
        app.reload_price_history();
    }

    ui.add_space(8.0);
    if app.price_history.is_empty() {
        ui.label(
            egui::RichText::new(
                "Aún no hay registros históricos guardados. Haz clic en 'Actualizar ahora' para capturar la primera cotización.",
            )
            .color(COLOR_MUTED),
        );
        return;
    }

    let available = ui.available_height().max(260.0);
    TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .min_scrolled_height(0.0)
        .max_scroll_height(available)
        .column(Column::initial(155.0)) // Fecha/Hora
        .column(Column::initial(120.0)) // Moneda
        .column(Column::initial(145.0)) // Precio CLP
        .column(Column::initial(125.0)) // Precio USD
        .column(Column::initial(95.0)) // Var 24h
        .column(Column::remainder().at_least(100.0)) // Proveedor
        .header(24.0, |mut header| {
            for col in [
                "Fecha y Hora",
                "Moneda",
                "Precio CLP",
                "Precio USD",
                "Var. 24h",
                "Proveedor",
            ] {
                header.col(|ui| {
                    ui.strong(col);
                });
            }
        })
        .body(|mut body| {
            for snap in &app.price_history {
                body.row(24.0, |mut row| {
                    row.col(|ui| {
                        ui.label(
                            snap.fetched_at
                                .with_timezone(&Local)
                                .format("%d/%m/%Y %H:%M:%S")
                                .to_string(),
                        );
                    });
                    row.col(|ui| {
                        ui.label(app.asset_symbol(&snap.asset_id));
                    });
                    row.col(|ui| {
                        ui.label(format_clp(snap.price_clp));
                    });
                    row.col(|ui| {
                        ui.label(format_usd(snap.price_usd));
                    });
                    row.col(|ui| {
                        ui.label(
                            egui::RichText::new(format_signed_pct(snap.change_24h_pct))
                                .color(pnl_color(snap.change_24h_pct)),
                        );
                    });
                    row.col(|ui| {
                        ui.label(egui::RichText::new(&snap.provider).color(COLOR_MUTED));
                    });
                });
            }
        });
}
