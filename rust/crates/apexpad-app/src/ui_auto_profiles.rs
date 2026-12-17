//! Pestaña `Perfiles automáticos` 1:1 con `AutoProfiles.xaml` de ApexPad (`#0E1422` / `#0B101A` / `#26324A` / `#0891B2`):
//! dos paneles lado a lado (izquierda lista de programas + botones planos, derecha 8 ranuras `Mando 1..8`,
//! desactivación temporal, ruta, título de ventana y reversión a perfil predeterminado).

use std::ffi::c_void;
use std::time::{SystemTime, UNIX_EPOCH};

use apexpad_core::auto_profile::{AutoProfileRule, AutoProfileStore};
use apexpad_core::ipc::{EngineSnapshot, RunningAppInfo};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke, Vec2};

use crate::i18n::{UiLang, tr};
use crate::ui_widgets::{
    UiPalette, draw_fixed_cell, draw_wpf_button, pick_open_exe_dialog,
};

/// Acciones emitidas por la pestaña y modales de `Perfiles automáticos` hacia `ApexClassicUi`.
pub enum AutoProfilesAction {
    None,
    SaveStore(AutoProfileStore),
    RequestRunningApps,
}

/// Estado local efímero de la pestaña `Perfiles automáticos` en la UI `--ui`.
#[derive(Default)]
pub struct AutoProfilesUiState {
    pub selected_rule_idx: Option<usize>,
    pub hide_unchecked: bool,
    pub show_running_apps_modal: bool,
    pub running_apps: Vec<RunningAppInfo>,
    pub app_search_filter: String,
    pub manual_program_path: String,
    draft_synced_rule_id: Option<String>,
    draft_slots: [String; 8],
    draft_turn_off: bool,
    draft_path: String,
    draft_window_title: String,
    next_id_seq: u64,
}

impl AutoProfilesUiState {
    fn next_rule_id(&mut self) -> String {
        self.next_id_seq = self.next_id_seq.wrapping_add(1);
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        format!("rule_{ms}_{}", self.next_id_seq)
    }

    /// Sincroniza el borrador del panel derecho con los 8 slots reales de la regla seleccionada.
    fn sync_draft_from_rule(&mut self, rule: Option<&AutoProfileRule>) {
        match rule {
            Some(r) => {
                if self.draft_synced_rule_id.as_deref() == Some(r.id.as_str()) {
                    return;
                }
                self.draft_synced_rule_id = Some(r.id.clone());
                for (slot, dst) in self.draft_slots.iter_mut().enumerate() {
                    *dst = r.profile_for_slot(slot).unwrap_or_default().to_string();
                }
                self.draft_turn_off = r.turn_off_controller;
                self.draft_path = r.program_path.clone();
                self.draft_window_title = r.window_title.clone();
            }
            None => {
                if self.draft_synced_rule_id.is_some() || !self.draft_path.is_empty() {
                    self.draft_synced_rule_id = None;
                    self.draft_slots = Default::default();
                    self.draft_turn_off = false;
                    self.draft_path.clear();
                    self.draft_window_title.clear();
                }
            }
        }
    }

    fn force_resync(&mut self) {
        self.draft_synced_rule_id = None;
    }

    /// Añade una regla nueva al almacén, la selecciona y activa perfiles automáticos.
    fn add_rule_to_store(
        &mut self,
        store: &mut AutoProfileStore,
        program_path: String,
        window_title: String,
        default_profile: &str,
    ) {
        let trimmed_path = program_path.trim().to_string();
        if trimmed_path.is_empty() {
            return;
        }
        let id = self.next_rule_id();
        let mut slot_profiles: [Option<String>; 8] = Default::default();
        let trimmed_prof = default_profile.trim();
        if !trimmed_prof.is_empty() {
            slot_profiles[0] = Some(trimmed_prof.to_string());
        }
        let mut rule = AutoProfileRule {
            id,
            program_path: trimmed_path,
            window_title: window_title.trim().to_string(),
            profile_name: trimmed_prof.to_string(),
            enabled: true,
            turn_off_controller: false,
            slot_profiles,
        };
        rule.sync_slot0_and_legacy();
        store.rules.push(rule);
        store.enabled = true;
        self.selected_rule_idx = Some(store.rules.len() - 1);
        self.force_resync();
    }
}

