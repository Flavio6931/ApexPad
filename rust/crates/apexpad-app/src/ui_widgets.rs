//! Widgets fieles a `DarkTheme.xaml` de ApexPad: tipografía Segoe UI, toolbar plana con PNGs reales, batería y diálogos Win32.

use std::ffi::c_void;
use std::path::PathBuf;

use apexpad_core::ipc::ControllerSnapshot;
use apexpad_win::sys::to_wide_null;
use apexpad_win::win_ext::windows_system_dir;
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Pos2, Rect, Stroke, TextureHandle, Vec2};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};

pub const BG_DARK: Color32 = Color32::from_rgb(0x0E, 0x14, 0x22);
pub const INPUT_BG: Color32 = Color32::from_rgb(0x0B, 0x10, 0x1A);
pub const SCROLL_TRACK_BG: Color32 = Color32::from_rgb(0x1E, 0x29, 0x40);
pub const BORDER_DARK: Color32 = Color32::from_rgb(0x26, 0x32, 0x4A);
pub const SECONDARY_BLUE: Color32 = Color32::from_rgb(0x1C, 0x3A, 0x5E);
pub const ACCENT_CYAN: Color32 = Color32::from_rgb(0x08, 0x91, 0xB2);
pub const DISABLED_TEXT: Color32 = Color32::from_rgb(0x6B, 0x76, 0x8C);
pub const TAB_DISABLED_TEXT: Color32 = Color32::from_rgb(0x88, 0x88, 0x88);
pub const BAT_GREEN: Color32 = Color32::from_rgb(0x22, 0xC5, 0x5E);
pub const BAT_AMBER: Color32 = Color32::from_rgb(0xF5, 0x9E, 0x0B);
pub const BAT_RED: Color32 = Color32::from_rgb(0xEF, 0x44, 0x44);

/// Paleta cromática resuelta para tema Oscuro (bit a bit fiel a `DarkTheme.xaml`) y Claro.
#[derive(Clone, Copy)]
pub struct UiPalette {
    pub dark: bool,
    pub bg: Color32,
    pub input_bg: Color32,
    pub scroll_track_bg: Color32,
    pub border: Color32,
    pub secondary_hover: Color32,
    pub row_hover: Color32,
    pub accent: Color32,
    pub text: Color32,
    pub disabled_text: Color32,
    pub tab_disabled_text: Color32,
    pub stepper_bg: Color32,
    pub stepper_disabled_bg: Color32,
}

impl UiPalette {
    pub const DARK: Self = Self {
        dark: true,
        bg: BG_DARK,
        input_bg: INPUT_BG,
        scroll_track_bg: SCROLL_TRACK_BG,
        border: BORDER_DARK,
        secondary_hover: SECONDARY_BLUE,
        row_hover: Color32::from_rgb(0x14, 0x24, 0x3C),
        accent: ACCENT_CYAN,
        text: Color32::WHITE,
        disabled_text: DISABLED_TEXT,
        tab_disabled_text: TAB_DISABLED_TEXT,
        stepper_bg: Color32::from_rgb(0x28, 0x34, 0x4A),
        stepper_disabled_bg: Color32::from_rgb(0x18, 0x20, 0x32),
    };

    pub const LIGHT: Self = Self {
        dark: false,
        bg: Color32::from_rgb(0xF4, 0xF6, 0xFA),
        input_bg: Color32::WHITE,
        scroll_track_bg: Color32::from_rgb(0xE2, 0xE8, 0xF0),
        border: Color32::from_rgb(0xC5, 0xCF, 0xDF),
        secondary_hover: Color32::from_rgb(0xD8, 0xE8, 0xF6),
        row_hover: Color32::from_rgb(0xE5, 0xEE, 0xF8),
        accent: ACCENT_CYAN,
        text: Color32::from_rgb(0x14, 0x1C, 0x2B),
        disabled_text: Color32::from_rgb(0x7A, 0x86, 0x9A),
        tab_disabled_text: Color32::from_rgb(0x88, 0x92, 0xA2),
        stepper_bg: Color32::from_rgb(0xE4, 0xEA, 0xF2),
        stepper_disabled_bg: Color32::from_rgb(0xEC, 0xF0, 0xF6),
    };

    /// Obtiene la paleta activa a partir de `ui.visuals().dark_mode`.
    #[inline]
    pub fn from_ui(ui: &egui::Ui) -> Self {
        if ui.visuals().dark_mode {
            Self::DARK
        } else {
            Self::LIGHT
        }
    }

    /// Obtiene la paleta correspondiente al indicador `light_mode`.
    #[inline]
    pub const fn from_light_mode(light_mode: bool) -> Self {
        if light_mode { Self::LIGHT } else { Self::DARK }
    }
}

/// Registra la tipografía nativa `Segoe UI` de Windows en egui para paridad tipográfica exacta con WPF.
pub fn install_windows_segoe_ui_font(ctx: &egui::Context) {
    let font_path = windows_system_dir().join("Fonts").join("segoeui.ttf");
    let Ok(bytes) = std::fs::read(&font_path) else {
        return;
    };
    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert("segoe_ui".to_owned(), FontData::from_owned(bytes).into());
    if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
        prop.insert(0, "segoe_ui".to_owned());
    }
    ctx.set_fonts(fonts);
}

