//! Pestaña **Ajustes**: intervalo de consulta, proveedor de precios, inicio automático
//! en Windows, comportamiento en bandeja del sistema y buscador para agregar monedas.

use std::sync::mpsc;
use std::thread;

use chrono::Utc;
use eframe::egui;
use secrecy::SecretString;
use zeroize::Zeroize;

use crate::domain::{Asset, MAX_UI_SCALE_PCT, MIN_UI_SCALE_PCT};
use crate::platform;
use crate::security::{self, KdfParams, MasterKey};
use crate::storage::VaultMode;
use crate::ui::{
    COINGECKO_SECRET_NAME, COLOR_MUTED, COLOR_NEGATIVE, COLOR_POSITIVE, COLOR_WARNING, CryptoApp,
};

const OS_KEY_PURPOSE: &str = "vault_master_key";

pub(crate) fn show(app: &mut CryptoApp, ui: &mut egui::Ui) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        // 1. Preferencias generales y Windows.
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("Preferencias de seguimiento y escritorio");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("v{}", crate::APP_VERSION))
                                .color(COLOR_MUTED)
                                .small(),
                        );
                    });
                });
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
                        ui.vertical(|ui| {
                            let has_key = app.coingecko.has_api_key();
                            let status_text = if has_key {
                                if platform::dpapi_supported() {
                                    "Configurada en almacenamiento seguro (DPAPI)"
                                } else {
                                    "Configurada solo en memoria RAM (sin DPAPI en este SO)"
                                }
                            } else {
                                "No configurada (usando API pública gratuita)"
                            };
                            let status_color = if has_key {
                                if platform::dpapi_supported() {
                                    COLOR_POSITIVE
                                } else {
                                    COLOR_WARNING
                                }
                            } else {
                                COLOR_MUTED
                            };
                            ui.label(egui::RichText::new(status_text).color(status_color).small());
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(
                                        &mut app.settings_form.api_key_input,
                                    )
                                    .password(true)
                                    .hint_text("Pega una nueva API Key")
                                    .desired_width(220.0),
                                );
                                if ui.button("Guardar API Key").clicked() {
                                    save_api_key(app);
                                }
                                if ui
                                    .add_enabled(has_key, egui::Button::new("Eliminar"))
                                    .clicked()
                                {
                                    delete_api_key(app);
                                }
                            });
                        });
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
                                let res = app
                                    .store
                                    .as_ref()
                                    .map(|s| s.save_settings(&app.settings));
                                match res {
                                    Some(Ok(())) => {
                                        if app.settings.minimize_to_tray {
                                            app.set_info("Al cerrar (X) la app seguirá ejecutándose en la bandeja del sistema.");
                                        } else {
                                            app.set_info("Al cerrar (X) la app terminará el proceso por completo.");
                                        }
                                    }
                                    Some(Err(err)) => {
                                        app.set_error(format!("Error al guardar preferencia de cierre: {err}"));
                                    }
                                    None => app.set_error("La bóveda está bloqueada."),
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

                        ui.label("Inicio automático:");
                        let supported = platform::autostart_supported();
                        let autostart_label = if cfg!(target_os = "windows") {
                            "Iniciar automáticamente al encender Windows (HKCU Run)"
                        } else if cfg!(target_os = "macos") {
                            "Iniciar automáticamente al iniciar sesión en macOS (LaunchAgent)"
                        } else if cfg!(target_os = "linux") {
                            "Iniciar automáticamente al iniciar sesión en Linux (.desktop)"
                        } else {
                            "No disponible en este sistema operativo"
                        };
                        ui.add_enabled(
                            supported,
                            egui::Checkbox::new(
                                &mut app.settings_form.autostart_windows,
                                autostart_label,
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
        show_security_section(app, ui);

        ui.add_space(12.0);

        // 2. Criptomonedas configuradas.
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.strong("Criptomonedas en seguimiento");
                ui.add_space(6.0);

                let mut toggle_asset: Option<(String, bool)> = None;

                for asset in &app.assets {
                    ui.push_id(&asset.id, |ui| {
                        ui.horizontal(|ui| {
                            let mut enabled = asset.enabled;
                            if ui
                                .checkbox(
                                    &mut enabled,
                                    format!("{} — {} (id: {})", asset.symbol, asset.name, asset.id),
                                )
                                .on_hover_text(
                                    "Desmarcar pausa las consultas de precio y alertas sin borrar tus datos.",
                                )
                                .changed()
                            {
                                toggle_asset = Some((asset.id.clone(), enabled));
                            }
                            if app.assets.len() > 1 && ui.small_button("Quitar").clicked() {
                                app.settings_form.pending_delete_asset = Some((
                                    asset.id.clone(),
                                    asset.symbol.clone(),
                                    asset.name.clone(),
                                ));
                            }
                        });
                    });
                }

                if let Some((id, enabled)) = toggle_asset {
                    let res = app.store.as_ref().map(|s| s.set_asset_enabled(&id, enabled));
                    match res {
                        Some(Ok(())) => {
                            app.reload_from_store();
                            if enabled && let Some(ref poller) = app.poller {
                                poller.refresh_now();
                            }
                        }
                        Some(Err(err)) => {
                            app.set_error(format!("Error al actualizar moneda: {err}"));
                        }
                        None => app.set_error("La bóveda está bloqueada."),
                    }
                }

                show_delete_asset_confirmation_dialog(app, ui.ctx());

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

        ui.add_space(12.0);
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.strong("Acerca de");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Aplicación:");
                    ui.strong("Crypto Seguimiento");
                    ui.label(
                        egui::RichText::new(format!("v{}", crate::APP_VERSION)).color(COLOR_MUTED),
                    );
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Repositorio:");
                    ui.hyperlink(crate::APP_REPOSITORY_URL);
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

    let auto_lock_minutes: u64 = match app.settings_form.auto_lock_str.trim().parse() {
        Ok(n) => n,
        Err(_) => {
            app.set_error(
                "El auto-bloqueo debe ser un número entero mayor o igual a 0 minutos (0 = desactivado).",
            );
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
    app.settings.minimize_to_tray = app.settings_form.minimize_to_tray;
    app.settings.autostart_windows = app.settings_form.autostart_windows;
    app.settings.auto_lock_minutes = auto_lock_minutes;

    let res = app.store.as_ref().map(|s| s.save_settings(&app.settings));
    match res {
        Some(Ok(())) => {
            if let Some(ref poller) = app.poller {
                poller.set_interval(interval);
            }
            app.set_info(format!(
                "Configuración guardada (actualización cada {interval} min)."
            ));
        }
        Some(Err(err)) => app.set_error(format!("Error al guardar configuración: {err}")),
        None => app.set_error("La bóveda está bloqueada."),
    }
}

fn save_api_key(app: &mut CryptoApp) {
    let trimmed = app.settings_form.api_key_input.trim().to_string();
    app.settings_form.api_key_input.zeroize();
    if trimmed.is_empty() {
        app.set_error("Ingresa una API Key válida antes de guardar.");
        return;
    }
    let secret = SecretString::from(trimmed);
    if platform::dpapi_supported() {
        match platform::save_named_secret(&app.data_dir, COINGECKO_SECRET_NAME, &secret) {
            Ok(()) => {
                app.coingecko.set_api_key(Some(secret));
                app.set_info("API Key de CoinGecko guardada de forma segura con Windows DPAPI.");
            }
            Err(err) => {
                app.set_error(format!(
                    "No se pudo guardar la API Key con Windows DPAPI: {err}"
                ));
            }
        }
    } else {
        app.coingecko.set_api_key(Some(secret));
        app.set_info(
            "API Key cargada solo en memoria RAM (este sistema operativo no ofrece Windows DPAPI).",
        );
    }
}

fn delete_api_key(app: &mut CryptoApp) {
    app.settings_form.api_key_input.zeroize();
    if platform::dpapi_supported()
        && let Err(err) = platform::delete_named_secret(&app.data_dir, COINGECKO_SECRET_NAME)
    {
        app.set_error(format!("No se pudo eliminar la API Key guardada: {err}"));
        return;
    }
    app.coingecko.clear_api_key();
    app.set_info("API Key de CoinGecko eliminada.");
}

fn show_security_section(app: &mut CryptoApp, ui: &mut egui::Ui) {
    egui::Frame::group(ui.style())
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.strong("Seguridad y cifrado de bóveda");
            ui.add_space(6.0);

            match app.vault_mode() {
                VaultMode::OsProtected => {
                    ui.label(
                        egui::RichText::new(
                            "Estado: cifrada con XChaCha20-Poly1305 y clave aleatoria protegida por Windows DPAPI (desbloqueo automático en tu usuario de Windows).",
                        )
                        .color(COLOR_POSITIVE)
                        .small(),
                    );
                    ui.add_space(6.0);
                    ui.label("Activar contraseña maestra (Argon2id + XChaCha20-Poly1305):");
                    egui::Grid::new("enable_mp_grid")
                        .num_columns(2)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Nueva contraseña:");
                            ui.add(
                                egui::TextEdit::singleline(&mut app.settings_form.new_password)
                                    .password(true)
                                    .hint_text("Mínimo 10 caracteres")
                                    .desired_width(220.0),
                            );
                            ui.end_row();
                            ui.label("Confirmar contraseña:");
                            ui.add(
                                egui::TextEdit::singleline(&mut app.settings_form.confirm_password)
                                    .password(true)
                                    .hint_text("Repite la contraseña")
                                    .desired_width(220.0),
                            );
                            ui.end_row();
                        });
                    crate::ui::show_password_match_feedback(
                        ui,
                        &app.settings_form.new_password,
                        &app.settings_form.confirm_password,
                    );
                    ui.add_space(6.0);
                    if ui.button("Activar contraseña maestra").clicked() {
                        enable_master_password(app);
                    }
                }
                VaultMode::PasswordProtected => {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(
                                "Estado: protegida con contraseña maestra (Argon2id + XChaCha20-Poly1305).",
                            )
                            .color(COLOR_POSITIVE)
                            .small(),
                        );
                        if ui.button("Bloquear ahora").clicked() {
                            app.lock_vault();
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Auto-bloqueo por inactividad (min, 0 = desactivado):");
                        ui.add(
                            egui::TextEdit::singleline(&mut app.settings_form.auto_lock_str)
                                .desired_width(60.0),
                        );
                        ui.label(
                            egui::RichText::new("(se guarda con 'Guardar configuración')")
                                .color(COLOR_MUTED)
                                .small(),
                        );
                    });

                    ui.separator();
                    ui.label("Cambiar contraseña maestra:");
                    egui::Grid::new("change_mp_grid")
                        .num_columns(2)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Contraseña actual:");
                            ui.add(
                                egui::TextEdit::singleline(&mut app.settings_form.current_password)
                                    .password(true)
                                    .desired_width(220.0),
                            );
                            ui.end_row();
                            ui.label("Nueva contraseña:");
                            ui.add(
                                egui::TextEdit::singleline(&mut app.settings_form.new_password)
                                    .password(true)
                                    .hint_text("Mínimo 10 caracteres")
                                    .desired_width(220.0),
                            );
                            ui.end_row();
                            ui.label("Confirmar nueva:");
                            ui.add(
                                egui::TextEdit::singleline(&mut app.settings_form.confirm_password)
                                    .password(true)
                                    .desired_width(220.0),
                            );
                            ui.end_row();
                        });
                    crate::ui::show_password_match_feedback(
                        ui,
                        &app.settings_form.new_password,
                        &app.settings_form.confirm_password,
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Cambiar contraseña maestra").clicked() {
                            change_master_password(app);
                        }
                        if platform::dpapi_supported()
                            && ui
                                .button("Cambiar a desbloqueo automático (Windows DPAPI)")
                                .clicked()
                        {
                            switch_to_os_key(app);
                        }
                    });
                }
                VaultMode::InMemory | VaultMode::Plaintext => {
                    ui.label(
                        egui::RichText::new("Modo actual sin bóveda cifrada en disco.")
                            .color(COLOR_WARNING)
                            .small(),
                    );
                }
            }
        });
}

