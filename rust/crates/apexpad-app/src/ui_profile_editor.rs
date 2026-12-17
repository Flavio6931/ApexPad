//! Editor de Perfiles 1:1 con `ProfileEditor.xaml` y `ControllerReadingsControl.xaml` de ApexPad:
//! barra superior, diagrama interactivo del mando con overlays PNG, `Special Actions`,
//! `Controller Readings` en tiempo real y pestañas derechas de ejes, LED, táctil, giroscopio y otros.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use apexpad_core::calibration::{
    ButtonBounceTracker, ControllerCalibration, MAX_BUTTON_DEBOUNCE_OVERRIDE_MS, SnapbackAnalyzer,
    StickSweepTracker, TriggerSweepTracker, normalize_calibration_mac,
};
use apexpad_core::ipc::{ControllerSnapshot, is_button_pressed_in_mask};
use apexpad_core::mapping::{compute_lightbar_color, eval_custom_bezier, parse_bezier_points};
use apexpad_core::profile::{
    DEFAULT_CUSTOM_BEZIER, DeadZoneType, Ds4TriggerOutputMode, DualSenseRumbleMode, GyroEvalCond,
    GyroOutputMode, GyroSteeringWheelAxis, LightbarAlertMode, LightbarChargingMode, LightbarMode,
    OutputCurveKind, ProfileConfig, SpecialAction, SpecialActionKind, StickAxisConfig,
    StickOutputMode, TouchpadActivationMode, TouchpadInvertMode, TouchpadMode, TriggerAxisConfig,
    canonical_profile_stem, is_default_profile_name,
};
use apexpad_core::remap::{
    COMMON_VK_KEYS, ExtendedRemapEntry, GamepadButton, MouseAction, RemapTarget, vk_label,
};
use apexpad_core::state::{OutputTargetKind, RgbColor};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke, TextureHandle, Vec2};

use crate::i18n::{UiLang, tr};
use crate::icon::PadDiagramAtlas;
use crate::ui_widgets::{
    ACCENT_CYAN, BAT_AMBER, BAT_GREEN, BAT_RED, BORDER_DARK, DISABLED_TEXT, SECONDARY_BLUE,
    UiPalette, draw_subtab_strip, draw_wpf_button, pick_open_exe_dialog, pick_save_toml_dialog,
    wpf_double_updown, wpf_i16_updown,
};

const DIM_GRAY: Color32 = Color32::from_rgb(0x69, 0x69, 0x69);
const LIST_SEL_BG: Color32 = Color32::from_rgb(0x46, 0x4D, 0x57);
const LIST_SEL_BORDER: Color32 = Color32::from_rgb(0x9A, 0xA4, 0xB2);
const READINGS_BORDER: Color32 = Color32::from_rgb(0xDC, 0xE2, 0xEC);
const SLIDER_RAIL_LIGHT: Color32 = Color32::from_rgb(0xD4, 0xDA, 0xE4);
const SLIDER_THUMB_FILL: Color32 = Color32::from_rgb(0xF5, 0xF7, 0xFA);
const SLIDER_THUMB_STROKE: Color32 = Color32::from_rgb(0x8C, 0x98, 0xAA);
const PAD_CANVAS_W: f32 = 440.0;
const PAD_CANVAS_H: f32 = 220.0;
/// Proporción nativa de `PadConfig.png` (`528×286`) usada por `<Image Width="440" Height="220" Stretch="Uniform"/>`.
const PAD_BASE_ASPECT: f32 = 528.0 / 286.0;

/// Acciones emitidas por el Editor de Perfiles hacia `ApexClassicUi`.
pub enum EditorAction {
    None,
    SaveAndClose(ProfileConfig),
    Apply(ProfileConfig),
    Cancel,
    TestRumbleMotor { heavy: u8, light: u8 },
    PreviewLightbar(Option<RgbColor>),
    CalibrateGyro,
    CalibrateStickCenter,
    SaveCalibration {
        mac: String,
        calibration: ControllerCalibration,
    },
    ResetCalibration {
        mac: String,
    },
    KeepWindowSize([f32; 2]),
    Status(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditorLeftTab {
    Controls,
    SpecialActions,
    ControllerReadings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditorRightTab {
    AxisConfig,
    Lightbar,
    Touchpad,
    Gyro,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BezierEditorAxis {
    Ls,
    Rs,
    L2,
    R2,
}

impl BezierEditorAxis {
    const fn title(self) -> &'static str {
        match self {
            Self::Ls => "LS",
            Self::Rs => "RS",
            Self::L2 => "L2",
            Self::R2 => "R2",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GyroTiltDir {
    Up,
    Down,
    Left,
    Right,
}

impl GyroTiltDir {
    const fn label(self) -> &'static str {
        match self {
            Self::Up => "Tilt Up",
            Self::Down => "Tilt Down",
            Self::Left => "Tilt Left",
            Self::Right => "Tilt Right",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BindingModalTarget {
    Button(GamepadButton),
    GyroTilt(GyroTiltDir),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BindingModalTab {
    Gamepad,
    Keyboard,
    Mouse,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TouchZoneKind {
    Left,
    Multi,
    Right,
    Upper,
}

impl TouchZoneKind {
    const fn label_es(self) -> &'static str {
        match self {
            Self::Left => "Panel táctil (Izquierda)",
            Self::Multi => "Panel táctil (Multitáctil)",
            Self::Right => "Panel táctil (Derecha)",
            Self::Upper => "Panel táctil (Superior)",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ControlListItem {
    Button(GamepadButton),
    MuteVisual,
}

const CONTROL_LIST_ITEMS: [ControlListItem; 19] = [
    ControlListItem::Button(GamepadButton::DpadUp),
    ControlListItem::Button(GamepadButton::DpadDown),
    ControlListItem::Button(GamepadButton::DpadLeft),
    ControlListItem::Button(GamepadButton::DpadRight),
    ControlListItem::Button(GamepadButton::Ps),
    ControlListItem::MuteVisual,
    ControlListItem::Button(GamepadButton::L1),
    ControlListItem::Button(GamepadButton::R1),
    ControlListItem::Button(GamepadButton::L2Btn),
    ControlListItem::Button(GamepadButton::R2Btn),
    ControlListItem::Button(GamepadButton::L3),
    ControlListItem::Button(GamepadButton::R3),
    ControlListItem::Button(GamepadButton::Square),
    ControlListItem::Button(GamepadButton::Cross),
    ControlListItem::Button(GamepadButton::Circle),
    ControlListItem::Button(GamepadButton::Triangle),
    ControlListItem::Button(GamepadButton::Share),
    ControlListItem::Button(GamepadButton::Options),
    ControlListItem::Button(GamepadButton::TouchButton),
];

/// Estado local del Editor de Perfiles 1:1 (cero campos mock: todos los parámetros viven en `self.profile`).
pub struct ProfileEditorState {
    pub profile: ProfileConfig,
    pub original_name: String,
    left_tab: EditorLeftTab,
    right_tab: EditorRightTab,
    selected_control: Option<GamepadButton>,
    selected_mute: bool,
    hovered_control: Option<GamepadButton>,
    binding_modal: Option<BindingModalTarget>,
    binding_modal_tab: BindingModalTab,
    bezier_editor_axis: Option<BezierEditorAxis>,
    show_gyro_trigger_popup: bool,
    selected_action_idx: Option<usize>,
    editing_action: Option<(Option<usize>, SpecialAction)>,
    show_presets_menu: bool,
    pad_atlas: Option<PadDiagramAtlas>,
    hovered_touch_zone: Option<TouchZoneKind>,
    hovered_lightbar: bool,
    action_modal_error: String,
    keep_size_active: bool,
    show_flash_color_popup: bool,
    show_low_color_popup: bool,
    lightbar_preview_active: bool,
    last_preview_color: Option<RgbColor>,
    last_preview_sent_at: Option<Instant>,
    preview_clock_start: Instant,
    sweep_active: bool,
    ls_sweep: StickSweepTracker,
    rs_sweep: StickSweepTracker,
    l2_sweep: TriggerSweepTracker,
    r2_sweep: TriggerSweepTracker,
    snapback_ls: SnapbackAnalyzer,
    snapback_rs: SnapbackAnalyzer,
    bounce_tracker: ButtonBounceTracker,
    selected_debounce_btn: GamepadButton,
    debounce_override_draft: Option<u16>,
    calibration_clock_start: Instant,
    last_cal_mac: String,
}

impl ProfileEditorState {
    /// Crea el estado del editor clonando y normalizando el perfil seleccionado sin subir texturas GPU todavía.
    pub fn new(mut profile: ProfileConfig) -> Self {
        profile.upgrade_legacy_if_needed();
        profile.sync_from_axes();
        if profile.touchpad_invert_mode == TouchpadInvertMode::None
            && (profile.touchpad_invert_x || profile.touchpad_invert_y)
        {
            profile.touchpad_invert_mode = match (profile.touchpad_invert_x, profile.touchpad_invert_y)
            {
                (true, true) => TouchpadInvertMode::Xy,
                (true, false) => TouchpadInvertMode::X,
                (false, true) => TouchpadInvertMode::Y,
                (false, false) => TouchpadInvertMode::None,
            };
        }
        if profile.touchpad_slide_speed == 100 && (profile.touchpad_sensitivity - 1.0).abs() > 0.01
        {
            profile.touchpad_slide_speed =
                (profile.touchpad_sensitivity * 100.0).round().clamp(20.0, 400.0) as u16;
        }
        let original_name = profile.name.clone();
        Self {
            profile,
            original_name,
            left_tab: EditorLeftTab::Controls,
            right_tab: EditorRightTab::AxisConfig,
            selected_control: None,
            selected_mute: false,
            hovered_control: None,
            binding_modal: None,
            binding_modal_tab: BindingModalTab::Gamepad,
            bezier_editor_axis: None,
            show_gyro_trigger_popup: false,
            selected_action_idx: None,
            editing_action: None,
            show_presets_menu: false,
            pad_atlas: None,
            hovered_touch_zone: None,
            hovered_lightbar: false,
            action_modal_error: String::new(),
            keep_size_active: false,
            show_flash_color_popup: false,
            show_low_color_popup: false,
            lightbar_preview_active: false,
            last_preview_color: None,
            last_preview_sent_at: None,
            preview_clock_start: Instant::now(),
            sweep_active: false,
            ls_sweep: StickSweepTracker::new(128.0, 128.0),
            rs_sweep: StickSweepTracker::new(128.0, 128.0),
            l2_sweep: TriggerSweepTracker::new(0),
            r2_sweep: TriggerSweepTracker::new(0),
            snapback_ls: SnapbackAnalyzer::new(),
            snapback_rs: SnapbackAnalyzer::new(),
            bounce_tracker: ButtonBounceTracker::new(),
            selected_debounce_btn: GamepadButton::Triangle,
            debounce_override_draft: None,
            calibration_clock_start: Instant::now(),
            last_cal_mac: String::new(),
        }
    }

    /// Restablece el estado de vista previa de barra de luz tras guardar/aplicar cambios al motor.
    pub fn reset_lightbar_preview(&mut self) {
        self.lightbar_preview_active = false;
        self.last_preview_color = None;
        self.last_preview_sent_at = None;
    }
}

// ================================================================================================
// HELPERS VISUALES PRIVADOS 1:1 CON WPF (SLIDERS VISIBLES, SEPARADORES, GROUPBOX, BOTONES)
// ================================================================================================

/// Aplica el estilo exacto de `DarkTheme.xaml` (o su variante Clara) a ComboBoxes, inputs y scrollbars dentro del editor.
fn apply_editor_scope_style(ui: &mut egui::Ui) {
    let pal = UiPalette::from_ui(ui);
    let style = ui.style_mut();
    style.spacing.scroll = egui::style::ScrollStyle::solid();
    style.spacing.scroll.bar_width = 11.0;
    style.spacing.scroll.bar_inner_margin = 2.0;
    style.spacing.scroll.bar_outer_margin = 0.0;

    let v = &mut style.visuals;
    v.extreme_bg_color = pal.input_bg;
    v.widgets.inactive.weak_bg_fill = pal.input_bg;
    v.widgets.inactive.bg_fill = pal.input_bg;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border);
    v.widgets.inactive.corner_radius = CornerRadius::ZERO;
    v.widgets.hovered.weak_bg_fill = pal.secondary_hover;
    v.widgets.hovered.bg_fill = pal.secondary_hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.accent);
    v.widgets.hovered.corner_radius = CornerRadius::ZERO;
    v.widgets.active.weak_bg_fill = pal.accent;
    v.widgets.active.bg_fill = pal.accent;
    v.widgets.active.bg_stroke = Stroke::new(1.0, pal.accent);
    v.widgets.active.corner_radius = CornerRadius::ZERO;
    v.widgets.noninteractive.bg_fill = pal.bg;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
    v.widgets.open.weak_bg_fill = pal.input_bg;
    v.widgets.open.bg_fill = pal.input_bg;
    v.widgets.open.bg_stroke = Stroke::new(1.0, pal.accent);
    v.widgets.open.corner_radius = CornerRadius::ZERO;
}

/// Pinta la línea divisoria horizontal cian de `2 px` (`#0891B2`) de los `TabControl` internos de WPF.
fn draw_cyan_separator(ui: &mut egui::Ui) {
    let w = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 2.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, ACCENT_CYAN);
}

/// Pinta una línea divisoria horizontal sutil de `1 px` (`#26324A` en modo oscuro).
fn draw_dark_separator(ui: &mut egui::Ui) {
    let pal = UiPalette::from_ui(ui);
    let w = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, pal.border);
}

/// Botón compacto plano estilo WPF (`padding` horizontal reducido para igualar exactamente el ancho de `ProfileEditor.xaml`).
fn draw_compact_wpf_button(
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
        (galley_measure.size().x + 10.0).max(min_size.x),
        (galley_measure.size().y + 5.0).max(min_size.y),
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
    p.galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        text_col,
    );
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Dibuja un `GroupBox` estilo WPF sin mínimo rígido de 180 px para soportar contenedores lado a lado (`Todo` / `Vacía`) y anidados.
fn draw_editor_group_box(
    ui: &mut egui::Ui,
    title: &str,
    min_w: f32,
    add_body: impl FnOnce(&mut egui::Ui),
) {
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
        .corner_radius(CornerRadius::same(3))
        .inner_margin(egui::Margin {
            left: 8,
            right: 8,
            top: 11,
            bottom: 7,
        })
        .show(ui, |ui| {
            ui.set_width((ui.available_width()).max(min_w));
            ui.spacing_mut().item_spacing.y = 5.0;
            add_body(ui);
        });

    let top_y = frame_resp.response.rect.top();
    let title_x = frame_resp.response.rect.left() + 8.0;
    let mask_rect = Rect::from_min_size(
        Pos2::new(title_x - 3.0, top_y - title_h * 0.5 - 1.0),
        Vec2::new(title_w + 6.0, title_h + 2.0),
    );
    let p = ui.painter();
    p.rect_filled(mask_rect, CornerRadius::ZERO, pal.bg);
    p.galley(
        Pos2::new(title_x, top_y - title_h * 0.5),
        galley,
        pal.text,
    );
}

/// Slider horizontal estilo WPF con pista siempre visible (`4 px`), relleno coloreado opcional por canal
/// (`R`/`G`/`B`) y pulgar rectangular vertical blanco sólido (`7×16 px`).
fn draw_wpf_slider(
    ui: &mut egui::Ui,
    id: impl egui::AsIdSalt,
    val: &mut f32,
    min: f32,
    max: f32,
    track_fill: Color32,
    width: f32,
) -> bool {
    let enabled = ui.is_enabled();
    let lo = min.min(max);
    let hi = min.max(max);
    let span = (hi - lo).max(f32::EPSILON);
    if !val.is_finite() {
        *val = lo;
    }
    *val = val.clamp(lo, hi);

    let slider_w = width.max(44.0);
    let slider_h = 18.0;
    let sense = if enabled {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(slider_w, slider_h), egui::Sense::hover());
    let mut resp = ui.interact(rect, ui.scope_id().with(id), sense);

    let thumb_w = 7.0;
    let thumb_h = 16.0;
    let usable_w = (rect.width() - thumb_w).max(1.0);
    let mut changed = false;

    if enabled {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if (resp.is_pointer_button_down_on() || resp.clicked() || resp.dragged())
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let rel = ((pos.x - (rect.left() + thumb_w * 0.5)) / usable_w).clamp(0.0, 1.0);
            let next = lo + rel * span;
            if (next - *val).abs() > 1e-5 {
                *val = next;
                changed = true;
            }
        }
    }

    let t = ((*val - lo) / span).clamp(0.0, 1.0);
    let thumb_cx = rect.left() + thumb_w * 0.5 + t * usable_w;
    let p = ui.painter();

    // Fondo coloreado por canal (R/G/B) proporcional al valor igual a `Background="{Binding MainColorRString}"` en WPF.
    if track_fill.a() > 0 && t > 0.005 {
        let dim = if enabled { 1.0 } else { 0.45 };
        let ch_bg = Color32::from_rgb(
            (f32::from(track_fill.r()) * t * dim).round().clamp(0.0, 255.0) as u8,
            (f32::from(track_fill.g()) * t * dim).round().clamp(0.0, 255.0) as u8,
            (f32::from(track_fill.b()) * t * dim).round().clamp(0.0, 255.0) as u8,
        );
        let bg_rect = Rect::from_min_size(
            Pos2::new(rect.left(), rect.center().y - 8.5),
            Vec2::new(rect.width(), 17.0),
        );
        p.rect_filled(bg_rect, CornerRadius::ZERO, ch_bg);
    }

    // Pista horizontal explícita de 4 px con borde `#26324A` y riel siempre contrastado.
    let track_rect = Rect::from_min_size(
        Pos2::new(rect.left(), rect.center().y - 2.0),
        Vec2::new(rect.width(), 4.0),
    );
    let base_rail = if enabled {
        SLIDER_RAIL_LIGHT
    } else {
        Color32::from_rgb(0x4A, 0x55, 0x68)
    };
    p.rect_filled(track_rect, CornerRadius::ZERO, Color32::from_rgb(0x1A, 0x22, 0x33));
    let inner_rail = track_rect.shrink2(Vec2::new(0.5, 0.5));
    p.rect_filled(inner_rail, CornerRadius::ZERO, base_rail);
    p.rect_stroke(
        track_rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, BORDER_DARK),
        egui::StrokeKind::Inside,
    );

    // Pulgar rectangular vertical blanco sólido (`7×16 px`).
    let thumb_rect = Rect::from_center_size(
        Pos2::new(thumb_cx, rect.center().y),
        Vec2::new(thumb_w, thumb_h),
    );
    let thumb_fill = if !enabled {
        Color32::from_rgb(0x7B, 0x86, 0x99)
    } else if resp.is_pointer_button_down_on() {
        Color32::WHITE
    } else if resp.hovered() {
        Color32::from_rgb(0xE2, 0xF4, 0xFA)
    } else {
        SLIDER_THUMB_FILL
    };
    p.rect_filled(thumb_rect, CornerRadius::ZERO, thumb_fill);
    p.rect_stroke(
        thumb_rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, SLIDER_THUMB_STROKE),
        egui::StrokeKind::Inside,
    );

    changed
}

/// Dibuja un slider horizontal de solo lectura para los indicadores IMU de `Controller Readings`.
fn draw_readonly_horizontal_slider(ui: &mut egui::Ui, val: f32, min: f32, max: f32, width: f32) {
    let lo = min.min(max);
    let hi = min.max(max);
    let t = ((val - lo) / (hi - lo).max(f32::EPSILON)).clamp(0.0, 1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(40.0), 16.0), egui::Sense::hover());
    let p = ui.painter();

    let track_rect = Rect::from_min_size(
        Pos2::new(rect.left(), rect.center().y - 1.5),
        Vec2::new(rect.width(), 3.0),
    );
    p.rect_filled(track_rect, CornerRadius::ZERO, SLIDER_RAIL_LIGHT);

    let thumb_w = 7.0;
    let thumb_h = 14.0;
    let thumb_cx = rect.left() + thumb_w * 0.5 + t * (rect.width() - thumb_w);
    let thumb_rect = Rect::from_center_size(
        Pos2::new(thumb_cx, rect.center().y),
        Vec2::new(thumb_w, thumb_h),
    );
    p.rect_filled(thumb_rect, CornerRadius::ZERO, SLIDER_THUMB_FILL);
    p.rect_stroke(
        thumb_rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, SLIDER_THUMB_STROKE),
        egui::StrokeKind::Inside,
    );
}

/// Dibuja un slider vertical de solo lectura con etiqueta lateral para `L2` y `R2` en `Controller Readings`.
fn draw_vertical_trigger_slider(
    ui: &mut egui::Ui,
    label: &str,
    label_on_left: bool,
    value: u8,
    height: f32,
) {
    let t = (f32::from(value) / 255.0).clamp(0.0, 1.0);
    let thumb_w = 16.0;
    let thumb_h = 7.0;
    let lbl_w = 18.0;
    let total_w = lbl_w + thumb_w + 4.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, height), egui::Sense::hover());
    let p = ui.painter();

    let slider_cx = if label_on_left {
        rect.right() - thumb_w * 0.5
    } else {
        rect.left() + thumb_w * 0.5
    };
    let rail_rect = Rect::from_min_max(
        Pos2::new(slider_cx - 1.5, rect.top() + 2.0),
        Pos2::new(slider_cx + 1.5, rect.bottom() - 2.0),
    );
    p.rect_filled(rail_rect, CornerRadius::ZERO, SLIDER_RAIL_LIGHT);

    let usable_h = (height - thumb_h - 4.0).max(1.0);
    let thumb_cy = (rect.bottom() - 2.0 - thumb_h * 0.5) - t * usable_h;
    let thumb_rect = Rect::from_center_size(
        Pos2::new(slider_cx, thumb_cy),
        Vec2::new(thumb_w, thumb_h),
    );
    p.rect_filled(thumb_rect, CornerRadius::ZERO, SLIDER_THUMB_FILL);
    p.rect_stroke(
        thumb_rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, SLIDER_THUMB_STROKE),
        egui::StrokeKind::Inside,
    );

    let pal = UiPalette::from_ui(ui);
    let galley = p.layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(11.5),
        pal.text,
    );
    let lbl_x = if label_on_left {
        rect.left()
    } else {
        slider_cx + thumb_w * 0.5 + 3.0
    };
    let lbl_y = (thumb_cy - galley.size().y * 0.5).clamp(rect.top(), rect.bottom() - galley.size().y);
    p.galley(Pos2::new(lbl_x, lbl_y), galley, pal.text);
}

/// Dibuja un cuadradito de color con borde 1 px y un selector emergente RGB al pulsarlo.
/// Devuelve `true` si el color cambió durante el fotograma actual.
fn draw_wpf_color_swatch(
    ui: &mut egui::Ui,
    id_salt: &str,
    color: &mut RgbColor,
    size: Vec2,
    popup_open: &mut bool,
    enabled: bool,
    lang: UiLang,
) -> bool {
    let mut changed = false;
    let pal = UiPalette::from_ui(ui);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(size, sense);
    let fill = Color32::from_rgb(color.r, color.g, color.b);
    ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, pal.border),
        egui::StrokeKind::Inside,
    );
    if enabled {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            *popup_open = !*popup_open;
        }
    }

    if *popup_open && enabled {
        let mut close = false;
        let area_resp = egui::Area::new(ui.scope_id().with(id_salt))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(rect.left(), rect.bottom() + 2.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(pal.bg)
                    .stroke(Stroke::new(1.0, ACCENT_CYAN))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        let mut c32 = Color32::from_rgb(color.r, color.g, color.b);
                        if egui::color_picker::color_picker_color32(
                            ui,
                            &mut c32,
                            egui::color_picker::Alpha::Opaque,
                        ) {
                            *color = RgbColor::new(c32.r(), c32.g(), c32.b());
                            changed = true;
                        }
                        ui.add_space(4.0);
                        if draw_compact_wpf_button(
                            ui,
                            tr(lang, "Cerrar"),
                            Vec2::new(64.0, 20.0),
                            true,
                        )
                        .clicked()
                        {
                            close = true;
                        }
                    });
            });

        let clicked_outside = ui.ctx().input(|i| {
            i.pointer.any_click()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !area_resp.response.rect.contains(p) && !rect.contains(p))
        });
        let esc = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
        if close || clicked_outside || esc {
            *popup_open = false;
        }
    }
    changed
}

// ================================================================================================
// PUNTO DE ENTRADA PÚBLICO DEL EDITOR DE PERFILES 1:1
// ================================================================================================

/// Dibuja el Editor de Perfiles 1:1 completo (barra superior, 2 columnas y modales de asignación / Bézier / acciones).
pub fn render_profile_editor_1to1(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    available_profiles: &[ProfileConfig],
    controller_snap: Option<&ControllerSnapshot>,
    controller_calibration: Option<&ControllerCalibration>,
    hwnd_owner: *mut c_void,
    lang: UiLang,
) -> EditorAction {
    if state.pad_atlas.is_none() {
        state.pad_atlas = Some(PadDiagramAtlas::load(ui.ctx()));
    }

    let mut action = EditorAction::None;

    ui.scope(|ui| {
        apply_editor_scope_style(ui);
        let pal = UiPalette::from_ui(ui);

        // 1. Barra superior 1:1 con ProfileEditor.xaml líneas 22-36.
        egui::Frame::new()
            .fill(pal.bg)
            .inner_margin(egui::Margin {
                left: 6,
                right: 6,
                top: 4,
                bottom: 6,
            })
            .show(ui, |ui| {
                let top_act = render_top_toolbar(ui, state, lang);
                if !matches!(top_act, EditorAction::None) {
                    action = top_act;
                }
            });

        // 2. División en 2 columnas: izquierda ~466 px (>= 940 px) o 46.5 % proporcional.
        let total_w = (ui.available_width() - 12.0).max(620.0);
        let left_w = if total_w >= 940.0 {
            466.0
        } else {
            (total_w * 0.465).clamp(360.0, 466.0)
        };
        let col_gap = 10.0;
        let right_w = (total_w - left_w - col_gap).max(280.0);
        let col_h = (ui.available_height() - 4.0).max(260.0);

        egui::Frame::new()
            .fill(pal.bg)
            .inner_margin(egui::Margin::symmetric(6, 0))
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = col_gap;

                    // ==================== COLUMNA IZQUIERDA ====================
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, col_h),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            ui.set_max_width(left_w);
                            draw_subtab_strip(
                                ui,
                                &mut state.left_tab,
                                &[
                                    (EditorLeftTab::Controls, tr(lang, "Controles"), true),
                                    (EditorLeftTab::SpecialActions, "Special Actions", true),
                                    (EditorLeftTab::ControllerReadings, "Controller Readings", true),
                                ],
                            );
                            ui.add_space(4.0);

                            let left_act = match state.left_tab {
                                EditorLeftTab::Controls => {
                                    render_controls_left_tab(ui, state, controller_snap, lang)
                                }
                                EditorLeftTab::SpecialActions => {
                                    render_special_actions_left_tab(ui, state, hwnd_owner, lang)
                                }
                                EditorLeftTab::ControllerReadings => {
                                    render_controller_readings_left_tab(
                                        ui,
                                        state,
                                        controller_snap,
                                        controller_calibration,
                                        lang,
                                    )
                                }
                            };
                            if matches!(action, EditorAction::None)
                                && !matches!(left_act, EditorAction::None)
                            {
                                action = left_act;
                            }
                        },
                    );

                    // ==================== COLUMNA DERECHA ====================
                    ui.allocate_ui_with_layout(
                        Vec2::new(right_w, col_h),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            ui.set_max_width(right_w);
                            draw_subtab_strip(
                                ui,
                                &mut state.right_tab,
                                &[
                                    (EditorRightTab::AxisConfig, tr(lang, "Config. de ejes"), true),
                                    (EditorRightTab::Lightbar, tr(lang, "Barra de luz"), true),
                                    (EditorRightTab::Touchpad, tr(lang, "Panel táctil"), true),
                                    (EditorRightTab::Gyro, tr(lang, "Giroscopio"), true),
                                    (EditorRightTab::Other, tr(lang, "Otro"), true),
                                ],
                            );
                            ui.add_space(4.0);

                            let right_act = match state.right_tab {
                                EditorRightTab::AxisConfig => {
                                    render_axis_config_right_tab(ui, state, lang);
                                    EditorAction::None
                                }
                                EditorRightTab::Lightbar => {
                                    render_lightbar_right_tab(ui, state, controller_snap, lang)
                                }
                                EditorRightTab::Touchpad => {
                                    render_touchpad_right_tab(ui, state, lang);
                                    EditorAction::None
                                }
                                EditorRightTab::Gyro => render_gyro_right_tab(ui, state, lang),
                                EditorRightTab::Other => {
                                    render_other_right_tab(ui, state, hwnd_owner, lang)
                                }
                            };
                            if matches!(action, EditorAction::None)
                                && !matches!(right_act, EditorAction::None)
                            {
                                action = right_act;
                            }
                        },
                    );
                });
            });

        // 3. Modales flotantes (asignación Mando/Teclado/Ratón, editor Bézier y acciones especiales).
        render_binding_modal(ui.ctx(), state, lang);
        render_bezier_modal(ui.ctx(), state, lang);
        render_special_action_modal(ui.ctx(), state, available_profiles, lang);
    });

    action
}