/// Dibuja un `GroupBox` exacto estilo WPF con el título incrustado interrumpiendo el borde superior `#26324A`.
pub fn draw_group_box(ui: &mut egui::Ui, title: &str, add_body: impl FnOnce(&mut egui::Ui)) {
    let pal = UiPalette::from_ui(ui);
    let galley = ui.painter().layout_no_wrap(
        title.to_string(),
        egui::FontId::proportional(12.0),
        pal.text,
    );
    let title_w = galley.size().x;
    let title_h = galley.size().y;

    ui.add_space(7.0);
    let frame_resp = egui::Frame::new()
        .fill(pal.bg)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin {
            left: 10,
            right: 10,
            top: 12,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.set_width((ui.available_width()).max(180.0));
            ui.spacing_mut().item_spacing.y = 5.0;
            add_body(ui);
        });

    let top_y = frame_resp.response.rect.top();
    let title_x = frame_resp.response.rect.left() + 10.0;
    let mask_rect = Rect::from_min_size(
        Pos2::new(title_x - 4.0, top_y - title_h * 0.5 - 1.0),
        Vec2::new(title_w + 8.0, title_h + 2.0),
    );
    let p = ui.painter();
    p.rect_filled(mask_rect, CornerRadius::ZERO, pal.bg);
    p.galley(
        Pos2::new(title_x, top_y - title_h * 0.5),
        galley,
        pal.text,
    );
}

/// Parsea un entero sin signo y lo acota al rango `[min, max]`, devolviendo `None` si no es numérico.
fn parse_clamped_u16(raw: &str, min: u16, max: u16) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = trimmed.parse::<u32>().ok()?;
    let lo = u32::from(min.min(max));
    let hi = u32::from(min.max(max));
    Some(parsed.clamp(lo, hi) as u16)
}

/// Control numérico compacto estilo `IntegerUpDown` de WPF (`[ valor ][ ▲/▼ ]`).
/// Mantiene un borrador temporal en `ui.data_mut()` mientras tiene foco para permitir borrar y
/// escribir números multi-dígito sin clipear por tecla; confirma al perder foco o pulsar Enter.
pub fn wpf_int_updown(ui: &mut egui::Ui, value: &mut u16, min: u16, max: u16, enabled: bool) -> bool {
    let pal = UiPalette::from_ui(ui);
    let mut changed = false;
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            {
                let visuals = ui.visuals_mut();
                visuals.extreme_bg_color = pal.input_bg;
                visuals.text_edit_bg_color = Some(pal.input_bg);
                visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
                visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border);
                visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.secondary_hover);
                visuals.selection.stroke = Stroke::new(1.0, pal.secondary_hover);
                visuals.widgets.inactive.corner_radius = CornerRadius::ZERO;
                visuals.widgets.hovered.corner_radius = CornerRadius::ZERO;
                visuals.widgets.active.corner_radius = CornerRadius::ZERO;
            }
            let buf_id = ui.scope_id().with("wpf_int_updown_buf");
            let mut text = if enabled {
                ui.data(|d| d.get_temp::<String>(buf_id))
                    .unwrap_or_else(|| value.to_string())
            } else {
                value.to_string()
            };

            let resp = ui.add_sized(
                Vec2::new(54.0, 20.0),
                egui::TextEdit::singleline(&mut text)
                    .align(egui::Align2::RIGHT_CENTER)
                    .font(egui::FontId::proportional(12.0))
                    .text_color(if enabled { pal.text } else { pal.disabled_text })
                    .background_color(pal.input_bg)
                    .margin(egui::Margin::symmetric(4, 2))
                    .interactive(enabled),
            );

            let esc_pressed = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let enter_pressed = ui.input(|i| i.key_pressed(egui::Key::Enter));

            if enabled && (resp.lost_focus() || resp.has_focus()) && esc_pressed {
                ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                if resp.has_focus() {
                    resp.surrender_focus();
                }
            } else if enabled && (resp.lost_focus() || (resp.has_focus() && enter_pressed)) {
                if let Some(clamped) = parse_clamped_u16(&text, min, max)
                    && clamped != *value
                {
                    *value = clamped;
                    changed = true;
                }
                ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                if resp.has_focus() && enter_pressed {
                    resp.surrender_focus();
                }
            } else if enabled && resp.has_focus() {
                ui.data_mut(|d| d.insert_temp(buf_id, text));
            } else if ui.data(|d| d.get_temp::<String>(buf_id).is_some()) {
                ui.data_mut(|d| d.remove_temp::<String>(buf_id));
            }

            let sense = if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            };
            let (stepper_rect, _) = ui.allocate_exact_size(Vec2::new(15.0, 20.0), egui::Sense::hover());
            let up_rect = Rect::from_min_size(stepper_rect.min, Vec2::new(15.0, 10.0));
            let down_rect = Rect::from_min_size(
                Pos2::new(stepper_rect.min.x, stepper_rect.min.y + 10.0),
                Vec2::new(15.0, 10.0),
            );

            let up_resp = ui.interact(up_rect, ui.scope_id().with("wpf_updown_up"), sense);
            let down_resp = ui.interact(down_rect, ui.scope_id().with("wpf_updown_dn"), sense);

            let draw_half = |painter: &egui::Painter, rect: Rect, hovered: bool, is_up: bool| {
                let bg = if !enabled {
                    pal.stepper_disabled_bg
                } else if hovered {
                    pal.secondary_hover
                } else {
                    pal.stepper_bg
                };
                let arrow_col = if enabled { pal.text } else { pal.disabled_text };
                painter.rect_filled(rect, CornerRadius::ZERO, bg);
                painter.rect_stroke(
                    rect,
                    CornerRadius::ZERO,
                    Stroke::new(1.0, pal.border),
                    egui::StrokeKind::Inside,
                );
                let cx = rect.center().x;
                let cy = rect.center().y;
                let pts = if is_up {
                    vec![
                        Pos2::new(cx, cy - 2.3),
                        Pos2::new(cx - 3.2, cy + 2.0),
                        Pos2::new(cx + 3.2, cy + 2.0),
                    ]
                } else {
                    vec![
                        Pos2::new(cx - 3.2, cy - 2.0),
                        Pos2::new(cx + 3.2, cy - 2.0),
                        Pos2::new(cx, cy + 2.3),
                    ]
                };
                painter.add(egui::Shape::convex_polygon(pts, arrow_col, Stroke::NONE));
            };

            let p = ui.painter();
            draw_half(p, up_rect, up_resp.hovered(), true);
            draw_half(p, down_rect, down_resp.hovered(), false);

            if enabled && up_resp.clicked() && *value < max {
                *value = value.saturating_add(1).min(max);
                ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                changed = true;
            }
            if enabled && down_resp.clicked() && *value > min {
                *value = value.saturating_sub(1).max(min);
                ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                changed = true;
            }
        });
    });
    changed
}