fn enable_master_password(app: &mut CryptoApp) {
    if app.settings_form.new_password != app.settings_form.confirm_password {
        app.settings_form.new_password.zeroize();
        app.settings_form.confirm_password.zeroize();
        app.set_error("Las contraseñas no coinciden.");
        return;
    }
    if let Err(err) = security::validate_passphrase(&app.settings_form.new_password) {
        app.settings_form.new_password.zeroize();
        app.settings_form.confirm_password.zeroize();
        app.set_error(err.to_string());
        return;
    }

    let secret = SecretString::from(app.settings_form.new_password.clone());
    app.settings_form.new_password.zeroize();
    app.settings_form.confirm_password.zeroize();

    let res = app
        .store
        .as_ref()
        .map(|s| s.set_master_password(&secret, KdfParams::owasp_default()));
    match res {
        Some(Ok(())) => {
            let os_key_path = app.data_dir.join("vault.key");
            if os_key_path.exists() {
                let _ = security::secure_delete_file(&os_key_path);
            }
            app.set_info(
                "Contraseña maestra activada. La bóveda fue recifrada con Argon2id + XChaCha20-Poly1305.",
            );
        }
        Some(Err(err)) => app.set_error(format!("No se pudo activar contraseña maestra: {err}")),
        None => app.set_error("La bóveda está bloqueada."),
    }
}

