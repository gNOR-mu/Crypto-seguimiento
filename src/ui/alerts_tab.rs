//! Pestaña **Alertas**: creación y gestión de umbrales (precio fijo o variación %)
//! con cooldown anti-spam, disparo único, prueba de notificación e historial.

use chrono::{Local, Utc};
use eframe::egui;
use rust_decimal::Decimal;

use crate::domain::format::{format_clp, format_usd, parse_decimal_input};
use crate::domain::{AlertRule, Currency, ReferenceMode, RuleType};
use crate::platform;
use crate::ui::{COLOR_MUTED, COLOR_POSITIVE, CryptoApp};

pub(crate) fn show(app: &mut CryptoApp, ui: &mut egui::Ui) {
    egui::Frame::group(ui.style())
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Nueva regla de alerta");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Probar notificación de escritorio").clicked() {
                        match platform::send_notification(
                            "Crypto Seguimiento — Prueba",
                            "Las notificaciones de escritorio en Windows están funcionando.",
                        ) {
                            Ok(()) => app.set_info("Notificación de prueba enviada."),
                            Err(err) => app.set_error(err),
                        }
                    }
                });
            });

            ui.add_space(6.0);
            egui::Grid::new("alert_form_grid")
                .num_columns(4)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Moneda:");
                    let selected_asset = app.asset_label(&app.alert_form.asset_id);
                    egui::ComboBox::from_id_salt("alert_asset_combo")
                        .selected_text(selected_asset)
                        .show_ui(ui, |ui| {
                            for asset in &app.assets {
                                ui.selectable_value(
                                    &mut app.alert_form.asset_id,
                                    asset.id.clone(),
                                    format!("{} ({})", asset.symbol, asset.name),
                                );
                            }
                        });

                    ui.label("Nombre (opcional):");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.alert_form.name)
                            .hint_text("ej. UNI ±5% sobre $6.500")
                            .desired_width(220.0),
                    );
                    ui.end_row();

                    ui.label("Condición:");
                    egui::ComboBox::from_id_salt("alert_rule_type_combo")
                        .selected_text(app.alert_form.rule_type.label_es())
                        .show_ui(ui, |ui| {
                            for rt in RuleType::ALL {
                                ui.selectable_value(
                                    &mut app.alert_form.rule_type,
                                    rt,
                                    rt.label_es(),
                                );
                            }
                        });

                    ui.label("Moneda evaluación:");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut app.alert_form.currency, Currency::Clp, "CLP");
                        ui.selectable_value(&mut app.alert_form.currency, Currency::Usd, "USD");
                    });
                    ui.end_row();

                    if app.alert_form.rule_type.is_percentage() {
                        ui.label("Referencia:");
                        egui::ComboBox::from_id_salt("alert_ref_mode_combo")
                            .selected_text(app.alert_form.reference_mode.label_es())
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut app.alert_form.reference_mode,
                                    ReferenceMode::Manual,
                                    ReferenceMode::Manual.label_es(),
                                );
                                ui.selectable_value(
                                    &mut app.alert_form.reference_mode,
                                    ReferenceMode::AvgBuyPrice,
                                    ReferenceMode::AvgBuyPrice.label_es(),
                                );
                            });

                        if app.alert_form.reference_mode == ReferenceMode::Manual {
                            ui.label(format!("Precio referencia ({}):", app.alert_form.currency));
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(
                                        &mut app.alert_form.reference_price_str,
                                    )
                                    .hint_text("ej. 6500")
                                    .desired_width(110.0),
                                );
                                if ui.small_button("Usar actual").clicked()
                                    && let Some(snap) =
                                        app.latest_prices.get(&app.alert_form.asset_id)
                                {
                                    let val = match app.alert_form.currency {
                                        Currency::Clp => snap.price_clp.round_dp(2),
                                        Currency::Usd => snap.price_usd.round_dp(4),
                                    };
                                    app.alert_form.reference_price_str = val.to_string();
                                }
                            });
                        } else {
                            ui.label("Base:");
                            ui.label(
                                egui::RichText::new("Se tomará tu costo promedio DCA")
                                    .color(COLOR_MUTED)
                                    .small(),
                            );
                        }
                        ui.end_row();
                    }

                    let thresh_label = if app.alert_form.rule_type.is_percentage() {
                        "Variación umbral (%):"
                    } else {
                        "Precio umbral:"
                    };
                    ui.label(thresh_label);
                    ui.add(
                        egui::TextEdit::singleline(&mut app.alert_form.threshold_str)
                            .hint_text(if app.alert_form.rule_type.is_percentage() {
                                "ej. 5"
                            } else {
                                "ej. 7500"
                            })
                            .desired_width(110.0),
                    );

                    ui.label("Cooldown (min):");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut app.alert_form.cooldown_str)
                                .desired_width(60.0),
                        );
                        ui.checkbox(&mut app.alert_form.one_shot, "Disparo único");
                        if ui.button("Crear alerta").clicked() {
                            submit_alert_rule(app);
                        }
                    });
                    ui.end_row();
                });
        });

    ui.add_space(10.0);

    ui.columns(2, |cols| {
        // Columna izquierda: reglas configuradas.
        cols[0].strong(format!("Reglas configuradas ({})", app.alert_rules.len()));
        cols[0].add_space(4.0);

        let mut toggle_rule: Option<(i64, bool)> = None;
        let mut delete_rule: Option<i64> = None;

        egui::ScrollArea::vertical()
            .id_salt("alert_rules_scroll")
            .max_height(cols[0].available_height().max(200.0))
            .show(&mut cols[0], |ui| {
                if app.alert_rules.is_empty() {
                    ui.label(egui::RichText::new("Aún no has creado alertas.").color(COLOR_MUTED));
                }
                for rule in &app.alert_rules {
                    ui.push_id(rule.id, |ui| {
                        egui::Frame::group(ui.style())
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let symbol = app.asset_symbol(&rule.asset_id);
                                    ui.strong(format!("[{symbol}] {}", rule.name));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.small_button("Eliminar").clicked() {
                                                delete_rule = Some(rule.id);
                                            }
                                            let mut enabled = rule.enabled;
                                            if ui.checkbox(&mut enabled, "Activa").changed() {
                                                toggle_rule = Some((rule.id, enabled));
                                            }
                                        },
                                    );
                                });

                                let cond_desc = describe_rule(rule);
                                ui.label(egui::RichText::new(cond_desc).small());

                                let meta = format!(
                                    "Cooldown: {} min | {} | Último disparo: {}",
                                    rule.cooldown_minutes,
                                    if rule.one_shot {
                                        "Disparo único"
                                    } else {
                                        "Recurrente"
                                    },
                                    rule.last_triggered_at
                                        .map(|t| t
                                            .with_timezone(&Local)
                                            .format("%d/%m %H:%M")
                                            .to_string())
                                        .unwrap_or_else(|| "Nunca".to_string())
                                );
                                ui.label(egui::RichText::new(meta).color(COLOR_MUTED).small());
                            });
                        ui.add_space(4.0);
                    });
                }
            });

        if let Some((id, enabled)) = toggle_rule {
            let res = app
                .store
                .as_ref()
                .map(|s| s.set_alert_rule_enabled(id, enabled));
            match res {
                Some(Ok(())) => app.reload_from_store(),
                Some(Err(err)) => app.set_error(format!("No se pudo actualizar alerta: {err}")),
                None => app.set_error("La bóveda está bloqueada."),
            }
        }
        if let Some(id) = delete_rule {
            let res = app.store.as_ref().map(|s| s.delete_alert_rule(id));
            match res {
                Some(Ok(())) => {
                    app.reload_from_store();
                    app.set_info("Regla de alerta eliminada.");
                }
                Some(Err(err)) => app.set_error(format!("No se pudo eliminar alerta: {err}")),
                None => app.set_error("La bóveda está bloqueada."),
            }
        }

        // Columna derecha: historial de alertas disparadas.
        cols[1].strong(format!(
            "Historial de disparos ({})",
            app.alert_events.len()
        ));
        cols[1].add_space(4.0);
        egui::ScrollArea::vertical()
            .id_salt("alert_events_scroll")
            .max_height(cols[1].available_height().max(200.0))
            .show(&mut cols[1], |ui| {
                if app.alert_events.is_empty() {
                    ui.label(
                        egui::RichText::new("Todavía no se ha disparado ninguna alerta.")
                            .color(COLOR_MUTED),
                    );
                }
                for ev in &app.alert_events {
                    egui::Frame::group(ui.style())
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(
                                        ev.triggered_at
                                            .with_timezone(&Local)
                                            .format("%d/%m/%Y %H:%M")
                                            .to_string(),
                                    )
                                    .color(COLOR_POSITIVE)
                                    .small(),
                                );
                                ui.label(
                                    egui::RichText::new(format!(
                                        "({} / {})",
                                        format_clp(ev.triggered_price_clp),
                                        format_usd(ev.triggered_price_usd)
                                    ))
                                    .color(COLOR_MUTED)
                                    .small(),
                                );
                            });
                            ui.label(&ev.message);
                        });
                    ui.add_space(4.0);
                }
            });
    });
}