/// Formatea un `f32` con coma decimal española (`0,08`, `1,00`, `135,0`), normalizando `-0,0` y valores no finitos.
#[allow(dead_code)]
fn format_es_decimal(value: f32, decimals: usize) -> String {
    let safe = if value.is_finite() { value } else { 0.0 };
    let prec = decimals.min(6);
    let factor = 10_f64.powi(prec as i32);
    let rounded = (f64::from(safe) * factor).round() / factor;
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{normalized:.prec$}").replace('.', ",")
}

/// Parsea un decimal aceptando coma `,` o punto `.`, rechaza `NaN`/`inf` y acota al rango `[min, max]`.
#[allow(dead_code)]
fn parse_clamped_f32(raw: &str, min: f32, max: f32) -> Option<f32> {
    if !min.is_finite() || !max.is_finite() {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.replace(',', ".");
    let parsed = normalized.parse::<f32>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    let lo = min.min(max);
    let hi = min.max(max);
    let clamped = parsed.clamp(lo, hi);
    Some(if clamped == 0.0 { 0.0 } else { clamped })
}

/// Incrementa o decrementa un `f32` en doble precisión para evitar deriva binaria y lo acota a `[min, max]`.
#[allow(dead_code)]
fn step_clamped_f32(current: f32, delta: f32, min: f32, max: f32, decimals: usize) -> Option<f32> {
    if !min.is_finite() || !max.is_finite() || !delta.is_finite() {
        return None;
    }
    let lo = min.min(max);
    let hi = min.max(max);
    let base = if current.is_finite() { current } else { lo };
    let prec = (decimals + 2).min(6);
    let factor = 10_f64.powi(prec as i32);
    let stepped = f64::from(base) + f64::from(delta);
    let rounded = (stepped * factor).round() / factor;
    let clamped = (rounded.clamp(f64::from(lo), f64::from(hi)) as f32).clamp(lo, hi);
    Some(if clamped == 0.0 { 0.0 } else { clamped })
}

/// Parsea un entero con signo y lo acota al rango `[min, max]`, devolviendo `None` si no es numérico.
#[allow(dead_code)]
fn parse_clamped_i16(raw: &str, min: i16, max: i16) -> Option<i16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = trimmed.parse::<i64>().ok()?;
    let lo = i64::from(min.min(max));
    let hi = i64::from(min.max(max));
    Some(parsed.clamp(lo, hi) as i16)
}

/// Incrementa o decrementa un `i16` con saturación y acotado a `[min, max]`.
#[allow(dead_code)]
fn step_clamped_i16(current: i16, delta: i32, min: i16, max: i16) -> i16 {
    let lo = i32::from(min.min(max));
    let hi = i32::from(min.max(max));
    i32::from(current).saturating_add(delta).clamp(lo, hi) as i16
}

