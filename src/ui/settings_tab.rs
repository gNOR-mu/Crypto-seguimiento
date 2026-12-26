//! Pestaña **Ajustes**: intervalo de consulta, proveedor de precios, inicio automático
//! en Windows, comportamiento en bandeja del sistema y buscador para agregar monedas.

use std::sync::mpsc;
use std::thread;

use chrono::Utc;
use eframe::egui;

use crate::domain::{Asset, MAX_UI_SCALE_PCT, MIN_UI_SCALE_PCT};
use crate::platform;
use crate::ui::{COLOR_MUTED, COLOR_NEGATIVE, CryptoApp};

pub(crate) fn show(app: &mut CryptoApp, ui: &mut egui::Ui) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        // 1. Preferencias generales y Windows.
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.strong("Preferencias de seguimiento y escritorio");
                ui.add_space(6.0);

                egui::Grid::new("settings_grid")
                    .num_columns(2)
                    .spacing([14.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Tamaño de fuente / interfaz:");
                        ui.horizontal(|ui| {
                            let mut next_scale: Option<u16> = None;
                            if ui
                                .add_enabled(
                                    app.settings_form.ui_scale_pct > MIN_UI_SCALE_PCT,
                                    egui::Button::new("A-"),
                                )
                                .on_hover_text("Disminuir tamaño de fuente (-10%)")
                                .clicked()
                            {
                                next_scale = Some(
                                    app.settings_form
                                        .ui_scale_pct
                                        .saturating_sub(10)
                                        .max(MIN_UI_SCALE_PCT),
                                );
                            }

                            let slider_resp = ui.add(
                                egui::Slider::new(
                                    &mut app.settings_form.ui_scale_pct,
                                    MIN_UI_SCALE_PCT..=MAX_UI_SCALE_PCT,
                                )
                                .step_by(5.0)
                                .suffix("%"),
                            );
                            if crate::ui::lifecycle::should_commit_scale_slider(
                                slider_resp.dragged(),
                                slider_resp.drag_stopped(),
                                slider_resp.lost_focus(),
                                slider_resp.clicked(),
                                app.settings_form.ui_scale_pct,
                                app.settings.ui_scale_pct,
                            ) {
                                next_scale = Some(app.settings_form.ui_scale_pct);
                            }

                            if ui
                                .add_enabled(
                                    app.settings_form.ui_scale_pct < MAX_UI_SCALE_PCT,
                                    egui::Button::new("A+"),
                                )
                                .on_hover_text("Aumentar tamaño de fuente (+10%)")
                                .clicked()
                            {
                                next_scale = Some(
                                    app.settings_form
                                        .ui_scale_pct
                                        .saturating_add(10)
                                        .min(MAX_UI_SCALE_PCT),
                                );
                            }

                            if ui.small_button("100%").clicked() {
                                next_scale = Some(100);
                            }

                            if let Some(pct) = next_scale {
                                app.apply_ui_scale(ui.ctx(), pct);
                            }
                        });
                        ui.end_row();

                        ui.label("Intervalo de actualización (minutos):");
                        ui.add(
                            egui::TextEdit::singleline(&mut app.settings_form.poll_interval_str)
                                .desired_width(80.0),
                        );
                        ui.end_row();

                        ui.label("Proveedor de precios:");
                        let providers = app.registry.names();
                        egui::ComboBox::from_id_salt("provider_combo")
                            .selected_text(&app.settings_form.provider_name)
                            .show_ui(ui, |ui| {
                                for name in providers {
                                    ui.selectable_value(
                                        &mut app.settings_form.provider_name,
                                        name.clone(),
                                        name,
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label("CoinGecko Demo API Key (opcional):");
                        ui.add(
                            egui::TextEdit::singleline(&mut app.settings_form.coingecko_api_key)
                                .password(true)
                                .hint_text("Vacío para usar la API pública gratuita")
                                .desired_width(260.0),
                        );
                        ui.end_row();

                        ui.label("Al cerrar la ventana:");
                        ui.vertical(|ui| {
                            if ui
                                .checkbox(
                                    &mut app.settings_form.minimize_to_tray,
                                    "Seguir ejecutando en segundo plano al cerrar (bandeja del sistema)",
                                )
                                .changed()
                            {
                                app.settings.minimize_to_tray = app.settings_form.minimize_to_tray;
                                match app.store.save_settings(&app.settings) {
                                    Ok(()) => {
                                        if app.settings.minimize_to_tray {
                                            app.set_info("Al cerrar (X) la app seguirá ejecutándose en la bandeja del sistema.");
                                        } else {
                                            app.set_info("Al cerrar (X) la app terminará el proceso por completo.");
                                        }
                                    }
                                    Err(err) => {
                                        app.set_error(format!("Error al guardar preferencia de cierre: {err}"));
                                    }
                                }
                            }
                            ui.label(
                                egui::RichText::new(
                                    "Activada por defecto. Si la desactivas, cerrar con (X) finaliza el proceso.",
                                )
                                .color(COLOR_MUTED)
                                .small(),
                            );
                        });
                        ui.end_row();

                        ui.label("Inicio con Windows:");
                        let supported = platform::autostart_supported();
                        ui.add_enabled(
                            supported,
                            egui::Checkbox::new(
                                &mut app.settings_form.autostart_windows,
                                if supported {
                                    "Iniciar automáticamente al encender Windows (HKCU Run)"
                                } else {
                                    "Disponible al ejecutar el binario en Windows"
                                },
                            ),
                        );
                        ui.end_row();
                    });

                ui.add_space(8.0);
                if ui.button("Guardar configuración").clicked() {
                    save_settings(app);
                }
            });

        ui.add_space(12.0);

        // 2. Criptomonedas configuradas.
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.strong("Criptomonedas en seguimiento");
                ui.add_space(6.0);

                let mut toggle_asset: Option<(String, bool)> = None;
                let mut delete_asset: Option<String> = None;

                for asset in &app.assets {
                    ui.horizontal(|ui| {
                        let mut enabled = asset.enabled;
                        if ui
                            .checkbox(
                                &mut enabled,
                                format!("{} — {} (id: {})", asset.symbol, asset.name, asset.id),
                            )
                            .changed()
                        {
                            toggle_asset = Some((asset.id.clone(), enabled));
                        }
                        if app.assets.len() > 1 && ui.small_button("Quitar").clicked() {
                            delete_asset = Some(asset.id.clone());
                        }
                    });
                }

                if let Some((id, enabled)) = toggle_asset {
                    if let Err(err) = app.store.set_asset_enabled(&id, enabled) {
                        app.set_error(format!("Error al actualizar moneda: {err}"));
                    } else {
                        app.reload_from_store();
                        if enabled {
                            app.poller.refresh_now();
                        }
                    }
                }
                if let Some(id) = delete_asset {
                    if let Err(err) = app.store.delete_asset(&id) {
                        app.set_error(format!("Error al quitar moneda: {err}"));
                    } else {
                        app.reload_from_store();
                        app.set_info("Moneda eliminada del seguimiento.");
                    }
                }

                ui.separator();
                ui.strong("Buscar y agregar criptomoneda (CoinGecko)");
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut app.settings_form.search_query)
                            .hint_text("ej. bitcoin, ethereum, solana, uni...")
                            .desired_width(240.0),
                    );
                    let enter_pressed =
                        resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui
                        .add_enabled(
                            !app.settings_form.search_in_progress,
                            egui::Button::new(if app.settings_form.search_in_progress {
                                "Buscando..."
                            } else {
                                "Buscar"
                            }),
                        )
                        .clicked()
                        || enter_pressed)
                        && !app.settings_form.search_query.trim().is_empty()
                    {
                        start_asset_search(app, ui.ctx().clone());
                    }
                });

                if let Some(ref err) = app.settings_form.search_error {
                    ui.label(egui::RichText::new(err).color(COLOR_NEGATIVE).small());
                }

                let mut to_add: Option<Asset> = None;
                for item in &app.settings_form.search_results {
                    ui.horizontal(|ui| {
                        let rank = item
                            .market_cap_rank
                            .map(|r| format!("#{r}"))
                            .unwrap_or_else(|| "—".to_string());
                        ui.label(format!(
                            "{rank} {} — {} ({})",
                            item.symbol, item.name, item.id
                        ));
                        let already = app.assets.iter().any(|a| a.id == item.id);
                        if already {
                            ui.label(
                                egui::RichText::new("Ya agregada")
                                    .color(COLOR_MUTED)
                                    .small(),
                            );
                        } else if ui.small_button("+ Seguir").clicked() {
                            to_add = Some(Asset {
                                id: item.id.clone(),
                                symbol: item.symbol.clone(),
                                name: item.name.clone(),
                                enabled: true,
                                created_at: Utc::now(),
                            });
                        }
                    });
                }

                if let Some(new_asset) = to_add {
                    add_asset(app, new_asset);
                }

                ui.separator();
                ui.collapsing("Agregar manualmente por ID de CoinGecko", |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut app.settings_form.manual_id)
                                .hint_text("ID (ej. bitcoin)")
                                .desired_width(130.0),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut app.settings_form.manual_symbol)
                                .hint_text("Símbolo (ej. BTC)")
                                .desired_width(100.0),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut app.settings_form.manual_name)
                                .hint_text("Nombre (ej. Bitcoin)")
                                .desired_width(140.0),
                        );
                        if ui.button("Agregar").clicked() {
                            let asset = Asset {
                                id: app.settings_form.manual_id.clone(),
                                symbol: app.settings_form.manual_symbol.clone(),
                                name: app.settings_form.manual_name.clone(),
                                enabled: true,
                                created_at: Utc::now(),
                            };
                            add_asset(app, asset);
                            app.settings_form.manual_id.clear();
                            app.settings_form.manual_symbol.clear();
                            app.settings_form.manual_name.clear();
                        }
                    });
                });
            });
    });
}

