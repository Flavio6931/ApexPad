//! Pestaña `Opciones` 1:1 con `MainWindow.xaml` (8 tarjetas GroupBox en 2 columnas con scroll).

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;

use apexpad_core::ipc::EngineSnapshot;
use apexpad_core::settings::{AppSettings, ProcessPriorityOption};
use apexpad_win::win_ext::{pick_folder_dialog, windows_system_dir};
use eframe::egui::{self, Vec2};

use crate::i18n::{UiLang, tr};
use crate::ui_widgets::{cyan_link_button, draw_group_box, draw_wpf_button, wpf_int_updown};

/// Borradores locales de campos de texto de `Opciones` para emitir `SaveSettings` solo al confirmar
/// (pérdida de foco o tecla Enter), evitando IPC y reinicios de sockets en cada pulsación.
#[derive(Default)]
pub struct SettingsDraft {
    initialized: bool,
    pub udp_ip: String,
    pub osc_sender_ip: String,
    pub custom_exe_name: String,
    pub custom_steam_folder: String,
}

impl SettingsDraft {
    fn ensure_initialized(&mut self, cfg: &AppSettings) {
        if !self.initialized {
            self.udp_ip = cfg.udp_ip.clone();
            self.osc_sender_ip = cfg.osc_sender_ip.clone();
            self.custom_exe_name = cfg.custom_exe_name.clone();
            self.custom_steam_folder = cfg.custom_steam_folder.clone();
            self.initialized = true;
        }
    }
}

fn explorer_exe_path() -> PathBuf {
    windows_system_dir().join("explorer.exe")
}

fn control_exe_path() -> PathBuf {
    windows_system_dir().join("System32").join("control.exe")
}

/// Dibuja un `TextEdit` respaldado por `draft_buf` y confirma contra `target_cfg` únicamente al perder foco o pulsar Enter.
fn deferred_text_edit(
    ui: &mut egui::Ui,
    width: f32,
    draft_buf: &mut String,
    target_cfg: &mut String,
    hover_text: Option<&str>,
) -> bool {
    let mut resp = ui.add_sized(
        Vec2::new(width, 20.0),
        egui::TextEdit::singleline(draft_buf),
    );
    if let Some(tip) = hover_text {
        resp = resp.on_hover_text(tip);
    }

    let esc_pressed = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let enter_pressed = ui.input(|i| i.key_pressed(egui::Key::Enter));

    if (resp.lost_focus() || resp.has_focus()) && esc_pressed {
        *draft_buf = target_cfg.clone();
        if resp.has_focus() {
            resp.surrender_focus();
        }
        return false;
    }

    if resp.lost_focus() || (resp.has_focus() && enter_pressed) {
        let trimmed = draft_buf.trim().to_string();
        if resp.has_focus() && enter_pressed {
            resp.surrender_focus();
        }
        if trimmed != *target_cfg {
            *target_cfg = trimmed;
            return true;
        }
        *draft_buf = target_cfg.clone();
        return false;
    }

    if !resp.has_focus() && *draft_buf != *target_cfg {
        *draft_buf = target_cfg.clone();
    }
    false
}

/// Acciones emitidas por la pestaña `Opciones` hacia la ventana principal.
pub enum SettingsAction {
    None,
    SaveSettings(AppSettings),
    TestRumble,
    CheckUpdates,
    OpenChangelog,
    OpenDeviceOptions,
    ShowStatus(String),
}