/// Dibuja el stepper vectorial `▲/▼` de `15×20 px` estilo `ButtonSpinner` de `DarkTheme.xaml`.
#[allow(dead_code)]
fn draw_updown_stepper(ui: &mut egui::Ui, base_id: egui::Id, enabled: bool) -> (bool, bool) {
    let pal = UiPalette::from_ui(ui);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (stepper_rect, _) = ui.allocate_exact_size(Vec2::new(15.0, 20.0), egui::Sense::hover());
    let up_rect = Rect::from_min_size(stepper_rect.min, Vec2::new(15.0, 10.0));
    let down_rect = Rect::from_min_size(
        Pos2::new(stepper_rect.min.x, stepper_rect.min.y + 10.0),
        Vec2::new(15.0, 10.0),
    );

    let mut up_resp = ui.interact(up_rect, base_id.with("up"), sense);
    let mut down_resp = ui.interact(down_rect, base_id.with("dn"), sense);
    if enabled {
        up_resp = up_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        down_resp = down_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }

    let draw_half = |painter: &egui::Painter, rect: Rect, hovered: bool, pressed: bool, is_up: bool| {
        let (bg, border) = if !enabled {
            (pal.stepper_disabled_bg, pal.border)
        } else if pressed {
            (pal.accent, pal.secondary_hover)
        } else if hovered {
            (pal.secondary_hover, pal.accent)
        } else {
            (pal.stepper_bg, pal.border)
        };
        let arrow_col = if !enabled {
            pal.disabled_text
        } else if pressed {
            Color32::WHITE
        } else {
            pal.text
        };
        painter.rect_filled(rect, CornerRadius::ZERO, bg);
        painter.rect_stroke(
            rect,
            CornerRadius::ZERO,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        let cx = rect.center().x;
        let cy = rect.center().y;
        let pts = if is_up {
            vec![
                Pos2::new(cx, cy - 2.3),
                Pos2::new(cx - 3.2, cy + 2.0),
                Pos2::new(cx + 3.2, cy + 2.0),
            ]
        } else {
            vec![
                Pos2::new(cx - 3.2, cy - 2.0),
                Pos2::new(cx + 3.2, cy - 2.0),
                Pos2::new(cx, cy + 2.3),
            ]
        };
        painter.add(egui::Shape::convex_polygon(pts, arrow_col, Stroke::NONE));
    };

    let p = ui.painter();
    draw_half(
        p,
        up_rect,
        up_resp.hovered(),
        up_resp.is_pointer_button_down_on(),
        true,
    );
    draw_half(
        p,
        down_rect,
        down_resp.hovered(),
        down_resp.is_pointer_button_down_on(),
        false,
    );

    (enabled && up_resp.clicked(), enabled && down_resp.clicked())
}

/// Convierte cualquier `id_salt: impl Hash` a un `u64` compatible con `egui::AsIdSalt` sin exigir `Debug`.
#[allow(dead_code)]
fn hash_id_salt(id_salt: impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id_salt.hash(&mut hasher);
    hasher.finish()
}

/// Control decimal estilo `DoubleUpDown` de `ProfileEditor.xaml` (`[        0,08 ][▲/▼]`).
/// Muestra coma decimal española alineada a la derecha, conserva borrador temporal en foco
/// (aceptando `,` y `.`), valida `is_finite()`, acota a `[min, max]` y confirma en Enter/pérdida de foco.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn wpf_double_updown(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    value: &mut f32,
    min: f32,
    max: f32,
    step: f32,
    decimals: usize,
    width: f32,
    enabled: bool,
) -> bool {
    let mut changed = false;
    let salt_key = hash_id_salt(id_salt);
    ui.push_id(salt_key, |ui| {
        let base_id = ui.scope_id();
        let edit_id = base_id.with("edit");
        let buf_id = base_id.with("buf");

        ui.horizontal(|ui| {
            let pal = UiPalette::from_ui(ui);
            ui.spacing_mut().item_spacing.x = 0.0;
            {
                let visuals = ui.visuals_mut();
                visuals.extreme_bg_color = pal.input_bg;
                visuals.text_edit_bg_color = Some(pal.input_bg);
                visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
                visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border);
                visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.secondary_hover);
                visuals.selection.stroke = Stroke::new(1.0, pal.secondary_hover);
                visuals.widgets.inactive.corner_radius = CornerRadius::ZERO;
                visuals.widgets.hovered.corner_radius = CornerRadius::ZERO;
                visuals.widgets.active.corner_radius = CornerRadius::ZERO;
            }

            let mut text = if enabled {
                ui.data(|d| d.get_temp::<String>(buf_id))
                    .unwrap_or_else(|| format_es_decimal(*value, decimals))
            } else {
                format_es_decimal(*value, decimals)
            };

            let text_w = (width - 15.0).max(28.0);
            let resp = ui.add_sized(
                Vec2::new(text_w, 20.0),
                egui::TextEdit::singleline(&mut text)
                    .id(edit_id)
                    .align(egui::Align2::RIGHT_CENTER)
                    .font(egui::FontId::proportional(12.0))
                    .text_color(if enabled { pal.text } else { pal.disabled_text })
                    .background_color(pal.input_bg)
                    .margin(egui::Margin::symmetric(4, 2))
                    .interactive(enabled),
            );

            if enabled {
                let esc_pressed = ui.input(|i| i.key_pressed(egui::Key::Escape));
                let enter_pressed = ui.input(|i| i.key_pressed(egui::Key::Enter));

                if (resp.lost_focus() || resp.has_focus()) && esc_pressed {
                    ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                    if resp.has_focus() {
                        resp.surrender_focus();
                    }
                } else if resp.lost_focus() || (resp.has_focus() && enter_pressed) {
                    if let Some(clamped) = parse_clamped_f32(&text, min, max)
                        && (!value.is_finite() || (clamped - *value).abs() > 1e-7)
                    {
                        *value = clamped;
                        changed = true;
                    }
                    ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                    if resp.has_focus() && enter_pressed {
                        resp.surrender_focus();
                    }
                } else if resp.has_focus() {
                    ui.data_mut(|d| d.insert_temp(buf_id, text));
                } else if ui.data(|d| d.get_temp::<String>(buf_id).is_some()) {
                    ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                }
            } else if ui.data(|d| d.get_temp::<String>(buf_id).is_some()) {
                ui.data_mut(|d| d.remove_temp::<String>(buf_id));
            }

            let (up_clicked, down_clicked) = draw_updown_stepper(ui, base_id, enabled);
            let safe_step = if step.is_finite() && step > 0.0 {
                step
            } else {
                0.0
            };
            if up_clicked
                && safe_step > 0.0
                && let Some(next) = step_clamped_f32(*value, safe_step, min, max, decimals)
                && (!value.is_finite() || (next - *value).abs() > 1e-7)
            {
                *value = next;
                ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                changed = true;
            }
            if down_clicked
                && safe_step > 0.0
                && let Some(next) = step_clamped_f32(*value, -safe_step, min, max, decimals)
                && (!value.is_finite() || (next - *value).abs() > 1e-7)
            {
                *value = next;
                ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                changed = true;
            }
        });
    });
    changed
}