fn render_top_toolbar(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    lang: UiLang,
) -> EditorAction {
    let pal = UiPalette::from_ui(ui);
    let mut action = EditorAction::None;
    let is_default = is_default_profile_name(&state.original_name);
    let mut presets_btn_rect = Rect::NOTHING;

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);

        let prof_lbl = if lang == UiLang::En { "Profile:" } else { "Perfil:" };
        ui.label(egui::RichText::new(prof_lbl).size(12.0).color(pal.text));
        ui.add_enabled_ui(!is_default, |ui| {
            let mut edit = egui::TextEdit::singleline(&mut state.profile.name)
                .desired_width(156.0)
                .font(egui::FontId::proportional(12.0))
                .text_color(if is_default {
                    pal.disabled_text
                } else {
                    pal.text
                })
                .background_color(pal.input_bg);
            if is_default {
                edit = edit.interactive(false);
            }
            let resp = ui.add_sized(Vec2::new(156.0, 22.0), edit);
            if is_default {
                resp.on_disabled_hover_text(
                    "El nombre del perfil predeterminado 'Default' es de solo lectura.",
                );
            }
        });

        if draw_compact_wpf_button(ui, tr(lang, "Guardar"), Vec2::new(50.0, 22.0), true).clicked()
        {
            if let Err(err) =
                validate_profile_name_for_save(&state.profile.name, &state.original_name)
            {
                action = EditorAction::Status(err);
            } else {
                state.profile.sync_from_axes();
                action = EditorAction::SaveAndClose(state.profile.clone());
            }
        }

        if draw_compact_wpf_button(ui, tr(lang, "Cancelar"), Vec2::new(54.0, 22.0), true).clicked()
        {
            action = EditorAction::Cancel;
        }

        if draw_compact_wpf_button(ui, tr(lang, "Aplicar"), Vec2::new(46.0, 22.0), true).clicked()
        {
            if let Err(err) =
                validate_profile_name_for_save(&state.profile.name, &state.original_name)
            {
                action = EditorAction::Status(err);
            } else {
                state.profile.sync_from_axes();
                action = EditorAction::Apply(state.profile.clone());
            }
        }

        let presets_resp =
            draw_compact_wpf_button(ui, tr(lang, "Preajustes"), Vec2::new(62.0, 22.0), true);
        presets_btn_rect = presets_resp.rect;
        if presets_resp.clicked() {
            state.show_presets_menu = !state.show_presets_menu;
        }

        let size_icon_id = state
            .pad_atlas
            .as_ref()
            .and_then(|a| a.size_icon.as_ref())
            .map(TextureHandle::id);
        let keep_lbl = if lang == UiLang::En {
            "Keep this window size on close"
        } else {
            "Mantener este tamaño de ventana al cerrar"
        };
        let keep_resp = draw_keep_size_button(ui, size_icon_id, keep_lbl, state.keep_size_active);
        if keep_resp.clicked() {
            state.keep_size_active = true;
            let size = ui
                .ctx()
                .input(|i| i.viewport().inner_rect)
                .map(|r| [r.width(), r.height()])
                .unwrap_or_else(|| {
                    let r = ui.ctx().content_rect();
                    [r.width(), r.height()]
                });
            action = EditorAction::KeepWindowSize(size);
        }
    });

    if state.show_presets_menu {
        let mut close_menu = false;
        let area_resp = egui::Area::new(ui.scope_id().with("profile_editor_presets_popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(presets_btn_rect.left(), presets_btn_rect.bottom() + 2.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(pal.bg)
                    .stroke(Stroke::new(1.0, ACCENT_CYAN))
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_min_width(185.0);
                        for &preset in ProfileConfig::preset_names() {
                            if draw_wpf_button(ui, preset, Vec2::new(180.0, 22.0), true).clicked() {
                                let keep_name = state.profile.name.clone();
                                state.profile = ProfileConfig::from_preset(preset, &keep_name);
                                action = EditorAction::Status(format!(
                                    "Preajuste \"{preset}\" cargado. Pulsa Guardar o Aplicar para confirmarlo."
                                ));
                                close_menu = true;
                            }
                        }
                    });
            });

        let clicked_outside = ui.ctx().input(|i| {
            i.pointer.any_click()
                && i.pointer.interact_pos().is_some_and(|p| {
                    !area_resp.response.rect.contains(p) && !presets_btn_rect.contains(p)
                })
        });
        let esc = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
        if close_menu || clicked_outside || esc {
            state.show_presets_menu = false;
        }
    }

    action
}

fn draw_keep_size_button(
    ui: &mut egui::Ui,
    icon_id: Option<egui::TextureId>,
    label: &str,
    active: bool,
) -> egui::Response {
    let pal = UiPalette::from_ui(ui);
    let galley_measure = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(12.0),
        pal.text,
    );
    let icon_space = if icon_id.is_some() { 20.0 } else { 0.0 };
    let size = Vec2::new(icon_space + galley_measure.size().x + 12.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let down = resp.is_pointer_button_down_on();
    let (fill, border, fg) = if down {
        (pal.accent, pal.secondary_hover, Color32::WHITE)
    } else if resp.hovered() {
        (pal.secondary_hover, pal.accent, pal.text)
    } else if active {
        (
            if pal.dark {
                Color32::from_rgb(0x14, 0x2B, 0x45)
            } else {
                pal.secondary_hover
            },
            pal.accent,
            pal.text,
        )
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

    let mut x = rect.min.x + 5.0;
    if let Some(tex_id) = icon_id {
        let img_rect = Rect::from_min_size(Pos2::new(x, rect.center().y - 8.0), Vec2::splat(16.0));
        let tint = if pal.dark { Color32::from_gray(170) } else { fg };
        p.image(
            tex_id,
            img_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            tint,
        );
        x += 20.0;
    }
    p.galley(
        Pos2::new(x, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn validate_profile_name_for_save(current_name: &str, original_name: &str) -> Result<(), String> {
    if is_default_profile_name(original_name) {
        return Ok(());
    }
    let Some(stem) = canonical_profile_stem(current_name) else {
        return Err(
            "Nombre de perfil inválido (evita caracteres prohibidos o nombre vacío).".to_string(),
        );
    };
    if is_default_profile_name(&stem) {
        return Err("No se puede renombrar un perfil al nombre protegido 'Default'.".to_string());
    }
    Ok(())
}

// ================================================================================================
// COLUMNA IZQUIERDA — 1: CONTROLES (DIAGRAMA INTERACTIVO + LISTBOX DENTRO DE DIMGRAY)
// ================================================================================================

struct PadHotspotDef {
    button: GamepadButton,
    short_name: &'static str,
    rect: [f32; 4], // [left, top, width, height] en coordenadas lógicas 440×220
}

const PAD_HOTSPOTS: [PadHotspotDef; 17] = [
    PadHotspotDef { button: GamepadButton::Cross, short_name: "Cross", rect: [330.0, 125.0, 26.0, 26.0] },
    PadHotspotDef { button: GamepadButton::Circle, short_name: "Circle", rect: [357.0, 99.0, 26.0, 26.0] },
    PadHotspotDef { button: GamepadButton::Square, short_name: "Square", rect: [300.0, 98.0, 26.0, 26.0] },
    PadHotspotDef { button: GamepadButton::Triangle, short_name: "Triangle", rect: [330.0, 74.0, 26.0, 26.0] },
    PadHotspotDef { button: GamepadButton::L1, short_name: "L1", rect: [75.0, 22.0, 50.0, 18.0] },
    PadHotspotDef { button: GamepadButton::R1, short_name: "R1", rect: [317.0, 22.0, 50.0, 18.0] },
    PadHotspotDef { button: GamepadButton::L2Btn, short_name: "L2", rect: [78.0, 0.0, 46.0, 20.0] },
    PadHotspotDef { button: GamepadButton::R2Btn, short_name: "R2", rect: [316.0, 0.0, 46.0, 20.0] },
    PadHotspotDef { button: GamepadButton::Share, short_name: "Share", rect: [134.0, 63.0, 16.0, 24.0] },
    PadHotspotDef { button: GamepadButton::Options, short_name: "Options", rect: [291.0, 63.0, 16.0, 24.0] },
    PadHotspotDef { button: GamepadButton::Ps, short_name: "PS", rect: [211.0, 144.0, 20.0, 20.0] },
    PadHotspotDef { button: GamepadButton::L3, short_name: "L3", rect: [138.0, 147.0, 42.0, 42.0] },
    PadHotspotDef { button: GamepadButton::R3, short_name: "R3", rect: [262.0, 149.0, 42.0, 42.0] },
    PadHotspotDef { button: GamepadButton::DpadUp, short_name: "Up", rect: [88.0, 74.0, 20.0, 35.0] },
    PadHotspotDef { button: GamepadButton::DpadRight, short_name: "Right", rect: [103.0, 103.0, 35.0, 20.0] },
    PadHotspotDef { button: GamepadButton::DpadDown, short_name: "Down", rect: [88.0, 114.0, 20.0, 35.0] },
    PadHotspotDef { button: GamepadButton::DpadLeft, short_name: "Left", rect: [56.0, 103.0, 35.0, 20.0] },
];

struct TouchHotspotDef {
    zone: TouchZoneKind,
    hit_rect: [f32; 4],
    overlay_rect: [f32; 4],
}

/// Coordenadas exactas de `ProfileEditor.xaml` (hitboxes) y `ProfileEditor.xaml.cs` (overlays PNG).
const TOUCH_HOTSPOTS: [TouchHotspotDef; 4] = [
    TouchHotspotDef {
        zone: TouchZoneKind::Left,
        hit_rect: [158.0, 69.0, 37.0, 51.0],
        overlay_rect: [144.0, 44.0, 140.0, 98.0],
    },
    TouchHotspotDef {
        zone: TouchZoneKind::Multi,
        hit_rect: [199.0, 74.0, 41.0, 45.0],
        overlay_rect: [143.0, 42.0, 158.0, 100.0],
    },
    TouchHotspotDef {
        zone: TouchZoneKind::Right,
        hit_rect: [251.0, 70.0, 32.0, 53.0],
        overlay_rect: [156.0, 47.0, 146.0, 94.0],
    },
    TouchHotspotDef {
        zone: TouchZoneKind::Upper,
        hit_rect: [157.0, 46.0, 125.0, 23.0],
        overlay_rect: [155.0, 6.0, 153.0, 114.0],
    },
];

fn button_highlight_texture(atlas: &PadDiagramAtlas, btn: GamepadButton) -> &TextureHandle {
    match btn {
        GamepadButton::Cross => &atlas.cross,
        GamepadButton::Circle => &atlas.circle,
        GamepadButton::Square => &atlas.square,
        GamepadButton::Triangle => &atlas.triangle,
        GamepadButton::L1 => &atlas.l1,
        GamepadButton::R1 => &atlas.r1,
        GamepadButton::L2Btn => &atlas.l2,
        GamepadButton::R2Btn => &atlas.r2,
        GamepadButton::Share => &atlas.share,
        GamepadButton::Options => &atlas.options,
        GamepadButton::L3 => &atlas.ls,
        GamepadButton::R3 => &atlas.rs,
        GamepadButton::Ps => &atlas.ps,
        GamepadButton::TouchButton => &atlas.touch_multi,
        GamepadButton::DpadUp => &atlas.up,
        GamepadButton::DpadDown => &atlas.down,
        GamepadButton::DpadLeft => &atlas.left,
        GamepadButton::DpadRight => &atlas.right,
    }
}

fn touch_highlight_texture(atlas: &PadDiagramAtlas, zone: TouchZoneKind) -> &TextureHandle {
    match zone {
        TouchZoneKind::Left => &atlas.touch_left,
        TouchZoneKind::Multi => &atlas.touch_multi,
        TouchZoneKind::Right => &atlas.touch_right,
        TouchZoneKind::Upper => &atlas.touch_upper,
    }
}

fn short_button_label(btn: GamepadButton) -> &'static str {
    match btn {
        GamepadButton::Cross => "Cross",
        GamepadButton::Circle => "Circle",
        GamepadButton::Square => "Square",
        GamepadButton::Triangle => "Triangle",
        GamepadButton::L1 => "L1",
        GamepadButton::R1 => "R1",
        GamepadButton::L2Btn => "L2",
        GamepadButton::R2Btn => "R2",
        GamepadButton::Share => "Share",
        GamepadButton::Options => "Options",
        GamepadButton::L3 => "L3",
        GamepadButton::R3 => "R3",
        GamepadButton::Ps => "PS",
        GamepadButton::TouchButton => "Touchpad",
        GamepadButton::DpadUp => "Up",
        GamepadButton::DpadDown => "Down",
        GamepadButton::DpadLeft => "Left",
        GamepadButton::DpadRight => "Right",
    }
}

/// Etiqueta de destino compacta 1:1 con el `ListBox` de `ProfileEditor.xaml` (`Dpad Up`, `L2`, `Square`...).
fn wpf_button_dst_label(btn: GamepadButton) -> &'static str {
    match btn {
        GamepadButton::DpadUp => "Dpad Up",
        GamepadButton::DpadDown => "Dpad Down",
        GamepadButton::DpadLeft => "Dpad Left",
        GamepadButton::DpadRight => "Dpad Right",
        other => short_button_label(other),
    }
}

/// Resuelve el destino efectivo de un botón consultando primero `extended_remaps` y luego `button_remaps` legado.
fn resolve_button_target(profile: &ProfileConfig, btn: GamepadButton) -> RemapTarget {
    if let Some(entry) = profile.extended_remaps.iter().find(|e| e.from == btn) {
        return entry.target;
    }
    if let Some(entry) = profile.button_remaps.iter().find(|e| e.from == btn) {
        return entry
            .to
            .map_or(RemapTarget::Unbound, RemapTarget::Button);
    }
    RemapTarget::Button(btn)
}

/// Formatea un `RemapTarget` compacto estilo WPF (`Dpad Up`, `L2`, `Tecla Espacio`, `Ratón Clic Izq.`, `Sin asignar`).
fn format_remap_target_compact(target: RemapTarget, lang: UiLang) -> String {
    match target {
        RemapTarget::Button(dst) => wpf_button_dst_label(dst).to_string(),
        RemapTarget::Key(vk) => {
            if lang == UiLang::En {
                format!("Key {}", vk_label(vk))
            } else if vk == 0x20 {
                "Tecla Espacio".to_string()
            } else {
                format!("Tecla {}", vk_label(vk))
            }
        }
        RemapTarget::Mouse(action) => {
            if lang == UiLang::En {
                match action {
                    MouseAction::LeftClick => "Mouse Left Click".to_string(),
                    MouseAction::RightClick => "Mouse Right Click".to_string(),
                    MouseAction::MiddleClick => "Mouse Middle Click".to_string(),
                    MouseAction::WheelUp => "Mouse Wheel Up".to_string(),
                    MouseAction::WheelDown => "Mouse Wheel Down".to_string(),
                }
            } else {
                match action {
                    MouseAction::LeftClick => "Ratón Clic Izq.".to_string(),
                    MouseAction::RightClick => "Ratón Clic Der.".to_string(),
                    MouseAction::MiddleClick => "Ratón Clic Cen.".to_string(),
                    MouseAction::WheelUp => "Ratón Rueda ↑".to_string(),
                    MouseAction::WheelDown => "Ratón Rueda ↓".to_string(),
                }
            }
        }
        RemapTarget::Unbound => tr(lang, "Sin asignar").to_string(),
    }
}

/// Devuelve la etiqueta compacta estilo WPF (`Dpad Up`, `L2`, `Tecla Espacio`, `Ratón Clic Izq.`, `Sin asignar`).
fn describe_button_binding_wpf(
    profile: &ProfileConfig,
    btn: GamepadButton,
    lang: UiLang,
) -> (String, bool, bool) {
    let target = resolve_button_target(profile, btn);
    let is_modified = target != RemapTarget::Button(btn);
    let is_unbound = target == RemapTarget::Unbound;
    (format_remap_target_compact(target, lang), is_modified, is_unbound)
}

/// Devuelve la etiqueta descriptiva usada en el modal de asignación de botones.
fn describe_button_binding(
    profile: &ProfileConfig,
    btn: GamepadButton,
    lang: UiLang,
) -> (String, bool, bool) {
    let target = resolve_button_target(profile, btn);
    let is_modified = target != RemapTarget::Button(btn);
    let is_unbound = target == RemapTarget::Unbound;
    let label = match target {
        RemapTarget::Button(dst) => {
            if lang == UiLang::En {
                wpf_button_dst_label(dst).to_string()
            } else {
                dst.label_es().to_string()
            }
        }
        other => format_remap_target_compact(other, lang),
    };
    (label, is_modified, is_unbound)
}

/// Persiste una asignación extendida (`Mando` / `Teclado` / `Ratón` / `Sin asignar`) en `profile.extended_remaps`,
/// migrando cualquier entrada legada de `button_remaps` para evitar doble remapeo en cascada.
fn set_extended_remap(profile: &mut ProfileConfig, from: GamepadButton, target: RemapTarget) {
    for legacy in profile.button_remaps.drain(..) {
        if !profile.extended_remaps.iter().any(|e| e.from == legacy.from) {
            let migrated = legacy
                .to
                .map_or(RemapTarget::Unbound, RemapTarget::Button);
            if migrated != RemapTarget::Button(legacy.from) {
                profile.extended_remaps.push(ExtendedRemapEntry {
                    from: legacy.from,
                    target: migrated,
                });
            }
        }
    }
    profile.extended_remaps.retain(|e| e.from != from);
    if target != RemapTarget::Button(from) {
        profile
            .extended_remaps
            .push(ExtendedRemapEntry { from, target });
    }
}

fn render_controls_left_tab(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    controller_snap: Option<&ControllerSnapshot>,
    lang: UiLang,
) -> EditorAction {
    let pal = UiPalette::from_ui(ui);
    let full_h = (ui.available_height() - 2.0).max(320.0);

    // Único contenedor `DimGray` (`#696969`) envolviendo diagrama + pie + ListBox con margen 6 px, exacto a `wpf_01`.
    egui::Frame::new()
        .fill(DIM_GRAY)
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.set_min_size(Vec2::new(ui.available_width(), (full_h - 12.0).max(260.0)));

            let box_w = ui.available_width().max(260.0);
            let canvas_w = box_w.min(PAD_CANVAS_W);
            let scale = canvas_w / PAD_CANVAS_W;
            let canvas_h = PAD_CANVAS_H * scale;

            ui.add_space(4.0);
            let (outer_rect, _) =
                ui.allocate_exact_size(Vec2::new(box_w, canvas_h), egui::Sense::hover());
            let origin = Pos2::new(outer_rect.center().x - canvas_w * 0.5, outer_rect.min.y);
            let map_rect = |r: [f32; 4]| -> Rect {
                Rect::from_min_size(
                    Pos2::new(origin.x + r[0] * scale, origin.y + r[1] * scale),
                    Vec2::new(r[2] * scale, r[3] * scale),
                )
            };

            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            let base_draw_w = (canvas_h * PAD_BASE_ASPECT).min(canvas_w);
            let base_rect = Rect::from_min_size(
                Pos2::new(origin.x + (canvas_w - base_draw_w) * 0.5, origin.y),
                Vec2::new(base_draw_w, canvas_h),
            );

            state.hovered_control = None;
            state.hovered_touch_zone = None;
            state.hovered_lightbar = false;

            if let Some(atlas) = state.pad_atlas.as_ref() {
                let painter = ui.painter();
                painter.image(atlas.base.id(), base_rect, uv, Color32::WHITE);

                // Lightbar tintado con el color en vista previa o del perfil en (150/440, 28/220, 138/440, 12/220).
                let lb_rect = map_rect([150.0, 28.0, 138.0, 12.0]);
                let lb_col = state.last_preview_color.unwrap_or(state.profile.lightbar_color);
                let lb_tint = Color32::from_rgb(lb_col.r, lb_col.g, lb_col.b);
                painter.image(atlas.lightbar.id(), lb_rect, uv, lb_tint);

                let lb_resp = ui
                    .interact(
                        lb_rect,
                        ui.scope_id().with("pad_lightbar_hotspot"),
                        egui::Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if lb_resp.hovered() {
                    state.hovered_lightbar = true;
                    painter.rect_stroke(
                        lb_rect.expand(1.0),
                        CornerRadius::ZERO,
                        Stroke::new(1.0, Color32::WHITE),
                        egui::StrokeKind::Outside,
                    );
                }
                if lb_resp.clicked() {
                    state.right_tab = EditorRightTab::Lightbar;
                }

                // Interacción con los 17 botones principales del diagrama.
                for hs in &PAD_HOTSPOTS {
                    let rect = map_rect(hs.rect);
                    let resp = ui
                        .interact(
                            rect,
                            ui.scope_id().with(("pad_btn_hs", hs.short_name)),
                            egui::Sense::click(),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.hovered() {
                        state.hovered_control = Some(hs.button);
                    }
                    if resp.clicked() {
                        state.selected_mute = false;
                        state.selected_control = Some(hs.button);
                        state.binding_modal = Some(BindingModalTarget::Button(hs.button));
                    }
                }

                // Interacción con las 4 zonas del panel táctil (Left, Multi, Right, Upper).
                for tz in &TOUCH_HOTSPOTS {
                    let hit = map_rect(tz.hit_rect);
                    let resp = ui
                        .interact(
                            hit,
                            ui.scope_id().with(("pad_touch_hs", tz.zone.label_es())),
                            egui::Sense::click(),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.hovered() {
                        state.hovered_touch_zone = Some(tz.zone);
                        state.hovered_control = Some(GamepadButton::TouchButton);
                    }
                    if resp.clicked() {
                        state.selected_mute = false;
                        state.selected_control = Some(GamepadButton::TouchButton);
                        state.binding_modal =
                            Some(BindingModalTarget::Button(GamepadButton::TouchButton));
                    }
                }

                // Capa 1: Botones pulsados en vivo en el mando físico/mapeado (`buttons_mask`).
                if let Some(snap) = controller_snap {
                    let live_tint = Color32::from_rgba_unmultiplied(110, 240, 255, 235);
                    for hs in &PAD_HOTSPOTS {
                        let pressed = is_button_pressed_in_mask(snap.buttons_mask, hs.button)
                            || (hs.button == GamepadButton::L2Btn && snap.l2 > 20)
                            || (hs.button == GamepadButton::R2Btn && snap.r2 > 20);
                        if pressed {
                            let tex = button_highlight_texture(atlas, hs.button);
                            painter.image(tex.id(), map_rect(hs.rect), uv, live_tint);
                        }
                    }
                    if is_button_pressed_in_mask(snap.buttons_mask, GamepadButton::TouchButton) {
                        let zone = if snap.touch0_active && snap.touch1_active {
                            &TOUCH_HOTSPOTS[1]
                        } else if snap.touch0_active && snap.touch0_x >= 960 {
                            &TOUCH_HOTSPOTS[2]
                        } else if snap.touch0_active {
                            &TOUCH_HOTSPOTS[0]
                        } else {
                            &TOUCH_HOTSPOTS[1]
                        };
                        let tex = touch_highlight_texture(atlas, zone.zone);
                        painter.image(tex.id(), map_rect(zone.overlay_rect), uv, live_tint);
                    }
                }

                // Capa 2: Control seleccionado en la lista o diagrama.
                if let Some(sel) = state.selected_control {
                    let sel_tint = Color32::from_rgba_unmultiplied(255, 255, 255, 215);
                    if sel == GamepadButton::TouchButton {
                        let zone = &TOUCH_HOTSPOTS[1];
                        painter.image(
                            atlas.touch_multi.id(),
                            map_rect(zone.overlay_rect),
                            uv,
                            sel_tint,
                        );
                    } else if let Some(hs) = PAD_HOTSPOTS.iter().find(|h| h.button == sel) {
                        let tex = button_highlight_texture(atlas, sel);
                        painter.image(tex.id(), map_rect(hs.rect), uv, sel_tint);
                    }
                }

                // Capa 3: Control bajo el cursor (hover).
                if let Some(tz_kind) = state.hovered_touch_zone {
                    if let Some(tz) = TOUCH_HOTSPOTS.iter().find(|t| t.zone == tz_kind) {
                        let tex = touch_highlight_texture(atlas, tz_kind);
                        painter.image(tex.id(), map_rect(tz.overlay_rect), uv, Color32::WHITE);
                    }
                } else if let Some(hov) = state.hovered_control
                    && let Some(hs) = PAD_HOTSPOTS.iter().find(|h| h.button == hov)
                {
                    let tex = button_highlight_texture(atlas, hov);
                    painter.image(tex.id(), map_rect(hs.rect), uv, Color32::WHITE);
                }
            }

            // Etiqueta blanca centrada bajo el mando (`highlightControlDisplayLb`): solo control hovered/seleccionado o vacío.
            ui.add_space(2.0);
            let caption = if state.hovered_lightbar {
                let c = state.profile.lightbar_color;
                format!(
                    "{}: #{:02X}{:02X}{:02X}",
                    tr(lang, "Barra de luz"),
                    c.r,
                    c.g,
                    c.b
                )
            } else if let Some(tz) = state.hovered_touch_zone {
                let (dst, _, _) =
                    describe_button_binding_wpf(&state.profile, GamepadButton::TouchButton, lang);
                format!("{}: {dst}", tz.label_es())
            } else if let Some(btn) = state.hovered_control.or(state.selected_control) {
                let (dst, _, _) = describe_button_binding_wpf(&state.profile, btn, lang);
                format!("{}: {dst}", short_button_label(btn))
            } else if state.selected_mute {
                format!("Mute: {}", tr(lang, "Sin asignar"))
            } else {
                String::new()
            };

            let (cap_rect, _) =
                ui.allocate_exact_size(Vec2::new(box_w, 18.0), egui::Sense::hover());
            if !caption.is_empty() {
                let cap_galley = ui.painter().layout_no_wrap(
                    caption,
                    egui::FontId::proportional(12.0),
                    Color32::WHITE,
                );
                ui.painter().galley(
                    Pos2::new(
                        cap_rect.center().x - cap_galley.size().x * 0.5,
                        cap_rect.center().y - cap_galley.size().y * 0.5,
                    ),
                    cap_galley,
                    Color32::WHITE,
                );
            }

            ui.add_space(6.0);

            // ListBox estilo WPF (`#0E1422` + borde `#26324A`) dentro del mismo marco DimGray.
            let list_h = (ui.available_height() - 2.0).max(140.0);
            egui::Frame::new()
                .fill(pal.bg)
                .stroke(Stroke::new(1.0, pal.border))
                .inner_margin(egui::Margin::symmetric(2, 2))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(ui.available_width(), list_h));
                    egui::ScrollArea::vertical()
                        .id_salt("editor_controls_listbox")
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                        )
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for item in CONTROL_LIST_ITEMS {
                                let (selected, line_text, live_pressed) = match item {
                                    ControlListItem::Button(btn) => {
                                        let sel =
                                            !state.selected_mute && state.selected_control == Some(btn);
                                        let (dst, _, _) =
                                            describe_button_binding_wpf(&state.profile, btn, lang);
                                        let pressed = controller_snap.is_some_and(|s| {
                                            is_button_pressed_in_mask(s.buttons_mask, btn)
                                        });
                                        (sel, format!("{}: {dst}", short_button_label(btn)), pressed)
                                    }
                                    ControlListItem::MuteVisual => (
                                        state.selected_mute,
                                        format!("Mute: {}", tr(lang, "Sin asignar")),
                                        false,
                                    ),
                                };

                                let (rect, resp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 20.0),
                                    egui::Sense::click(),
                                );

                                if selected {
                                    ui.painter().rect_filled(rect, CornerRadius::ZERO, LIST_SEL_BG);
                                    ui.painter().rect_stroke(
                                        rect,
                                        CornerRadius::ZERO,
                                        Stroke::new(1.0, LIST_SEL_BORDER),
                                        egui::StrokeKind::Inside,
                                    );
                                } else if resp.hovered() {
                                    let hover_bg = if pal.dark {
                                        Color32::from_rgb(0x16, 0x22, 0x36)
                                    } else {
                                        pal.row_hover
                                    };
                                    ui.painter().rect_filled(rect, CornerRadius::ZERO, hover_bg);
                                }

                                if live_pressed {
                                    ui.painter().circle_filled(
                                        Pos2::new(rect.min.x + 6.0, rect.center().y),
                                        2.8,
                                        ACCENT_CYAN,
                                    );
                                }

                                let fg = if selected { Color32::WHITE } else { pal.text };
                                let text_x = rect.min.x + if live_pressed { 13.0 } else { 5.0 };
                                let galley = ui.painter().layout_no_wrap(
                                    line_text,
                                    egui::FontId::proportional(12.0),
                                    fg,
                                );
                                ui.painter().galley(
                                    Pos2::new(text_x, rect.center().y - galley.size().y * 0.5),
                                    galley,
                                    fg,
                                );

                                match item {
                                    ControlListItem::Button(btn) => {
                                        if resp.hovered() {
                                            state.hovered_control = Some(btn);
                                        }
                                        if resp.clicked() {
                                            state.selected_mute = false;
                                            state.selected_control = Some(btn);
                                        }
                                        if resp.double_clicked() {
                                            state.selected_mute = false;
                                            state.selected_control = Some(btn);
                                            state.binding_modal =
                                                Some(BindingModalTarget::Button(btn));
                                        }
                                    }
                                    ControlListItem::MuteVisual => {
                                        if resp.clicked() {
                                            state.selected_control = None;
                                            state.selected_mute = true;
                                        }
                                    }
                                }
                            }
                        });
                });
        });

    EditorAction::None
}