/// Dibuja la pestaña `Perfiles automáticos` 1:1 con `AutoProfiles.xaml` (2 paneles: lista izquierda + editor derecho).
pub fn render_auto_profiles_tab_1to1(
    ui: &mut egui::Ui,
    state: &mut AutoProfilesUiState,
    snap: &EngineSnapshot,
    lang: UiLang,
) -> AutoProfilesAction {
    let pal = UiPalette::from_ui(ui);
    let mut store = snap.auto_profiles.clone();
    let mut store_dirty = false;
    let mut action = AutoProfilesAction::None;

    if let Some(sel) = state.selected_rule_idx
        && sel >= store.rules.len()
    {
        state.selected_rule_idx = None;
    }
    let selected_rule_snapshot = state
        .selected_rule_idx
        .and_then(|i| store.rules.get(i))
        .cloned();
    state.sync_draft_from_rule(selected_rule_snapshot.as_ref());

    let total_w = ui.available_width().max(520.0);
    let total_h = ui.available_height().max(260.0);
    let left_w = (total_w * 0.585).clamp(280.0, (total_w - 250.0).max(280.0));
    let right_w = (total_w - left_w).max(240.0);

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;

        // ==================== PANEL IZQUIERDO (~58%) ====================
        ui.allocate_ui_with_layout(
            Vec2::new(left_w, total_h),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_min_size(Vec2::new(left_w, total_h));
                egui::Frame::new()
                    .fill(pal.bg)
                    .inner_margin(egui::Margin {
                        left: 8,
                        right: 4,
                        top: 8,
                        bottom: 8,
                    })
                    .show(ui, |ui| {
                        // Botones superiores planos: [ Añadir programas ]  [ Ocultar desmarcado ]
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 16.0;
                            if draw_wpf_button(
                                ui,
                                tr(lang, "Añadir programas"),
                                Vec2::new(104.0, 22.0),
                                true,
                            )
                            .clicked()
                            {
                                state.show_running_apps_modal = true;
                                state.app_search_filter.clear();
                                state.manual_program_path.clear();
                                action = AutoProfilesAction::RequestRunningApps;
                            }

                            let toggle_resp = draw_toggle_wpf_button(
                                ui,
                                tr(lang, "Ocultar desmarcado"),
                                Vec2::new(112.0, 22.0),
                                state.hide_unchecked,
                            );
                            if toggle_resp.clicked() {
                                state.hide_unchecked = !state.hide_unchecked;
                            }
                        });

                        ui.add_space(6.0);

                        // Lista de programas con borde `#26324A`, cabecera `Nombre` + columna vacía y scroll 2D.
                        let list_w = ui.available_width().max(240.0);
                        let list_h = ui.available_height().max(160.0);

                        egui::Frame::new()
                            .fill(pal.bg)
                            .stroke(Stroke::new(1.0, pal.border))
                            .inner_margin(egui::Margin::ZERO)
                            .show(ui, |ui| {
                                ui.set_min_size(Vec2::new(list_w, list_h));
                                ui.set_max_size(Vec2::new(list_w, list_h));

                                let name_col_w = 200.0_f32;
                                let extra_col_w = (list_w - name_col_w - 1.0).max(240.0);
                                let content_w = name_col_w + 1.0 + extra_col_w;

                                egui::ScrollArea::horizontal()
                                    .id_salt("auto_profiles_list_hscroll")
                                    .auto_shrink([false, false])
                                    .scroll_bar_visibility(
                                        egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                                    )
                                    .show(ui, |ui| {
                                        ui.set_min_width(content_w);
                                        ui.spacing_mut().item_spacing.y = 0.0;

                                        // Cabecera: `Nombre` | (vacía)
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 0.0;
                                            draw_fixed_cell(
                                                ui,
                                                Vec2::new(name_col_w, 22.0),
                                                egui::Layout::centered_and_justified(
                                                    egui::Direction::LeftToRight,
                                                ),
                                                |ui| {
                                                    ui.label(
                                                        egui::RichText::new(tr(lang, "Nombre"))
                                                            .size(12.0)
                                                            .color(pal.text),
                                                    );
                                                },
                                            );
                                            let (sep, _) = ui.allocate_exact_size(
                                                Vec2::new(1.0, 22.0),
                                                egui::Sense::hover(),
                                            );
                                            ui.painter().rect_filled(sep, 0.0, pal.border);
                                            let _ = ui.allocate_exact_size(
                                                Vec2::new(extra_col_w, 22.0),
                                                egui::Sense::hover(),
                                            );
                                        });

                                        let header_line = Rect::from_min_size(
                                            Pos2::new(ui.min_rect().left(), ui.cursor().top()),
                                            Vec2::new(content_w, 1.0),
                                        );
                                        ui.painter().rect_filled(header_line, 0.0, pal.border);
                                        ui.add_space(1.0);

                                        // Filas de reglas con scroll vertical.
                                        let rows_h = (ui.available_height() - 14.0).max(80.0);
                                        egui::ScrollArea::vertical()
                                            .id_salt("auto_profiles_list_vscroll")
                                            .max_height(rows_h)
                                            .auto_shrink([false, false])
                                            .show(ui, |ui| {
                                                ui.spacing_mut().item_spacing.y = 0.0;
                                                for idx in 0..store.rules.len() {
                                                    if state.hide_unchecked && !store.rules[idx].enabled {
                                                        continue;
                                                    }
                                                    let selected = state.selected_rule_idx == Some(idx);
                                                    let (row_rect, row_resp) = ui.allocate_exact_size(
                                                        Vec2::new(content_w, 22.0),
                                                        egui::Sense::click(),
                                                    );
                                                    if selected {
                                                        ui.painter().rect_filled(
                                                            row_rect,
                                                            CornerRadius::ZERO,
                                                            pal.accent,
                                                        );
                                                    } else if row_resp.hovered() {
                                                        ui.painter().rect_filled(
                                                            row_rect,
                                                            CornerRadius::ZERO,
                                                            pal.row_hover,
                                                        );
                                                    }

                                                    let mut row_ui = ui.new_child(
                                                        egui::UiBuilder::new()
                                                            .max_rect(row_rect)
                                                            .layout(egui::Layout::left_to_right(
                                                                egui::Align::Center,
                                                            )),
                                                    );
                                                    row_ui.spacing_mut().item_spacing.x = 0.0;

                                                    let row_fg = if selected { Color32::WHITE } else { pal.text };
                                                    let mut chk_changed = false;
                                                    draw_fixed_cell(
                                                        &mut row_ui,
                                                        Vec2::new(name_col_w, 22.0),
                                                        egui::Layout::left_to_right(egui::Align::Center),
                                                        |ui| {
                                                            ui.add_space(6.0);
                                                            if ui
                                                                .checkbox(&mut store.rules[idx].enabled, "")
                                                                .changed()
                                                            {
                                                                chk_changed = true;
                                                            }
                                                            let prog_short = short_program_label(
                                                                &store.rules[idx].program_path,
                                                            );
                                                            ui.label(
                                                                egui::RichText::new(prog_short)
                                                                    .size(12.0)
                                                                    .color(row_fg),
                                                            )
                                                            .on_hover_text(
                                                                &store.rules[idx].program_path,
                                                            );
                                                        },
                                                    );
                                                    row_ui.add_space(1.0);
                                                    draw_fixed_cell(
                                                        &mut row_ui,
                                                        Vec2::new(extra_col_w, 22.0),
                                                        egui::Layout::left_to_right(egui::Align::Center),
                                                        |ui| {
                                                            ui.add_space(6.0);
                                                            let path_col = if selected {
                                                                Color32::WHITE
                                                            } else {
                                                                pal.disabled_text
                                                            };
                                                            ui.label(
                                                                egui::RichText::new(
                                                                    &store.rules[idx].program_path,
                                                                )
                                                                .size(11.5)
                                                                .color(path_col),
                                                            );
                                                        },
                                                    );

                                                    if chk_changed {
                                                        store.enabled =
                                                            store.rules.iter().any(|r| r.enabled);
                                                        store_dirty = true;
                                                    }
                                                    if row_resp.clicked() {
                                                        state.selected_rule_idx = Some(idx);
                                                        state.force_resync();
                                                    }
                                                }
                                            });
                                    });
                            });
                    });
            },
        );

        // ==================== PANEL DERECHO (~42%, SCROLLABLE) ====================
        ui.allocate_ui_with_layout(
            Vec2::new(right_w, total_h),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_min_size(Vec2::new(right_w, total_h));
                egui::ScrollArea::vertical()
                    .id_salt("auto_profiles_sidebar_vscroll")
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .fill(pal.bg)
                            .inner_margin(egui::Margin {
                                left: 8,
                                right: 6,
                                top: 8,
                                bottom: 10,
                            })
                            .show(ui, |ui| {
                                let inner_w = ui.available_width().max(210.0);
                                let has_sel = state
                                    .selected_rule_idx
                                    .is_some_and(|i| i < store.rules.len());

                                // Controles editables (deshabilitados si no hay regla seleccionada, igual que WPF).
                                ui.add_enabled_ui(has_sel, |ui| {
                                    // Fila superior derecha: [ Quitar ]   [ Guardar ]
                                    ui.horizontal(|ui| {
                                        let spacer = (inner_w - 178.0).max(0.0);
                                        if spacer > 0.0 {
                                            ui.add_space(spacer);
                                        }
                                        if draw_wpf_button(
                                            ui,
                                            tr(lang, "Quitar"),
                                            Vec2::new(80.0, 22.0),
                                            has_sel,
                                        )
                                        .clicked()
                                            && let Some(idx) = state.selected_rule_idx
                                            && idx < store.rules.len()
                                        {
                                            store.rules.remove(idx);
                                            state.selected_rule_idx = if store.rules.is_empty() {
                                                None
                                            } else {
                                                Some(idx.min(store.rules.len() - 1))
                                            };
                                            store.enabled = store.rules.iter().any(|r| r.enabled);
                                            state.force_resync();
                                            store_dirty = true;
                                        }

                                        ui.add_space(16.0);

                                        if draw_wpf_button(
                                            ui,
                                            tr(lang, "Guardar"),
                                            Vec2::new(80.0, 22.0),
                                            has_sel,
                                        )
                                        .clicked()
                                            && let Some(idx) = state.selected_rule_idx
                                            && let Some(rule) = store.rules.get_mut(idx)
                                        {
                                            let trimmed_path = state.draft_path.trim().to_string();
                                            if !trimmed_path.is_empty() {
                                                rule.program_path = trimmed_path;
                                            }
                                            rule.window_title =
                                                state.draft_window_title.trim().to_string();
                                            rule.turn_off_controller = state.draft_turn_off;
                                            for (dst, src) in rule
                                                .slot_profiles
                                                .iter_mut()
                                                .zip(state.draft_slots.iter())
                                            {
                                                let trimmed = src.trim();
                                                *dst = if trimmed.is_empty() {
                                                    None
                                                } else {
                                                    Some(trimmed.to_string())
                                                };
                                            }
                                            rule.profile_name =
                                                rule.slot_profiles[0].clone().unwrap_or_default();
                                            rule.sync_slot0_and_legacy();
                                            if store.rules.iter().any(|r| r.enabled) {
                                                store.enabled = true;
                                            }
                                            store_dirty = true;
                                        }
                                    });

                                    ui.add_space(10.0);

                                    // 8 filas `Mando 1` .. `Mando 8` con ComboBox persistido en `rule.slot_profiles[0..8]`.
                                    let combo_w = (inner_w - 118.0).clamp(112.0, 180.0);
                                    let label_w = (inner_w - combo_w - 8.0).max(70.0);
                                    let none_lbl = tr(lang, "(ninguno)");
                                    let ctrl_word = tr(lang, "Mando");
                                    for (slot_i, slot_prof) in
                                        state.draft_slots.iter_mut().enumerate()
                                    {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            draw_fixed_cell(
                                                ui,
                                                Vec2::new(label_w, 22.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    let lbl_col = if has_sel {
                                                        pal.text
                                                    } else {
                                                        pal.disabled_text
                                                    };
                                                    ui.label(
                                                        egui::RichText::new(format!(
                                                            "{ctrl_word} {}",
                                                            slot_i + 1
                                                        ))
                                                        .size(12.0)
                                                        .color(lbl_col),
                                                    );
                                                },
                                            );

                                            let current_text = if !has_sel {
                                                ""
                                            } else if slot_prof.is_empty() {
                                                none_lbl
                                            } else {
                                                slot_prof.as_str()
                                            };

                                            egui::ComboBox::from_id_salt(("auto_slot_combo", slot_i))
                                                .width(combo_w)
                                                .selected_text(current_text)
                                                .show_ui(ui, |ui| {
                                                    ui.selectable_value(
                                                        slot_prof,
                                                        String::new(),
                                                        none_lbl,
                                                    );
                                                    for p in &snap.profiles {
                                                        ui.selectable_value(
                                                            slot_prof,
                                                            p.name.clone(),
                                                            &p.name,
                                                        );
                                                    }
                                                });
                                        });
                                        ui.add_space(6.0);
                                    }

                                    ui.add_space(4.0);
                                    ui.checkbox(
                                        &mut state.draft_turn_off,
                                        tr(lang, "Desactivar ApexPad temporalmente"),
                                    );
                                    ui.add_space(6.0);

                                    // Ruta del programa.
                                    ui.add_sized(
                                        Vec2::new(inner_w, 20.0),
                                        egui::TextEdit::singleline(&mut state.draft_path)
                                            .background_color(pal.input_bg),
                                    )
                                    .on_hover_text("Ruta completa o nombre .exe del programa");
                                    ui.add_space(6.0);

                                    // Título de ventana opcional.
                                    ui.add_sized(
                                        Vec2::new(inner_w, 20.0),
                                        egui::TextEdit::singleline(&mut state.draft_window_title)
                                            .hint_text("Window title...")
                                            .background_color(pal.input_bg),
                                    )
                                    .on_hover_text("Filtro opcional por título de ventana");
                                });

                                // Barra separadora horizontal gruesa igual que `AutoProfiles.xaml` línea 233.
                                ui.add_space(10.0);
                                let (sep_rect, _) = ui.allocate_exact_size(
                                    Vec2::new(inner_w, 3.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter()
                                    .rect_filled(sep_rect, CornerRadius::ZERO, pal.border);
                                ui.add_space(8.0);

                                // Opción global siempre habilitada.
                                if ui
                                    .checkbox(
                                        &mut store.revert_to_default,
                                        tr(
                                            lang,
                                            "Volver al perfil predeterminado si es desconocido",
                                        ),
                                    )
                                    .changed()
                                {
                                    store_dirty = true;
                                }
                            });
                    });
            },
        );
    });

    if store_dirty && matches!(action, AutoProfilesAction::None) {
        return AutoProfilesAction::SaveStore(store);
    }
    action
}