/// Control entero con signo estilo `IntegerUpDown` de `ProfileEditor.xaml` (`[      -45 ][▲/▼]`).
/// Mantiene borrador temporal en foco para permitir escribir negativos o vaciar el campo sin clipear.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn wpf_i16_updown(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    value: &mut i16,
    min: i16,
    max: i16,
    step: i16,
    width: f32,
    enabled: bool,
) -> bool {
    let mut changed = false;
    let salt_key = hash_id_salt(id_salt);
    ui.push_id(salt_key, |ui| {
        let base_id = ui.scope_id();
        let edit_id = base_id.with("edit");
        let buf_id = base_id.with("buf");

        ui.horizontal(|ui| {
            let pal = UiPalette::from_ui(ui);
            ui.spacing_mut().item_spacing.x = 0.0;
            {
                let visuals = ui.visuals_mut();
                visuals.extreme_bg_color = pal.input_bg;
                visuals.text_edit_bg_color = Some(pal.input_bg);
                visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
                visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border);
                visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.secondary_hover);
                visuals.selection.stroke = Stroke::new(1.0, pal.secondary_hover);
                visuals.widgets.inactive.corner_radius = CornerRadius::ZERO;
                visuals.widgets.hovered.corner_radius = CornerRadius::ZERO;
                visuals.widgets.active.corner_radius = CornerRadius::ZERO;
            }

            let mut text = if enabled {
                ui.data(|d| d.get_temp::<String>(buf_id))
                    .unwrap_or_else(|| value.to_string())
            } else {
                value.to_string()
            };

            let text_w = (width - 15.0).max(28.0);
            let resp = ui.add_sized(
                Vec2::new(text_w, 20.0),
                egui::TextEdit::singleline(&mut text)
                    .id(edit_id)
                    .align(egui::Align2::RIGHT_CENTER)
                    .font(egui::FontId::proportional(12.0))
                    .text_color(if enabled { pal.text } else { pal.disabled_text })
                    .background_color(pal.input_bg)
                    .margin(egui::Margin::symmetric(4, 2))
                    .interactive(enabled),
            );

            if enabled {
                let esc_pressed = ui.input(|i| i.key_pressed(egui::Key::Escape));
                let enter_pressed = ui.input(|i| i.key_pressed(egui::Key::Enter));

                if (resp.lost_focus() || resp.has_focus()) && esc_pressed {
                    ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                    if resp.has_focus() {
                        resp.surrender_focus();
                    }
                } else if resp.lost_focus() || (resp.has_focus() && enter_pressed) {
                    if let Some(clamped) = parse_clamped_i16(&text, min, max)
                        && clamped != *value
                    {
                        *value = clamped;
                        changed = true;
                    }
                    ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                    if resp.has_focus() && enter_pressed {
                        resp.surrender_focus();
                    }
                } else if resp.has_focus() {
                    ui.data_mut(|d| d.insert_temp(buf_id, text));
                } else if ui.data(|d| d.get_temp::<String>(buf_id).is_some()) {
                    ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                }
            } else if ui.data(|d| d.get_temp::<String>(buf_id).is_some()) {
                ui.data_mut(|d| d.remove_temp::<String>(buf_id));
            }

            let (up_clicked, down_clicked) = draw_updown_stepper(ui, base_id, enabled);
            let safe_step = i32::from(step).max(0);
            if up_clicked && safe_step > 0 {
                let next = step_clamped_i16(*value, safe_step, min, max);
                if next != *value {
                    *value = next;
                    ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                    changed = true;
                }
            }
            if down_clicked && safe_step > 0 {
                let next = step_clamped_i16(*value, -safe_step, min, max);
                if next != *value {
                    *value = next;
                    ui.data_mut(|d| d.remove_temp::<String>(buf_id));
                    changed = true;
                }
            }
        });
    });
    changed
}

/// Dibuja una barra de sub-pestañas estilo `TabControlStyle` de `DarkTheme.xaml` / `ProfileEditor.xaml`.
/// Pestaña activa sólida `#0891B2`, hover `#1C3A5E`, texto `DISABLED_TEXT` si `enabled == false`,
/// y línea inferior horizontal `#0891B2` de `2 px` ocupando todo el ancho disponible.
#[allow(dead_code)]
pub fn draw_subtab_strip<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    active: &mut T,
    tabs: &[(T, &str, bool)],
) {
    let pal = UiPalette::from_ui(ui);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let row_resp = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for &(tab, label, enabled) in tabs {
                let selected = *active == tab;
                let text_col = if selected {
                    Color32::WHITE
                } else if enabled {
                    pal.text
                } else {
                    pal.disabled_text
                };
                let galley = ui.painter().layout_no_wrap(
                    label.to_string(),
                    egui::FontId::proportional(12.0),
                    text_col,
                );
                let size = Vec2::new((galley.size().x + 16.0).max(46.0), 23.0);
                let sense = if enabled {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                };
                let (rect, resp) = ui.allocate_exact_size(size, sense);

                if selected {
                    ui.painter().rect_filled(rect, CornerRadius::ZERO, pal.accent);
                } else if enabled && resp.hovered() {
                    ui.painter()
                        .rect_filled(rect, CornerRadius::ZERO, pal.secondary_hover);
                }

                let text_pos = Pos2::new(
                    rect.center().x - galley.size().x * 0.5,
                    rect.center().y - galley.size().y * 0.5,
                );
                ui.painter().galley(text_pos, galley, text_col);

                if enabled && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    *active = tab;
                }
            }
        });

        let bar_w = ui
            .available_width()
            .max(row_resp.response.rect.width())
            .max(1.0);
        let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 2.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(bar_rect, CornerRadius::ZERO, ACCENT_CYAN);
    });
}