// ================================================================================================
// COLUMNA IZQUIERDA — 2: SPECIAL ACTIONS
// ================================================================================================

fn export_special_actions_toml(
    profile_name: &str,
    actions: &[SpecialAction],
) -> Result<String, String> {
    let mut table = toml::Table::new();
    table.insert(
        "profile_name".to_string(),
        toml::Value::String(profile_name.to_string()),
    );
    let actions_val = toml::Value::try_from(actions)
        .map_err(|e| format!("Error serializando acciones: {e}"))?;
    table.insert("special_actions".to_string(), actions_val);
    toml::to_string_pretty(&table).map_err(|e| format!("Error serializando TOML: {e}"))
}

fn format_triggers_summary(triggers: &[GamepadButton]) -> String {
    if triggers.is_empty() {
        return "—".to_string();
    }
    triggers
        .iter()
        .map(|b| short_button_label(*b))
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_special_action_kind_es(kind: &SpecialActionKind) -> String {
    match kind {
        SpecialActionKind::DisconnectBt => "Desconectar BT".to_string(),
        SpecialActionKind::LoadProfile { profile_name } => {
            format!("Cargar perfil: {profile_name}")
        }
        SpecialActionKind::BatteryCheck => "Comprobar batería (LED)".to_string(),
        SpecialActionKind::PulseRumble { heavy, light } => {
            format!("Vibración ({heavy}/{light})")
        }
    }
}

fn render_special_actions_left_tab(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    hwnd_owner: *mut c_void,
    lang: UiLang,
) -> EditorAction {
    let pal = UiPalette::from_ui(ui);
    let mut action = EditorAction::None;

    if let Some(idx) = state.selected_action_idx
        && idx >= state.profile.special_actions.len()
    {
        state.selected_action_idx = None;
    }

    let has_sel = state.selected_action_idx.is_some();
    let btn_w = ((ui.available_width() - 18.0) / 4.0).max(80.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if draw_compact_wpf_button(ui, tr(lang, "Nueva acción"), Vec2::new(btn_w, 22.0), true)
            .clicked()
        {
            state.action_modal_error.clear();
            state.editing_action = Some((
                None,
                SpecialAction {
                    name: tr(lang, "Nueva acción").to_string(),
                    enabled: true,
                    triggers: vec![GamepadButton::Ps, GamepadButton::Share],
                    kind: SpecialActionKind::BatteryCheck,
                },
            ));
        }
        if draw_compact_wpf_button(
            ui,
            tr(lang, "Editar acción"),
            Vec2::new(btn_w, 22.0),
            has_sel,
        )
        .clicked()
            && let Some(idx) = state.selected_action_idx
            && let Some(item) = state.profile.special_actions.get(idx)
        {
            state.action_modal_error.clear();
            state.editing_action = Some((Some(idx), item.clone()));
        }
        if draw_compact_wpf_button(
            ui,
            tr(lang, "Quitar acción"),
            Vec2::new(btn_w, 22.0),
            has_sel,
        )
        .clicked()
            && let Some(idx) = state.selected_action_idx
            && idx < state.profile.special_actions.len()
        {
            state.profile.special_actions.remove(idx);
            state.selected_action_idx = if state.profile.special_actions.is_empty() {
                None
            } else {
                Some(idx.min(state.profile.special_actions.len() - 1))
            };
        }
        if draw_compact_wpf_button(
            ui,
            tr(lang, "Exportar acciones"),
            Vec2::new(btn_w, 22.0),
            true,
        )
        .clicked()
            && let Some(dest) = pick_save_toml_dialog(
                hwnd_owner,
                &format!("{}_special_actions", state.profile.name),
            )
        {
            action = match export_special_actions_toml(
                &state.profile.name,
                &state.profile.special_actions,
            )
            .and_then(|s| std::fs::write(&dest, s).map_err(|e| format!("Error exportando: {e}")))
            {
                Ok(()) => {
                    EditorAction::Status("Acciones especiales exportadas correctamente.".to_string())
                }
                Err(e) => EditorAction::Status(e),
            };
        }
    });

    ui.add_space(6.0);

    let table_w = ui.available_width().max(320.0);
    let table_h = (ui.available_height() - 4.0).max(180.0);
    let col_name_w = 150.0_f32.min(table_w * 0.42);
    let col_trig_w = 110.0_f32.min(table_w * 0.28);
    let col_act_w = (table_w - col_name_w - col_trig_w - 2.0).max(90.0);

    egui::Frame::new()
        .fill(pal.bg)
        .stroke(Stroke::new(1.0, pal.border))
        .inner_margin(egui::Margin::ZERO)
        .show(ui, |ui| {
            ui.set_min_size(Vec2::new(table_w, table_h));

            // Encabezado con columnas de ancho estrictamente fijo.
            let (hdr_rect, _) =
                ui.allocate_exact_size(Vec2::new(table_w, 22.0), egui::Sense::hover());
            let x0 = hdr_rect.left();
            let x1 = x0 + col_name_w;
            let x2 = x1 + 1.0 + col_trig_w;
            let x3 = (x2 + 1.0 + col_act_w).min(hdr_rect.right());
            let p = ui.painter();

            let draw_hdr = |p: &egui::Painter, left: f32, right: f32, title: &str| {
                let g = p.layout_no_wrap(
                    title.to_string(),
                    egui::FontId::proportional(12.0),
                    pal.text,
                );
                let cx = (left + right) * 0.5;
                p.galley(
                    Pos2::new(cx - g.size().x * 0.5, hdr_rect.center().y - g.size().y * 0.5),
                    g,
                    pal.text,
                );
            };
            draw_hdr(p, x0, x1, tr(lang, "Nombre"));
            p.rect_filled(
                Rect::from_min_max(Pos2::new(x1, hdr_rect.top()), Pos2::new(x1 + 1.0, hdr_rect.bottom())),
                CornerRadius::ZERO,
                pal.border,
            );
            draw_hdr(
                p,
                x1 + 1.0,
                x2,
                if lang == UiLang::En { "Trigger" } else { "Disparador" },
            );
            p.rect_filled(
                Rect::from_min_max(Pos2::new(x2, hdr_rect.top()), Pos2::new(x2 + 1.0, hdr_rect.bottom())),
                CornerRadius::ZERO,
                pal.border,
            );
            draw_hdr(
                p,
                x2 + 1.0,
                x3,
                if lang == UiLang::En { "Action" } else { "Acción" },
            );
            p.rect_filled(
                Rect::from_min_size(
                    Pos2::new(hdr_rect.left(), hdr_rect.bottom() - 1.0),
                    Vec2::new(table_w, 1.0),
                ),
                CornerRadius::ZERO,
                pal.border,
            );

            if state.profile.special_actions.is_empty() {
                ui.add_space(28.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(tr(lang, "Sin acciones especiales configuradas."))
                            .size(12.0)
                            .color(pal.disabled_text),
                    );
                });
            } else {
                let mut open_edit_idx: Option<usize> = None;
                egui::ScrollArea::vertical()
                    .id_salt("editor_special_actions_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for idx in 0..state.profile.special_actions.len() {
                            let selected = state.selected_action_idx == Some(idx);
                            let (row_rect, _) = ui.allocate_exact_size(
                                Vec2::new(table_w, 22.0),
                                egui::Sense::hover(),
                            );
                            if selected {
                                ui.painter().rect_filled(
                                    row_rect,
                                    CornerRadius::ZERO,
                                    pal.secondary_hover,
                                );
                            }

                            let rx0 = row_rect.left();
                            let rx1 = rx0 + col_name_w;
                            let rx2 = rx1 + 1.0 + col_trig_w;
                            let rx3 = row_rect.right();

                            let act = &mut state.profile.special_actions[idx];

                            // Celda 1: Checkbox + Nombre (anclado exacto [rx0..rx1]).
                            let c0_rect = Rect::from_min_max(
                                Pos2::new(rx0 + 4.0, row_rect.top()),
                                Pos2::new(rx1 - 2.0, row_rect.bottom()),
                            );
                            let mut cb_right = c0_rect.left() + 18.0;
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(c0_rect)
                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                |ui| {
                                    ui.set_clip_rect(c0_rect.intersect(ui.clip_rect()));
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    let cb = ui.checkbox(&mut act.enabled, "");
                                    cb_right = cb.rect.right();
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&act.name)
                                                .size(12.0)
                                                .color(pal.text),
                                        )
                                        .truncate(),
                                    );
                                },
                            );

                            // Celda 2: Disparador (anclado exacto [rx1+1..rx2]).
                            let c1_rect = Rect::from_min_max(
                                Pos2::new(rx1 + 5.0, row_rect.top()),
                                Pos2::new(rx2 - 2.0, row_rect.bottom()),
                            );
                            let trig_txt = format_triggers_summary(&act.triggers);
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(c1_rect)
                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                |ui| {
                                    ui.set_clip_rect(c1_rect.intersect(ui.clip_rect()));
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(trig_txt)
                                                .size(12.0)
                                                .color(pal.text),
                                        )
                                        .truncate(),
                                    );
                                },
                            );

                            // Celda 3: Acción (anclado exacto [rx2+1..rx3]).
                            let c2_rect = Rect::from_min_max(
                                Pos2::new(rx2 + 5.0, row_rect.top()),
                                Pos2::new(rx3 - 4.0, row_rect.bottom()),
                            );
                            let kind_txt = format_special_action_kind_es(&act.kind);
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(c2_rect)
                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                |ui| {
                                    ui.set_clip_rect(c2_rect.intersect(ui.clip_rect()));
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(kind_txt)
                                                .size(12.0)
                                                .color(pal.text),
                                        )
                                        .truncate(),
                                    );
                                },
                            );

                            let hit_rect = Rect::from_min_max(
                                Pos2::new(cb_right + 2.0, row_rect.top()),
                                row_rect.max,
                            );
                            let hit = ui.interact(
                                hit_rect,
                                ui.scope_id().with(("sa_row", idx)),
                                egui::Sense::click(),
                            );
                            if hit.clicked() {
                                state.selected_action_idx = Some(idx);
                            }
                            if hit.double_clicked() {
                                state.selected_action_idx = Some(idx);
                                open_edit_idx = Some(idx);
                            }
                        }
                    });
                if let Some(idx) = open_edit_idx
                    && let Some(item) = state.profile.special_actions.get(idx)
                {
                    state.action_modal_error.clear();
                    state.editing_action = Some((Some(idx), item.clone()));
                }
            }
        });

    action
}

// ================================================================================================
// COLUMNA IZQUIERDA — 3: CONTROLLER READINGS EN TIEMPO REAL (`wpf_03`)
// ================================================================================================

/// Orden visual de los 18 botones digitales en el tester (destacando primero los botones frontales y `△ Triángulo`).
const TESTER_BUTTONS: [(GamepadButton, &str, &str); 18] = [
    (GamepadButton::Triangle, "△", "△ Triángulo"),
    (GamepadButton::Circle, "○", "○ Círculo"),
    (GamepadButton::Cross, "✕", "✕ Cruz"),
    (GamepadButton::Square, "□", "□ Cuadrado"),
    (GamepadButton::L1, "L1", "L1"),
    (GamepadButton::R1, "R1", "R1"),
    (GamepadButton::L2Btn, "L2", "L2"),
    (GamepadButton::R2Btn, "R2", "R2"),
    (GamepadButton::DpadUp, "↑", "↑ Cruceta Arriba"),
    (GamepadButton::DpadDown, "↓", "↓ Cruceta Abajo"),
    (GamepadButton::DpadLeft, "←", "← Cruceta Izquierda"),
    (GamepadButton::DpadRight, "→", "→ Cruceta Derecha"),
    (GamepadButton::L3, "L3", "L3"),
    (GamepadButton::R3, "R3", "R3"),
    (GamepadButton::Share, "Share", "Share"),
    (GamepadButton::Options, "Opt", "Options"),
    (GamepadButton::Ps, "PS", "PS"),
    (GamepadButton::TouchButton, "Touch", "Click táctil"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum DebounceOverrideMode {
    GlobalProfile,
    InstantZero,
    CustomMs,
}

impl DebounceOverrideMode {
    const fn from_draft(draft: Option<u16>) -> Self {
        match draft {
            None => Self::GlobalProfile,
            Some(0) => Self::InstantZero,
            Some(_) => Self::CustomMs,
        }
    }

    const fn label_es(self) -> &'static str {
        match self {
            Self::GlobalProfile => "Perfil global",
            Self::InstantZero => "0 ms instantáneo",
            Self::CustomMs => "Personalizado (ms)",
        }
    }
}

#[derive(Clone, Copy)]
struct ButtonTileVisual {
    pressed: bool,
    selected: bool,
    presses: u32,
    bounces: u32,
    has_override: bool,
}

fn tester_button_label(btn: GamepadButton, lang: UiLang) -> &'static str {
    let es = TESTER_BUTTONS
        .iter()
        .find_map(|&(b, _, full)| (b == btn).then_some(full))
        .unwrap_or("△ Triángulo");
    tr(lang, es)
}

fn circularity_status_color(err_pct: f32) -> Color32 {
    if err_pct <= 8.0 {
        BAT_GREEN
    } else if err_pct <= 14.0 {
        BAT_AMBER
    } else {
        BAT_RED
    }
}

fn format_debounce_override_summary(
    override_ms: Option<u16>,
    profile_ms: u16,
    lang: UiLang,
) -> String {
    match override_ms {
        None => format!("{} ({profile_ms} ms)", tr(lang, "Perfil global")),
        Some(0) => tr(lang, "0 ms instantáneo").to_string(),
        Some(ms) => format!("{ms} ms"),
    }
}

/// Dibuja la pestaña `Controller Readings`: lecturas 2D/SixAxis/IMU clásicas arriba y
/// bloques interactivos de calibración por MAC, anti-snapback y tester digital debajo.
fn render_controller_readings_left_tab(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    controller_snap: Option<&ControllerSnapshot>,
    controller_calibration: Option<&ControllerCalibration>,
    lang: UiLang,
) -> EditorAction {
    let now_ms = state.calibration_clock_start.elapsed().as_millis() as u64;
    let active_mac = controller_snap.and_then(|s| normalize_calibration_mac(&s.mac));

    // Sincronizar analizadores y borrador de debounce si cambió el mando activo.
    let current_mac_key = active_mac.as_deref().unwrap_or("");
    if current_mac_key != state.last_cal_mac {
        state.last_cal_mac.clear();
        state.last_cal_mac.push_str(current_mac_key);
        state.sweep_active = false;
        state.snapback_ls.reset();
        state.snapback_rs.reset();
        state.bounce_tracker.reset();
        state.debounce_override_draft = controller_calibration
            .and_then(|c| c.button_debounce_override(state.selected_debounce_btn));
    }

    if let Some(snap) = controller_snap {
        if state.sweep_active {
            state.ls_sweep.record(snap.raw_lx, snap.raw_ly);
            state.rs_sweep.record(snap.raw_rx, snap.raw_ry);
            state.l2_sweep.record(snap.raw_l2);
            state.r2_sweep.record(snap.raw_r2);
        }
        state.snapback_ls.record(snap.raw_lx, snap.raw_ly, now_ms);
        state.snapback_rs.record(snap.raw_rx, snap.raw_ry, now_ms);
        state.bounce_tracker.record_mask(snap.buttons_mask, now_ms);
    }

    let mut action = EditorAction::None;

    egui::ScrollArea::vertical()
        .id_salt("editor_controller_readings_scroll")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 0,
                    right: 4,
                    top: 0,
                    bottom: 8,
                })
                .show(ui, |ui| {
                    let pal = UiPalette::from_ui(ui);
                    if let Some(snap) = controller_snap {
                        draw_controller_readings_live_summary(ui, &state.profile, snap);
                    } else {
                        egui::Frame::new()
                            .fill(pal.bg)
                            .stroke(Stroke::new(1.0, pal.border))
                            .inner_margin(egui::Margin::same(14))
                            .show(ui, |ui| {
                                ui.set_min_size(Vec2::new(ui.available_width(), 96.0));
                                ui.centered_and_justified(|ui| {
                                    ui.label(
                                        egui::RichText::new(
                                            "No hay mando conectado.\nConecta un mando para ver las lecturas en tiempo real.",
                                        )
                                        .size(12.5)
                                        .color(pal.disabled_text),
                                    );
                                });
                            });
                    }

                    ui.add_space(6.0);

                    // Bloque A — Calibración por MAC (LS/RS + L2/R2).
                    let act_a = draw_readings_calibration_group(
                        ui,
                        state,
                        controller_snap,
                        controller_calibration,
                        active_mac.as_deref(),
                        lang,
                    );
                    if matches!(action, EditorAction::None) && !matches!(act_a, EditorAction::None)
                    {
                        action = act_a;
                    }

                    ui.add_space(4.0);

                    // Bloque B — Analizador de Anti-Snapback (LS / RS).
                    let act_b = draw_readings_snapback_group(ui, state, lang);
                    if matches!(action, EditorAction::None) && !matches!(act_b, EditorAction::None)
                    {
                        action = act_b;
                    }

                    ui.add_space(4.0);

                    // Bloque C — Tester Digital y Debounce Individual (Triángulo △ y 18 botones).
                    let act_c = draw_readings_button_tester_group(
                        ui,
                        state,
                        controller_snap,
                        controller_calibration,
                        active_mac.as_deref(),
                        lang,
                    );
                    if matches!(action, EditorAction::None) && !matches!(act_c, EditorAction::None)
                    {
                        action = act_c;
                    }
                });
        });

    action
}

/// Dibuja las lecturas clásicas 2D/SixAxis/L2-R2/IMU idénticas a `ControllerReadingsControl.xaml`.
fn draw_controller_readings_live_summary(
    ui: &mut egui::Ui,
    profile: &ProfileConfig,
    snap: &ControllerSnapshot,
) {
    let pal = UiPalette::from_ui(ui);
    let readings_border = if pal.dark { READINGS_BORDER } else { pal.border };

    let avail_w = ui.available_width().max(360.0);

    // 1. Cabecera plana sin cajas ni glifos rotos (`#1  Retardo de entrada: X,XX ms   Batería: XX%`).
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.label(
            egui::RichText::new(format!("#{}", snap.slot + 1))
                .size(12.5)
                .strong()
                .color(pal.text),
        );
        let lat_str = format!("Retardo de entrada: {:.2} ms", snap.latency_ms).replace('.', ",");
        ui.label(egui::RichText::new(lat_str).size(12.0).color(pal.text));
        ui.add_space(22.0);
        ui.label(
            egui::RichText::new(format!("Batería: {}%", snap.battery))
                .size(12.0)
                .color(pal.text),
        );
    });

    ui.add_space(10.0);

    // 2. Tres cuadrados blancos lado a lado (`Stick izquierdo`, `Stick derecho`, `SixAxis`).
    let col_gap = 10.0;
    let col_w = ((avail_w - col_gap * 2.0) / 3.0).max(112.0);
    let box_size = (col_w - 6.0).clamp(108.0, 128.0);

    let sa_x_in = (-f32::from(snap.accel[0]) / 64.0).round() as i32;
    let sa_z_in = (f32::from(snap.accel[2]) / 64.0).round() as i32;

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = col_gap;

        // Stick izquierdo
        ui.allocate_ui_with_layout(
            Vec2::new(col_w, box_size + 84.0),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.label(egui::RichText::new("Stick izquierdo").size(12.0).color(pal.text));
                ui.add_space(14.0);
                draw_wpf_stick_square(
                    ui,
                    box_size,
                    profile.ls_axis.deadzone,
                    (snap.raw_lx, snap.raw_ly),
                    (snap.lx, snap.ly),
                );
                ui.add_space(6.0);
                draw_readings_pair_row(ui, "LX (I):", snap.raw_lx as i32, "LX (O):", snap.lx as i32);
                draw_readings_pair_row(ui, "LY (I):", snap.raw_ly as i32, "LY (O):", snap.ly as i32);
            },
        );

        // Stick derecho
        ui.allocate_ui_with_layout(
            Vec2::new(col_w, box_size + 84.0),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.label(egui::RichText::new("Stick derecho").size(12.0).color(pal.text));
                ui.add_space(14.0);
                draw_wpf_stick_square(
                    ui,
                    box_size,
                    profile.rs_axis.deadzone,
                    (snap.raw_rx, snap.raw_ry),
                    (snap.rx, snap.ry),
                );
                ui.add_space(6.0);
                draw_readings_pair_row(ui, "RX (I):", snap.raw_rx as i32, "RX (O):", snap.rx as i32);
                draw_readings_pair_row(ui, "RY (I):", snap.raw_ry as i32, "RY (O):", snap.ry as i32);
            },
        );

        // SixAxis
        ui.allocate_ui_with_layout(
            Vec2::new(col_w, box_size + 96.0),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(
                            "SixAxis: El eje X está invertido para facilitar la lectura",
                        )
                        .size(11.5)
                        .color(pal.text),
                    )
                    .wrap(),
                );
                ui.add_space(2.0);
                draw_wpf_sixaxis_square(ui, box_size, sa_x_in, sa_z_in);
                ui.add_space(6.0);
                draw_readings_pair_row(ui, "X (I):", sa_x_in, "X (O):", 0);
                draw_readings_pair_row(ui, "Z (I):", sa_z_in, "Z (O):", 0);
            },
        );
    });

    ui.add_space(22.0);

    // 3. Mitad inferior: izquierda sliders verticales L2/R2 + I/O + TX/TY; derecha recuadro blanco con 6 sliders IMU.
    let left_half_w = (avail_w * 0.40).clamp(158.0, 186.0);
    let right_half_w = (avail_w - left_half_w - 8.0).max(185.0);

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;

        // Izquierda: L2, R2 verticales + lecturas I/O y TX/TY.
        ui.allocate_ui_with_layout(
            Vec2::new(left_half_w, 134.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_max_width(left_half_w);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    draw_vertical_trigger_slider(ui, "L2", true, snap.raw_l2, 82.0);
                    draw_vertical_trigger_slider(ui, "R2", false, snap.raw_r2, 82.0);
                });
                ui.add_space(4.0);
                let tx = if snap.touch0_active { snap.touch0_x } else { 0 };
                let ty = if snap.touch0_active { snap.touch0_y } else { 0 };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(format!("I:   {}", snap.raw_l2))
                                .size(11.5)
                                .color(pal.text),
                        );
                        ui.label(
                            egui::RichText::new(format!("O:   {}", snap.l2))
                                .size(11.5)
                                .color(pal.text),
                        );
                    });
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(format!("I:   {}", snap.raw_r2))
                                .size(11.5)
                                .color(pal.text),
                        );
                        ui.label(
                            egui::RichText::new(format!("O:   {}", snap.r2))
                                .size(11.5)
                                .color(pal.text),
                        );
                    });
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(format!("TX:  {tx}"))
                                .size(11.5)
                                .color(pal.text),
                        );
                        ui.label(
                            egui::RichText::new(format!("TY:  {ty}"))
                                .size(11.5)
                                .color(pal.text),
                        );
                    });
                });
            },
        );

        // Derecha: recuadro de borde blanco con ancho estricto (`right_half_w`) y 2 subcolumnas fijas (`Giroscopio` + `Acelerar`).
        let imu_box_h: f32 = 112.0;
        let imu_inner_w = (right_half_w - 16.0).max(170.0);
        let imu_inner_h = (imu_box_h - 16.0).max(88.0);
        ui.allocate_ui_with_layout(
            Vec2::new(right_half_w, imu_box_h),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_max_width(right_half_w);
                egui::Frame::new()
                    .fill(pal.bg)
                    .stroke(Stroke::new(1.0, readings_border))
                    .inner_margin(egui::Margin::symmetric(8, 8))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(imu_inner_w, imu_inner_h));
                        ui.set_max_width(imu_inner_w);

                        let col_gap = 8.0;
                        let gyro_col_w = ((imu_inner_w - col_gap) * 0.56).floor();
                        let accel_col_w = (imu_inner_w - col_gap - gyro_col_w).max(60.0);
                        let gyro_slider_w = (gyro_col_w - 42.0).clamp(44.0, 82.0);
                        let accel_slider_w = (accel_col_w - 20.0).clamp(44.0, 82.0);

                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = col_gap;

                            // Subcolumna fija Giroscopio (`Guiña`, `Cabec`, `Alabe`)
                            ui.allocate_ui_with_layout(
                                Vec2::new(gyro_col_w, imu_inner_h),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| {
                                    ui.set_max_width(gyro_col_w);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(gyro_col_w, 16.0),
                                        egui::Layout::top_down(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new("Giroscopio")
                                                    .size(12.0)
                                                    .color(pal.text),
                                            );
                                        },
                                    );
                                    ui.add_space(4.0);
                                    for (lbl, val) in [
                                        ("Guiña", snap.gyro[0]),
                                        ("Cabec", snap.gyro[1]),
                                        ("Alabe", snap.gyro[2]),
                                    ] {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            ui.add_sized(
                                                Vec2::new(36.0, 16.0),
                                                egui::Label::new(
                                                    egui::RichText::new(lbl)
                                                        .size(11.5)
                                                        .color(pal.text),
                                                )
                                                .truncate(),
                                            );
                                            draw_readonly_horizontal_slider(
                                                ui,
                                                f32::from(val),
                                                -9000.0,
                                                9000.0,
                                                gyro_slider_w,
                                            );
                                        });
                                        ui.add_space(4.0);
                                    }
                                },
                            );

                            // Subcolumna fija Acelerar (`X`, `Y`, `Z`)
                            ui.allocate_ui_with_layout(
                                Vec2::new(accel_col_w, imu_inner_h),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| {
                                    ui.set_max_width(accel_col_w);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(accel_col_w, 16.0),
                                        egui::Layout::top_down(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new("Acelerar")
                                                    .size(12.0)
                                                    .color(pal.text),
                                            );
                                        },
                                    );
                                    ui.add_space(4.0);
                                    for (lbl, val) in [
                                        ("X", snap.accel[0]),
                                        ("Y", snap.accel[1]),
                                        ("Z", snap.accel[2]),
                                    ] {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            ui.add_sized(
                                                Vec2::new(14.0, 16.0),
                                                egui::Label::new(
                                                    egui::RichText::new(lbl)
                                                        .size(11.5)
                                                        .color(pal.text),
                                                ),
                                            );
                                            draw_readonly_horizontal_slider(
                                                ui,
                                                f32::from(val),
                                                -16384.0,
                                                16384.0,
                                                accel_slider_w,
                                            );
                                        });
                                        ui.add_space(4.0);
                                    }
                                },
                            );
                        });
                    });
            },
        );
    });
}