/// Dibuja las 8 tarjetas GroupBox en 2 columnas idénticas a `MainWindow.xaml` líneas 308–560.
pub fn render_settings_tab_1to1(
    ui: &mut egui::Ui,
    snap: &EngineSnapshot,
    draft: &mut SettingsDraft,
    hwnd_owner: *mut c_void,
    lang: UiLang,
) -> SettingsAction {
    let mut cfg = snap.settings.clone();
    draft.ensure_initialized(&cfg);
    let mut dirty = false;
    let mut action = SettingsAction::None;

    egui::ScrollArea::vertical()
        .id_salt("settings_scroll_1to1")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 10,
                    right: 10,
                    top: 8,
                    bottom: 14,
                })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.columns(2, |cols| {
                    // ==================== COLUMNA IZQUIERDA ====================
                    draw_group_box(&mut cols[0], tr(lang, "General y comportamiento"), |ui| {
                        dirty |= ui
                            .checkbox(&mut cfg.hide_ds4_controller, tr(lang, "Ocultar mando DS4"))
                            .changed();
                        dirty |= ui
                            .checkbox(
                                &mut cfg.swipe_touchpad_switch_profile,
                                tr(lang, "Deslizar el panel táctil para cambiar de perfil"),
                            )
                            .on_hover_text(
                                "Desliza izquierda o derecha con 2 dedos en el panel táctil (DS4/DualSense) para rotar de perfil",
                            )
                            .changed();
                        dirty |= ui
                            .checkbox(
                                &mut cfg.disconnect_bt_on_stop,
                                tr(lang, "Desconectar de BT al detener"),
                            )
                            .on_hover_text(
                                "Desconecta por Bluetooth los mandos emparejados al detener el servicio",
                            )
                            .changed();
                        dirty |= ui
                            .checkbox(
                                &mut cfg.quick_charge,
                                tr(lang, "Apagar Bluetooth al conectar USB"),
                            )
                            .on_hover_text(
                                "Desconecta automáticamente el enlace Bluetooth al enchufar el mando por USB",
                            )
                            .changed();
                        ui.horizontal(|ui| {
                            dirty |= ui
                                .checkbox(
                                    &mut cfg.flash_high_latency,
                                    tr(lang, "Parpadear barra de luz con latencia alta"),
                                )
                                .changed();
                            dirty |= wpf_int_updown(
                                ui,
                                &mut cfg.flash_high_latency_ms,
                                10,
                                500,
                                cfg.flash_high_latency,
                            );
                            ui.label("ms");
                        });
                    });

                    cols[0].add_space(6.0);

                    draw_group_box(
                        &mut cols[0],
                        tr(lang, "Ventana, bandeja y notificaciones"),
                        |ui| {
                            dirty |= ui
                                .checkbox(&mut cfg.start_minimized, tr(lang, "Iniciar minimizado"))
                                .changed();
                            dirty |= ui
                                .checkbox(
                                    &mut cfg.minimize_to_taskbar,
                                    tr(lang, "Minimizar a la barra de tareas"),
                                )
                                .on_hover_text(
                                    "Mantiene la ventana en la barra de tareas al minimizar (desactivado: envía a la bandeja y libera 100% RAM GPU)",
                                )
                                .changed();
                            dirty |= ui
                                .checkbox(&mut cfg.close_minimizes, tr(lang, "Cerrar minimizado"))
                                .changed();
                            dirty |= ui
                                .checkbox(
                                    &mut cfg.run_at_startup,
                                    tr(lang, "Ejecutar en el arranque"),
                                )
                                .on_hover_text(
                                    "Registra ApexPad en HKCU\\...\\Run para iniciar minimizado con Windows",
                                )
                                .changed();
                            ui.horizontal(|ui| {
                                ui.label(tr(lang, "Mostrar notificaciones")).on_hover_text(
                                    "Muestra notificaciones nativas de Windows ante conexiones, avisos o cambios de perfil",
                                );
                                let notif_keys = ["Ninguno", "Solo avisos", "Todo"];
                                let curr = tr(lang, notif_keys[cfg.notifications_mode.min(2) as usize]);
                                egui::ComboBox::from_id_salt("opt_notif")
                                    .width(115.0)
                                    .selected_text(curr)
                                    .show_ui(ui, |ui| {
                                        for (i, key) in notif_keys.iter().enumerate() {
                                            if ui
                                                .selectable_value(
                                                    &mut cfg.notifications_mode,
                                                    i as u8,
                                                    tr(lang, key),
                                                )
                                                .changed()
                                            {
                                                dirty = true;
                                            }
                                        }
                                    });
                            });
                            if cfg.notifications_mode > 0 {
                                ui.horizontal(|ui| {
                                    ui.add_space(16.0);
                                    dirty |= ui
                                        .checkbox(
                                            &mut cfg.profile_switch_notification,
                                            tr(lang, "Mostrar notificación al cambiar de perfil"),
                                        )
                                        .on_hover_text(
                                            "Envía una notificación nativa de Windows cuando cambia el perfil activo",
                                        )
                                        .changed();
                                });
                            }
                        },
                    );

                    cols[0].add_space(6.0);

                    draw_group_box(&mut cols[0], tr(lang, "Apariencia e idioma"), |ui| {
                        ui.horizontal(|ui| {
                            ui.label(tr(lang, "Usar paquete de idioma:")).on_hover_text(
                                "Cambia en vivo el idioma de la interfaz entre español e English",
                            );
                            let selected_lang_lbl = if UiLang::from_setting(&cfg.language) == UiLang::En {
                                "English"
                            } else {
                                "español"
                            };
                            egui::ComboBox::from_id_salt("opt_lang")
                                .width(135.0)
                                .selected_text(selected_lang_lbl)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_value(
                                            &mut cfg.language,
                                            "español".to_string(),
                                            "español",
                                        )
                                        .changed()
                                    {
                                        dirty = true;
                                    }
                                    if ui
                                        .selectable_value(
                                            &mut cfg.language,
                                            "English".to_string(),
                                            "English",
                                        )
                                        .changed()
                                    {
                                        dirty = true;
                                    }
                                });
                        });
                        ui.horizontal(|ui| {
                            ui.label(tr(lang, "Selección de icono:")).on_hover_text(
                                "Cambia el icono en vivo de la bandeja del sistema (incluyendo indicador dinámico de batería)",
                            );
                            let icon_keys = ["Predeterminado", "Color", "Blanco", "Negro", "Batería"];
                            let cur = tr(lang, icon_keys[cfg.icon_choice.min(4) as usize]);
                            egui::ComboBox::from_id_salt("opt_icon")
                                .width(135.0)
                                .selected_text(cur)
                                .show_ui(ui, |ui| {
                                    for (i, key) in icon_keys.iter().enumerate() {
                                        if ui
                                            .selectable_value(
                                                &mut cfg.icon_choice,
                                                i as u8,
                                                tr(lang, key),
                                            )
                                            .changed()
                                        {
                                            dirty = true;
                                        }
                                    }
                                });
                        });
                        ui.horizontal(|ui| {
                            ui.label(tr(lang, "Tema de la aplicación:")).on_hover_text(
                                "Cambia en vivo el tema de la interfaz y la barra de título de Windows (Predeterminado sigue el tema de Windows)",
                            );
                            let theme_keys = ["Predeterminado", "Claro", "Oscuro"];
                            let cur = tr(lang, theme_keys[cfg.app_theme.min(2) as usize]);
                            egui::ComboBox::from_id_salt("opt_theme")
                                .width(135.0)
                                .selected_text(cur)
                                .show_ui(ui, |ui| {
                                    for (i, key) in theme_keys.iter().enumerate() {
                                        if ui
                                            .selectable_value(
                                                &mut cfg.app_theme,
                                                i as u8,
                                                tr(lang, key),
                                            )
                                            .changed()
                                        {
                                            dirty = true;
                                        }
                                    }
                                });
                        });
                        ui.horizontal(|ui| {
                            ui.label(tr(lang, "Monitor de pantalla abs.:")).on_hover_text(
                                "Monitor de destino para el modo de ratón absoluto del panel táctil",
                            );
                            if !snap.monitors.is_empty() {
                                let cur_label = snap
                                    .monitors
                                    .iter()
                                    .find(|m| m.index == cfg.abs_mouse_monitor)
                                    .or_else(|| snap.monitors.first())
                                    .map(|m| m.label.as_str())
                                    .unwrap_or(tr(lang, "0: Todos los monitores"));
                                egui::ComboBox::from_id_salt("opt_abs_monitor")
                                    .width(152.0)
                                    .selected_text(cur_label)
                                    .show_ui(ui, |ui| {
                                        for m in &snap.monitors {
                                            if ui
                                                .selectable_value(
                                                    &mut cfg.abs_mouse_monitor,
                                                    m.index,
                                                    &m.label,
                                                )
                                                .changed()
                                            {
                                                dirty = true;
                                            }
                                        }
                                    });
                            } else {
                                let fallback_keys = [
                                    (0u8, tr(lang, "0: Todos los monitores")),
                                    (1u8, tr(lang, "1: Monitor principal")),
                                ];
                                let cur_idx = usize::from(cfg.abs_mouse_monitor.min(1));
                                egui::ComboBox::from_id_salt("opt_abs_monitor")
                                    .width(152.0)
                                    .selected_text(fallback_keys[cur_idx].1)
                                    .show_ui(ui, |ui| {
                                        for (idx, lbl) in fallback_keys {
                                            if ui
                                                .selectable_value(&mut cfg.abs_mouse_monitor, idx, lbl)
                                                .changed()
                                            {
                                                dirty = true;
                                            }
                                        }
                                    });
                            }
                        });
                    });

                    cols[0].add_space(6.0);

                    draw_group_box(&mut cols[0], tr(lang, "Actualizaciones"), |ui| {
                        dirty |= ui
                            .checkbox(
                                &mut cfg.check_updates_startup,
                                tr(lang, "Buscar actualizaciones de ApexPad al iniciar"),
                            )
                            .on_hover_text(
                                "Comprueba automáticamente la última versión en GitHub Releases al iniciar el motor",
                            )
                            .changed();
                        ui.horizontal(|ui| {
                            ui.label(tr(lang, "Comprobar cada"));
                            let mut every = cfg.check_every as u16;
                            if wpf_int_updown(ui, &mut every, 0, 30, cfg.check_updates_startup) {
                                cfg.check_every = every as u8;
                                dirty = true;
                            }
                            let unit_keys = ["Horas", "Días"];
                            let cur = tr(lang, unit_keys[cfg.check_every_unit.min(1) as usize]);
                            ui.add_enabled_ui(cfg.check_updates_startup, |ui| {
                                egui::ComboBox::from_id_salt("opt_upd_unit")
                                    .width(75.0)
                                    .selected_text(cur)
                                    .show_ui(ui, |ui| {
                                        for (i, key) in unit_keys.iter().enumerate() {
                                            if ui
                                                .selectable_value(
                                                    &mut cfg.check_every_unit,
                                                    i as u8,
                                                    tr(lang, key),
                                                )
                                                .changed()
                                            {
                                                dirty = true;
                                            }
                                        }
                                    });
                            });
                        });
                    });

                    // ==================== COLUMNA DERECHA ====================
                    draw_group_box(&mut cols[1], tr(lang, "Dispositivos y sistema"), |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(tr(lang, "Prioridad del proceso:"));
                            let prio_label = match cfg.process_priority {
                                ProcessPriorityOption::Normal => "Normal",
                                ProcessPriorityOption::AboveNormal => tr(lang, "Por encima de normal"),
                                ProcessPriorityOption::High => tr(lang, "Alta"),
                            };
                            egui::ComboBox::from_id_salt("opt_prio")
                                .width(92.0)
                                .selected_text(prio_label)
                                .show_ui(ui, |ui| {
                                    for (opt, lbl) in [
                                        (ProcessPriorityOption::Normal, "Normal"),
                                        (
                                            ProcessPriorityOption::AboveNormal,
                                            tr(lang, "Por encima de normal"),
                                        ),
                                        (ProcessPriorityOption::High, tr(lang, "Alta")),
                                    ] {
                                        if ui
                                            .selectable_value(&mut cfg.process_priority, opt, lbl)
                                            .changed()
                                        {
                                            dirty = true;
                                        }
                                    }
                                });
                            if draw_wpf_button(
                                ui,
                                tr(lang, "Opciones de dispositivo"),
                                Vec2::new(72.0, 20.0),
                                true,
                            )
                            .clicked()
                            {
                                action = SettingsAction::OpenDeviceOptions;
                            }
                        });

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(tr(lang, "Nombre del exe personalizado")).on_hover_text(
                                "Nombre de ejecutable personalizado guardado en settings.toml (pulsa Enter o sal del campo para aplicar).",
                            );
                            let exe_w = (ui.available_width() - 30.0).max(76.0);
                            dirty |= deferred_text_edit(
                                ui,
                                exe_w,
                                &mut draft.custom_exe_name,
                                &mut cfg.custom_exe_name,
                                Some("Pulsa Enter o sal del campo para aplicar."),
                            );
                            if draw_wpf_button(ui, "?", Vec2::new(22.0, 20.0), true)
                                .on_hover_text(
                                    "Guarda el nombre del ejecutable personalizado en settings.toml.",
                                )
                                .clicked()
                            {
                                action = SettingsAction::ShowStatus(
                                    "Nombre personalizado guardado en settings.toml."
                                        .to_string(),
                                );
                            }
                        });

                        dirty |= ui
                            .checkbox(
                                &mut cfg.use_custom_steam_folder,
                                tr(lang, "Usar carpeta personalizada de Steam"),
                            )
                            .changed();
                        ui.horizontal(|ui| {
                            ui.add_enabled_ui(cfg.use_custom_steam_folder, |ui| {
                                let field_w = (ui.available_width() - 86.0).max(80.0);
                                dirty |= deferred_text_edit(
                                    ui,
                                    field_w,
                                    &mut draft.custom_steam_folder,
                                    &mut cfg.custom_steam_folder,
                                    Some("Pulsa Enter o sal del campo para guardar la ruta de Steam."),
                                );
                                if ui
                                    .add_sized(
                                        Vec2::new(76.0, 20.0),
                                        egui::Button::new(tr(lang, "Examinar...")),
                                    )
                                    .clicked()
                                    && let Some(folder) = pick_folder_dialog(
                                        hwnd_owner,
                                        tr(lang, "Seleccionar carpeta de Steam"),
                                    )
                                {
                                    let chosen = folder.to_string_lossy().to_string();
                                    cfg.custom_steam_folder = chosen.clone();
                                    draft.custom_steam_folder = chosen;
                                    dirty = true;
                                }
                            });
                        });
                    });

                    cols[1].add_space(6.0);

                    draw_group_box(&mut cols[1], tr(lang, "Servidor UDP"), |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            dirty |= ui
                                .checkbox(&mut cfg.use_udp_server, tr(lang, "Activar servidor"))
                                .on_hover_text(
                                    "Servidor Cemuhook DSU (UDP 1001) en vivo para emuladores (Cemu, Dolphin, Yuzu, Ryujinx)",
                                )
                                .changed();
                            ui.add_enabled_ui(cfg.use_udp_server, |ui| {
                                dirty |= deferred_text_edit(
                                    ui,
                                    76.0,
                                    &mut draft.udp_ip,
                                    &mut cfg.udp_ip,
                                    Some("Dirección loopback local (127.0.0.1 o ::1). Pulsa Enter o sal del campo para aplicar."),
                                );
                                ui.label(tr(lang, "Puerto"));
                                dirty |= wpf_int_updown(ui, &mut cfg.udp_port, 1, 65535, cfg.use_udp_server);
                            });
                        });
                        ui.add_enabled_ui(cfg.use_udp_server, |ui| {
                            dirty |= ui
                                .checkbox(&mut cfg.use_udp_smoothing, tr(lang, "Usar suavizado"))
                                .on_hover_text(
                                    "Aplica suavizado IMU y filtro 1€ al giroscopio enviado por UDP DSU",
                                )
                                .changed();
                        });
                    });

                    cols[1].add_space(6.0);

                    draw_group_box(
                        &mut cols[1],
                        tr(lang, "Control y monitorización OSC externa"),
                        |ui| {
                            ui.horizontal(|ui| {
                                dirty |= ui
                                    .checkbox(
                                        &mut cfg.use_osc_server,
                                        tr(lang, "Activar servidor de control"),
                                    )
                                    .on_hover_text(
                                        "Recibe comandos OSC 1.0 en vivo (/apexpad/profile, /apexpad/rumble, /apexpad/service, /ds4windows/*)",
                                    )
                                    .changed();
                                ui.label(tr(lang, "Puerto"));
                                dirty |=
                                    wpf_int_updown(ui, &mut cfg.osc_port, 1, 65535, cfg.use_osc_server);
                            });
                            ui.add_enabled_ui(cfg.use_osc_server, |ui| {
                                dirty |= ui
                                    .checkbox(
                                        &mut cfg.osc_interpreting_monitoring,
                                        tr(lang, "Interpretar mensajes de monitorización"),
                                    )
                                    .on_hover_text(
                                        "Permite inyectar pulsaciones de botones mediante comandos OSC /ds4windows/{slot}/press",
                                    )
                                    .changed();
                            });
                            ui.horizontal(|ui| {
                                dirty |= ui
                                    .checkbox(
                                        &mut cfg.use_osc_sender,
                                        tr(lang, "Activar servicio de monitorización"),
                                    )
                                    .on_hover_text(
                                        "Publica telemetría OSC periódica por ranura (batería, latencia y perfil activo)",
                                    )
                                    .changed();
                                ui.add_enabled_ui(cfg.use_osc_sender, |ui| {
                                    dirty |= deferred_text_edit(
                                        ui,
                                        84.0,
                                        &mut draft.osc_sender_ip,
                                        &mut cfg.osc_sender_ip,
                                        Some("Dirección loopback local (127.0.0.1 o ::1). Pulsa Enter o sal del campo para aplicar."),
                                    );
                                });
                            });
                            ui.horizontal(|ui| {
                                ui.label(tr(lang, "Puerto"));
                                dirty |= wpf_int_updown(
                                    ui,
                                    &mut cfg.osc_sender_port,
                                    1,
                                    65535,
                                    cfg.use_osc_sender,
                                );
                            });
                        },
                    );

                    cols[1].add_space(6.0);

                    draw_group_box(&mut cols[1], tr(lang, "Utilidades"), |ui| {
                        egui::Grid::new("utils_grid_1to1")
                            .num_columns(2)
                            .spacing([14.0, 6.0])
                            .show(ui, |ui| {
                                if cyan_link_button(ui, tr(lang, "Carpeta de perfil")).clicked() {
                                    let dir = Path::new(&snap.profiles_dir);
                                    if dir.is_absolute() && dir.is_dir() {
                                        let _ = Command::new(explorer_exe_path()).arg(dir).spawn();
                                    } else {
                                        action = SettingsAction::ShowStatus(format!(
                                            "La carpeta de perfiles no existe: {}",
                                            snap.profiles_dir
                                        ));
                                    }
                                }
                                if cyan_link_button(ui, tr(lang, "Panel de Control")).clicked() {
                                    let _ = Command::new(control_exe_path())
                                        .arg("joy.cpl")
                                        .spawn();
                                }
                                ui.end_row();

                                if cyan_link_button(ui, tr(lang, "Prueba de gamepad")).clicked() {
                                    let _ = Command::new(explorer_exe_path())
                                        .arg("https://hardwaretester.com/gamepad")
                                        .spawn();
                                }
                                if cyan_link_button(ui, "XInputChecker")
                                    .on_hover_text(
                                        "Abre el panel de dispositivos de juego de Windows (joy.cpl).",
                                    )
                                    .clicked()
                                {
                                    let _ = Command::new(control_exe_path())
                                        .arg("joy.cpl")
                                        .spawn();
                                }
                                ui.end_row();

                                if cyan_link_button(ui, tr(lang, "Configuración del mando/driver"))
                                    .clicked()
                                {
                                    let _ = Command::new(explorer_exe_path())
                                        .arg("https://github.com/nefarius/ViGEmBus/releases")
                                        .spawn();
                                }
                                if cyan_link_button(ui, tr(lang, "Probar vibración")).clicked() {
                                    action = SettingsAction::TestRumble;
                                }
                                ui.end_row();

                                if cyan_link_button(ui, tr(lang, "Buscar actualizaciones"))
                                    .on_hover_text(
                                        "Consulta en vivo la última versión disponible en GitHub Releases",
                                    )
                                    .clicked()
                                {
                                    action = SettingsAction::CheckUpdates;
                                }
                                if cyan_link_button(ui, tr(lang, "Registro de cambios")).clicked() {
                                    action = SettingsAction::OpenChangelog;
                                }
                                ui.end_row();
                            });
                    });
                });
            });
    });

    if dirty && matches!(action, SettingsAction::None) {
        return SettingsAction::SaveSettings(cfg);
    }
    action
}