fn change_master_password(app: &mut CryptoApp) {
    let current = SecretString::from(app.settings_form.current_password.clone());
    let new_plain = app.settings_form.new_password.clone();
    let confirm_matches = new_plain == app.settings_form.confirm_password;
    app.settings_form.current_password.zeroize();
    app.settings_form.new_password.zeroize();
    app.settings_form.confirm_password.zeroize();

    if !confirm_matches {
        app.set_error("La nueva contraseña y su confirmación no coinciden.");
        return;
    }
    if let Err(err) = security::validate_passphrase(&new_plain) {
        app.set_error(err.to_string());
        return;
    }
    let new_secret = SecretString::from(new_plain);

    let verified = app
        .store
        .as_ref()
        .map(|s| s.verify_master_password(&current));
    match verified {
        Some(Ok(true)) => {}
        Some(Ok(false)) => {
            app.set_error("La contraseña actual es incorrecta.");
            return;
        }
        Some(Err(err)) => {
            app.set_error(format!("No se pudo verificar la contraseña actual: {err}"));
            return;
        }
        None => {
            app.set_error("La bóveda está bloqueada.");
            return;
        }
    }

    let res = app
        .store
        .as_ref()
        .map(|s| s.set_master_password(&new_secret, KdfParams::owasp_default()));
    match res {
        Some(Ok(())) => app.set_info("Contraseña maestra actualizada y bóveda recifrada."),
        Some(Err(err)) => app.set_error(format!("No se pudo cambiar la contraseña maestra: {err}")),
        None => app.set_error("La bóveda está bloqueada."),
    }
}