fn save_settings(app: &mut CryptoApp) {
    let interval: u64 = match app.settings_form.poll_interval_str.trim().parse() {
        Ok(n) if n >= 1 => n,
        _ => {
            app.set_error("El intervalo debe ser un número entero mayor o igual a 1 minuto.");
            return;
        }
    };

    if platform::autostart_supported()
        && app.settings_form.autostart_windows != app.settings.autostart_windows
        && let Err(err) = platform::set_autostart(app.settings_form.autostart_windows)
    {
        app.set_error(format!(
            "No se pudo configurar el autostart de Windows: {err}"
        ));
        return;
    }

    app.settings.poll_interval_minutes = interval;
    app.settings.provider_name = app.settings_form.provider_name.clone();
    app.settings.coingecko_api_key = app.settings_form.coingecko_api_key.trim().to_string();
    app.settings.minimize_to_tray = app.settings_form.minimize_to_tray;
    app.settings.autostart_windows = app.settings_form.autostart_windows;

    if let Err(err) = app.store.save_settings(&app.settings) {
        app.set_error(format!("Error al guardar configuración: {err}"));
        return;
    }

    app.coingecko
        .set_api_key(app.settings.coingecko_api_key.clone());
    app.poller.set_interval(interval);
    app.set_info(format!(
        "Configuración guardada (actualización cada {interval} min)."
    ));
}

fn start_asset_search(app: &mut CryptoApp, ctx: egui::Context) {
    let query = app.settings_form.search_query.trim().to_string();
    let provider = match app.registry.get(&app.settings.provider_name) {
        Ok(p) => p,
        Err(err) => {
            app.settings_form.search_error = Some(err.to_string());
            return;
        }
    };

    let (tx, rx) = mpsc::channel();
    app.settings_form.search_in_progress = true;
    app.settings_form.search_error = None;
    app.settings_form.search_rx = Some(rx);

    thread::spawn(move || {
        let res = provider.search_assets(&query).map_err(|e| e.to_string());
        let _ = tx.send(res);
        ctx.request_repaint();
    });
}

fn add_asset(app: &mut CryptoApp, asset: Asset) {
    match app.store.upsert_asset(&asset) {
        Ok(()) => {
            app.reload_from_store();
            app.poller.refresh_now();
            app.set_info(format!(
                "{} ({}) agregada al seguimiento. Consultando precio...",
                asset.symbol.to_uppercase(),
                asset.name
            ));
        }
        Err(err) => app.set_error(format!("No se pudo agregar la moneda: {err}")),
    }
}