/// Botón rectangular plano estilo `ButtonStyle` de `DarkTheme.xaml` (`fill = BG_DARK`, borde `1 px #26324A`, sin redondeo).
#[allow(dead_code)]
pub fn draw_wpf_button(
    ui: &mut egui::Ui,
    label: &str,
    min_size: Vec2,
    enabled: bool,
) -> egui::Response {
    let pal = UiPalette::from_ui(ui);
    let galley_measure = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(12.0),
        pal.text,
    );
    let size = Vec2::new(
        (galley_measure.size().x + 16.0).max(min_size.x),
        (galley_measure.size().y + 6.0).max(min_size.y),
    );
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);

    let (fill, border, text_col) = if !enabled {
        (pal.bg, pal.border, pal.disabled_text)
    } else if resp.is_pointer_button_down_on() {
        (pal.accent, pal.secondary_hover, Color32::WHITE)
    } else if resp.hovered() {
        (pal.secondary_hover, pal.accent, pal.text)
    } else {
        (pal.bg, pal.border, pal.text)
    };

    let p = ui.painter();
    let galley = p.layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(12.0),
        text_col,
    );
    p.rect_filled(rect, CornerRadius::ZERO, fill);
    p.rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let text_pos = Pos2::new(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    p.galley(text_pos, galley, text_col);

    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Reserva una celda de tabla de tamaño estrictamente fijo (`size`) con recorte limpio (`clip_rect`)
/// para que el cursor del layout avance siempre la anchura exacta y ningún texto desborde columnas vecinas.
pub fn draw_fixed_cell(
    ui: &mut egui::Ui,
    size: Vec2,
    layout: egui::Layout,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> Rect {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    add_contents(&mut child);
    rect
}

/// Resultado de interacción de un `SplitButton` estilo WPF (`[ Texto | ▼ ]`).
pub struct SplitButtonOutcome {
    pub primary_clicked: bool,
    pub dropdown_clicked: bool,
    pub rect: Rect,
}

/// Botón dividido estilo `xctk:SplitButton` de `DarkTheme.xaml` (`[ Editar | ▼ ]` con fondo `#0B101A` y borde `#26324A`).
pub fn draw_wpf_split_button(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    size: Vec2,
    dropdown_open: bool,
) -> SplitButtonOutcome {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let arrow_w = 18.0_f32.min(size.x * 0.35);
    let main_rect = Rect::from_min_max(rect.min, Pos2::new(rect.max.x - arrow_w, rect.max.y));
    let drop_rect = Rect::from_min_max(Pos2::new(main_rect.max.x, rect.min.y), rect.max);

    let base_id = ui.make_persistent_id(hash_id_salt(id_salt));
    let main_resp = ui
        .interact(main_rect, base_id.with("main"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let drop_resp = ui
        .interact(drop_rect, base_id.with("drop"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);

    let pal = UiPalette::from_ui(ui);
    let main_down = main_resp.is_pointer_button_down_on();
    let drop_down = drop_resp.is_pointer_button_down_on();
    let main_bg = if main_down {
        pal.accent
    } else if main_resp.hovered() {
        pal.secondary_hover
    } else {
        pal.input_bg
    };
    let drop_bg = if drop_down {
        pal.accent
    } else if dropdown_open || drop_resp.hovered() {
        pal.secondary_hover
    } else {
        pal.input_bg
    };
    let main_fg = if main_down { Color32::WHITE } else { pal.text };
    let drop_fg = if drop_down { Color32::WHITE } else { pal.text };

    let p = ui.painter();
    p.rect_filled(main_rect, CornerRadius::ZERO, main_bg);
    p.rect_filled(drop_rect, CornerRadius::ZERO, drop_bg);
    p.rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, pal.border),
        egui::StrokeKind::Inside,
    );
    p.line_segment(
        [
            Pos2::new(main_rect.max.x, rect.min.y + 1.0),
            Pos2::new(main_rect.max.x, rect.max.y - 1.0),
        ],
        Stroke::new(1.0, pal.border),
    );

    let galley = p.layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(12.0),
        main_fg,
    );
    p.galley(
        Pos2::new(
            main_rect.center().x - galley.size().x * 0.5,
            main_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        main_fg,
    );

    let cx = drop_rect.center().x;
    let cy = drop_rect.center().y;
    let tri = vec![
        Pos2::new(cx - 3.5, cy - 1.8),
        Pos2::new(cx + 3.5, cy - 1.8),
        Pos2::new(cx, cy + 2.4),
    ];
    p.add(egui::Shape::convex_polygon(tri, drop_fg, Stroke::NONE));

    SplitButtonOutcome {
        primary_clicked: main_resp.clicked(),
        dropdown_clicked: drop_resp.clicked(),
        rect,
    }
}

/// Botón plano de barra de herramientas idéntico al `ToolBar` de WPF (icono PNG 16×16 + texto sin borde).
pub fn flat_toolbar_button(
    ui: &mut egui::Ui,
    icon: &TextureHandle,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let pal = UiPalette::from_ui(ui);
    let text_col = if enabled { pal.text } else { pal.disabled_text };
    let tint = if enabled {
        if pal.dark { Color32::WHITE } else { pal.text }
    } else if pal.dark {
        Color32::from_rgba_unmultiplied(150, 160, 175, 130)
    } else {
        Color32::from_rgba_unmultiplied(110, 120, 135, 130)
    };

    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };

    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(12.0),
        text_col,
    );
    let width = 16.0 + 4.0 + galley.size().x + 10.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 24.0), sense);

    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(2), pal.secondary_hover);
    }

    let img_rect = Rect::from_min_size(
        Pos2::new(rect.min.x + 4.0, rect.center().y - 8.0),
        Vec2::new(16.0, 16.0),
    );
    ui.painter().image(
        icon.id(),
        img_rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        tint,
    );

    let txt_pos = Pos2::new(img_rect.max.x + 4.0, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(txt_pos, galley, text_col);

    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Enlace subrayado en cyan (`AccentColor`) igual a `Atajos/Acerca de` y `Utilidades`.
pub fn cyan_link_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let rich = egui::RichText::new(text)
        .size(12.0)
        .color(ACCENT_CYAN)
        .underline();
    ui.add(egui::Button::new(rich).frame(false))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Dibuja un icono PNG centrado (`18×18`) con tooltip y soporte de clic/menú contextual.
pub fn draw_png_icon(
    ui: &mut egui::Ui,
    tex: &TextureHandle,
    size: f32,
    tooltip: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::click());
    ui.painter().image(
        tex.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    resp.on_hover_text(tooltip)
}

/// Dibuja el medidor visual vectorial de batería idéntico a ApexPad `v1.0.2`.
pub fn draw_battery_meter(ui: &mut egui::Ui, c: &ControllerSnapshot) {
    let pal = UiPalette::from_ui(ui);
    let level = c.battery.min(100);
    let fill_col = if level <= 20 {
        BAT_RED
    } else if level <= 50 {
        BAT_AMBER
    } else {
        BAT_GREEN
    };
    let status = if c.charging {
        if level >= 100 { "Carga completa" } else { "Cargando" }
    } else if level <= 20 {
        "Batería baja"
    } else {
        "En batería"
    };
    let tooltip = format!("{level}% — {status} ({})", c.connection.label());

    let resp = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(29.0, 13.0), egui::Sense::hover());
        let body = Rect::from_min_size(rect.min, Vec2::new(26.0, 13.0));
        let tip = Rect::from_min_size(
            Pos2::new(body.max.x + 0.5, body.center().y - 3.0),
            Vec2::new(2.5, 6.0),
        );
        let painter = ui.painter();
        painter.rect_filled(
            body,
            CornerRadius::same(2),
            Color32::from_rgba_unmultiplied(128, 128, 128, 38),
        );
        painter.rect_stroke(
            body,
            CornerRadius::same(2),
            Stroke::new(1.0, pal.text),
            egui::StrokeKind::Inside,
        );
        painter.rect_filled(tip, CornerRadius::same(1), pal.text);

        if level > 0 {
            let max_inner = 20.0;
            let w = ((level as f32 / 100.0) * max_inner).max(2.0);
            let inner = Rect::from_min_size(
                Pos2::new(body.min.x + 3.0, body.min.y + 3.0),
                Vec2::new(w, 7.0),
            );
            painter.rect_filled(inner, CornerRadius::same(1), fill_col);
        }

        if c.charging {
            let (bolt_rect, _) = ui.allocate_exact_size(Vec2::new(8.0, 12.0), egui::Sense::hover());
            let x = bolt_rect.min.x;
            let y = bolt_rect.min.y;
            let upper = vec![
                Pos2::new(x + 4.8, y + 0.5),
                Pos2::new(x + 0.6, y + 6.5),
                Pos2::new(x + 4.5, y + 6.5),
            ];
            let lower = vec![
                Pos2::new(x + 3.2, y + 5.2),
                Pos2::new(x + 7.4, y + 5.2),
                Pos2::new(x + 2.8, y + 11.5),
            ];
            let bolt_painter = ui.painter();
            bolt_painter.add(egui::Shape::convex_polygon(upper, BAT_AMBER, Stroke::NONE));
            bolt_painter.add(egui::Shape::convex_polygon(lower, BAT_AMBER, Stroke::NONE));
        }

        let txt_col = if level <= 20 && !c.charging {
            BAT_RED
        } else {
            pal.text
        };
        ui.label(
            egui::RichText::new(format!("{level}%"))
                .color(txt_col)
                .size(12.0)
                .strong(),
        );
    });
    resp.response.on_hover_text(tooltip);
}