/// Botón plano con estado toggle visual para `Ocultar desmarcado`.
fn draw_toggle_wpf_button(
    ui: &mut egui::Ui,
    label: &str,
    min_size: Vec2,
    toggled: bool,
) -> egui::Response {
    let pal = UiPalette::from_ui(ui);
    let galley_measure = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(12.0),
        pal.text,
    );
    let size = Vec2::new(
        (galley_measure.size().x + 14.0).max(min_size.x),
        (galley_measure.size().y + 6.0).max(min_size.y),
    );
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let down = resp.is_pointer_button_down_on();
    let (fill, border, fg) = if toggled {
        (pal.secondary_hover, pal.accent, pal.text)
    } else if down {
        (pal.accent, pal.secondary_hover, Color32::WHITE)
    } else if resp.hovered() {
        (pal.secondary_hover, pal.accent, pal.text)
    } else {
        (pal.bg, pal.border, pal.text)
    };
    let p = ui.painter();
    let galley = p.layout_no_wrap(label.to_string(), egui::FontId::proportional(12.0), fg);
    p.rect_filled(rect, CornerRadius::ZERO, fill);
    p.rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    p.galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        fg,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Dibuja el modal `Añadir programas` (aplicaciones abiertas `ListRunningApps` + añadir ruta `.exe` manual).