/// Bloque A — Calibración persistente por dirección MAC (centros, barrido 360°, circularidad y topes L2/R2).
fn draw_readings_calibration_group(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    controller_snap: Option<&ControllerSnapshot>,
    controller_calibration: Option<&ControllerCalibration>,
    active_mac: Option<&str>,
    lang: UiLang,
) -> EditorAction {
    let mut action = EditorAction::None;
    let pal = UiPalette::from_ui(ui);

    draw_editor_group_box(
        ui,
        tr(lang, "Calibración por MAC (LS/RS + L2/R2)"),
        240.0,
        |ui| {
            let has_active_cal = controller_calibration.is_some_and(|c| {
                c.ls.enabled
                    || c.rs.enabled
                    || c.l2.enabled
                    || c.r2.enabled
                    || !c.button_debounce_overrides.is_empty()
            });

            if let Some(mac) = active_mac {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 2.0);
                    ui.label(
                        egui::RichText::new(format!("MAC: {mac}"))
                            .size(11.5)
                            .strong()
                            .color(pal.text),
                    );
                    let (badge_txt, badge_col) = if has_active_cal {
                        (tr(lang, "Calibración activa"), BAT_GREEN)
                    } else {
                        (tr(lang, "Sin calibrar"), pal.disabled_text)
                    };
                    ui.label(
                        egui::RichText::new(format!("· {badge_txt}"))
                            .size(11.5)
                            .color(badge_col),
                    );
                });
            } else {
                let warn_msg = if controller_snap.is_none() {
                    tr(
                        lang,
                        "Sin mando conectado — conecta un mando para calibrar por MAC.",
                    )
                } else {
                    tr(lang, "MAC no disponible para este mando.")
                };
                ui.label(egui::RichText::new(warn_msg).size(11.5).color(BAT_AMBER));
            }

            let ls_cx = controller_calibration.map_or(128.0, |c| c.ls.center_x);
            let ls_cy = controller_calibration.map_or(128.0, |c| c.ls.center_y);
            let rs_cx = controller_calibration.map_or(128.0, |c| c.rs.center_x);
            let rs_cy = controller_calibration.map_or(128.0, |c| c.rs.center_y);

            ui.label(
                egui::RichText::new(format!(
                    "{} LS ({ls_cx:.1}, {ls_cy:.1}) · RS ({rs_cx:.1}, {rs_cy:.1})",
                    tr(lang, "Centros:")
                ))
                .size(11.5)
                .color(pal.text),
            );

            if state.sweep_active {
                let ls_sec = state.ls_sweep.sectors_covered();
                let rs_sec = state.rs_sweep.sectors_covered();
                let ls_err = state.ls_sweep.circularity_error_pct();
                let rs_err = state.rs_sweep.circularity_error_pct();
                let (lx0, lx1, ly0, ly1) = state.ls_sweep.bounds();
                let (rx0, rx1, ry0, ry1) = state.rs_sweep.bounds();

                ui.label(
                    egui::RichText::new(tr(
                        lang,
                        "Gira ambos sticks 360° al tope y pulsa L2/R2 a fondo, luego guarda.",
                    ))
                    .size(11.0)
                    .color(ACCENT_CYAN),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 2.0);
                    ui.label(
                        egui::RichText::new(format!(
                            "{} LS: {ls_sec}/36 · RS: {rs_sec}/36",
                            tr(lang, "Sectores 360°:")
                        ))
                        .size(11.5)
                        .strong()
                        .color(ACCENT_CYAN),
                    );
                });
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 2.0);
                    ui.label(
                        egui::RichText::new(tr(lang, "Circularidad:"))
                            .size(11.5)
                            .color(pal.text),
                    );
                    ui.label(
                        egui::RichText::new(format!("LS {ls_err:.1}%"))
                            .size(11.5)
                            .color(circularity_status_color(ls_err)),
                    );
                    ui.label(egui::RichText::new("·").size(11.5).color(pal.disabled_text));
                    ui.label(
                        egui::RichText::new(format!("RS {rs_err:.1}%"))
                            .size(11.5)
                            .color(circularity_status_color(rs_err)),
                    );
                });
                ui.label(
                    egui::RichText::new(format!(
                        "LS X:{lx0}..{lx1} Y:{ly0}..{ly1} · RS X:{rx0}..{rx1} Y:{ry0}..{ry1}"
                    ))
                    .size(10.5)
                    .color(pal.disabled_text),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "{} L2 {}..{} · R2 {}..{}",
                        tr(lang, "Gatillos:"),
                        state.l2_sweep.rest_min(),
                        state.l2_sweep.full_max(),
                        state.r2_sweep.rest_min(),
                        state.r2_sweep.full_max(),
                    ))
                    .size(11.5)
                    .color(pal.text),
                );
            } else {
                let ls_err = controller_calibration.map_or(0.0, |c| c.ls.circularity_error_pct);
                let rs_err = controller_calibration.map_or(0.0, |c| c.rs.circularity_error_pct);
                let ls_en = controller_calibration.is_some_and(|c| c.ls.enabled);
                let rs_en = controller_calibration.is_some_and(|c| c.rs.enabled);
                let l2_min = controller_calibration.map_or(0, |c| c.l2.rest_min);
                let l2_max = controller_calibration.map_or(255, |c| c.l2.full_max);
                let r2_min = controller_calibration.map_or(0, |c| c.r2.rest_min);
                let r2_max = controller_calibration.map_or(255, |c| c.r2.full_max);

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 2.0);
                    ui.label(
                        egui::RichText::new(tr(lang, "Circularidad:"))
                            .size(11.5)
                            .color(pal.text),
                    );
                    ui.label(
                        egui::RichText::new(format!("LS {ls_err:.1}%"))
                            .size(11.5)
                            .color(if ls_en {
                                circularity_status_color(ls_err)
                            } else {
                                pal.disabled_text
                            }),
                    );
                    ui.label(egui::RichText::new("·").size(11.5).color(pal.disabled_text));
                    ui.label(
                        egui::RichText::new(format!("RS {rs_err:.1}%"))
                            .size(11.5)
                            .color(if rs_en {
                                circularity_status_color(rs_err)
                            } else {
                                pal.disabled_text
                            }),
                    );
                });
                ui.label(
                    egui::RichText::new(format!(
                        "{} L2 {l2_min}..{l2_max} · R2 {r2_min}..{r2_max}",
                        tr(lang, "Gatillos:")
                    ))
                    .size(11.5)
                    .color(pal.text),
                );
            }

            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                let can_center = controller_snap.is_some() && !state.sweep_active;
                if draw_compact_wpf_button(
                    ui,
                    tr(lang, "Calibrar centro (64 muestras)"),
                    Vec2::new(140.0, 22.0),
                    can_center,
                )
                .clicked()
                {
                    action = EditorAction::CalibrateStickCenter;
                }

                let sweep_lbl = if state.sweep_active {
                    tr(lang, "Guardar barrido 360°")
                } else {
                    tr(lang, "Iniciar barrido 360°")
                };
                if draw_compact_wpf_button(
                    ui,
                    sweep_lbl,
                    Vec2::new(126.0, 22.0),
                    active_mac.is_some(),
                )
                .clicked()
                {
                    if !state.sweep_active {
                        let l2_rest = controller_calibration
                            .filter(|c| c.l2.enabled)
                            .map_or_else(
                                || controller_snap.map_or(0, |s| s.raw_l2.min(48)),
                                |c| c.l2.rest_min,
                            );
                        let r2_rest = controller_calibration
                            .filter(|c| c.r2.enabled)
                            .map_or_else(
                                || controller_snap.map_or(0, |s| s.raw_r2.min(48)),
                                |c| c.r2.rest_min,
                            );
                        state.ls_sweep = StickSweepTracker::new(ls_cx, ls_cy);
                        state.rs_sweep = StickSweepTracker::new(rs_cx, rs_cy);
                        state.l2_sweep = TriggerSweepTracker::new(l2_rest);
                        state.r2_sweep = TriggerSweepTracker::new(r2_rest);
                        state.sweep_active = true;
                    } else {
                        state.sweep_active = false;
                        if let Some(mac) = active_mac {
                            let mut cal = controller_calibration.cloned().unwrap_or_default();
                            if state.ls_sweep.sectors_covered() > 0 {
                                cal.ls = state.ls_sweep.finalize();
                            }
                            if state.rs_sweep.sectors_covered() > 0 {
                                cal.rs = state.rs_sweep.finalize();
                            }
                            if state.l2_sweep.full_max()
                                > state.l2_sweep.rest_min().saturating_add(16)
                            {
                                cal.l2 = state.l2_sweep.finalize();
                            }
                            if state.r2_sweep.full_max()
                                > state.r2_sweep.rest_min().saturating_add(16)
                            {
                                cal.r2 = state.r2_sweep.finalize();
                            }
                            action = EditorAction::SaveCalibration {
                                mac: mac.to_string(),
                                calibration: cal,
                            };
                        }
                    }
                }

                if state.sweep_active
                    && draw_compact_wpf_button(
                        ui,
                        tr(lang, "Cancelar"),
                        Vec2::new(60.0, 22.0),
                        true,
                    )
                    .clicked()
                {
                    state.sweep_active = false;
                }

                if draw_compact_wpf_button(
                    ui,
                    tr(lang, "Restablecer"),
                    Vec2::new(72.0, 22.0),
                    active_mac.is_some(),
                )
                .clicked()
                    && let Some(mac) = active_mac
                {
                    state.sweep_active = false;
                    state.debounce_override_draft = None;
                    action = EditorAction::ResetCalibration {
                        mac: mac.to_string(),
                    };
                }
            });
        },
    );

    action
}

/// Bloque B — Analizador en tiempo real de rebotes de retorno (Anti-Snapback) para LS y RS.
fn draw_readings_snapback_group(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    lang: UiLang,
) -> EditorAction {
    let mut action = EditorAction::None;
    let pal = UiPalette::from_ui(ui);

    draw_editor_group_box(
        ui,
        tr(lang, "Analizador de Anti-Snapback (LS / RS)"),
        240.0,
        |ui| {
            ui.label(
                egui::RichText::new(tr(
                    lang,
                    "Inclina al tope y suelta rápido el stick para medir rebotes de retorno.",
                ))
                .size(11.0)
                .color(pal.disabled_text),
            );

            if let Some(msg) = draw_snapback_stick_row(
                ui,
                "LS",
                &state.snapback_ls,
                &mut state.profile.ls_axis,
                lang,
            ) {
                action = EditorAction::Status(msg);
            }
            if let Some(msg) = draw_snapback_stick_row(
                ui,
                "RS",
                &state.snapback_rs,
                &mut state.profile.rs_axis,
                lang,
            ) && matches!(action, EditorAction::None)
            {
                action = EditorAction::Status(msg);
            }

            ui.horizontal(|ui| {
                if draw_compact_wpf_button(ui, tr(lang, "Reiniciar"), Vec2::new(66.0, 20.0), true)
                    .clicked()
                {
                    state.snapback_ls.reset();
                    state.snapback_rs.reset();
                }
            });
        },
    );

    action
}

fn draw_snapback_stick_row(
    ui: &mut egui::Ui,
    stick_label: &str,
    analyzer: &SnapbackAnalyzer,
    axis_cfg: &mut StickAxisConfig,
    lang: UiLang,
) -> Option<String> {
    let pal = UiPalette::from_ui(ui);
    let rebounds = analyzer.detected_rebounds();
    let max_delta = analyzer.max_rebound_delta();
    let suggested = analyzer.suggested_config();
    let mut applied_msg = None;

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 3.0);
        ui.label(
            egui::RichText::new(format!("{stick_label}:"))
                .size(11.5)
                .strong()
                .color(pal.text),
        );
        ui.label(
            egui::RichText::new(format!("{} {rebounds}", tr(lang, "Rebotes:")))
                .size(11.5)
                .color(if rebounds > 0 { BAT_RED } else { pal.text }),
        );
        ui.label(
            egui::RichText::new(format!("{} {max_delta:.0}", tr(lang, "Δ máx:")))
                .size(11.5)
                .color(pal.text),
        );
        if let Some((delta, timeout)) = suggested {
            ui.label(
                egui::RichText::new(format!(
                    "{} {delta:.0} u / {timeout} ms",
                    tr(lang, "Sugerido:")
                ))
                .size(11.5)
                .color(ACCENT_CYAN),
            );
            if draw_compact_wpf_button(
                ui,
                tr(lang, "Aplicar al perfil"),
                Vec2::new(96.0, 20.0),
                true,
            )
            .clicked()
            {
                axis_cfg.anti_snapback = true;
                axis_cfg.anti_snapback_delta = delta;
                axis_cfg.anti_snapback_timeout_ms = timeout;
                applied_msg = Some(if lang == UiLang::En {
                    format!(
                        "Anti-Snapback {stick_label} applied to profile (Δ {delta:.0}, {timeout} ms)."
                    )
                } else {
                    format!(
                        "Anti-Snapback {stick_label} aplicado al perfil (Δ {delta:.0}, {timeout} ms)."
                    )
                });
            }
        }
    });

    applied_msg
}

/// Bloque C — Cuadrícula de prueba digital de los 18 botones, detector de rebotes `< 35 ms` y debounce por MAC.
fn draw_readings_button_tester_group(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    controller_snap: Option<&ControllerSnapshot>,
    controller_calibration: Option<&ControllerCalibration>,
    active_mac: Option<&str>,
    lang: UiLang,
) -> EditorAction {
    let mut action = EditorAction::None;
    let pal = UiPalette::from_ui(ui);

    draw_editor_group_box(
        ui,
        tr(lang, "Tester Digital y Debounce Individual"),
        240.0,
        |ui| {
            let mask = controller_snap.map_or(0, |s| s.buttons_mask);
            let tile_w = ((ui.available_width() - 5.0 * 4.0) / 6.0).clamp(44.0, 74.0);
            let profile_db_ms = state.profile.button_debounce_ms;

            // Cuadrícula compacta 6×3 con los 18 botones digitales (Triángulo △ primero).
            for row in TESTER_BUTTONS.chunks(6) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for &(btn, short_lbl, full_es) in row {
                        let pressed = is_button_pressed_in_mask(mask, btn);
                        let presses = state.bounce_tracker.press_count(btn);
                        let bounces = state.bounce_tracker.bounce_count(btn);
                        let saved_ov = controller_calibration
                            .and_then(|c| c.button_debounce_override(btn));
                        let vis = ButtonTileVisual {
                            pressed,
                            selected: state.selected_debounce_btn == btn,
                            presses,
                            bounces,
                            has_override: saved_ov.is_some(),
                        };

                        let resp = draw_button_tester_tile(ui, short_lbl, tile_w, vis);
                        let mut tip = format!(
                            "{}\n{} {presses}",
                            tr(lang, full_es),
                            tr(lang, "Pulsaciones:")
                        );
                        if bounces > 0 {
                            tip.push_str(&format!(
                                "\n{} {bounces}",
                                tr(lang, "Rebotes (< 35 ms):")
                            ));
                            if let Some(min_ms) = state.bounce_tracker.shortest_bounce_ms(btn) {
                                tip.push_str(&format!(" · {} {min_ms} ms", tr(lang, "Mín:")));
                            }
                            if let Some(sug_ms) = state.bounce_tracker.suggested_debounce_ms(btn) {
                                tip.push_str(&format!(" · {} {sug_ms} ms", tr(lang, "Sugerido:")));
                            }
                        } else {
                            tip.push_str(&format!("\n{}", tr(lang, "Sin rebotes (< 35 ms)")));
                        }
                        tip.push_str(&format!(
                            "\n{} {}",
                            tr(lang, "Guardado (MAC):"),
                            format_debounce_override_summary(saved_ov, profile_db_ms, lang)
                        ));

                        if resp.on_hover_text(tip).clicked() {
                            state.selected_debounce_btn = btn;
                            state.debounce_override_draft = saved_ov;
                        }
                    }
                });
            }

            // Alerta roja resumida si cualquier botón presenta rebotes < 35 ms.
            let mut bouncing_items = Vec::new();
            for &(btn, _, full_es) in &TESTER_BUTTONS {
                let b = state.bounce_tracker.bounce_count(btn);
                if b > 0 {
                    bouncing_items.push(format!("{} ({b})", tr(lang, full_es)));
                }
            }
            if !bouncing_items.is_empty() {
                ui.label(
                    egui::RichText::new(format!(
                        "{} {}",
                        tr(lang, "Alerta de rebote (< 35 ms):"),
                        bouncing_items.join(", ")
                    ))
                    .size(11.0)
                    .strong()
                    .color(BAT_RED),
                );
            }

            ui.add_space(2.0);
            draw_dark_separator(ui);
            ui.add_space(2.0);

            // Selector de botón objetivo (por defecto Triángulo △) + Reiniciar contador.
            let prev_btn = state.selected_debounce_btn;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                ui.label(egui::RichText::new(tr(lang, "Botón:")).size(11.5).color(pal.text));
                egui::ComboBox::from_id_salt("readings_debounce_btn_combo")
                    .width(136.0)
                    .selected_text(tester_button_label(state.selected_debounce_btn, lang))
                    .show_ui(ui, |ui| {
                        for &(btn, _, full_es) in &TESTER_BUTTONS {
                            ui.selectable_value(
                                &mut state.selected_debounce_btn,
                                btn,
                                tr(lang, full_es),
                            );
                        }
                    });
                if draw_compact_wpf_button(ui, tr(lang, "Reiniciar"), Vec2::new(66.0, 20.0), true)
                    .clicked()
                {
                    state.bounce_tracker.reset();
                }
            });
            if state.selected_debounce_btn != prev_btn {
                state.debounce_override_draft = controller_calibration
                    .and_then(|c| c.button_debounce_override(state.selected_debounce_btn));
            }

            // Estadísticas de pulsaciones, rebotes y sugerencia para el botón seleccionado.
            let sel_btn = state.selected_debounce_btn;
            let sel_presses = state.bounce_tracker.press_count(sel_btn);
            let sel_bounces = state.bounce_tracker.bounce_count(sel_btn);
            let sel_shortest = state.bounce_tracker.shortest_bounce_ms(sel_btn);
            let sel_suggested = state.bounce_tracker.suggested_debounce_ms(sel_btn);

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 3.0);
                ui.label(
                    egui::RichText::new(format!("{} {sel_presses}", tr(lang, "Pulsaciones:")))
                        .size(11.5)
                        .color(pal.text),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "{} {sel_bounces}",
                        tr(lang, "Rebotes (< 35 ms):")
                    ))
                    .size(11.5)
                    .color(if sel_bounces > 0 { BAT_RED } else { pal.text }),
                );
                if let Some(min_ms) = sel_shortest {
                    ui.label(
                        egui::RichText::new(format!("{} {min_ms} ms", tr(lang, "Mín:")))
                            .size(11.5)
                            .color(BAT_RED),
                    );
                }
                if let Some(sug_ms) = sel_suggested {
                    ui.label(
                        egui::RichText::new(format!("{} {sug_ms} ms", tr(lang, "Sugerido:")))
                            .size(11.5)
                            .color(ACCENT_CYAN),
                    );
                    if draw_compact_wpf_button(
                        ui,
                        tr(lang, "Usar sugerido"),
                        Vec2::new(82.0, 20.0),
                        true,
                    )
                    .clicked()
                    {
                        state.debounce_override_draft =
                            Some(sug_ms.clamp(1, MAX_BUTTON_DEBOUNCE_OVERRIDE_MS));
                    }
                }
            });

            // Control de debounce individual (Perfil global / 0 ms instantáneo / 1..=200 ms) + Guardar (MAC).
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                ui.label(
                    egui::RichText::new(tr(lang, "Debounce:"))
                        .size(11.5)
                        .color(pal.text),
                );

                let prev_mode = DebounceOverrideMode::from_draft(state.debounce_override_draft);
                let mut mode = prev_mode;
                egui::ComboBox::from_id_salt("readings_debounce_mode_combo")
                    .width(136.0)
                    .selected_text(tr(lang, mode.label_es()))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut mode,
                            DebounceOverrideMode::GlobalProfile,
                            tr(lang, DebounceOverrideMode::GlobalProfile.label_es()),
                        );
                        ui.selectable_value(
                            &mut mode,
                            DebounceOverrideMode::InstantZero,
                            tr(lang, DebounceOverrideMode::InstantZero.label_es()),
                        );
                        ui.selectable_value(
                            &mut mode,
                            DebounceOverrideMode::CustomMs,
                            tr(lang, DebounceOverrideMode::CustomMs.label_es()),
                        );
                    });
                if mode != prev_mode {
                    state.debounce_override_draft = match mode {
                        DebounceOverrideMode::GlobalProfile => None,
                        DebounceOverrideMode::InstantZero => Some(0),
                        DebounceOverrideMode::CustomMs => Some(
                            sel_suggested
                                .unwrap_or(20)
                                .clamp(1, MAX_BUTTON_DEBOUNCE_OVERRIDE_MS),
                        ),
                    };
                }

                if let Some(ms) = state.debounce_override_draft
                    && ms >= 1
                {
                    let mut ms_i16 = ms.clamp(1, MAX_BUTTON_DEBOUNCE_OVERRIDE_MS) as i16;
                    if wpf_i16_updown(
                        ui,
                        ("readings_debounce_ms", sel_btn.index()),
                        &mut ms_i16,
                        1,
                        MAX_BUTTON_DEBOUNCE_OVERRIDE_MS as i16,
                        1,
                        60.0,
                        true,
                    ) {
                        state.debounce_override_draft = Some(
                            ms_i16.clamp(1, MAX_BUTTON_DEBOUNCE_OVERRIDE_MS as i16) as u16,
                        );
                    }
                    ui.label(egui::RichText::new("ms").size(11.5).color(pal.text));
                }

                if draw_compact_wpf_button(
                    ui,
                    tr(lang, "Guardar debounce (MAC)"),
                    Vec2::new(136.0, 22.0),
                    active_mac.is_some(),
                )
                .clicked()
                    && let Some(mac) = active_mac
                {
                    let mut cal = controller_calibration.cloned().unwrap_or_default();
                    cal.set_button_debounce_override(
                        sel_btn,
                        state
                            .debounce_override_draft
                            .map(|v| v.min(MAX_BUTTON_DEBOUNCE_OVERRIDE_MS)),
                    );
                    action = EditorAction::SaveCalibration {
                        mac: mac.to_string(),
                        calibration: cal,
                    };
                }
            });

            let saved_ov = controller_calibration.and_then(|c| c.button_debounce_override(sel_btn));
            ui.label(
                egui::RichText::new(format!(
                    "{} {}",
                    tr(lang, "Guardado (MAC):"),
                    format_debounce_override_summary(saved_ov, profile_db_ms, lang)
                ))
                .size(11.0)
                .color(pal.disabled_text),
            );
        },
    );

    action
}

/// Dibuja una celda interactiva del tester digital: cian `#0891B2` al pulsar y borde rojo si registró rebotes.
fn draw_button_tester_tile(
    ui: &mut egui::Ui,
    short_label: &str,
    tile_w: f32,
    vis: ButtonTileVisual,
) -> egui::Response {
    let pal = UiPalette::from_ui(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(tile_w, 26.0), egui::Sense::click());
    let fill = if vis.pressed {
        ACCENT_CYAN
    } else if vis.bounces > 0 {
        if pal.dark {
            Color32::from_rgb(0x3B, 0x16, 0x1A)
        } else {
            Color32::from_rgb(0xFD, 0xE8, 0xE8)
        }
    } else if vis.selected || resp.hovered() {
        pal.secondary_hover
    } else {
        pal.input_bg
    };
    let border_stroke = if vis.bounces > 0 {
        Stroke::new(1.5, BAT_RED)
    } else if vis.selected {
        Stroke::new(1.5, ACCENT_CYAN)
    } else if vis.pressed {
        Stroke::new(1.0, Color32::WHITE)
    } else if resp.hovered() {
        Stroke::new(1.0, ACCENT_CYAN)
    } else {
        Stroke::new(1.0, pal.border)
    };
    let text_col = if vis.pressed { Color32::WHITE } else { pal.text };

    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(2), fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(2),
        border_stroke,
        egui::StrokeKind::Inside,
    );

    let main_galley = p.layout_no_wrap(
        short_label.to_string(),
        egui::FontId::proportional(11.5),
        text_col,
    );
    let main_pos = if vis.presses > 0 {
        Pos2::new(
            (rect.left() + 5.0).min(rect.center().x - main_galley.size().x * 0.5),
            rect.center().y - main_galley.size().y * 0.5,
        )
    } else {
        Pos2::new(
            rect.center().x - main_galley.size().x * 0.5,
            rect.center().y - main_galley.size().y * 0.5,
        )
    };
    p.galley(main_pos, main_galley, text_col);

    if vis.presses > 0 {
        let count_str = if vis.presses > 999 {
            "999+".to_string()
        } else {
            vis.presses.to_string()
        };
        let count_col = if vis.pressed {
            Color32::WHITE
        } else if vis.bounces > 0 {
            BAT_RED
        } else {
            pal.disabled_text
        };
        let count_galley = p.layout_no_wrap(count_str, egui::FontId::proportional(9.5), count_col);
        p.galley(
            Pos2::new(
                rect.right() - count_galley.size().x - 3.5,
                rect.bottom() - count_galley.size().y - 2.0,
            ),
            count_galley,
            count_col,
        );
    }

    if vis.bounces > 0 {
        p.circle_filled(Pos2::new(rect.right() - 4.5, rect.top() + 4.5), 2.6, BAT_RED);
    }
    if vis.has_override {
        let ov_col = if vis.pressed {
            Color32::WHITE
        } else {
            ACCENT_CYAN
        };
        p.circle_filled(Pos2::new(rect.left() + 4.5, rect.top() + 4.5), 2.0, ov_col);
    }

    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn draw_readings_pair_row(ui: &mut egui::Ui, l1: &str, v1: i32, l2: &str, v2: i32) {
    let pal = UiPalette::from_ui(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(
            egui::RichText::new(format!("{l1} {v1:<3}"))
                .size(11.5)
                .color(pal.text),
        );
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(format!("{l2} {v2}"))
                .size(11.5)
                .color(pal.text),
        );
    });
}