fn switch_to_os_key(app: &mut CryptoApp) {
    let current = SecretString::from(app.settings_form.current_password.clone());
    app.settings_form.current_password.zeroize();
    app.settings_form.new_password.zeroize();
    app.settings_form.confirm_password.zeroize();

    let verified = app
        .store
        .as_ref()
        .map(|s| s.verify_master_password(&current));
    match verified {
        Some(Ok(true)) => {}
        Some(Ok(false)) => {
            app.set_error("Ingresa tu contraseña maestra actual para cambiar a Windows DPAPI.");
            return;
        }
        Some(Err(err)) => {
            app.set_error(format!("No se pudo verificar la contraseña actual: {err}"));
            return;
        }
        None => {
            app.set_error("La bóveda está bloqueada.");
            return;
        }
    }

    let key = match MasterKey::generate_random() {
        Ok(k) => k,
        Err(err) => {
            app.set_error(format!("No se pudo generar la nueva clave local: {err}"));
            return;
        }
    };
    let protected = match platform::protect_local_secret(key.expose_bytes(), OS_KEY_PURPOSE) {
        Ok(bytes) => bytes,
        Err(err) => {
            app.set_error(format!("No se pudo proteger la clave con DPAPI: {err}"));
            return;
        }
    };
    let os_key_path = app.data_dir.join("vault.key");
    if let Err(err) = security::write_file_atomic_restricted(&os_key_path, &protected) {
        app.set_error(format!("No se pudo guardar vault.key: {err}"));
        return;
    }

    let res = app.store.as_ref().map(|s| s.switch_to_os_key(key));
    match res {
        Some(Ok(())) => app.set_info("Bóveda cambiada a desbloqueo automático con Windows DPAPI."),
        Some(Err(err)) => app.set_error(format!("No se pudo recifrar con clave local: {err}")),
        None => app.set_error("La bóveda está bloqueada."),
    }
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
    let res = app.store.as_ref().map(|s| s.upsert_asset(&asset));
    match res {
        Some(Ok(())) => {
            app.reload_from_store();
            if let Some(ref poller) = app.poller {
                poller.refresh_now();
            }
            app.set_info(format!(
                "{} ({}) agregada al seguimiento. Consultando precio...",
                asset.symbol.to_uppercase(),
                asset.name
            ));
        }
        Some(Err(err)) => app.set_error(format!("No se pudo agregar la moneda: {err}")),
        None => app.set_error("La bóveda está bloqueada."),
    }
}