pub fn render_auto_profiles_modals(
    ctx: &egui::Context,
    state: &mut AutoProfilesUiState,
    snap: &EngineSnapshot,
    hwnd_owner: *mut c_void,
    lang: UiLang,
) -> AutoProfilesAction {
    if !state.show_running_apps_modal {
        return AutoProfilesAction::None;
    }

    let default_profile = snap
        .profiles
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case("Default"))
        .or_else(|| snap.profiles.first())
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "Default".to_string());

    let mut open = true;
    let mut picked: Option<RunningAppInfo> = None;
    let mut add_manual_path: Option<String> = None;
    let mut refresh = false;

    egui::Window::new(tr(lang, "Añadir programas"))
        .collapsible(false)
        .resizable(true)
        .default_size([560.0, 390.0])
        .open(&mut open)
        .show(ctx, |ui| {
            let pal = UiPalette::from_ui(ui);
            // Añadir ruta manual o mediante explorador nativo de Windows.
            ui.horizontal(|ui| {
                ui.label(tr(lang, "Programa (.exe):"));
                let edit_w = (ui.available_width() - 178.0).max(140.0);
                ui.add_sized(
                    Vec2::new(edit_w, 20.0),
                    egui::TextEdit::singleline(&mut state.manual_program_path)
                        .hint_text(r"Ej: game.exe o C:\Juegos\game.exe"),
                );
                if draw_wpf_button(ui, tr(lang, "Examinar..."), Vec2::new(78.0, 20.0), true)
                    .clicked()
                    && let Some(path) = pick_open_exe_dialog(hwnd_owner)
                {
                    state.manual_program_path = path.to_string_lossy().to_string();
                }
                let can_add_manual = !state.manual_program_path.trim().is_empty();
                if draw_wpf_button(
                    ui,
                    tr(lang, "Añadir"),
                    Vec2::new(64.0, 20.0),
                    can_add_manual,
                )
                .clicked()
                {
                    add_manual_path = Some(state.manual_program_path.trim().to_string());
                }
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(tr(lang, "Ventanas abiertas:"));
                ui.add_sized(
                    Vec2::new((ui.available_width() - 90.0).max(150.0), 20.0),
                    egui::TextEdit::singleline(&mut state.app_search_filter)
                        .hint_text("Filtrar por .exe o título..."),
                );
                if draw_wpf_button(ui, tr(lang, "Actualizar"), Vec2::new(78.0, 20.0), true)
                    .clicked()
                {
                    refresh = true;
                }
            });
            ui.add_space(6.0);

            let needle = state.app_search_filter.trim().to_lowercase();
            let filtered: Vec<RunningAppInfo> = state
                .running_apps
                .iter()
                .filter(|app| {
                    needle.is_empty()
                        || app.exe_name.to_lowercase().contains(&needle)
                        || app.window_title.to_lowercase().contains(&needle)
                        || app.exe_path.to_lowercase().contains(&needle)
                })
                .cloned()
                .collect();

            egui::Frame::new()
                .fill(pal.bg)
                .stroke(Stroke::new(1.0, pal.border))
                .inner_margin(4.0)
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(ui.available_width(), 240.0));
                    if filtered.is_empty() {
                        ui.add_space(32.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new(
                                    "No se encontraron ventanas visibles con ese criterio.",
                                )
                                .color(pal.disabled_text),
                            );
                        });
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("running_apps_modal_scroll")
                            .max_height(260.0)
                            .show(ui, |ui| {
                                let row_border = if pal.dark {
                                    Color32::from_rgb(0x18, 0x22, 0x36)
                                } else {
                                    pal.border
                                };
                                for app in &filtered {
                                    egui::Frame::new()
                                        .fill(pal.bg)
                                        .stroke(Stroke::new(1.0, row_border))
                                        .inner_margin(egui::Margin::symmetric(6, 4))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.vertical(|ui| {
                                                    ui.label(
                                                        egui::RichText::new(format!(
                                                            "{} — {}",
                                                            app.exe_name,
                                                            truncate_label(&app.window_title, 48)
                                                        ))
                                                        .strong()
                                                        .size(12.0),
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(&app.exe_path)
                                                            .size(10.5)
                                                            .color(pal.disabled_text),
                                                    );
                                                });
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        if draw_wpf_button(
                                                            ui,
                                                            tr(lang, "Añadir"),
                                                            Vec2::new(68.0, 22.0),
                                                            true,
                                                        )
                                                        .clicked()
                                                        {
                                                            picked = Some(app.clone());
                                                        }
                                                    },
                                                );
                                            });
                                        });
                                    ui.add_space(2.0);
                                }
                            });
                    }
                });
        });

    if !open {
        state.show_running_apps_modal = false;
    }

    if let Some(app) = picked {
        let mut updated_store = snap.auto_profiles.clone();
        state.add_rule_to_store(
            &mut updated_store,
            app.exe_path,
            String::new(),
            &default_profile,
        );
        state.show_running_apps_modal = false;
        return AutoProfilesAction::SaveStore(updated_store);
    }

    if let Some(path) = add_manual_path {
        let mut updated_store = snap.auto_profiles.clone();
        state.add_rule_to_store(&mut updated_store, path, String::new(), &default_profile);
        state.manual_program_path.clear();
        state.show_running_apps_modal = false;
        return AutoProfilesAction::SaveStore(updated_store);
    }

    if refresh {
        return AutoProfilesAction::RequestRunningApps;
    }

    AutoProfilesAction::None
}