fn draw_wpf_stick_square(
    ui: &mut egui::Ui,
    size: f32,
    deadzone: f32,
    raw: (u8, u8),
    mapped: (u8, u8),
) {
    let pal = UiPalette::from_ui(ui);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let p = ui.painter();
    let center = rect.center();
    let half = size * 0.5 - 2.0;

    p.rect_filled(rect, CornerRadius::ZERO, pal.bg);
    p.rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, if pal.dark { READINGS_BORDER } else { pal.border }),
        egui::StrokeKind::Inside,
    );

    // Círculo rojo de zona muerta exacto al `lsDriftEllipse` de `ControllerReadingsControl.xaml`.
    let dz_r = (half * deadzone.clamp(0.0, 0.95)).max(5.5);
    p.circle_filled(center, dz_r, Color32::from_rgb(0xCF, 0x1F, 0x1F));

    let to_pos = |vx: u8, vy: u8| -> Pos2 {
        let norm = |v: u8| -> f32 {
            let c = i32::from(v) - 128;
            if c >= 0 {
                (c as f32 / 127.0).clamp(0.0, 1.0)
            } else {
                (c as f32 / 128.0).clamp(-1.0, 0.0)
            }
        };
        Pos2::new(center.x + norm(vx) * half, center.y + norm(vy) * half)
    };

    let map_pt = to_pos(mapped.0, mapped.1);
    let raw_pt = to_pos(raw.0, raw.1);
    p.rect_filled(
        Rect::from_center_size(map_pt, Vec2::splat(6.0)),
        CornerRadius::ZERO,
        Color32::from_rgb(0xAB, 0xAB, 0xAB),
    );
    p.rect_filled(
        Rect::from_center_size(raw_pt, Vec2::splat(6.0)),
        CornerRadius::ZERO,
        Color32::WHITE,
    );
}

fn draw_wpf_sixaxis_square(ui: &mut egui::Ui, size: f32, sa_x: i32, sa_z: i32) {
    let pal = UiPalette::from_ui(ui);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let p = ui.painter();
    let center = rect.center();
    let half = size * 0.5 - 2.0;

    p.rect_filled(rect, CornerRadius::ZERO, pal.bg);
    p.rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, if pal.dark { READINGS_BORDER } else { pal.border }),
        egui::StrokeKind::Inside,
    );

    // Círculo rojo SixAxis (`sixAxisDeadEllipse`) + indicador de posición blanco/gris.
    p.circle_filled(center, (size * 0.13).max(14.0), Color32::from_rgb(0xCF, 0x1F, 0x1F));

    let nx = (sa_x as f32 / 128.0).clamp(-1.0, 1.0);
    let nz = (sa_z as f32 / 128.0).clamp(-1.0, 1.0);
    let raw_pt = Pos2::new(center.x + nx * half, center.y + nz * half);
    p.rect_filled(
        Rect::from_center_size(center, Vec2::splat(6.0)),
        CornerRadius::ZERO,
        Color32::from_rgb(0xAB, 0xAB, 0xAB),
    );
    p.rect_filled(
        Rect::from_center_size(raw_pt, Vec2::splat(6.0)),
        CornerRadius::ZERO,
        pal.text,
    );
}

// ================================================================================================
// COLUMNA DERECHA — 1: CONFIG. DE EJES (LS, RS, L2, R2) (`wpf_01`)
// ================================================================================================

fn render_axis_config_right_tab(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    lang: UiLang,
) {
    let mut open_bezier = state.bezier_editor_axis;
    egui::ScrollArea::vertical()
        .id_salt("editor_axis_config_scroll")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 2,
                    right: 12,
                    top: 2,
                    bottom: 8,
                })
                .show(ui, |ui| {
                    draw_stick_axis_group(
                        ui,
                        "ls",
                        "LS",
                        BezierEditorAxis::Ls,
                        &mut state.profile.ls_axis,
                        &mut open_bezier,
                        lang,
                    );
                    ui.add_space(6.0);
                    draw_stick_axis_group(
                        ui,
                        "rs",
                        "RS",
                        BezierEditorAxis::Rs,
                        &mut state.profile.rs_axis,
                        &mut open_bezier,
                        lang,
                    );
                    ui.add_space(6.0);
                    draw_trigger_axis_group(
                        ui,
                        "l2",
                        "L2",
                        BezierEditorAxis::L2,
                        &mut state.profile.l2_axis,
                        &mut open_bezier,
                        lang,
                    );
                    ui.add_space(6.0);
                    draw_trigger_axis_group(
                        ui,
                        "r2",
                        "R2",
                        BezierEditorAxis::R2,
                        &mut state.profile.r2_axis,
                        &mut open_bezier,
                        lang,
                    );
                });
        });
    state.bezier_editor_axis = open_bezier;
}

/// Dibuja una fila de 2 columnas alineadas con etiqueta izquierda fija y contenido derecho estirado.
fn draw_axis_kv_row(
    ui: &mut egui::Ui,
    label_w: f32,
    label: &str,
    add_right: impl FnOnce(&mut egui::Ui),
) {
    let pal = UiPalette::from_ui(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.allocate_ui_with_layout(
            Vec2::new(label_w, 22.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(label_w);
                if !label.is_empty() {
                    ui.label(egui::RichText::new(label).size(12.0).color(pal.text));
                }
            },
        );
        add_right(ui);
    });
}

fn draw_stick_axis_group(
    ui: &mut egui::Ui,
    id_prefix: &str,
    title: &str,
    axis_kind: BezierEditorAxis,
    cfg: &mut StickAxisConfig,
    open_bezier: &mut Option<BezierEditorAxis>,
    lang: UiLang,
) {
    draw_editor_group_box(ui, title, 240.0, |ui| {
        let pal = UiPalette::from_ui(ui);
        let active = cfg.output_mode != StickOutputMode::None;
        let avail_w = ui.available_width().max(260.0);
        let spin_w = (avail_w * 0.54).max(160.0).min(avail_w - 110.0);
        let label_w = (avail_w - spin_w - 6.0).max(100.0);

        // Modo de salida (sin `:`) + ComboBox pegado + separador cian `#0891B2` de 2 px.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.label(egui::RichText::new("Modo de salida").size(12.0).color(pal.text));
            egui::ComboBox::from_id_salt((id_prefix, "out_mode"))
                .width(160.0)
                .selected_text(cfg.output_mode.label_es())
                .show_ui(ui, |ui| {
                    for mode in [
                        StickOutputMode::Controls,
                        StickOutputMode::None,
                        StickOutputMode::FlickStick,
                    ] {
                        ui.selectable_value(&mut cfg.output_mode, mode, mode.label_es());
                    }
                });
        });
        ui.add_space(4.0);
        draw_cyan_separator(ui);
        ui.add_space(4.0);

        // Tipo de zona muerta (sin `:`) + ComboBox pegado + separador cian `#0891B2` de 2 px.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.label(
                egui::RichText::new("Tipo de zona muerta")
                    .size(12.0)
                    .color(pal.text),
            );
            ui.add_enabled_ui(active, |ui| {
                egui::ComboBox::from_id_salt((id_prefix, "dz_type"))
                    .width(160.0)
                    .selected_text(cfg.deadzone_type.label_es())
                    .show_ui(ui, |ui| {
                        for kind in [DeadZoneType::Radial, DeadZoneType::Axial] {
                            ui.selectable_value(&mut cfg.deadzone_type, kind, kind.label_es());
                        }
                    });
            });
        });
        ui.add_space(4.0);
        draw_cyan_separator(ui);
        ui.add_space(4.0);

        // Spinners estirados a todo el ancho derecho (`spin_w`).
        draw_axis_kv_row(ui, label_w, "Zona muerta:", |ui| {
            wpf_double_updown(ui, (id_prefix, "dz"), &mut cfg.deadzone, 0.0, 0.95, 0.01, 2, spin_w, active);
        });
        draw_axis_kv_row(ui, label_w, "Zona máxima:", |ui| {
            wpf_double_updown(ui, (id_prefix, "maxz"), &mut cfg.max_zone, 0.05, 1.0, 0.05, 2, spin_w, active);
        });
        draw_axis_kv_row(ui, label_w, "Anti-zona muerta:", |ui| {
            wpf_double_updown(ui, (id_prefix, "adz"), &mut cfg.anti_deadzone, 0.0, 0.95, 0.01, 2, spin_w, active);
        });
        draw_axis_kv_row(ui, label_w, "Salida máxima:", |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let max_out_w = (spin_w - 60.0).max(96.0);
                wpf_double_updown(
                    ui,
                    (id_prefix, "maxout"),
                    &mut cfg.max_output,
                    0.0,
                    1.0,
                    0.05,
                    2,
                    max_out_w,
                    active,
                );
                ui.add_enabled(active, egui::Checkbox::new(&mut cfg.max_output_force, "Force"));
            });
        });
        draw_axis_kv_row(ui, label_w, "Escala vertical:", |ui| {
            wpf_double_updown(
                ui,
                (id_prefix, "vscale"),
                &mut cfg.vertical_scale,
                0.0,
                4.0,
                0.10,
                2,
                spin_w,
                active,
            );
        });
        draw_axis_kv_row(ui, label_w, "Sensibilidad:", |ui| {
            wpf_double_updown(
                ui,
                (id_prefix, "sens"),
                &mut cfg.sensitivity,
                0.1,
                5.0,
                0.10,
                2,
                spin_w,
                active,
            );
        });

        // Línea divisora sutil `#26324A` antes de Curva de salida.
        ui.add_space(3.0);
        draw_dark_separator(ui);
        ui.add_space(4.0);

        draw_axis_kv_row(ui, label_w, "Curva de salida:", |ui| {
            ui.add_enabled_ui(active, |ui| {
                egui::ComboBox::from_id_salt((id_prefix, "curve"))
                    .width(spin_w)
                    .selected_text(tr(lang, cfg.output_curve.label_es()))
                    .show_ui(ui, |ui| {
                        for curve in OutputCurveKind::ALL {
                            ui.selectable_value(
                                &mut cfg.output_curve,
                                curve,
                                tr(lang, curve.label_es()),
                            );
                        }
                    });
            });
        });

        // Fila inferior con TextBox de curva Bézier personalizada + botón `[...]` interactivo.
        draw_axis_kv_row(ui, label_w, "", |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let is_custom = cfg.output_curve == OutputCurveKind::CustomBezier;
                if is_custom {
                    ui.add_enabled(
                        active,
                        egui::TextEdit::singleline(&mut cfg.custom_bezier)
                            .desired_width((spin_w - 26.0).max(80.0))
                            .background_color(pal.input_bg),
                    );
                } else {
                    let mut empty = String::new();
                    ui.add_enabled(
                        false,
                        egui::TextEdit::singleline(&mut empty)
                            .desired_width((spin_w - 26.0).max(80.0))
                            .interactive(false)
                            .background_color(pal.input_bg),
                    );
                }
                if draw_compact_wpf_button(ui, "...", Vec2::new(22.0, 20.0), active)
                    .on_hover_text("Abrir editor visual de curva Bézier personalizada")
                    .clicked()
                {
                    cfg.output_curve = OutputCurveKind::CustomBezier;
                    if cfg.custom_bezier.trim().is_empty() {
                        cfg.custom_bezier = DEFAULT_CUSTOM_BEZIER.to_string();
                    }
                    *open_bezier = Some(axis_kind);
                }
            });
        });

        // Stick cuadrado: checkbox pegado a la izquierda del spinner `[ valor ][▲▼]` alineado al borde derecho.
        draw_axis_kv_row(ui, label_w, "Stick cuadrado:", |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(spin_w, 22.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.allocate_ui_with_layout(
                        Vec2::new(100.0, 20.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            wpf_double_updown(
                                ui,
                                (id_prefix, "sq_round"),
                                &mut cfg.square_stick_roundness,
                                0.0,
                                1000.0,
                                1.0,
                                1,
                                100.0,
                                active && cfg.square_stick,
                            );
                        },
                    );
                    ui.add_enabled(active, egui::Checkbox::new(&mut cfg.square_stick, ""));
                },
            );
        });

        // Rotación con `°` a la derecha.
        draw_axis_kv_row(ui, label_w, "Rotación:", |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                wpf_i16_updown(
                    ui,
                    (id_prefix, "rot"),
                    &mut cfg.rotation_deg,
                    -180,
                    180,
                    1,
                    (spin_w - 16.0).max(96.0),
                    active,
                );
                ui.label(egui::RichText::new("°").size(14.0).color(pal.text));
            });
        });

        // Fuzz con `units` a la derecha.
        draw_axis_kv_row(ui, label_w, "Fuzz (Umbral de cambio):", |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let mut fuzz_i16 = i16::from(cfg.fuzz);
                if wpf_i16_updown(
                    ui,
                    (id_prefix, "fuzz"),
                    &mut fuzz_i16,
                    0,
                    100,
                    1,
                    (spin_w - 30.0).max(96.0),
                    active,
                ) {
                    cfg.fuzz = fuzz_i16.clamp(0, 100) as u8;
                }
                ui.label(egui::RichText::new("units").size(10.5).color(pal.text));
            });
        });

        // Anti-rebote (Snapback): checkbox + spinner `[ valor ][▲▼]` + `units` en una fila alineada a la derecha.
        draw_axis_kv_row(ui, label_w, "Anti-rebote (Snapback):", |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(spin_w, 22.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(egui::RichText::new("units").size(10.5).color(pal.text));
                    ui.allocate_ui_with_layout(
                        Vec2::new(100.0, 20.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            wpf_double_updown(
                                ui,
                                (id_prefix, "sb_delta"),
                                &mut cfg.anti_snapback_delta,
                                1.0,
                                255.0,
                                1.0,
                                1,
                                100.0,
                                active && cfg.anti_snapback,
                            );
                        },
                    );
                    ui.add_enabled(active, egui::Checkbox::new(&mut cfg.anti_snapback, ""));
                },
            );
        });

        // Tiempo de espera en fila separada debajo con spinner `[ valor ][▲▼]` + `ms` a la derecha.
        draw_axis_kv_row(ui, label_w, "Tiempo de espera:", |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(spin_w, 22.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(egui::RichText::new("ms").size(10.5).color(pal.text));
                    ui.allocate_ui_with_layout(
                        Vec2::new(100.0, 20.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let mut timeout_i16 = cfg.anti_snapback_timeout_ms.min(1000) as i16;
                            if wpf_i16_updown(
                                ui,
                                (id_prefix, "sb_ms"),
                                &mut timeout_i16,
                                0,
                                1000,
                                5,
                                100.0,
                                active && cfg.anti_snapback,
                            ) {
                                cfg.anti_snapback_timeout_ms = timeout_i16.clamp(0, 1000) as u16;
                            }
                        },
                    );
                },
            );
        });

        draw_axis_kv_row(ui, label_w, "Invertir ejes:", |ui| {
            ui.horizontal(|ui| {
                ui.add_enabled(active, egui::Checkbox::new(&mut cfg.invert_x, "Invertir X"));
                ui.add_enabled(active, egui::Checkbox::new(&mut cfg.invert_y, "Invertir Y"));
            });
        });
    });
}

fn draw_trigger_axis_group(
    ui: &mut egui::Ui,
    id_prefix: &str,
    title: &str,
    axis_kind: BezierEditorAxis,
    cfg: &mut TriggerAxisConfig,
    open_bezier: &mut Option<BezierEditorAxis>,
    lang: UiLang,
) {
    draw_editor_group_box(ui, title, 240.0, |ui| {
        let pal = UiPalette::from_ui(ui);
        let avail_w = ui.available_width().max(260.0);
        let spin_w = (avail_w * 0.54).max(160.0).min(avail_w - 110.0);
        let label_w = (avail_w - spin_w - 6.0).max(100.0);

        draw_axis_kv_row(ui, label_w, "Zona muerta:", |ui| {
            wpf_double_updown(ui, (id_prefix, "dz"), &mut cfg.deadzone, 0.0, 0.95, 0.01, 2, spin_w, true);
        });
        draw_axis_kv_row(ui, label_w, "Zona máxima:", |ui| {
            wpf_double_updown(ui, (id_prefix, "maxz"), &mut cfg.max_zone, 0.05, 1.0, 0.05, 2, spin_w, true);
        });
        draw_axis_kv_row(ui, label_w, "Anti-zona muerta:", |ui| {
            wpf_double_updown(ui, (id_prefix, "adz"), &mut cfg.anti_deadzone, 0.0, 0.95, 0.01, 2, spin_w, true);
        });
        draw_axis_kv_row(ui, label_w, "Salida máxima:", |ui| {
            wpf_double_updown(ui, (id_prefix, "maxout"), &mut cfg.max_output, 0.0, 1.0, 0.05, 2, spin_w, true);
        });
        draw_axis_kv_row(ui, label_w, "Sensibilidad:", |ui| {
            wpf_double_updown(ui, (id_prefix, "sens"), &mut cfg.sensitivity, 0.1, 5.0, 0.10, 2, spin_w, true);
        });
        draw_axis_kv_row(ui, label_w, "Curva de salida:", |ui| {
            egui::ComboBox::from_id_salt((id_prefix, "curve"))
                .width(spin_w)
                .selected_text(tr(lang, cfg.output_curve.label_es()))
                .show_ui(ui, |ui| {
                    for curve in OutputCurveKind::ALL {
                        ui.selectable_value(
                            &mut cfg.output_curve,
                            curve,
                            tr(lang, curve.label_es()),
                        );
                    }
                });
        });
        draw_axis_kv_row(ui, label_w, "", |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let is_custom = cfg.output_curve == OutputCurveKind::CustomBezier;
                if is_custom {
                    ui.add(
                        egui::TextEdit::singleline(&mut cfg.custom_bezier)
                            .desired_width((spin_w - 26.0).max(80.0))
                            .background_color(pal.input_bg),
                    );
                } else {
                    let mut empty = String::new();
                    ui.add_enabled(
                        false,
                        egui::TextEdit::singleline(&mut empty)
                            .desired_width((spin_w - 26.0).max(80.0))
                            .interactive(false)
                            .background_color(pal.input_bg),
                    );
                }
                if draw_compact_wpf_button(ui, "...", Vec2::new(22.0, 20.0), true)
                    .on_hover_text("Abrir editor visual de curva Bézier personalizada")
                    .clicked()
                {
                    cfg.output_curve = OutputCurveKind::CustomBezier;
                    if cfg.custom_bezier.trim().is_empty() {
                        cfg.custom_bezier = DEFAULT_CUSTOM_BEZIER.to_string();
                    }
                    *open_bezier = Some(axis_kind);
                }
            });
        });
        draw_axis_kv_row(ui, label_w, "Hair Trigger:", |ui| {
            ui.checkbox(&mut cfg.hair_trigger, "Hair Trigger (disparo inmediato)");
        });
        draw_axis_kv_row(ui, label_w, "Rapid Trigger:", |ui| {
            ui.checkbox(&mut cfg.rapid_trigger, tr(lang, "Rapid Trigger dinámico"))
                .on_hover_text(tr(
                    lang,
                    "Activa y libera el gatillo de forma instantánea según el desplazamiento relativo (más rápido que Hair Trigger fijo).",
                ));
        });
        if cfg.rapid_trigger {
            draw_axis_kv_row(ui, label_w, tr(lang, "Activar (Δ)"), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let mut press_i16 =
                        i16::from(cfg.rapid_trigger_press_sensitivity.clamp(1, 120));
                    if wpf_i16_updown(
                        ui,
                        (id_prefix, "rt_press"),
                        &mut press_i16,
                        1,
                        120,
                        1,
                        84.0,
                        true,
                    ) {
                        cfg.rapid_trigger_press_sensitivity = press_i16.clamp(1, 120) as u8;
                    }
                    ui.label(egui::RichText::new("units").size(10.5).color(pal.text));
                });
            });
            draw_axis_kv_row(ui, label_w, tr(lang, "Soltar (Δ)"), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let mut release_i16 =
                        i16::from(cfg.rapid_trigger_release_sensitivity.clamp(1, 120));
                    if wpf_i16_updown(
                        ui,
                        (id_prefix, "rt_release"),
                        &mut release_i16,
                        1,
                        120,
                        1,
                        84.0,
                        true,
                    ) {
                        cfg.rapid_trigger_release_sensitivity = release_i16.clamp(1, 120) as u8;
                    }
                    ui.label(egui::RichText::new("units").size(10.5).color(pal.text));
                });
            });
        }
    });
}

// ================================================================================================
// COLUMNA DERECHA — 2: BARRA DE LUZ (`wpf_02`)
// ================================================================================================

fn lightbar_mode_label(mode: LightbarMode) -> &'static str {
    match mode {
        LightbarMode::Normal => "Normal",
        LightbarMode::Passthru => "Passthru",
    }
}

fn lightbar_alert_mode_label(mode: LightbarAlertMode) -> &'static str {
    match mode {
        LightbarAlertMode::Pulse => "Pulsar al ≤",
        LightbarAlertMode::Flash => "Parpadear al ≤",
    }
}

fn lightbar_charging_mode_label(mode: LightbarChargingMode) -> &'static str {
    match mode {
        LightbarChargingMode::Normal => "Normal",
        LightbarChargingMode::Pulse => "Pulso",
        LightbarChargingMode::Rainbow => "Arcoíris",
        LightbarChargingMode::Battery => "Batería",
    }
}

/// Escala un color RGB por el porcentaje de brillo máximo (`0..=100`) para vista previa inmediata.
#[inline]
fn scale_lightbar_brightness(col: RgbColor, brightness_pct: u8) -> RgbColor {
    let pct = brightness_pct.min(100);
    if pct >= 100 {
        return col;
    }
    let k = f32::from(pct) / 100.0;
    RgbColor::new(
        (f32::from(col.r) * k).round().clamp(0.0, 255.0) as u8,
        (f32::from(col.g) * k).round().clamp(0.0, 255.0) as u8,
        (f32::from(col.b) * k).round().clamp(0.0, 255.0) as u8,
    )
}

fn render_lightbar_right_tab(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    controller_snap: Option<&ControllerSnapshot>,
    lang: UiLang,
) -> EditorAction {
    let pal = UiPalette::from_ui(ui);
    let mut main_changed = false;
    let mut low_changed = false;
    let mut flash_changed = false;
    let mut other_changed = false;
    let prev_mode = state.profile.lightbar_mode;

    // SIN GroupBox exterior `Barra de luz` — directo con `Modo de salida:` + línea cian `#0891B2`.
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 4,
            right: 8,
            top: 4,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                ui.label(
                    egui::RichText::new(tr(lang, "Modo de salida:"))
                        .size(12.0)
                        .color(pal.text),
                );
                egui::ComboBox::from_id_salt("lb_mode_combo")
                    .width(160.0)
                    .selected_text(lightbar_mode_label(state.profile.lightbar_mode))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut state.profile.lightbar_mode,
                            LightbarMode::Normal,
                            "Normal",
                        );
                        ui.selectable_value(
                            &mut state.profile.lightbar_mode,
                            LightbarMode::Passthru,
                            "Passthru",
                        );
                    });
            });
            if state.profile.lightbar_mode != prev_mode {
                other_changed = true;
            }

            ui.add_space(4.0);
            draw_cyan_separator(ui);
            ui.add_space(6.0);

            if state.profile.lightbar_mode == LightbarMode::Passthru {
                ui.label(
                    egui::RichText::new(
                        "En modo Passthru los juegos compatibles con DualShock 4 virtual controlan la barra de luz directamente.",
                    )
                    .size(12.0)
                    .color(ACCENT_CYAN),
                );
                return;
            }

            // 2 GroupBoxes LADO A LADO: `Todo` (izq) y `Vacía` (der), proporciones compactas 1:1 con `wpf_02`.
            let led_as_bat = state.profile.led_as_battery;
            let pair_w = ui.available_width().clamp(248.0, 312.0);
            let box_slider_w = ((pair_w * 0.5) - 44.0).clamp(86.0, 114.0);

            ui.allocate_ui(Vec2::new(pair_w, 112.0), |ui| {
                ui.columns(2, |cols| {
                    draw_editor_group_box(&mut cols[0], "Todo", 112.0, |ui| {
                        main_changed |= draw_rgb_channel_sliders(
                            ui,
                            "lb_main",
                            &mut state.profile.lightbar_color,
                            box_slider_w,
                            true,
                        );
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let c = state.profile.lightbar_color;
                            let (sw_rect, _) =
                                ui.allocate_exact_size(Vec2::new(28.0, 11.0), egui::Sense::hover());
                            ui.painter().rect_filled(
                                sw_rect,
                                CornerRadius::ZERO,
                                Color32::from_rgb(c.r, c.g, c.b),
                            );
                            ui.painter().rect_stroke(
                                sw_rect,
                                CornerRadius::ZERO,
                                Stroke::new(1.0, pal.border),
                                egui::StrokeKind::Inside,
                            );
                            ui.label(
                                egui::RichText::new(format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b))
                                    .size(10.5)
                                    .color(pal.disabled_text),
                            );
                        });
                    });

                    draw_editor_group_box(&mut cols[1], "Vacía", 112.0, |ui| {
                        low_changed |= draw_rgb_channel_sliders(
                            ui,
                            "lb_empty",
                            &mut state.profile.low_battery_color,
                            box_slider_w,
                            led_as_bat,
                        );
                        ui.add_space(4.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            low_changed |= draw_wpf_color_swatch(
                                ui,
                                "lb_low_color_popup",
                                &mut state.profile.low_battery_color,
                                Vec2::splat(11.0),
                                &mut state.show_low_color_popup,
                                led_as_bat,
                                lang,
                            );
                        });
                    });
                });
            });

            ui.add_space(10.0);

            // Fila: ComboBox `Pulsar al ≤` / `Parpadear al ≤` (`profile.lightbar_alert_mode`) + spinner + `%` + color alerta.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let prev_alert = state.profile.lightbar_alert_mode;
                egui::ComboBox::from_id_salt("lb_flash_mode_combo")
                    .width(96.0)
                    .selected_text(lightbar_alert_mode_label(state.profile.lightbar_alert_mode))
                    .show_ui(ui, |ui| {
                        for mode in [LightbarAlertMode::Pulse, LightbarAlertMode::Flash] {
                            ui.selectable_value(
                                &mut state.profile.lightbar_alert_mode,
                                mode,
                                lightbar_alert_mode_label(mode),
                            );
                        }
                    });
                if state.profile.lightbar_alert_mode != prev_alert {
                    other_changed = true;
                }
                let mut flash_i16 = i16::from(state.profile.flash_at_battery.min(100));
                if wpf_i16_updown(ui, "lb_flash_at", &mut flash_i16, 0, 100, 10, 52.0, true) {
                    state.profile.flash_at_battery = flash_i16.clamp(0, 100) as u8;
                    other_changed = true;
                }
                ui.label(egui::RichText::new("%").size(12.0).color(pal.text));
                flash_changed |= draw_wpf_color_swatch(
                    ui,
                    "lb_flash_color_popup",
                    &mut state.profile.flash_color,
                    Vec2::splat(20.0),
                    &mut state.show_flash_color_popup,
                    true,
                    lang,
                );
            });

            ui.add_space(8.0);

            // Fila: `Mientras carga:` + ComboBox (`profile.lightbar_charging_mode`).
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(egui::RichText::new("Mientras carga:").size(12.0).color(pal.text));
                let prev_chg = state.profile.lightbar_charging_mode;
                egui::ComboBox::from_id_salt("lb_charging_combo")
                    .width(86.0)
                    .selected_text(lightbar_charging_mode_label(
                        state.profile.lightbar_charging_mode,
                    ))
                    .show_ui(ui, |ui| {
                        for mode in [
                            LightbarChargingMode::Normal,
                            LightbarChargingMode::Pulse,
                            LightbarChargingMode::Rainbow,
                            LightbarChargingMode::Battery,
                        ] {
                            ui.selectable_value(
                                &mut state.profile.lightbar_charging_mode,
                                mode,
                                lightbar_charging_mode_label(mode),
                            );
                        }
                    });
                if state.profile.lightbar_charging_mode != prev_chg {
                    other_changed = true;
                }
            });

            ui.add_space(8.0);

            if ui
                .checkbox(
                    &mut state.profile.led_as_battery,
                    "Color según % de batería",
                )
                .changed()
            {
                other_changed = true;
            }

            ui.add_space(10.0);

            // Fila inferior: `[-]` + spinner `profile.lightbar_cycle_sec` + `s/ciclo` + `Brillo máx. 100%` con slider.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let rainbow_on = state.profile.lightbar_cycle_sec > 0;
                let btn_lbl = if rainbow_on { "✓" } else { "-" };
                if draw_compact_wpf_button(ui, btn_lbl, Vec2::new(20.0, 20.0), true)
                    .on_hover_text("Activar/desactivar ciclo arcoíris continuo de barra de luz")
                    .clicked()
                {
                    state.profile.lightbar_cycle_sec = if rainbow_on { 0 } else { 5 };
                    other_changed = true;
                }
                let mut cycle_i16 = state.profile.lightbar_cycle_sec.min(60) as i16;
                if wpf_i16_updown(
                    ui,
                    "lb_rainbow_secs",
                    &mut cycle_i16,
                    0,
                    60,
                    1,
                    48.0,
                    rainbow_on,
                ) {
                    state.profile.lightbar_cycle_sec = cycle_i16.clamp(0, 60) as u16;
                    other_changed = true;
                }
                ui.label(egui::RichText::new("s/ciclo").size(12.0).color(pal.text));

                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(
                        egui::RichText::new(format!(
                            "Brillo máx. {}%",
                            state.profile.lightbar_brightness_pct
                        ))
                        .size(12.0)
                        .color(pal.text),
                    );
                    let mut bright_f = f32::from(state.profile.lightbar_brightness_pct.min(100));
                    if draw_wpf_slider(
                        ui,
                        "lb_max_bright_slider",
                        &mut bright_f,
                        0.0,
                        100.0,
                        Color32::TRANSPARENT,
                        116.0,
                    ) {
                        state.profile.lightbar_brightness_pct =
                            bright_f.round().clamp(0.0, 100.0) as u8;
                        other_changed = true;
                    }
                });
            });

            ui.add_space(10.0);
            draw_dark_separator(ui);
        });

    let any_edited = main_changed || low_changed || flash_changed || other_changed;
    let popup_active = state.show_flash_color_popup || state.show_low_color_popup;
    if state.profile.lightbar_mode == LightbarMode::Passthru {
        if state.lightbar_preview_active || other_changed {
            state.lightbar_preview_active = false;
            state.last_preview_color = None;
            state.last_preview_sent_at = Some(Instant::now());
            return EditorAction::PreviewLightbar(None);
        }
        return EditorAction::None;
    }

    if any_edited || popup_active {
        state.lightbar_preview_active = true;
    }

    if !state.lightbar_preview_active {
        return EditorAction::None;
    }

    let bat = controller_snap.map(|c| c.battery).unwrap_or(100);
    let chg = controller_snap.map(|c| c.charging).unwrap_or(false);
    let elapsed_ms = state.preview_clock_start.elapsed().as_millis() as u64;
    let desired = if state.show_flash_color_popup || flash_changed {
        scale_lightbar_brightness(state.profile.flash_color, state.profile.lightbar_brightness_pct)
    } else if state.show_low_color_popup || low_changed {
        scale_lightbar_brightness(
            state.profile.low_battery_color,
            state.profile.lightbar_brightness_pct,
        )
    } else if main_changed {
        scale_lightbar_brightness(
            state.profile.lightbar_color,
            state.profile.lightbar_brightness_pct,
        )
    } else {
        compute_lightbar_color(&state.profile, bat, chg, elapsed_ms)
    };

    let throttle_elapsed = state
        .last_preview_sent_at
        .is_none_or(|t| t.elapsed() >= Duration::from_millis(28));
    if Some(desired) != state.last_preview_color && throttle_elapsed {
        state.last_preview_color = Some(desired);
        state.last_preview_sent_at = Some(Instant::now());
        return EditorAction::PreviewLightbar(Some(desired));
    }

    EditorAction::None
}