fn show_delete_asset_confirmation_dialog(app: &mut CryptoApp, ctx: &egui::Context) {
    let Some((id, symbol, name)) = app.settings_form.pending_delete_asset.clone() else {
        return;
    };

    let mut open = true;
    let mut confirmed = false;
    let mut cancelled = false;

    egui::Window::new("Confirmar eliminación de criptomoneda")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .default_width(430.0)
        .max_width(430.0)
        .show(ctx, |ui| {
            ui.label(
                egui::RichText::new(format!("¿Seguro que deseas quitar {symbol} — {name}?"))
                    .strong()
                    .color(COLOR_WARNING),
            );
            ui.add_space(6.0);
            ui.label("Esta acción es irreversible y eliminará permanentemente:");
            ui.label(format!("  • Todas las transacciones registradas de {symbol}"));
            ui.label("  • El histórico de precios y reglas/eventos de alertas");
            ui.label("  • Las simulaciones de venta guardadas");
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(
                    "Consejo: si solo deseas pausar el seguimiento sin perder datos, desmarca su casilla en lugar de quitarla.",
                )
                .color(COLOR_MUTED)
                .small(),
            );
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let delete_btn = egui::Button::new(
                    egui::RichText::new("Sí, quitar definitivamente").color(egui::Color32::WHITE),
                )
                .fill(COLOR_NEGATIVE);
                if ui.add(delete_btn).clicked() {
                    confirmed = true;
                }
                if ui.button("Cancelar").clicked() {
                    cancelled = true;
                }
            });
        });

    if confirmed {
        app.settings_form.pending_delete_asset = None;
        let res = app.store.as_ref().map(|s| s.delete_asset(&id));
        match res {
            Some(Ok(())) => {
                app.reload_from_store();
                app.set_info(format!("{symbol} ({name}) eliminada del seguimiento."));
            }
            Some(Err(err)) => app.set_error(format!("Error al quitar moneda: {err}")),
            None => app.set_error("La bóveda está bloqueada."),
        }
    } else if cancelled || !open {
        app.settings_form.pending_delete_asset = None;
    }
}