fn short_program_label(path: &str) -> &str {
    path.rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

fn truncate_label(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apexpad_core::profile::ProfileConfig;
    use apexpad_core::settings::AppSettings;

    fn sample_snapshot(rules: Vec<AutoProfileRule>) -> EngineSnapshot {
        EngineSnapshot {
            service_active: true,
            vigem_connected: true,
            hidhide_available: false,
            settings: AppSettings::default(),
            engine_pid: 1234,
            engine_ram_mb: 2.0,
            profiles_dir: String::new(),
            log_path: String::new(),
            controllers: Vec::new(),
            profiles: vec![ProfileConfig::default_x360()],
            logs: Vec::new(),
            last_status: String::new(),
            auto_profiles: AutoProfileStore {
                enabled: !rules.is_empty(),
                revert_to_default: true,
                rules,
            },
            udp_active: false,
            osc_active: false,
            active_foreground_app: String::new(),
            output_slots: Vec::new(),
            monitors: Vec::new(),
            latest_release_info: None,
            calibrations: Default::default(),
        }
    }

    #[test]
    fn auto_profiles_two_panel_renders_headless_empty_and_selected() {
        let ctx = egui::Context::default();
        let mut state = AutoProfilesUiState::default();
        let empty_snap = sample_snapshot(Vec::new());
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let act = render_auto_profiles_tab_1to1(ui, &mut state, &empty_snap, UiLang::Es);
            assert!(matches!(act, AutoProfilesAction::None));
        });
        out.textures_delta.clear();

        let mut slot_profiles: [Option<String>; 8] = Default::default();
        slot_profiles[0] = Some("Default".to_string());
        slot_profiles[1] = Some("FPS".to_string());
        slot_profiles[7] = Some("Guest".to_string());

        let populated_snap = sample_snapshot(vec![AutoProfileRule {
            id: "r1".to_string(),
            program_path: r"C:\Games\game.exe".to_string(),
            window_title: "Match".to_string(),
            profile_name: "Default".to_string(),
            enabled: true,
            turn_off_controller: false,
            slot_profiles,
        }]);
        state.selected_rule_idx = Some(0);
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            let act = render_auto_profiles_tab_1to1(ui, &mut state, &populated_snap, UiLang::Es);
            assert!(matches!(act, AutoProfilesAction::None));
        });
        out2.textures_delta.clear();
        assert_eq!(state.draft_slots[0], "Default");
        assert_eq!(state.draft_slots[1], "FPS");
        assert_eq!(state.draft_slots[2], "");
        assert_eq!(state.draft_slots[7], "Guest");
        assert_eq!(state.draft_path, r"C:\Games\game.exe");
        assert_eq!(state.draft_window_title, "Match");
    }
}