fn draw_rgb_channel_sliders(
    ui: &mut egui::Ui,
    id_prefix: &str,
    color: &mut RgbColor,
    slider_w: f32,
    enabled: bool,
) -> bool {
    let pal = UiPalette::from_ui(ui);
    let mut changed = false;
    ui.add_enabled_ui(enabled, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add_sized(
                Vec2::new(12.0, 18.0),
                egui::Label::new(egui::RichText::new("R").size(12.0).color(pal.text)),
            );
            let mut r_f = f32::from(color.r);
            if draw_wpf_slider(
                ui,
                (id_prefix, "r"),
                &mut r_f,
                0.0,
                255.0,
                Color32::from_rgb(255, 0, 0),
                slider_w,
            ) {
                color.r = r_f.round().clamp(0.0, 255.0) as u8;
                changed = true;
            }
        });

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add_sized(
                Vec2::new(12.0, 18.0),
                egui::Label::new(egui::RichText::new("G").size(12.0).color(pal.text)),
            );
            let mut g_f = f32::from(color.g);
            if draw_wpf_slider(
                ui,
                (id_prefix, "g"),
                &mut g_f,
                0.0,
                255.0,
                Color32::from_rgb(0, 220, 0),
                slider_w,
            ) {
                color.g = g_f.round().clamp(0.0, 255.0) as u8;
                changed = true;
            }
        });

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add_sized(
                Vec2::new(12.0, 18.0),
                egui::Label::new(egui::RichText::new("B").size(12.0).color(pal.text)),
            );
            let mut b_f = f32::from(color.b);
            if draw_wpf_slider(
                ui,
                (id_prefix, "b"),
                &mut b_f,
                0.0,
                255.0,
                Color32::from_rgb(0, 0, 255),
                slider_w,
            ) {
                color.b = b_f.round().clamp(0.0, 255.0) as u8;
                changed = true;
            }
        });
    });
    changed
}

// ================================================================================================
// COLUMNA DERECHA — 3: PANEL TÁCTIL (`wpf_03`)
// ================================================================================================

fn touchpad_mode_label(mode: TouchpadMode) -> &'static str {
    match mode {
        TouchpadMode::Mouse => "Ratón",
        TouchpadMode::Controls => "Controles",
        TouchpadMode::Passthru => "Passthru",
    }
}

fn touchpad_invert_label(mode: TouchpadInvertMode) -> &'static str {
    match mode {
        TouchpadInvertMode::None => "None",
        TouchpadInvertMode::X => "X",
        TouchpadInvertMode::Y => "Y",
        TouchpadInvertMode::Xy => "X+Y",
    }
}

fn render_touchpad_right_tab(ui: &mut egui::Ui, state: &mut ProfileEditorState, lang: UiLang) {
    let pal = UiPalette::from_ui(ui);
    if !state.profile.touchpad_sensitivity.is_finite() {
        state.profile.touchpad_sensitivity = 1.0;
    }
    state.profile.touchpad_sensitivity = state.profile.touchpad_sensitivity.clamp(0.2, 4.0);

    egui::ScrollArea::vertical()
        .id_salt("editor_touchpad_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 4,
                    right: 10,
                    top: 4,
                    bottom: 8,
                })
                .show(ui, |ui| {
                    // SIN GroupBox exterior; `Modo de salida` + ComboBox + línea cian `#0891B2`.
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        ui.label(
                            egui::RichText::new("Modo de salida")
                                .size(12.0)
                                .color(pal.text),
                        );
                        egui::ComboBox::from_id_salt("tp_mode_combo")
                            .width(165.0)
                            .selected_text(touchpad_mode_label(state.profile.touchpad_mode))
                            .show_ui(ui, |ui| {
                                for mode in [
                                    TouchpadMode::Mouse,
                                    TouchpadMode::Controls,
                                    TouchpadMode::Passthru,
                                ] {
                                    if ui
                                        .selectable_value(
                                            &mut state.profile.touchpad_mode,
                                            mode,
                                            touchpad_mode_label(mode),
                                        )
                                        .changed()
                                    {
                                        state.profile.touchpad_as_mouse =
                                            state.profile.touchpad_mode == TouchpadMode::Mouse;
                                    }
                                }
                            });
                    });

                    ui.add_space(4.0);
                    draw_cyan_separator(ui);
                    ui.add_space(8.0);

                    if state.profile.touchpad_mode == TouchpadMode::Passthru {
                        ui.label(
                            egui::RichText::new(
                                "En modo Passthru el panel táctil se reenvía directamente al mando virtual DualShock 4.",
                            )
                            .size(12.0)
                            .color(ACCENT_CYAN),
                        );
                        return;
                    }

                    // Bloque superior en 2 columnas exacto a `wpf_03`, vinculado 100 % a `state.profile`.
                    ui.columns(2, |cols| {
                        cols[0].spacing_mut().item_spacing.y = 7.0;
                        cols[1].spacing_mut().item_spacing.y = 9.0;

                        // Columna izquierda: Deslizar, Pulsar, Desplazar, Passthru Click Action.
                        cols[0].horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.checkbox(
                                &mut state.profile.touchpad_slide_enabled,
                                tr(lang, "Deslizar"),
                            );
                            let mut slide_pct = state.profile.touchpad_slide_speed.clamp(20, 400) as i16;
                            if wpf_i16_updown(
                                ui,
                                "tp_slide_pct",
                                &mut slide_pct,
                                20,
                                400,
                                10,
                                76.0,
                                state.profile.touchpad_slide_enabled,
                            ) {
                                let clamped = slide_pct.clamp(20, 400) as u16;
                                state.profile.touchpad_slide_speed = clamped;
                                state.profile.touchpad_sensitivity =
                                    (f32::from(clamped) / 100.0).clamp(0.2, 4.0);
                            }
                        });

                        cols[0].horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 14.0;
                            ui.checkbox(&mut state.profile.touchpad_tap_enabled, tr(lang, "Pulsar"));
                            let mut tap_i16 = state.profile.touchpad_tap_sensitivity.min(500) as i16;
                            if wpf_i16_updown(
                                ui,
                                "tp_tap_sens",
                                &mut tap_i16,
                                0,
                                500,
                                10,
                                76.0,
                                state.profile.touchpad_tap_enabled,
                            ) {
                                state.profile.touchpad_tap_sensitivity = tap_i16.clamp(0, 500) as u16;
                            }
                        });

                        cols[0].horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.checkbox(
                                &mut state.profile.touchpad_scroll_enabled,
                                tr(lang, "Desplazar"),
                            );
                            let mut scroll_i16 =
                                state.profile.touchpad_scroll_sensitivity.min(500) as i16;
                            if wpf_i16_updown(
                                ui,
                                "tp_scroll_sens",
                                &mut scroll_i16,
                                0,
                                500,
                                10,
                                76.0,
                                state.profile.touchpad_scroll_enabled,
                            ) {
                                state.profile.touchpad_scroll_sensitivity =
                                    scroll_i16.clamp(0, 500) as u16;
                            }
                        });

                        cols[0].checkbox(
                            &mut state.profile.touchpad_passthru_click,
                            "Passthru Click Action (DS4 mode)",
                        );

                        // Columna derecha: Jitter Compensation, Double Tap, Lower Right as RMB.
                        cols[1].checkbox(
                            &mut state.profile.touchpad_jitter_compensation,
                            "Jitter Compensation",
                        );
                        cols[1].checkbox(&mut state.profile.touchpad_double_tap, "Double Tap");
                        cols[1].checkbox(
                            &mut state.profile.touchpad_lower_right_rmb,
                            "Lower Right as RMB",
                        );
                    });

                    ui.add_space(8.0);
                    ui.spacing_mut().item_spacing.y = 7.0;

                    ui.checkbox(
                        &mut state.profile.touchpad_start_off,
                        "Start with Slide/Scroll Off",
                    );

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(egui::RichText::new("Rotation:").size(12.0).color(pal.text));
                        wpf_i16_updown(
                            ui,
                            "tp_rotation",
                            &mut state.profile.touchpad_rotation_deg,
                            -180,
                            180,
                            1,
                            78.0,
                            true,
                        );
                        ui.label(egui::RichText::new("°").size(15.0).color(pal.text));
                    });

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            egui::RichText::new("Min Threshold:")
                                .size(12.0)
                                .color(pal.text),
                        );
                        wpf_double_updown(
                            ui,
                            "tp_min_thresh",
                            &mut state.profile.touchpad_min_threshold,
                            1.0,
                            40.0,
                            1.0,
                            1,
                            78.0,
                            true,
                        );
                    });

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        ui.checkbox(&mut state.profile.touchpad_trackball, "Trackball");
                        ui.label(egui::RichText::new("Friction:").size(12.0).color(pal.text));
                        let mut fric_i16 =
                            state.profile.touchpad_trackball_friction.clamp(1, 20) as i16;
                        if wpf_i16_updown(
                            ui,
                            "tp_friction",
                            &mut fric_i16,
                            1,
                            20,
                            1,
                            78.0,
                            state.profile.touchpad_trackball,
                        ) {
                            state.profile.touchpad_trackball_friction = fric_i16.clamp(1, 20) as u16;
                        }
                    });

                    // `Invert` conectado a `profile.touchpad_invert_mode` + `touchpad_invert_x/y`.
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 18.0;
                        ui.label(egui::RichText::new("Invert").size(12.0).color(pal.text));
                        egui::ComboBox::from_id_salt("tp_invert_combo")
                            .width(165.0)
                            .selected_text(touchpad_invert_label(state.profile.touchpad_invert_mode))
                            .show_ui(ui, |ui| {
                                for mode in [
                                    TouchpadInvertMode::None,
                                    TouchpadInvertMode::X,
                                    TouchpadInvertMode::Y,
                                    TouchpadInvertMode::Xy,
                                ] {
                                    ui.selectable_value(
                                        &mut state.profile.touchpad_invert_mode,
                                        mode,
                                        touchpad_invert_label(mode),
                                    );
                                }
                            });
                    });
                    state.profile.touchpad_invert_x = matches!(
                        state.profile.touchpad_invert_mode,
                        TouchpadInvertMode::X | TouchpadInvertMode::Xy
                    );
                    state.profile.touchpad_invert_y = matches!(
                        state.profile.touchpad_invert_mode,
                        TouchpadInvertMode::Y | TouchpadInvertMode::Xy
                    );

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        ui.label(
                            egui::RichText::new("Disable Invert")
                                .size(12.0)
                                .color(pal.text),
                        );
                        if draw_compact_wpf_button(ui, "None", Vec2::new(165.0, 22.0), true)
                            .on_hover_text("Restablece la inversión del panel táctil a None")
                            .clicked()
                        {
                            state.profile.touchpad_invert_mode = TouchpadInvertMode::None;
                            state.profile.touchpad_invert_x = false;
                            state.profile.touchpad_invert_y = false;
                        }
                    });

                    // `Button Activation Mode` conectado directamente a `touchpad_click_enabled` + `touchpad_button_activation`.
                    let mut act_idx = if !state.profile.touchpad_click_enabled {
                        2usize
                    } else if state.profile.touchpad_button_activation
                        == TouchpadActivationMode::Touch
                    {
                        1
                    } else {
                        0
                    };
                    let act_modes = ["Click", "Touch", "Disabled"];
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.label(
                            egui::RichText::new("Button Activation Mode:")
                                .size(12.0)
                                .color(pal.text),
                        );
                        egui::ComboBox::from_id_salt("tp_btn_act_mode_combo")
                            .width(120.0)
                            .selected_text(act_modes[act_idx])
                            .show_ui(ui, |ui| {
                                for (idx, lbl) in act_modes.iter().enumerate() {
                                    if ui.selectable_value(&mut act_idx, idx, *lbl).changed() {
                                        match idx {
                                            0 => {
                                                state.profile.touchpad_click_enabled = true;
                                                state.profile.touchpad_button_activation =
                                                    TouchpadActivationMode::Click;
                                            }
                                            1 => {
                                                state.profile.touchpad_click_enabled = true;
                                                state.profile.touchpad_button_activation =
                                                    TouchpadActivationMode::Touch;
                                            }
                                            _ => {
                                                state.profile.touchpad_click_enabled = false;
                                            }
                                        }
                                    }
                                }
                            });
                    });

                    ui.add_space(6.0);
                    draw_dark_separator(ui);
                });
        });
}

// ================================================================================================
// COLUMNA DERECHA — 4: GIROSCOPIO (`wpf_04`)
// ================================================================================================

fn gyro_mode_label(mode: GyroOutputMode) -> &'static str {
    match mode {
        GyroOutputMode::Controls => "Controles (Acelerómetro)",
        GyroOutputMode::Mouse => "Ratón",
        GyroOutputMode::DsuOnly => "Solo UDP DSU",
    }
}

fn gyro_eval_cond_label(cond: GyroEvalCond) -> &'static str {
    match cond {
        GyroEvalCond::And => "And",
        GyroEvalCond::Or => "Or",
    }
}

fn gyro_sw_axis_label(axis: GyroSteeringWheelAxis) -> &'static str {
    match axis {
        GyroSteeringWheelAxis::None => "None",
        GyroSteeringWheelAxis::LeftStickX => "Left X-Axis",
        GyroSteeringWheelAxis::RightStickX => "Right X-Axis",
        GyroSteeringWheelAxis::L2R2 => "Trigger L+R Axis",
    }
}

fn draw_gyro_trigger_selector(ui: &mut egui::Ui, state: &mut ProfileEditorState, lang: UiLang) {
    let pal = UiPalette::from_ui(ui);
    let mut trigger_btn_rect = Rect::NOTHING;
    let btn_label = match state.profile.gyro_trigger_button {
        None => "Always On".to_string(),
        Some(b) => {
            if lang == UiLang::En {
                wpf_button_dst_label(b).to_string()
            } else {
                b.label_es().to_string()
            }
        }
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(egui::RichText::new("Triggers").size(12.0).color(pal.text));
        let resp = draw_compact_wpf_button(ui, &btn_label, Vec2::new(160.0, 22.0), true)
            .on_hover_text("Elegir Always On o botón disparador del giroscopio");
        trigger_btn_rect = resp.rect;
        if resp.clicked() {
            state.show_gyro_trigger_popup = !state.show_gyro_trigger_popup;
        }
    });

    if state.show_gyro_trigger_popup {
        let mut close_popup = false;
        let area_resp = egui::Area::new(ui.scope_id().with("gyro_trigger_popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(
                trigger_btn_rect.left(),
                trigger_btn_rect.bottom() + 2.0,
            ))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(pal.bg)
                    .stroke(Stroke::new(1.0, ACCENT_CYAN))
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_min_width(170.0);
                        egui::ScrollArea::vertical()
                            .id_salt("gyro_trigger_popup_scroll")
                            .max_height(240.0)
                            .show(ui, |ui| {
                                if draw_wpf_button(ui, "Always On", Vec2::new(162.0, 21.0), true)
                                    .clicked()
                                {
                                    state.profile.gyro_trigger_button = None;
                                    close_popup = true;
                                }
                                for btn in GamepadButton::ALL {
                                    let lbl = if lang == UiLang::En {
                                        wpf_button_dst_label(btn)
                                    } else {
                                        btn.label_es()
                                    };
                                    if draw_wpf_button(ui, lbl, Vec2::new(162.0, 21.0), true)
                                        .clicked()
                                    {
                                        state.profile.gyro_trigger_button = Some(btn);
                                        close_popup = true;
                                    }
                                }
                            });
                    });
            });

        let clicked_outside = ui.ctx().input(|i| {
            i.pointer.any_click()
                && i.pointer.interact_pos().is_some_and(|p| {
                    !area_resp.response.rect.contains(p) && !trigger_btn_rect.contains(p)
                })
        });
        let esc = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
        if close_popup || clicked_outside || esc {
            state.show_gyro_trigger_popup = false;
        }
    }
}

fn render_gyro_right_tab(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    lang: UiLang,
) -> EditorAction {
    let pal = UiPalette::from_ui(ui);
    let mut action = EditorAction::None;
    egui::ScrollArea::vertical()
        .id_salt("editor_gyro_scroll")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 4,
                    right: 12,
                    top: 4,
                    bottom: 8,
                })
                .show(ui, |ui| {
                    // SIN GroupBox exterior; `Modo de salida` + ComboBox + línea cian `#0891B2`.
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        ui.label(
                            egui::RichText::new("Modo de salida")
                                .size(12.0)
                                .color(pal.text),
                        );
                        egui::ComboBox::from_id_salt("gyro_mode_combo")
                            .width(180.0)
                            .selected_text(gyro_mode_label(state.profile.gyro_mode))
                            .show_ui(ui, |ui| {
                                for mode in [
                                    GyroOutputMode::Controls,
                                    GyroOutputMode::Mouse,
                                    GyroOutputMode::DsuOnly,
                                ] {
                                    ui.selectable_value(
                                        &mut state.profile.gyro_mode,
                                        mode,
                                        gyro_mode_label(mode),
                                    );
                                }
                            });
                    });

                    ui.add_space(4.0);
                    draw_cyan_separator(ui);
                    ui.add_space(8.0);

                    let sub_act = if state.profile.gyro_mode == GyroOutputMode::Mouse {
                        render_gyro_mouse_subpanel(ui, state, lang)
                    } else {
                        render_gyro_controls_subpanel(ui, state, lang)
                    };
                    if !matches!(sub_act, EditorAction::None) {
                        action = sub_act;
                    }

                    ui.add_space(6.0);
                    ui.checkbox(
                        &mut state.profile.gyro_ds3_simulate,
                        "Simular cabeceo/alabeo DS3",
                    );
                });
        });
    action
}

fn render_gyro_controls_subpanel(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    lang: UiLang,
) -> EditorAction {
    let pal = UiPalette::from_ui(ui);
    let mut action = EditorAction::None;
    ui.spacing_mut().item_spacing.y = 6.0;

    let tilt_rows = [
        (GyroTiltDir::Up, state.profile.gyro_tilt_up),
        (GyroTiltDir::Down, state.profile.gyro_tilt_down),
        (GyroTiltDir::Left, state.profile.gyro_tilt_left),
        (GyroTiltDir::Right, state.profile.gyro_tilt_right),
    ];
    for (dir, current) in tilt_rows {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if draw_compact_wpf_button(ui, dir.label(), Vec2::new(100.0, 22.0), true)
                .on_hover_text("Asignar botón de mando, tecla o ratón a esta inclinación")
                .clicked()
            {
                state.binding_modal = Some(BindingModalTarget::GyroTilt(dir));
            }
            let lbl = match current {
                Some(target) => format_remap_target_compact(target, lang),
                None => tr(lang, "Sin asignar").to_string(),
            };
            ui.label(egui::RichText::new(lbl).size(12.0).color(pal.text));
        });
    }

    ui.add_space(10.0);

    draw_gyro_trigger_selector(ui, state, lang);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        ui.checkbox(
            &mut state.profile.gyro_turn_behavior,
            "Turn Behavior - Turns Gyro",
        );
        ui.checkbox(&mut state.profile.gyro_toggle, "Toggle");
    });

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(egui::RichText::new("Eval Cond.").size(12.0).color(pal.text));
        egui::ComboBox::from_id_salt("gyro_eval_cond_combo")
            .width(58.0)
            .selected_text(gyro_eval_cond_label(state.profile.gyro_eval_cond))
            .show_ui(ui, |ui| {
                for cond in [GyroEvalCond::And, GyroEvalCond::Or] {
                    ui.selectable_value(
                        &mut state.profile.gyro_eval_cond,
                        cond,
                        gyro_eval_cond_label(cond),
                    );
                }
            });
    });

    ui.add_space(6.0);

    // GroupBox `360 Steering Wheel` exacto a `wpf_04`.
    let sw_ranges: [u16; 9] = [90, 180, 270, 360, 450, 720, 900, 1080, 1440];

    draw_editor_group_box(ui, "360 Steering Wheel", 240.0, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(
                egui::RichText::new("Steering wheel axis")
                    .size(12.0)
                    .color(pal.text),
            );
            egui::ComboBox::from_id_salt("gyro_sw_axis_combo")
                .width(160.0)
                .selected_text(gyro_sw_axis_label(state.profile.gyro_steering_wheel_axis))
                .show_ui(ui, |ui| {
                    for axis in [
                        GyroSteeringWheelAxis::None,
                        GyroSteeringWheelAxis::LeftStickX,
                        GyroSteeringWheelAxis::RightStickX,
                        GyroSteeringWheelAxis::L2R2,
                    ] {
                        ui.selectable_value(
                            &mut state.profile.gyro_steering_wheel_axis,
                            axis,
                            gyro_sw_axis_label(axis),
                        );
                    }
                });
        });

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(
                egui::RichText::new("Steering wheel range")
                    .size(12.0)
                    .color(pal.text),
            );
            let range_txt = state.profile.gyro_steering_wheel_range.to_string();
            egui::ComboBox::from_id_salt("gyro_sw_range_combo")
                .width(56.0)
                .selected_text(range_txt)
                .show_ui(ui, |ui| {
                    for range in sw_ranges {
                        ui.selectable_value(
                            &mut state.profile.gyro_steering_wheel_range,
                            range,
                            range.to_string(),
                        );
                    }
                });
            if draw_compact_wpf_button(ui, "Calibrate", Vec2::new(60.0, 22.0), true)
                .on_hover_text("Calibra el centro y sesgo IMU del giroscopio en el mando actual")
                .clicked()
            {
                action = EditorAction::CalibrateGyro;
            }
        });

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(
                egui::RichText::new("Fuzz (Umbral de cambio):")
                    .size(12.0)
                    .color(pal.text),
            );
            let mut fuzz_i16 = i16::from(state.profile.gyro_fuzz.min(100));
            if wpf_i16_updown(ui, "gyro_sw_fuzz", &mut fuzz_i16, 0, 100, 1, 50.0, true) {
                state.profile.gyro_fuzz = fuzz_i16.clamp(0, 100) as u8;
            }
            ui.label(egui::RichText::new("units").size(10.5).color(pal.text));
        });

        ui.checkbox(&mut state.profile.gyro_one_euro, "Use Smoothing");

        let smooth_en = state.profile.gyro_one_euro;
        let lbl_col = if smooth_en {
            pal.text
        } else {
            pal.disabled_text
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(egui::RichText::new("1€ MinCutoff").size(12.0).color(lbl_col));
            wpf_double_updown(
                ui,
                "gyro_min_cutoff",
                &mut state.profile.gyro_min_cutoff,
                0.05,
                50.0,
                0.1,
                5,
                74.0,
                smooth_en,
            );
            ui.add_space(12.0);
            ui.label(egui::RichText::new("1€ Beta").size(12.0).color(lbl_col));
            wpf_double_updown(
                ui,
                "gyro_beta",
                &mut state.profile.gyro_beta,
                0.0,
                10.0,
                0.005,
                5,
                74.0,
                smooth_en,
            );
        });
    });

    ui.add_space(4.0);
    if draw_compact_wpf_button(ui, "Gyro Calibration", Vec2::new(112.0, 22.0), true)
        .on_hover_text("Calibra el sesgo en reposo del giroscopio del mando conectado")
        .clicked()
    {
        action = EditorAction::CalibrateGyro;
    }
    action
}