fn submit_alert_rule(app: &mut CryptoApp) {
    let threshold = match parse_decimal_input(&app.alert_form.threshold_str) {
        Ok(v) if v > Decimal::ZERO => v,
        _ => {
            app.set_error("Ingresa un umbral numérico mayor a 0.");
            return;
        }
    };

    let reference_price = if app.alert_form.rule_type.is_percentage()
        && app.alert_form.reference_mode == ReferenceMode::Manual
    {
        match parse_decimal_input(&app.alert_form.reference_price_str) {
            Ok(v) if v > Decimal::ZERO => v,
            _ => {
                app.set_error("Ingresa un precio de referencia válido mayor a 0.");
                return;
            }
        }
    } else {
        Decimal::ZERO
    };

    let cooldown: i64 = app
        .alert_form
        .cooldown_str
        .trim()
        .parse()
        .unwrap_or(60)
        .max(0);

    let rule = AlertRule {
        id: 0,
        asset_id: app.alert_form.asset_id.clone(),
        name: app.alert_form.name.clone(),
        rule_type: app.alert_form.rule_type,
        currency: app.alert_form.currency,
        reference_mode: app.alert_form.reference_mode,
        reference_price,
        threshold_value: threshold,
        cooldown_minutes: cooldown,
        one_shot: app.alert_form.one_shot,
        enabled: true,
        last_triggered_at: None,
        created_at: Utc::now(),
    };

    let res = app.store.as_ref().map(|s| s.create_alert_rule(&rule));
    match res {
        Some(Ok(_)) => {
            app.alert_form.name.clear();
            app.reload_from_store();
            app.set_info("Regla de alerta creada.");
        }
        Some(Err(err)) => app.set_error(format!("No se pudo crear la alerta: {err}")),
        None => app.set_error("La bóveda está bloqueada."),
    }
}

fn describe_rule(rule: &AlertRule) -> String {
    let fmt = |v: Decimal| match rule.currency {
        Currency::Clp => format_clp(v),
        Currency::Usd => format_usd(v),
    };
    if rule.rule_type.is_percentage() {
        let base = match rule.reference_mode {
            ReferenceMode::Manual => fmt(rule.reference_price),
            ReferenceMode::AvgBuyPrice => "precio promedio DCA".to_string(),
        };
        format!(
            "{}: {}% respecto a {base}",
            rule.rule_type.label_es(),
            rule.threshold_value
        )
    } else {
        format!(
            "{}: {}",
            rule.rule_type.label_es(),
            fmt(rule.threshold_value)
        )
    }
}