/// Abre un diálogo nativo de Windows para importar un perfil (`.toml` o `.xml` de DS4Windows/ApexPad).
/// Activa `OFN_NOCHANGEDIR` para preservar el directorio de trabajo del proceso UI.
pub fn pick_open_profile_dialog(hwnd_owner: *mut c_void) -> Option<PathBuf> {
    let mut file_buf = vec![0u16; 1024];
    let filter: Vec<u16> =
        "Perfiles ApexPad (*.toml;*.xml)\0*.toml;*.xml\0Perfiles TOML (*.toml)\0*.toml\0Perfiles XML (*.xml)\0*.xml\0Todos (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd_owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;

    let ok = unsafe { GetOpenFileNameW(&mut ofn) != 0 };
    if !ok {
        return None;
    }
    let nul = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..nul])))
}

/// Abre un diálogo nativo de Windows para exportar un perfil `.toml` preservando el directorio actual.
pub fn pick_save_toml_dialog(hwnd_owner: *mut c_void, default_name: &str) -> Option<PathBuf> {
    let mut file_buf = vec![0u16; 1024];
    let init = to_wide_null(&format!("{default_name}.toml"));
    let copy_len = init.len().min(file_buf.len() - 1);
    file_buf[..copy_len].copy_from_slice(&init[..copy_len]);

    let filter: Vec<u16> = "Perfiles ApexPad (*.toml)\0*.toml\0\0"
        .encode_utf16()
        .collect();
    let def_ext = to_wide_null("toml");

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd_owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrDefExt = def_ext.as_ptr();
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;

    let ok = unsafe { GetSaveFileNameW(&mut ofn) != 0 };
    if !ok {
        return None;
    }
    let nul = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..nul])))
}

/// Abre un diálogo nativo de Windows para seleccionar un ejecutable `.exe` en `Perfiles automáticos`.
/// Activa `OFN_NOCHANGEDIR` para preservar el directorio de trabajo del proceso UI.
pub fn pick_open_exe_dialog(hwnd_owner: *mut c_void) -> Option<PathBuf> {
    let mut file_buf = vec![0u16; 1024];
    let filter: Vec<u16> = "Aplicaciones (*.exe)\0*.exe\0Todos (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd_owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;

    let ok = unsafe { GetOpenFileNameW(&mut ofn) != 0 };
    if !ok {
        return None;
    }
    let nul = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..nul])))
}