fn render_gyro_mouse_subpanel(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    lang: UiLang,
) -> EditorAction {
    let pal = UiPalette::from_ui(ui);
    let mut action = EditorAction::None;
    ui.spacing_mut().item_spacing.y = 6.0;

    draw_gyro_trigger_selector(ui, state, lang);

    ui.checkbox(
        &mut state.profile.gyro_turn_behavior,
        "Turn Behavior - Turns Gyro",
    );

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(
            egui::RichText::new("Gyro Sensitivity:")
                .size(12.0)
                .color(pal.text),
        );
        wpf_double_updown(
            ui,
            "gyro_sens",
            &mut state.profile.gyro_sensitivity,
            0.1,
            10.0,
            0.1,
            2,
            80.0,
            true,
        );
    });

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(egui::RichText::new("Invert").size(12.0).color(pal.text));
        ui.checkbox(&mut state.profile.gyro_invert_x, "X");
        ui.checkbox(&mut state.profile.gyro_invert_y, "Y");
    });

    ui.checkbox(&mut state.profile.gyro_one_euro, "Smoothing");
    draw_editor_group_box(ui, "Smoothing Options", 240.0, |ui| {
        let smooth_en = state.profile.gyro_one_euro;
        let lbl_col = if smooth_en {
            pal.text
        } else {
            pal.disabled_text
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(egui::RichText::new("1€ MinCutoff").size(12.0).color(lbl_col));
            wpf_double_updown(
                ui,
                "gyro_mouse_min_cutoff",
                &mut state.profile.gyro_min_cutoff,
                0.05,
                50.0,
                0.1,
                5,
                74.0,
                smooth_en,
            );
            ui.add_space(12.0);
            ui.label(egui::RichText::new("1€ Beta").size(12.0).color(lbl_col));
            wpf_double_updown(
                ui,
                "gyro_mouse_beta",
                &mut state.profile.gyro_beta,
                0.0,
                10.0,
                0.005,
                5,
                74.0,
                smooth_en,
            );
        });
    });

    ui.add_space(4.0);
    if draw_compact_wpf_button(ui, "Gyro Calibration", Vec2::new(112.0, 22.0), true)
        .on_hover_text("Calibra el sesgo en reposo del giroscopio del mando conectado")
        .clicked()
    {
        action = EditorAction::CalibrateGyro;
    }
    action
}

// ================================================================================================
// COLUMNA DERECHA — 5: OTRO (`wpf_05`)
// ================================================================================================

const BT_POLL_RATE_OPTIONS: [u8; 8] = [0, 1, 2, 3, 4, 5, 8, 10];

/// Devuelve la etiqueta localizada de tasa de sondeo Bluetooth DS4 (`0` = sin retardo, máx. ~1000 Hz).
fn bt_poll_rate_label(rate: u8, lang: UiLang) -> &'static str {
    match rate {
        0 => tr(lang, "0 ms (Máx. ~1000 Hz)"),
        1 => "1 ms (1000 Hz)",
        2 => "2 ms (500 Hz)",
        3 => "3 ms (333 Hz)",
        4 => "4 ms (250 Hz)",
        5 => "5 ms (200 Hz)",
        8 => "8 ms (125 Hz)",
        10 => "10 ms (100 Hz)",
        _ => tr(lang, "Personalizado"),
    }
}

fn ds4_trigger_mode_label(mode: Ds4TriggerOutputMode) -> &'static str {
    match mode {
        Ds4TriggerOutputMode::DefaultBoth => "Predeterminado (Analógico + Botones)",
        Ds4TriggerOutputMode::AnalogOnly => "Solo analógico",
        Ds4TriggerOutputMode::ButtonOnly => "Solo botones",
    }
}

fn dualsense_rumble_mode_label(mode: DualSenseRumbleMode) -> &'static str {
    match mode {
        DualSenseRumbleMode::Accurate => "Preciso",
        DualSenseRumbleMode::Legacy => "Legado",
    }
}

fn render_other_right_tab(
    ui: &mut egui::Ui,
    state: &mut ProfileEditorState,
    hwnd_owner: *mut c_void,
    lang: UiLang,
) -> EditorAction {
    let pal = UiPalette::from_ui(ui);
    let mut action = EditorAction::None;

    egui::ScrollArea::vertical()
        .id_salt("editor_other_scroll")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 4,
                    right: 12,
                    top: 2,
                    bottom: 8,
                })
                .show(ui, |ui| {
                    // 1. GroupBox `Configuración del mando virtual` (PRIMERO, exacto a `wpf_05`).
                    draw_editor_group_box(
                        ui,
                        tr(lang, "Configuración del mando virtual"),
                        240.0,
                        |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.label(
                                    egui::RichText::new(tr(lang, "Mando emulado"))
                                        .size(12.0)
                                        .color(pal.text),
                                );
                                ui.add_enabled_ui(!state.profile.disable_virtual_controller, |ui| {
                                    let target_lbl = match state.profile.output_target {
                                        OutputTargetKind::Xbox360 => "Xbox 360",
                                        OutputTargetKind::DualShock4 => "DualShock 4",
                                    };
                                    egui::ComboBox::from_id_salt("other_emu_combo")
                                        .width(148.0)
                                        .selected_text(target_lbl)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut state.profile.output_target,
                                                OutputTargetKind::Xbox360,
                                                "Xbox 360",
                                            );
                                            ui.selectable_value(
                                                &mut state.profile.output_target,
                                                OutputTargetKind::DualShock4,
                                                "DualShock 4",
                                            );
                                        });
                                });
                            });

                            ui.checkbox(
                                &mut state.profile.disable_virtual_controller,
                                tr(lang, "Desactivar mando virtual"),
                            )
                            .on_hover_text(
                                "Si está activo, el motor no creará mando virtual ViGEmBus para este perfil.",
                            );

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.label(
                                    egui::RichText::new("Modo de salida de gatillos DS4:")
                                        .size(12.0)
                                        .color(pal.text),
                                );
                                let combo_w = (ui.available_width() - 4.0).clamp(150.0, 232.0);
                                egui::ComboBox::from_id_salt("other_ds4_trig_mode_combo")
                                    .width(combo_w)
                                    .selected_text(ds4_trigger_mode_label(
                                        state.profile.ds4_trigger_output_mode,
                                    ))
                                    .show_ui(ui, |ui| {
                                        for mode in [
                                            Ds4TriggerOutputMode::DefaultBoth,
                                            Ds4TriggerOutputMode::AnalogOnly,
                                            Ds4TriggerOutputMode::ButtonOnly,
                                        ] {
                                            ui.selectable_value(
                                                &mut state.profile.ds4_trigger_output_mode,
                                                mode,
                                                ds4_trigger_mode_label(mode),
                                            );
                                        }
                                    });
                            });
                        },
                    );

                    ui.add_space(6.0);

                    // 2. GroupBox `Vibración` (SEGUNDO, exacto a `wpf_05`).
                    let ds_power_levels: [u8; 8] = [100, 87, 75, 62, 50, 37, 25, 12];

                    draw_editor_group_box(ui, tr(lang, "Vibración"), 240.0, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let mut rumble_i16 = i16::from(state.profile.rumble_strength_pct.min(100));
                            if wpf_i16_updown(
                                ui,
                                "other_rumble_pct",
                                &mut rumble_i16,
                                0,
                                100,
                                10,
                                54.0,
                                true,
                            ) {
                                state.profile.rumble_strength_pct =
                                    rumble_i16.clamp(0, 100) as u8;
                            }
                            ui.label(egui::RichText::new("%").size(12.0).color(pal.text));

                            let mut secs_i16 =
                                state.profile.rumble_test_duration_sec.min(3600) as i16;
                            if wpf_i16_updown(
                                ui,
                                "other_rumble_secs",
                                &mut secs_i16,
                                0,
                                3600,
                                1,
                                44.0,
                                true,
                            ) {
                                state.profile.rumble_test_duration_sec =
                                    secs_i16.clamp(0, 3600) as u16;
                            }
                            ui.label(
                                egui::RichText::new("segundos")
                                    .size(12.0)
                                    .color(pal.text),
                            );

                            ui.add_space(6.0);
                            let btn_w = ((ui.available_width() - 8.0) * 0.5).clamp(84.0, 145.0);
                            let dur_tip = if state.profile.rumble_test_duration_sec > 0 {
                                format!(
                                    "Pulso de prueba ({} s; aplica el perfil para actualizar duración en el motor)",
                                    state.profile.rumble_test_duration_sec
                                )
                            } else {
                                "Pulso de prueba (450 ms por defecto)".to_string()
                            };
                            if draw_compact_wpf_button(
                                ui,
                                "Probar fuerte",
                                Vec2::new(btn_w, 22.0),
                                true,
                            )
                            .on_hover_text(&dur_tip)
                            .clicked()
                            {
                                action = EditorAction::TestRumbleMotor {
                                    heavy: 220,
                                    light: 0,
                                };
                            }
                            if draw_compact_wpf_button(
                                ui,
                                "Probar suave",
                                Vec2::new(btn_w, 22.0),
                                true,
                            )
                            .on_hover_text(&dur_tip)
                            .clicked()
                            {
                                action = EditorAction::TestRumbleMotor {
                                    heavy: 0,
                                    light: 220,
                                };
                            }
                        });

                        ui.checkbox(
                            &mut state.profile.rumble_invert_motors,
                            tr(lang, "Invertir motores"),
                        );

                        draw_editor_group_box(
                            ui,
                            "Ajustes de vibración específicos de DualSense",
                            200.0,
                            |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.label(
                                        egui::RichText::new("Modo e intensidad de vibración:")
                                            .size(12.0)
                                            .color(pal.text),
                                    );
                                    egui::ComboBox::from_id_salt("other_ds_rumble_mode")
                                        .width(86.0)
                                        .selected_text(dualsense_rumble_mode_label(
                                            state.profile.dualsense_rumble_mode,
                                        ))
                                        .show_ui(ui, |ui| {
                                            for mode in [
                                                DualSenseRumbleMode::Accurate,
                                                DualSenseRumbleMode::Legacy,
                                            ] {
                                                ui.selectable_value(
                                                    &mut state.profile.dualsense_rumble_mode,
                                                    mode,
                                                    dualsense_rumble_mode_label(mode),
                                                );
                                            }
                                        });
                                    let power_txt =
                                        format!("{}%", state.profile.dualsense_rumble_intensity_pct);
                                    egui::ComboBox::from_id_salt("other_ds_haptic_power")
                                        .width(56.0)
                                        .selected_text(power_txt)
                                        .show_ui(ui, |ui| {
                                            for pct in ds_power_levels {
                                                ui.selectable_value(
                                                    &mut state.profile.dualsense_rumble_intensity_pct,
                                                    pct,
                                                    format!("{pct}%"),
                                                );
                                            }
                                        });
                                });

                                ui.scope(|ui| {
                                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                    ui.checkbox(
                                        &mut state.profile.dualsense_force_both,
                                        "Forzar uso de ambos niveles de % de intensidad (general y específico de DualSense)",
                                    );
                                });
                            },
                        );
                    });

                    ui.add_space(6.0);

                    // 3. GroupBox `Debouncing` (`[0] ms`).
                    draw_editor_group_box(ui, "Debouncing", 240.0, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let mut db_i16 = state.profile.button_debounce_ms.min(1000) as i16;
                            if wpf_i16_updown(
                                ui,
                                "other_debouncing_ms",
                                &mut db_i16,
                                0,
                                1000,
                                1,
                                54.0,
                                true,
                            ) {
                                state.profile.button_debounce_ms = db_i16.clamp(0, 1000) as u16;
                            }
                            ui.label(egui::RichText::new("ms").size(12.0).color(pal.text));
                        });
                    });

                    ui.add_space(8.0);
                    ui.spacing_mut().item_spacing.y = 7.0;

                    // 4. Controles inferiores exactos a `wpf_05` vinculados 100 % a `state.profile`.
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            egui::RichText::new("Usar mando")
                                .size(12.0)
                                .color(pal.text),
                        );
                        let mut slot_i16 =
                            i16::from(state.profile.readings_controller_slot.clamp(1, 8));
                        if wpf_i16_updown(
                            ui,
                            "other_readout_ctrl",
                            &mut slot_i16,
                            1,
                            8,
                            1,
                            44.0,
                            true,
                        ) {
                            state.profile.readings_controller_slot = slot_i16.clamp(1, 8) as u8;
                        }
                        ui.label(
                            egui::RichText::new("para lectura")
                                .size(12.0)
                                .color(pal.text),
                        );
                    });

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            egui::RichText::new("Sensibilidad del ratón")
                                .size(12.0)
                                .color(pal.text),
                        );
                        let mut sens_i16 = state.profile.mouse_sensitivity.min(255) as i16;
                        if wpf_i16_updown(
                            ui,
                            "other_mouse_sens",
                            &mut sens_i16,
                            0,
                            255,
                            1,
                            52.0,
                            true,
                        ) {
                            state.profile.mouse_sensitivity = sens_i16.clamp(0, 255) as u16;
                        }
                        let pps = u32::from(state.profile.mouse_sensitivity) * 48;
                        ui.label(
                            egui::RichText::new(format!("{pps} pps"))
                                .size(12.0)
                                .color(pal.text),
                        );
                    });

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            egui::RichText::new("Escala vertical del ratón:")
                                .size(12.0)
                                .color(pal.text),
                        );
                        let mut vscale_i16 = state.profile.mouse_vertical_scale_pct.min(500) as i16;
                        if wpf_i16_updown(
                            ui,
                            "other_mouse_vscale",
                            &mut vscale_i16,
                            0,
                            500,
                            10,
                            52.0,
                            true,
                        ) {
                            state.profile.mouse_vertical_scale_pct =
                                vscale_i16.clamp(0, 500) as u16;
                        }
                        ui.label(egui::RichText::new("%").size(12.0).color(pal.text));
                    });

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            egui::RichText::new("Desplazamiento del ratón")
                                .size(12.0)
                                .color(pal.text),
                        );
                        wpf_double_updown(
                            ui,
                            "other_mouse_offset",
                            &mut state.profile.mouse_offset,
                            0.0,
                            100.0,
                            0.01,
                            3,
                            62.0,
                            true,
                        );
                        ui.label(egui::RichText::new("%").size(12.0).color(pal.text));
                        let offset_pps =
                            format!("{:.2} pps", state.profile.mouse_offset * 0.12).replace('.', ",");
                        ui.label(egui::RichText::new(offset_pps).size(12.0).color(pal.text));
                    });

                    ui.checkbox(
                        &mut state.profile.mouse_acceleration,
                        tr(lang, "Aceleración del ratón"),
                    );
                    ui.checkbox(
                        &mut state.profile.touchpad_toggle_enabled,
                        tr(lang, "Activar alternancia de panel táctil"),
                    );
                    ui.checkbox(
                        &mut state.profile.enable_output_data_to_ds4,
                        "Activar datos de salida al DS4",
                    );

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        ui.checkbox(
                            &mut state.profile.launch_program_enabled,
                            tr(lang, "Iniciar programa con perfil"),
                        );
                        if draw_compact_wpf_button(ui, "Examinar", Vec2::new(78.0, 24.0), true)
                            .on_hover_text(if state.profile.launch_program_path.is_empty() {
                                "Seleccionar ejecutable .exe a iniciar con este perfil"
                            } else {
                                state.profile.launch_program_path.as_str()
                            })
                            .clicked()
                            && let Some(path) = pick_open_exe_dialog(hwnd_owner)
                        {
                            state.profile.launch_program_path = path.to_string_lossy().to_string();
                            state.profile.launch_program_enabled = true;
                        }
                    });
                    if !state.profile.launch_program_path.is_empty() {
                        ui.horizontal(|ui| {
                            ui.add_space(20.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&state.profile.launch_program_path)
                                        .size(11.0)
                                        .color(pal.disabled_text),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&state.profile.launch_program_path);
                        });
                    }

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.checkbox(
                            &mut state.profile.idle_disconnect_enabled,
                            tr(lang, "Desconectar tras inactividad"),
                        );
                        let mut mins_i16 = state.profile.idle_disconnect_mins.min(60) as i16;
                        if wpf_i16_updown(
                            ui,
                            "other_idle_mins",
                            &mut mins_i16,
                            0,
                            60,
                            1,
                            50.0,
                            state.profile.idle_disconnect_enabled,
                        ) {
                            state.profile.idle_disconnect_mins = mins_i16.clamp(0, 60) as u16;
                        }
                        ui.label(egui::RichText::new("mins").size(12.0).color(pal.text));
                    });

                    // `Tasa de sondeo BT DS4` conectado al campo real `profile.bt_poll_rate`.
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            egui::RichText::new(tr(lang, "Tasa de sondeo BT DS4:"))
                                .size(12.0)
                                .color(pal.text),
                        )
                        .on_hover_text(tr(
                            lang,
                            "Intervalo de sondeo Bluetooth del DS4: 0 ms solicita el máximo rendimiento (~1000 Hz, byte de intervalo 0xC0).",
                        ));
                        egui::ComboBox::from_id_salt("other_bt_poll_combo")
                            .width(168.0)
                            .selected_text(bt_poll_rate_label(state.profile.bt_poll_rate, lang))
                            .show_ui(ui, |ui| {
                                for rate in BT_POLL_RATE_OPTIONS {
                                    ui.selectable_value(
                                        &mut state.profile.bt_poll_rate,
                                        rate,
                                        bt_poll_rate_label(rate, lang),
                                    );
                                }
                            });
                    });

                    // GroupBox `Opciones de ratón absoluto` con Expander `Settings` conectado a `abs_mouse_*`.
                    draw_editor_group_box(ui, "Opciones de ratón absoluto", 240.0, |ui| {
                        egui::CollapsingHeader::new("Settings")
                            .id_salt("other_abs_mouse_settings")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.checkbox(
                                    &mut state.profile.abs_mouse_enabled,
                                    "Activar ratón absoluto",
                                );
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.label(
                                        egui::RichText::new("Zona máxima (%):")
                                            .size(12.0)
                                            .color(if state.profile.abs_mouse_enabled {
                                                pal.text
                                            } else {
                                                pal.disabled_text
                                            }),
                                    );
                                    let mut max_z =
                                        i16::from(state.profile.abs_mouse_max_zone_pct.clamp(1, 100));
                                    if wpf_i16_updown(
                                        ui,
                                        "other_abs_max_zone",
                                        &mut max_z,
                                        1,
                                        100,
                                        5,
                                        64.0,
                                        state.profile.abs_mouse_enabled,
                                    ) {
                                        state.profile.abs_mouse_max_zone_pct =
                                            max_z.clamp(1, 100) as u8;
                                    }
                                    ui.label(egui::RichText::new("%").size(12.0).color(pal.text));
                                });
                            });
                    });
                });
        });

    action
}

// ================================================================================================
// MODALES — ASIGNACIÓN MANDO/TECLADO/RATÓN, CURVA BÉZIER Y EDITOR DE ACCIÓN ESPECIAL
// ================================================================================================

fn apply_binding_target(
    profile: &mut ProfileConfig,
    modal_target: BindingModalTarget,
    chosen: Option<RemapTarget>,
) {
    match modal_target {
        BindingModalTarget::Button(btn) => {
            let resolved = chosen.unwrap_or(RemapTarget::Unbound);
            set_extended_remap(profile, btn, resolved);
        }
        BindingModalTarget::GyroTilt(dir) => {
            let slot = match dir {
                GyroTiltDir::Up => &mut profile.gyro_tilt_up,
                GyroTiltDir::Down => &mut profile.gyro_tilt_down,
                GyroTiltDir::Left => &mut profile.gyro_tilt_left,
                GyroTiltDir::Right => &mut profile.gyro_tilt_right,
            };
            *slot = match chosen {
                Some(RemapTarget::Unbound) | None => None,
                Some(other) => Some(other),
            };
        }
    }
}

fn render_binding_modal(ctx: &egui::Context, state: &mut ProfileEditorState, lang: UiLang) {
    let Some(modal_target) = state.binding_modal else {
        return;
    };
    let mut open = true;
    let mut close_now = false;

    let (title, current_dst, is_button) = match modal_target {
        BindingModalTarget::Button(btn) => {
            let (cur, _, _) = describe_button_binding(&state.profile, btn, lang);
            let lbl = if lang == UiLang::En {
                wpf_button_dst_label(btn)
            } else {
                btn.label_es()
            };
            (format!("Asignar control — {lbl}"), cur, true)
        }
        BindingModalTarget::GyroTilt(dir) => {
            let cur_opt = match dir {
                GyroTiltDir::Up => state.profile.gyro_tilt_up,
                GyroTiltDir::Down => state.profile.gyro_tilt_down,
                GyroTiltDir::Left => state.profile.gyro_tilt_left,
                GyroTiltDir::Right => state.profile.gyro_tilt_right,
            };
            let cur = cur_opt
                .map(|t| format_remap_target_compact(t, lang))
                .unwrap_or_else(|| tr(lang, "Sin asignar").to_string());
            (format!("Asignar giroscopio — {}", dir.label()), cur, false)
        }
    };

    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.set_min_width(430.0);
            ui.label(format!("Asignación actual: {current_dst}"));
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                if is_button
                    && let BindingModalTarget::Button(btn) = modal_target
                    && draw_wpf_button(ui, tr(lang, "Predeterminado"), Vec2::new(124.0, 24.0), true)
                        .clicked()
                {
                    set_extended_remap(&mut state.profile, btn, RemapTarget::Button(btn));
                    close_now = true;
                }
                if draw_wpf_button(ui, tr(lang, "Sin asignar"), Vec2::new(124.0, 24.0), true)
                    .clicked()
                {
                    apply_binding_target(&mut state.profile, modal_target, Some(RemapTarget::Unbound));
                    close_now = true;
                }
            });

            ui.add_space(6.0);
            draw_subtab_strip(
                ui,
                &mut state.binding_modal_tab,
                &[
                    (BindingModalTab::Gamepad, tr(lang, "Mando"), true),
                    (
                        BindingModalTab::Keyboard,
                        if lang == UiLang::En { "Keyboard" } else { "Teclado" },
                        true,
                    ),
                    (
                        BindingModalTab::Mouse,
                        if lang == UiLang::En { "Mouse" } else { "Ratón" },
                        true,
                    ),
                ],
            );
            ui.add_space(6.0);

            match state.binding_modal_tab {
                BindingModalTab::Gamepad => {
                    ui.label(tr(lang, "Seleccionar botón virtual de destino:"));
                    ui.add_space(4.0);
                    egui::Grid::new("binding_modal_buttons_grid")
                        .num_columns(3)
                        .spacing([6.0, 6.0])
                        .show(ui, |ui| {
                            for (idx, btn) in GamepadButton::ALL.iter().enumerate() {
                                let lbl = if lang == UiLang::En {
                                    wpf_button_dst_label(*btn)
                                } else {
                                    btn.label_es()
                                };
                                if draw_wpf_button(ui, lbl, Vec2::new(136.0, 23.0), true).clicked() {
                                    apply_binding_target(
                                        &mut state.profile,
                                        modal_target,
                                        Some(RemapTarget::Button(*btn)),
                                    );
                                    close_now = true;
                                }
                                if (idx + 1) % 3 == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                }
                BindingModalTab::Keyboard => {
                    ui.label(if lang == UiLang::En {
                        "Select target keyboard key (Windows VK):"
                    } else {
                        "Seleccionar tecla virtual de Windows:"
                    });
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("binding_modal_vk_scroll")
                        .max_height(210.0)
                        .show(ui, |ui| {
                            egui::Grid::new("binding_modal_vk_grid")
                                .num_columns(5)
                                .spacing([5.0, 5.0])
                                .show(ui, |ui| {
                                    for (idx, &(vk, name)) in COMMON_VK_KEYS.iter().enumerate() {
                                        if draw_wpf_button(ui, name, Vec2::new(76.0, 22.0), true)
                                            .clicked()
                                        {
                                            apply_binding_target(
                                                &mut state.profile,
                                                modal_target,
                                                Some(RemapTarget::Key(vk)),
                                            );
                                            close_now = true;
                                        }
                                        if (idx + 1) % 5 == 0 {
                                            ui.end_row();
                                        }
                                    }
                                });
                        });
                }
                BindingModalTab::Mouse => {
                    ui.label(if lang == UiLang::En {
                        "Select target mouse action:"
                    } else {
                        "Seleccionar acción de ratón:"
                    });
                    ui.add_space(4.0);
                    egui::Grid::new("binding_modal_mouse_grid")
                        .num_columns(2)
                        .spacing([8.0, 6.0])
                        .show(ui, |ui| {
                            for (idx, act) in MouseAction::ALL.iter().enumerate() {
                                let lbl = if lang == UiLang::En {
                                    format_remap_target_compact(RemapTarget::Mouse(*act), lang)
                                } else {
                                    act.label_es().to_string()
                                };
                                if draw_wpf_button(ui, &lbl, Vec2::new(196.0, 24.0), true).clicked()
                                {
                                    apply_binding_target(
                                        &mut state.profile,
                                        modal_target,
                                        Some(RemapTarget::Mouse(*act)),
                                    );
                                    close_now = true;
                                }
                                if (idx + 1) % 2 == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                }
            }

            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if draw_wpf_button(ui, tr(lang, "Cancelar"), Vec2::new(80.0, 23.0), true).clicked()
                {
                    close_now = true;
                }
            });
        });

    if !open || close_now {
        state.binding_modal = None;
    }
}

fn format_bezier_spec(p1: (f32, f32), p2: (f32, f32)) -> String {
    format!(
        "0.00,0.00, {:.2},{:.2}, {:.2},{:.2}, 1.00,1.00",
        p1.0.clamp(0.0, 1.0),
        p1.1.clamp(0.0, 1.0),
        p2.0.clamp(0.0, 1.0),
        p2.1.clamp(0.0, 1.0),
    )
}

fn render_bezier_modal(ctx: &egui::Context, state: &mut ProfileEditorState, lang: UiLang) {
    let Some(axis) = state.bezier_editor_axis else {
        return;
    };
    let mut open = true;
    let mut close_now = false;

    let (curve_ref, spec_ref) = match axis {
        BezierEditorAxis::Ls => (
            &mut state.profile.ls_axis.output_curve,
            &mut state.profile.ls_axis.custom_bezier,
        ),
        BezierEditorAxis::Rs => (
            &mut state.profile.rs_axis.output_curve,
            &mut state.profile.rs_axis.custom_bezier,
        ),
        BezierEditorAxis::L2 => (
            &mut state.profile.l2_axis.output_curve,
            &mut state.profile.l2_axis.custom_bezier,
        ),
        BezierEditorAxis::R2 => (
            &mut state.profile.r2_axis.output_curve,
            &mut state.profile.r2_axis.custom_bezier,
        ),
    };

    let [_, mut p1, mut p2, _] = parse_bezier_points(spec_ref);
    let mut changed = false;

    let title = if lang == UiLang::En {
        format!("Custom Bézier Curve — {}", axis.title())
    } else {
        format!("Editor de curva Bézier — {}", axis.title())
    };

    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ctx, |ui| {
            let pal = UiPalette::from_ui(ui);
            let canvas_size = Vec2::splat(240.0);
            let (rect, _) = ui.allocate_exact_size(canvas_size, egui::Sense::hover());

            let to_screen = |nx: f32, ny: f32| -> Pos2 {
                Pos2::new(
                    rect.left() + nx.clamp(0.0, 1.0) * rect.width(),
                    rect.bottom() - ny.clamp(0.0, 1.0) * rect.height(),
                )
            };
            let from_screen = |pos: Pos2| -> (f32, f32) {
                let nx = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
                let ny = ((rect.bottom() - pos.y) / rect.height().max(1.0)).clamp(0.0, 1.0);
                (nx, ny)
            };

            // Puntos de control arrastrables P1 y P2.
            let p1_pos = to_screen(p1.0, p1.1);
            let p2_pos = to_screen(p2.0, p2.1);
            let p1_resp = ui
                .interact(
                    Rect::from_center_size(p1_pos, Vec2::splat(18.0)),
                    ui.scope_id().with("bezier_p1"),
                    egui::Sense::click_and_drag(),
                )
                .on_hover_cursor(egui::CursorIcon::Grab);
            if p1_resp.dragged()
                && let Some(ptr) = p1_resp.interact_pointer_pos()
            {
                p1 = from_screen(ptr);
                changed = true;
            }
            let p2_resp = ui
                .interact(
                    Rect::from_center_size(p2_pos, Vec2::splat(18.0)),
                    ui.scope_id().with("bezier_p2"),
                    egui::Sense::click_and_drag(),
                )
                .on_hover_cursor(egui::CursorIcon::Grab);
            if p2_resp.dragged()
                && let Some(ptr) = p2_resp.interact_pointer_pos()
            {
                p2 = from_screen(ptr);
                changed = true;
            }

            if changed {
                *spec_ref = format_bezier_spec(p1, p2);
                *curve_ref = OutputCurveKind::CustomBezier;
            }

            let p = ui.painter();
            p.rect_filled(rect, CornerRadius::ZERO, pal.input_bg);
            p.rect_stroke(
                rect,
                CornerRadius::ZERO,
                Stroke::new(1.0, pal.border),
                egui::StrokeKind::Inside,
            );

            // Cuadrícula 4×4 y diagonal de referencia lineal.
            let grid_col = if pal.dark {
                Color32::from_rgb(0x1C, 0x26, 0x3A)
            } else {
                Color32::from_rgb(0xDC, 0xE3, 0xEE)
            };
            for step in 1..4 {
                let f = step as f32 * 0.25;
                p.line_segment(
                    [to_screen(f, 0.0), to_screen(f, 1.0)],
                    Stroke::new(1.0, grid_col),
                );
                p.line_segment(
                    [to_screen(0.0, f), to_screen(1.0, f)],
                    Stroke::new(1.0, grid_col),
                );
            }
            p.line_segment(
                [to_screen(0.0, 0.0), to_screen(1.0, 1.0)],
                Stroke::new(1.0, pal.disabled_text),
            );

            // Tangentes P0→P1 y P3→P2.
            let p0_s = to_screen(0.0, 0.0);
            let p1_s = to_screen(p1.0, p1.1);
            let p2_s = to_screen(p2.0, p2.1);
            let p3_s = to_screen(1.0, 1.0);
            p.line_segment([p0_s, p1_s], Stroke::new(1.0, SECONDARY_BLUE));
            p.line_segment([p3_s, p2_s], Stroke::new(1.0, SECONDARY_BLUE));

            // Curva real evaluada con `eval_custom_bezier`.
            let mut pts = Vec::with_capacity(65);
            for i in 0..=64 {
                let x = i as f32 / 64.0;
                let y = eval_custom_bezier(x, spec_ref);
                pts.push(to_screen(x, y));
            }
            p.add(egui::Shape::line(pts, Stroke::new(2.0, ACCENT_CYAN)));

            // Extremos y manejadores P1 / P2.
            p.circle_filled(p0_s, 3.5, pal.text);
            p.circle_filled(p3_s, 3.5, pal.text);
            p.circle_filled(p1_s, 5.5, Color32::from_rgb(0xF5, 0x9E, 0x0B));
            p.circle_stroke(p1_s, 5.5, Stroke::new(1.0, Color32::WHITE));
            p.circle_filled(p2_s, 5.5, Color32::from_rgb(0x22, 0xC5, 0x5E));
            p.circle_stroke(p2_s, 5.5, Stroke::new(1.0, Color32::WHITE));

            ui.add_space(6.0);

            // Coordenadas numéricas P1 y P2.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label("P1:");
                if wpf_double_updown(ui, "bz_p1x", &mut p1.0, 0.0, 1.0, 0.05, 2, 62.0, true) {
                    changed = true;
                }
                if wpf_double_updown(ui, "bz_p1y", &mut p1.1, 0.0, 1.0, 0.05, 2, 62.0, true) {
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label("P2:");
                if wpf_double_updown(ui, "bz_p2x", &mut p2.0, 0.0, 1.0, 0.05, 2, 62.0, true) {
                    changed = true;
                }
                if wpf_double_updown(ui, "bz_p2y", &mut p2.1, 0.0, 1.0, 0.05, 2, 62.0, true) {
                    changed = true;
                }
            });

            if changed {
                *spec_ref = format_bezier_spec(p1, p2);
                *curve_ref = OutputCurveKind::CustomBezier;
            }

            ui.add_space(6.0);

            // Presets rápidos (`Suave`, `Agresiva`, `S-Curve`, `Lineal`).
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let presets = [
                    ("Suave", (0.45_f32, 0.10_f32), (0.80_f32, 0.55_f32)),
                    ("Agresiva", (0.15, 0.55), (0.45, 0.92)),
                    ("S-Curve", (0.45, 0.05), (0.55, 0.95)),
                    ("Lineal", (0.25, 0.25), (0.75, 0.75)),
                ];
                for (name, q1, q2) in presets {
                    if draw_compact_wpf_button(ui, tr(lang, name), Vec2::new(54.0, 22.0), true)
                        .clicked()
                    {
                        *spec_ref = format_bezier_spec(q1, q2);
                        *curve_ref = OutputCurveKind::CustomBezier;
                    }
                }
            });

            ui.add_space(6.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if draw_wpf_button(ui, tr(lang, "Cerrar"), Vec2::new(72.0, 22.0), true).clicked() {
                    close_now = true;
                }
            });
        });

    if !open || close_now {
        state.bezier_editor_axis = None;
    }
}

fn render_special_action_modal(
    ctx: &egui::Context,
    state: &mut ProfileEditorState,
    available_profiles: &[ProfileConfig],
    lang: UiLang,
) {
    let Some((edit_idx, mut draft)) = state.editing_action.take() else {
        return;
    };
    let mut open = true;
    let mut save_clicked = false;
    let mut cancel_clicked = false;
    let title = if edit_idx.is_some() {
        tr(lang, "Editar acción")
    } else {
        tr(lang, "Nueva acción")
    };

    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.set_min_width(420.0);
            ui.horizontal(|ui| {
                ui.label(tr(lang, "Nombre:"));
                ui.add_sized(
                    Vec2::new(220.0, 22.0),
                    egui::TextEdit::singleline(&mut draft.name),
                );
                ui.checkbox(&mut draft.enabled, tr(lang, "Habilitada"));
            });

            ui.add_space(6.0);
            draw_editor_group_box(ui, "Disparadores (mantener pulsados ≥ 350 ms)", 380.0, |ui| {
                egui::Grid::new("sa_triggers_grid")
                    .num_columns(3)
                    .spacing([10.0, 3.0])
                    .show(ui, |ui| {
                        for (idx, btn) in GamepadButton::ALL.iter().enumerate() {
                            let mut checked = draft.triggers.contains(btn);
                            if ui.checkbox(&mut checked, btn.label_es()).changed() {
                                if checked {
                                    if !draft.triggers.contains(btn) {
                                        draft.triggers.push(*btn);
                                    }
                                } else {
                                    draft.triggers.retain(|b| b != btn);
                                }
                            }
                            if (idx + 1) % 3 == 0 {
                                ui.end_row();
                            }
                        }
                    });
            });

            ui.add_space(6.0);
            draw_editor_group_box(ui, "Acción a ejecutar", 380.0, |ui| {
                let kind_idx = match draft.kind {
                    SpecialActionKind::DisconnectBt => 0usize,
                    SpecialActionKind::LoadProfile { .. } => 1,
                    SpecialActionKind::BatteryCheck => 2,
                    SpecialActionKind::PulseRumble { .. } => 3,
                };
                let kind_labels = [
                    "Desconectar mando Bluetooth",
                    "Cargar perfil",
                    "Comprobar batería (LED + Registro)",
                    "Pulso de vibración",
                ];
                let mut chosen = kind_idx;
                ui.horizontal(|ui| {
                    ui.label("Tipo:");
                    egui::ComboBox::from_id_salt("sa_kind_combo")
                        .width(230.0)
                        .selected_text(kind_labels[kind_idx])
                        .show_ui(ui, |ui| {
                            for (i, lbl) in kind_labels.iter().enumerate() {
                                ui.selectable_value(&mut chosen, i, *lbl);
                            }
                        });
                });
                if chosen != kind_idx {
                    let default_prof = available_profiles
                        .first()
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| "Default".to_string());
                    draft.kind = match chosen {
                        0 => SpecialActionKind::DisconnectBt,
                        1 => SpecialActionKind::LoadProfile {
                            profile_name: default_prof,
                        },
                        2 => SpecialActionKind::BatteryCheck,
                        _ => SpecialActionKind::PulseRumble {
                            heavy: 200,
                            light: 120,
                        },
                    };
                }

                ui.add_space(4.0);
                match &mut draft.kind {
                    SpecialActionKind::DisconnectBt => {
                        ui.label(
                            egui::RichText::new("Desconecta el enlace Bluetooth del mando actual.")
                                .size(11.5)
                                .color(DISABLED_TEXT),
                        );
                    }
                    SpecialActionKind::LoadProfile { profile_name } => {
                        ui.horizontal(|ui| {
                            ui.label("Perfil destino:");
                            if available_profiles.is_empty() {
                                ui.text_edit_singleline(profile_name);
                            } else {
                                egui::ComboBox::from_id_salt("sa_load_profile_combo")
                                    .width(190.0)
                                    .selected_text(profile_name.as_str())
                                    .show_ui(ui, |ui| {
                                        for p in available_profiles {
                                            ui.selectable_value(
                                                profile_name,
                                                p.name.clone(),
                                                &p.name,
                                            );
                                        }
                                    });
                            }
                        });
                    }
                    SpecialActionKind::BatteryCheck => {
                        ui.label(
                            egui::RichText::new(
                                "Registra el porcentaje de batería y emite un pulso visual de 1,5 s en la barra de luz.",
                            )
                            .size(11.5)
                            .color(DISABLED_TEXT),
                        );
                    }
                    SpecialActionKind::PulseRumble { heavy, light } => {
                        ui.horizontal(|ui| {
                            ui.label("Motor fuerte:");
                            let mut hf = f32::from(*heavy);
                            if draw_wpf_slider(
                                ui,
                                "sa_heavy_slider",
                                &mut hf,
                                0.0,
                                255.0,
                                Color32::TRANSPARENT,
                                160.0,
                            ) {
                                *heavy = hf.round().clamp(0.0, 255.0) as u8;
                            }
                            ui.label(format!("{heavy}"));
                        });
                        ui.horizontal(|ui| {
                            ui.label("Motor suave:");
                            let mut lf = f32::from(*light);
                            if draw_wpf_slider(
                                ui,
                                "sa_light_slider",
                                &mut lf,
                                0.0,
                                255.0,
                                Color32::TRANSPARENT,
                                160.0,
                            ) {
                                *light = lf.round().clamp(0.0, 255.0) as u8;
                            }
                            ui.label(format!("{light}"));
                        });
                    }
                }
            });

            if !state.action_modal_error.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(&state.action_modal_error)
                        .size(11.5)
                        .color(BAT_RED),
                );
            }

            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if draw_wpf_button(ui, tr(lang, "Cancelar"), Vec2::new(80.0, 23.0), true).clicked()
                {
                    cancel_clicked = true;
                }
                if draw_wpf_button(ui, tr(lang, "Guardar"), Vec2::new(80.0, 23.0), true).clicked() {
                    save_clicked = true;
                }
            });
        });

    if save_clicked {
        let trimmed_name = draft.name.trim().to_string();
        if trimmed_name.is_empty() {
            state.action_modal_error = "Indica un nombre para la acción especial.".to_string();
            state.editing_action = Some((edit_idx, draft));
        } else if draft.triggers.is_empty() {
            state.action_modal_error = "Selecciona al menos un botón disparador.".to_string();
            state.editing_action = Some((edit_idx, draft));
        } else {
            draft.name = trimmed_name;
            match edit_idx {
                Some(idx) if idx < state.profile.special_actions.len() => {
                    state.profile.special_actions[idx] = draft;
                    state.selected_action_idx = Some(idx);
                }
                _ => {
                    state.profile.special_actions.push(draft);
                    state.selected_action_idx = Some(state.profile.special_actions.len() - 1);
                }
            }
            state.action_modal_error.clear();
        }
    } else if open && !cancel_clicked {
        state.editing_action = Some((edit_idx, draft));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apexpad_core::state::{ConnectionType, ControllerKind};

    fn sample_controller_snapshot() -> ControllerSnapshot {
        ControllerSnapshot {
            slot: 0,
            kind: ControllerKind::DualShock4V2,
            mac: "AA:BB:CC:DD:EE:FF".to_string(),
            connection: ConnectionType::Usb,
            output_target: OutputTargetKind::Xbox360,
            battery: 85,
            charging: false,
            latency_ms: 1.2,
            poll_hz: 833,
            hidhide_hidden: true,
            linked_profile: false,
            profile_name: "Default".to_string(),
            lightbar: RgbColor::new(8, 145, 178),
            lx: 180,
            ly: 90,
            rx: 128,
            ry: 128,
            l2: 200,
            r2: 40,
            raw_lx: 175,
            raw_ly: 95,
            raw_rx: 130,
            raw_ry: 126,
            raw_l2: 190,
            raw_r2: 35,
            gyro: [120, -450, 30],
            accel: [100, -8192, 40],
            touch0_active: true,
            touch0_x: 640,
            touch0_y: 420,
            touch1_active: true,
            touch1_x: 1400,
            touch1_y: 520,
            buttons_mask: 1,
        }
    }

    #[test]
    fn profile_editor_lazy_loads_atlas_and_renders_all_subtabs_headless() {
        let mut state = ProfileEditorState::new(ProfileConfig::default_x360());
        assert!(state.pad_atlas.is_none(), "pad_atlas debe cargarse de forma diferida");

        let profiles = vec![ProfileConfig::default_x360(), ProfileConfig::default_ds4_native()];
        let snap = sample_controller_snapshot();
        let ctx = egui::Context::default();

        let left_tabs = [
            EditorLeftTab::Controls,
            EditorLeftTab::SpecialActions,
            EditorLeftTab::ControllerReadings,
        ];
        let right_tabs = [
            EditorRightTab::AxisConfig,
            EditorRightTab::Lightbar,
            EditorRightTab::Touchpad,
            EditorRightTab::Gyro,
            EditorRightTab::Other,
        ];

        for &lt in &left_tabs {
            for &rt in &right_tabs {
                state.left_tab = lt;
                state.right_tab = rt;
                let snap_opt =
                    if lt == EditorLeftTab::ControllerReadings && rt == EditorRightTab::Other {
                        None
                    } else {
                        Some(&snap)
                    };
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let act = render_profile_editor_1to1(
                        ui,
                        &mut state,
                        &profiles,
                        snap_opt,
                        None,
                        std::ptr::null_mut(),
                        UiLang::Es,
                    );
                    assert!(matches!(act, EditorAction::None));
                });
                out.textures_delta.clear();
            }
        }
        assert!(state.pad_atlas.is_some(), "pad_atlas debe cargarse al primer render");

        // Verificar que los modales de curva Bézier y remapeo extendido (Mando/Teclado/Ratón) renderizan sin panic.
        state.bezier_editor_axis = Some(BezierEditorAxis::Ls);
        state.binding_modal = Some(BindingModalTarget::Button(GamepadButton::Cross));
        for tab in [
            BindingModalTab::Gamepad,
            BindingModalTab::Keyboard,
            BindingModalTab::Mouse,
        ] {
            state.binding_modal_tab = tab;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = render_profile_editor_1to1(
                    ui,
                    &mut state,
                    &profiles,
                    Some(&snap),
                    None,
                    std::ptr::null_mut(),
                    UiLang::En,
                );
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn button_remap_wpf_labels_and_special_actions_format_match_wpf() {
        let mut prof = ProfileConfig::default_x360();
        assert_eq!(
            describe_button_binding_wpf(&prof, GamepadButton::DpadUp, UiLang::Es),
            ("Dpad Up".to_string(), false, false)
        );
        set_extended_remap(&mut prof, GamepadButton::Cross, RemapTarget::Button(GamepadButton::Circle));
        assert_eq!(
            describe_button_binding(&prof, GamepadButton::Cross, UiLang::Es),
            ("Círculo (B)".to_string(), true, false)
        );
        assert_eq!(
            describe_button_binding_wpf(&prof, GamepadButton::Cross, UiLang::Es),
            ("Circle".to_string(), true, false)
        );
        set_extended_remap(&mut prof, GamepadButton::Cross, RemapTarget::Key(0x20));
        assert_eq!(
            describe_button_binding_wpf(&prof, GamepadButton::Cross, UiLang::Es),
            ("Tecla Espacio".to_string(), true, false)
        );
        set_extended_remap(
            &mut prof,
            GamepadButton::L1,
            RemapTarget::Mouse(MouseAction::LeftClick),
        );
        assert_eq!(
            describe_button_binding_wpf(&prof, GamepadButton::L1, UiLang::Es),
            ("Ratón Clic Izq.".to_string(), true, false)
        );
        set_extended_remap(&mut prof, GamepadButton::Cross, RemapTarget::Unbound);
        assert_eq!(
            describe_button_binding(&prof, GamepadButton::Cross, UiLang::Es),
            ("Sin asignar".to_string(), true, true)
        );
        set_extended_remap(&mut prof, GamepadButton::Cross, RemapTarget::Button(GamepadButton::Cross));
        set_extended_remap(&mut prof, GamepadButton::L1, RemapTarget::Button(GamepadButton::L1));
        assert!(prof.extended_remaps.is_empty());
        assert!(prof.button_remaps.is_empty());

        assert_eq!(
            format_triggers_summary(&[GamepadButton::Ps, GamepadButton::Options]),
            "PS, Options"
        );
        assert_eq!(
            format_special_action_kind_es(&SpecialActionKind::DisconnectBt),
            "Desconectar BT"
        );
    }

    #[test]
    fn draw_wpf_slider_clamps_non_finite_and_renders_headless() {
        let ctx = egui::Context::default();
        let mut val_rgb = f32::NAN;
        let mut val_bright = 150.0_f32;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = draw_wpf_slider(
                ui,
                "test_rgb",
                &mut val_rgb,
                0.0,
                255.0,
                Color32::from_rgb(255, 0, 0),
                120.0,
            );
            let _ = draw_wpf_slider(
                ui,
                "test_bright",
                &mut val_bright,
                0.0,
                100.0,
                Color32::TRANSPARENT,
                110.0,
            );
        });
        out.textures_delta.clear();
        assert_eq!(val_rgb, 0.0);
        assert_eq!(val_bright, 100.0);
    }

    #[test]
    fn lightbar_live_preview_scales_brightness_and_emits_preview_action() {
        assert_eq!(
            scale_lightbar_brightness(RgbColor::new(200, 100, 50), 50),
            RgbColor::new(100, 50, 25)
        );
        assert_eq!(
            scale_lightbar_brightness(RgbColor::new(200, 100, 50), 0),
            RgbColor::OFF
        );

        let mut state = ProfileEditorState::new(ProfileConfig::default_x360());
        state.right_tab = EditorRightTab::Lightbar;
        state.profile.lightbar_color = RgbColor::new(255, 20, 40);
        state.profile.led_as_battery = false;
        state.profile.lightbar_brightness_pct = 50;
        state.lightbar_preview_active = true;

        let profiles = vec![state.profile.clone()];
        let snap = sample_controller_snapshot();
        let ctx = egui::Context::default();
        let mut emitted = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let act = render_profile_editor_1to1(
                ui,
                &mut state,
                &profiles,
                Some(&snap),
                None,
                std::ptr::null_mut(),
                UiLang::Es,
            );
            if let EditorAction::PreviewLightbar(col) = act {
                emitted = Some(col);
            }
        });
        out.textures_delta.clear();
        assert_eq!(emitted, Some(Some(RgbColor::new(128, 10, 20))));

        // Cambiar a Passthru limpia la vista previa activa.
        state.profile.lightbar_mode = LightbarMode::Passthru;
        let mut cleared = false;
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            let act = render_profile_editor_1to1(
                ui,
                &mut state,
                &profiles,
                Some(&snap),
                None,
                std::ptr::null_mut(),
                UiLang::Es,
            );
            if matches!(act, EditorAction::PreviewLightbar(None)) {
                cleared = true;
            }
        });
        out2.textures_delta.clear();
        assert!(cleared);
    }

    #[test]
    fn bt_poll_rate_zero_is_supported_in_labels_options_and_editor_state() {
        assert_eq!(BT_POLL_RATE_OPTIONS[0], 0);
        assert!(BT_POLL_RATE_OPTIONS.contains(&1));
        assert!(BT_POLL_RATE_OPTIONS.contains(&2));
        assert!(BT_POLL_RATE_OPTIONS.contains(&4));

        assert_eq!(bt_poll_rate_label(0, UiLang::Es), "0 ms (Máx. ~1000 Hz)");
        assert_eq!(bt_poll_rate_label(0, UiLang::En), "0 ms (Max ~1000 Hz)");
        assert_eq!(bt_poll_rate_label(1, UiLang::Es), "1 ms (1000 Hz)");
        assert_eq!(bt_poll_rate_label(2, UiLang::Es), "2 ms (500 Hz)");
        assert_eq!(bt_poll_rate_label(4, UiLang::Es), "4 ms (250 Hz)");
        assert_eq!(bt_poll_rate_label(99, UiLang::Es), "Personalizado");
        assert_eq!(bt_poll_rate_label(99, UiLang::En), "Custom");

        let mut prof = ProfileConfig::default_ds4_native();
        prof.bt_poll_rate = 0;
        let mut state = ProfileEditorState::new(prof);
        assert_eq!(
            state.profile.bt_poll_rate, 0,
            "ProfileEditorState::new debe preservar bt_poll_rate = 0"
        );
        state.right_tab = EditorRightTab::Other;

        let profiles = vec![state.profile.clone()];
        let snap = sample_controller_snapshot();
        let ctx = egui::Context::default();
        for lang in [UiLang::Es, UiLang::En] {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let act = render_profile_editor_1to1(
                    ui,
                    &mut state,
                    &profiles,
                    Some(&snap),
                    None,
                    std::ptr::null_mut(),
                    lang,
                );
                assert!(matches!(act, EditorAction::None));
            });
            out.textures_delta.clear();
        }
        assert_eq!(state.profile.bt_poll_rate, 0);
    }

    #[test]
    fn controller_readings_calibration_tester_and_rapid_trigger_render_headless() {
        use apexpad_core::calibration::{StickCalibration, TriggerCalibration};
        use apexpad_core::ipc::button_mask_bit;

        let mut prof = ProfileConfig::default_ds4_native();
        prof.l2_axis.rapid_trigger = true;
        prof.l2_axis.rapid_trigger_press_sensitivity = 10;
        prof.l2_axis.rapid_trigger_release_sensitivity = 6;
        prof.r2_axis.rapid_trigger = true;
        prof.r2_axis.rapid_trigger_press_sensitivity = 12;
        prof.r2_axis.rapid_trigger_release_sensitivity = 5;

        let mut state = ProfileEditorState::new(prof);
        assert_eq!(state.selected_debounce_btn, GamepadButton::Triangle);
        state.left_tab = EditorLeftTab::ControllerReadings;
        state.right_tab = EditorRightTab::AxisConfig;

        let mut cal = ControllerCalibration {
            ls: StickCalibration {
                enabled: true,
                center_x: 130.5,
                center_y: 126.0,
                min_x: 4,
                max_x: 251,
                min_y: 6,
                max_y: 250,
                circularity_error_pct: 6.4,
            },
            rs: StickCalibration {
                enabled: true,
                center_x: 127.0,
                center_y: 129.5,
                min_x: 2,
                max_x: 253,
                min_y: 3,
                max_y: 252,
                circularity_error_pct: 9.2,
            },
            l2: TriggerCalibration {
                enabled: true,
                rest_min: 2,
                full_max: 248,
            },
            r2: TriggerCalibration {
                enabled: true,
                rest_min: 0,
                full_max: 252,
            },
            button_debounce_overrides: Default::default(),
        };
        cal.set_button_debounce_override(GamepadButton::Triangle, Some(22));
        cal.set_button_debounce_override(GamepadButton::Cross, Some(0));

        let profiles = vec![state.profile.clone()];
        let mut snap = sample_controller_snapshot();
        snap.buttons_mask = button_mask_bit(GamepadButton::Triangle);

        let ctx = egui::Context::default();
        for lang in [UiLang::Es, UiLang::En] {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let act = render_profile_editor_1to1(
                    ui,
                    &mut state,
                    &profiles,
                    Some(&snap),
                    Some(&cal),
                    std::ptr::null_mut(),
                    lang,
                );
                assert!(matches!(act, EditorAction::None));
            });
            out.textures_delta.clear();
        }
        assert_eq!(state.last_cal_mac, "AA:BB:CC:DD:EE:FF");
        assert_eq!(state.debounce_override_draft, Some(22));

        // Simular barrido 360° activo + rebote en Triángulo + snapback en LS para cubrir todas las ramas UI.
        state.sweep_active = true;
        state.ls_sweep = StickSweepTracker::new(cal.ls.center_x, cal.ls.center_y);
        state.rs_sweep = StickSweepTracker::new(cal.rs.center_x, cal.rs.center_y);
        state.l2_sweep = TriggerSweepTracker::new(cal.l2.rest_min);
        state.r2_sweep = TriggerSweepTracker::new(cal.r2.rest_min);

        let tri_bit = button_mask_bit(GamepadButton::Triangle);
        state.bounce_tracker.record_mask(tri_bit, 100);
        state.bounce_tracker.record_mask(0, 110);
        state.bounce_tracker.record_mask(tri_bit, 122);
        assert!(state.bounce_tracker.bounce_count(GamepadButton::Triangle) >= 1);

        state.snapback_ls.record(250, 128, 200);
        state.snapback_ls.record(100, 128, 230);
        state.snapback_ls.record(128, 128, 260);
        assert!(state.snapback_ls.suggested_config().is_some());

        snap.raw_lx = 240;
        snap.raw_ly = 128;
        snap.raw_rx = 20;
        snap.raw_ry = 128;
        snap.raw_l2 = 245;
        snap.raw_r2 = 230;
        for lang in [UiLang::Es, UiLang::En] {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let act = render_profile_editor_1to1(
                    ui,
                    &mut state,
                    &profiles,
                    Some(&snap),
                    Some(&cal),
                    std::ptr::null_mut(),
                    lang,
                );
                assert!(matches!(act, EditorAction::None));
            });
            out.textures_delta.clear();
        }
        assert!(state.ls_sweep.sectors_covered() >= 1);
        assert!(state.rs_sweep.sectors_covered() >= 1);
        assert_eq!(state.l2_sweep.full_max(), 245);
        assert_eq!(state.r2_sweep.full_max(), 230);

        // Render desconectado limpia last_cal_mac y desactiva barrido sin panic.
        for lang in [UiLang::Es, UiLang::En] {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let act = render_profile_editor_1to1(
                    ui,
                    &mut state,
                    &profiles,
                    None,
                    None,
                    std::ptr::null_mut(),
                    lang,
                );
                assert!(matches!(act, EditorAction::None));
            });
            out.textures_delta.clear();
        }
        assert!(state.last_cal_mac.is_empty());
        assert!(!state.sweep_active);
        assert!(state.profile.l2_axis.rapid_trigger);
        assert_eq!(state.profile.l2_axis.rapid_trigger_press_sensitivity, 10);
        assert_eq!(state.profile.l2_axis.rapid_trigger_release_sensitivity, 6);
        assert!(state.profile.r2_axis.rapid_trigger);
    }
}