/// Abre un diálogo nativo de Windows para exportar el registro a un archivo `.txt` preservando el directorio actual.
pub fn pick_save_log_dialog(hwnd_owner: *mut c_void) -> Option<PathBuf> {
    let mut file_buf = vec![0u16; 1024];
    let init = to_wide_null("apexpad_log.txt");
    let copy_len = init.len().min(file_buf.len() - 1);
    file_buf[..copy_len].copy_from_slice(&init[..copy_len]);

    let filter: Vec<u16> = "Archivos de texto (*.txt)\0*.txt\0Todos (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let def_ext = to_wide_null("txt");

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd_owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrDefExt = def_ext.as_ptr();
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;

    let ok = unsafe { GetSaveFileNameW(&mut ofn) != 0 };
    if !ok {
        return None;
    }
    let nul = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..nul])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_clamped_u16_handles_multidigit_overflow_and_invalid_inputs() {
        assert_eq!(parse_clamped_u16("250", 10, 500), Some(250));
        assert_eq!(parse_clamped_u16(" 2 ", 10, 500), Some(10));
        assert_eq!(parse_clamped_u16("99999", 10, 500), Some(500));
        assert_eq!(parse_clamped_u16("0", 1, 65535), Some(1));
        assert_eq!(parse_clamped_u16("", 10, 500), None);
        assert_eq!(parse_clamped_u16("abc", 10, 500), None);
        assert_eq!(parse_clamped_u16("-5", 10, 500), None);
    }

    #[test]
    fn format_es_decimal_uses_spanish_comma_and_handles_edge_values() {
        assert_eq!(format_es_decimal(0.08, 2), "0,08");
        assert_eq!(format_es_decimal(1.0, 2), "1,00");
        assert_eq!(format_es_decimal(135.0, 1), "135,0");
        assert_eq!(format_es_decimal(-0.0, 2), "0,00");
        assert_eq!(format_es_decimal(-0.0001, 2), "0,00");
        assert_eq!(format_es_decimal(f32::NAN, 2), "0,00");
        assert_eq!(format_es_decimal(f32::INFINITY, 1), "0,0");
    }

    #[test]
    fn parse_clamped_f32_accepts_comma_and_dot_and_rejects_non_finite() {
        assert_eq!(parse_clamped_f32("0,08", 0.0, 1.0), Some(0.08));
        assert_eq!(parse_clamped_f32("0.08", 0.0, 1.0), Some(0.08));
        assert_eq!(parse_clamped_f32(" 135,0 ", 0.0, 360.0), Some(135.0));
        assert_eq!(parse_clamped_f32(",5", 0.0, 1.0), Some(0.5));
        assert_eq!(parse_clamped_f32("-2,5", 0.0, 1.0), Some(0.0));
        assert_eq!(parse_clamped_f32("99,9", 0.0, 1.0), Some(1.0));
        assert_eq!(parse_clamped_f32("0,5", 1.0, 0.0), Some(0.5));
        assert_eq!(parse_clamped_f32("-0,0", -1.0, 1.0), Some(0.0));
        assert_eq!(parse_clamped_f32("NaN", 0.0, 1.0), None);
        assert_eq!(parse_clamped_f32("nan", 0.0, 1.0), None);
        assert_eq!(parse_clamped_f32("inf", 0.0, 1.0), None);
        assert_eq!(parse_clamped_f32("-inf", 0.0, 1.0), None);
        assert_eq!(parse_clamped_f32("Infinity", 0.0, 1.0), None);
        assert_eq!(parse_clamped_f32("1e999", 0.0, 1.0), None);
        assert_eq!(parse_clamped_f32("1,2,3", 0.0, 10.0), None);
        assert_eq!(parse_clamped_f32("", 0.0, 1.0), None);
        assert_eq!(parse_clamped_f32("abc", 0.0, 1.0), None);
        assert_eq!(parse_clamped_f32("0,5", f32::NAN, 1.0), None);
        assert_eq!(parse_clamped_f32("0,5", 0.0, f32::INFINITY), None);
    }

    #[test]
    fn step_clamped_f32_avoids_drift_and_clamps_bounds() {
        assert_eq!(step_clamped_f32(0.08, 0.01, 0.0, 1.0, 2), Some(0.09));
        assert_eq!(step_clamped_f32(0.1, 0.2, 0.0, 1.0, 2), Some(0.3));
        assert_eq!(step_clamped_f32(0.0, -0.05, 0.0, 1.0, 2), Some(0.0));
        assert_eq!(step_clamped_f32(0.98, 0.1, 0.0, 1.0, 2), Some(1.0));
        assert_eq!(step_clamped_f32(f32::NAN, 0.1, 0.0, 1.0, 2), Some(0.1));
        assert_eq!(step_clamped_f32(0.5, f32::NAN, 0.0, 1.0, 2), None);
    }

    #[test]
    fn parse_and_step_clamped_i16_handle_signs_overflow_and_invalid_inputs() {
        assert_eq!(parse_clamped_i16("0", -180, 180), Some(0));
        assert_eq!(parse_clamped_i16(" -45 ", -180, 180), Some(-45));
        assert_eq!(parse_clamped_i16("135", -180, 180), Some(135));
        assert_eq!(parse_clamped_i16("99999", -180, 180), Some(180));
        assert_eq!(parse_clamped_i16("-99999", -180, 180), Some(-180));
        assert_eq!(parse_clamped_i16("45", 180, -180), Some(45));
        assert_eq!(parse_clamped_i16("", -180, 180), None);
        assert_eq!(parse_clamped_i16("-", -180, 180), None);
        assert_eq!(parse_clamped_i16("12,5", -180, 180), None);
        assert_eq!(parse_clamped_i16("abc", -180, 180), None);

        assert_eq!(step_clamped_i16(0, -45, -180, 180), -45);
        assert_eq!(step_clamped_i16(-170, -25, -180, 180), -180);
        assert_eq!(step_clamped_i16(175, 15, -180, 180), 180);
        assert_eq!(step_clamped_i16(i16::MAX, 10, i16::MIN, i16::MAX), i16::MAX);
        assert_eq!(step_clamped_i16(i16::MIN, -10, i16::MIN, i16::MAX), i16::MIN);
    }

    #[test]
    fn wpf_editor_widgets_render_headless_without_panicking() {
        let ctx = egui::Context::default();
        let mut deadzone = 0.08_f32;
        let mut rotation = -45_i16;
        let mut tab = 0_u8;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            draw_subtab_strip(
                ui,
                &mut tab,
                &[(0, "Controles", true), (1, "Special Actions", true), (2, "Controller Readings", false)],
            );
            assert!(!wpf_double_updown(ui, "dz_en", &mut deadzone, 0.0, 1.0, 0.01, 2, 72.0, true));
            assert!(!wpf_double_updown(ui, "dz_dis", &mut deadzone, 0.0, 1.0, 0.01, 2, 72.0, false));
            assert!(!wpf_i16_updown(ui, "rot_en", &mut rotation, -180, 180, 5, 72.0, true));
            assert!(!wpf_i16_updown(ui, "rot_dis", &mut rotation, -180, 180, 5, 72.0, false));
            let r1 = draw_wpf_button(ui, "Guardar", Vec2::new(70.0, 22.0), true);
            let r2 = draw_wpf_button(ui, "Aplicar", Vec2::new(70.0, 22.0), false);
            assert!(!r1.clicked() && !r2.clicked());
        });
        out.textures_delta.clear();
    }
}
