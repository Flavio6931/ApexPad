//! Gestión segura de perfiles en TOML con protección contra path traversal.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::remap::{ButtonRemapEntry, ExtendedRemapEntry, GamepadButton, RemapTarget};
use crate::state::{OutputTargetKind, RgbColor};

/// Curva Bézier cúbica lineal por defecto para ejes personalizados.
pub const DEFAULT_CUSTOM_BEZIER: &str = "0.0,0.0, 0.25,0.25, 0.75,0.75, 1.0,1.0";

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

const fn default_touchpad_sensitivity() -> f32 {
    1.0
}

const fn default_disconnect_bt_combo() -> bool {
    true
}

const fn default_lightbar_brightness_pct() -> u8 {
    100
}

const fn default_flash_color() -> RgbColor {
    RgbColor::RED
}

const fn default_true() -> bool {
    true
}

const fn default_gyro_min_cutoff() -> f32 {
    1.0
}

const fn default_gyro_beta() -> f32 {
    0.007
}

const fn default_gyro_sensitivity() -> f32 {
    1.0
}

const fn default_u16_100() -> u16 {
    100
}

const fn default_u16_10() -> u16 {
    10
}

const fn default_u16_360() -> u16 {
    360
}

const fn default_u16_25() -> u16 {
    25
}

const fn default_u16_5() -> u16 {
    5
}

const fn default_u8_100() -> u8 {
    100
}

const fn default_u8_1() -> u8 {
    1
}

const fn default_rapid_trigger_sensitivity() -> u8 {
    8
}

const fn default_touchpad_min_threshold() -> f32 {
    1.0
}

/// Modo de salida del stick analógico.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum StickOutputMode {
    #[default]
    Controls,
    None,
    FlickStick,
}

impl StickOutputMode {
    /// Etiqueta descriptiva en español para la interfaz.
    pub const fn label_es(self) -> &'static str {
        match self {
            Self::Controls => "Controles",
            Self::None => "Ninguno",
            Self::FlickStick => "Flick Stick",
        }
    }
}

/// Tipo de geometría de zona muerta para un stick analógico.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DeadZoneType {
    #[default]
    Radial,
    Axial,
}

impl DeadZoneType {
    /// Etiqueta descriptiva en español para la interfaz.
    pub const fn label_es(self) -> &'static str {
        match self {
            Self::Radial => "Radial",
            Self::Axial => "Axial",
        }
    }
}

/// Curva de respuesta de salida para sticks analógicos y gatillos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OutputCurveKind {
    #[default]
    Linear,
    EnhancedPrecision,
    Quadratic,
    Cubic,
    EaseoutQuad,
    EaseoutCubic,
    CustomBezier,
}

impl OutputCurveKind {
    /// Catálogo ordenado de las 7 curvas de respuesta soportadas.
    pub const ALL: [Self; 7] = [
        Self::Linear,
        Self::EnhancedPrecision,
        Self::Quadratic,
        Self::Cubic,
        Self::EaseoutQuad,
        Self::EaseoutCubic,
        Self::CustomBezier,
    ];

    /// Etiqueta descriptiva en español fiel a `Strings.es.resx`.
    pub const fn label_es(self) -> &'static str {
        match self {
            Self::Linear => "Lineal",
            Self::EnhancedPrecision => "Precisión mejorada",
            Self::Quadratic => "Cuadrática",
            Self::Cubic => "Cúbica",
            Self::EaseoutQuad => "Suavizado cuadrático",
            Self::EaseoutCubic => "Suavizado cúbico",
            Self::CustomBezier => "Personalizada",
        }
    }
}

/// Modo de control de la barra de luz del mando.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LightbarMode {
    #[default]
    Normal,
    Passthru,
}

/// Efecto visual de la barra de luz mientras el mando está cargando.
#[derive(Debug, Default, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub enum LightbarChargingMode {
    #[default]
    Normal,
    Pulse,
    Rainbow,
    Battery,
}

/// Modo de alerta visual de la barra de luz cuando la batería baja del umbral.
#[derive(Debug, Default, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub enum LightbarAlertMode {
    #[default]
    Pulse,
    Flash,
}

/// Modo de salida de los gatillos L2/R2 para mandos virtuales DualShock 4.
#[derive(Debug, Default, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub enum Ds4TriggerOutputMode {
    #[default]
    DefaultBoth,
    AnalogOnly,
    ButtonOnly,
}

/// Modo de emulación de vibración específico para DualSense.
#[derive(Debug, Default, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub enum DualSenseRumbleMode {
    #[default]
    Accurate,
    Legacy,
}

/// Modo de inversión de ejes del panel táctil.
#[derive(Debug, Default, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub enum TouchpadInvertMode {
    #[default]
    None,
    X,
    Y,
    Xy,
}

/// Modo de activación de los botones del panel táctil.
#[derive(Debug, Default, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub enum TouchpadActivationMode {
    #[default]
    Click,
    Touch,
}

/// Eje de salida del modo volante (steering wheel) controlado por giroscopio.
#[derive(Debug, Default, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub enum GyroSteeringWheelAxis {
    #[default]
    None,
    LeftStickX,
    RightStickX,
    L2R2,
}

/// Condición lógica de evaluación del disparador de giroscopio.
#[derive(Debug, Default, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub enum GyroEvalCond {
    #[default]
    And,
    Or,
}

/// Modo de salida del panel táctil.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TouchpadMode {
    #[default]
    Controls,
    Mouse,
    Passthru,
}

/// Modo de salida del giroscopio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GyroOutputMode {
    #[default]
    DsuOnly,
    Mouse,
    Controls,
}

/// Configuración avanzada de un stick analógico (`LS` o `RS`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StickAxisConfig {
    pub output_mode: StickOutputMode,
    pub deadzone_type: DeadZoneType,
    pub deadzone: f32,
    pub max_zone: f32,
    pub anti_deadzone: f32,
    pub max_output: f32,
    pub max_output_force: bool,
    pub vertical_scale: f32,
    pub sensitivity: f32,
    pub output_curve: OutputCurveKind,
    pub square_stick: bool,
    pub square_stick_roundness: f32,
    /// Rotación en grados (`-180..=180`).
    pub rotation_deg: i16,
    /// Umbral mínimo de cambio en cuentas brutas (`0..=100`).
    pub fuzz: u8,
    pub anti_snapback: bool,
    pub anti_snapback_delta: f32,
    pub anti_snapback_timeout_ms: u16,
    pub invert_x: bool,
    pub invert_y: bool,
    #[serde(default = "default_custom_bezier")]
    pub custom_bezier: String,
}

fn default_custom_bezier() -> String {
    DEFAULT_CUSTOM_BEZIER.to_string()
}

impl Default for StickAxisConfig {
    fn default() -> Self {
        Self {
            output_mode: StickOutputMode::Controls,
            deadzone_type: DeadZoneType::Radial,
            deadzone: 0.08,
            max_zone: 1.0,
            anti_deadzone: 0.0,
            max_output: 1.0,
            max_output_force: false,
            vertical_scale: 1.0,
            sensitivity: 1.0,
            output_curve: OutputCurveKind::Linear,
            square_stick: false,
            square_stick_roundness: 5.0,
            rotation_deg: 0,
            fuzz: 0,
            anti_snapback: false,
            anti_snapback_delta: 135.0,
            anti_snapback_timeout_ms: 50,
            invert_x: false,
            invert_y: false,
            custom_bezier: default_custom_bezier(),
        }
    }
}

/// Configuración avanzada de un gatillo analógico (`L2` o `R2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TriggerAxisConfig {
    pub deadzone: f32,
    pub max_zone: f32,
    pub anti_deadzone: f32,
    pub max_output: f32,
    pub sensitivity: f32,
    pub output_curve: OutputCurveKind,
    pub hair_trigger: bool,
    /// Activa Rapid Trigger dinámico (activación/liberación instantánea por desplazamiento relativo).
    pub rapid_trigger: bool,
    /// Sensibilidad de activación Rapid Trigger en cuentas crudas (`1..=120`, defecto `8`).
    #[serde(default = "default_rapid_trigger_sensitivity")]
    pub rapid_trigger_press_sensitivity: u8,
    /// Sensibilidad de liberación Rapid Trigger en cuentas crudas (`1..=120`, defecto `8`).
    #[serde(default = "default_rapid_trigger_sensitivity")]
    pub rapid_trigger_release_sensitivity: u8,
    #[serde(default = "default_custom_bezier")]
    pub custom_bezier: String,
}

impl Default for TriggerAxisConfig {
    fn default() -> Self {
        Self {
            deadzone: 0.02,
            max_zone: 1.0,
            anti_deadzone: 0.0,
            max_output: 1.0,
            sensitivity: 1.0,
            output_curve: OutputCurveKind::Linear,
            hair_trigger: false,
            rapid_trigger: false,
            rapid_trigger_press_sensitivity: 8,
            rapid_trigger_release_sensitivity: 8,
            custom_bezier: default_custom_bezier(),
        }
    }
}

/// Acción especial ejecutable mediante combinación de botones del perfil.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpecialActionKind {
    DisconnectBt,
    LoadProfile { profile_name: String },
    BatteryCheck,
    PulseRumble { heavy: u8, light: u8 },
}

/// Entrada configurable de la pestaña Special Actions de un perfil.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecialAction {
    pub name: String,
    pub enabled: bool,
    pub triggers: Vec<GamepadButton>,
    pub kind: SpecialActionKind,
}

fn default_disconnect_special_action() -> SpecialAction {
    SpecialAction {
        name: "Disconnect Controller".to_string(),
        enabled: true,
        triggers: vec![GamepadButton::Ps, GamepadButton::Options],
        kind: SpecialActionKind::DisconnectBt,
    }
}

#[inline]
fn sanitize_range(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

/// Configuración completa de un perfil de mando ApexPad.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileConfig {
    pub name: String,
    pub output_target: OutputTargetKind,
    /// Tasa de sondeo BT DS4: 0 = máximo sin throttle (~1000 Hz, `0xC0`), 1 = 1000 Hz (1 ms), 4 = 250 Hz (4 ms).
    pub bt_poll_rate: u8,
    pub left_stick_deadzone: f32,
    pub left_stick_anti_deadzone: f32,
    pub right_stick_deadzone: f32,
    pub right_stick_anti_deadzone: f32,
    pub trigger_deadzone: u8,
    pub hair_trigger: bool,
    /// Multiplicador de vibración en porcentaje (0..100).
    pub rumble_strength_pct: u8,
    pub lightbar_color: RgbColor,
    pub low_battery_color: RgbColor,
    pub led_as_battery: bool,
    pub flash_at_battery: u8,
    pub auto_hidhide: bool,
    #[serde(default)]
    pub button_remaps: Vec<ButtonRemapEntry>,
    #[serde(default)]
    pub gyro_one_euro: bool,
    #[serde(default)]
    pub touchpad_as_mouse: bool,
    #[serde(default = "default_touchpad_sensitivity")]
    pub touchpad_sensitivity: f32,
    #[serde(default = "default_disconnect_bt_combo")]
    pub disconnect_bt_combo: bool,
    #[serde(default)]
    pub ls_axis: StickAxisConfig,
    #[serde(default)]
    pub rs_axis: StickAxisConfig,
    #[serde(default)]
    pub l2_axis: TriggerAxisConfig,
    #[serde(default)]
    pub r2_axis: TriggerAxisConfig,
    #[serde(default)]
    pub lightbar_mode: LightbarMode,
    #[serde(default = "default_lightbar_brightness_pct")]
    pub lightbar_brightness_pct: u8,
    #[serde(default = "default_flash_color")]
    pub flash_color: RgbColor,
    #[serde(default)]
    pub touchpad_mode: TouchpadMode,
    #[serde(default = "default_true")]
    pub touchpad_click_enabled: bool,
    #[serde(default)]
    pub touchpad_invert_x: bool,
    #[serde(default)]
    pub touchpad_invert_y: bool,
    #[serde(default)]
    pub gyro_mode: GyroOutputMode,
    #[serde(default = "default_gyro_min_cutoff")]
    pub gyro_min_cutoff: f32,
    #[serde(default = "default_gyro_beta")]
    pub gyro_beta: f32,
    #[serde(default = "default_gyro_sensitivity")]
    pub gyro_sensitivity: f32,
    #[serde(default)]
    pub gyro_invert_x: bool,
    #[serde(default)]
    pub gyro_invert_y: bool,
    #[serde(default)]
    pub special_actions: Vec<SpecialAction>,
    #[serde(default)]
    pub disable_virtual_controller: bool,

    // Barra de luz extendida
    #[serde(default)]
    pub lightbar_alert_mode: LightbarAlertMode,
    #[serde(default)]
    pub lightbar_charging_mode: LightbarChargingMode,
    #[serde(default)]
    pub lightbar_cycle_sec: u16,

    // Panel táctil extendido
    #[serde(default = "default_true")]
    pub touchpad_slide_enabled: bool,
    #[serde(default = "default_u16_100")]
    pub touchpad_slide_speed: u16,
    #[serde(default)]
    pub touchpad_tap_enabled: bool,
    #[serde(default)]
    pub touchpad_tap_sensitivity: u16,
    #[serde(default)]
    pub touchpad_scroll_enabled: bool,
    #[serde(default)]
    pub touchpad_scroll_sensitivity: u16,
    #[serde(default)]
    pub touchpad_passthru_click: bool,
    #[serde(default)]
    pub touchpad_start_off: bool,
    #[serde(default = "default_true")]
    pub touchpad_jitter_compensation: bool,
    #[serde(default)]
    pub touchpad_double_tap: bool,
    #[serde(default)]
    pub touchpad_lower_right_rmb: bool,
    #[serde(default)]
    pub touchpad_rotation_deg: i16,
    #[serde(default = "default_touchpad_min_threshold")]
    pub touchpad_min_threshold: f32,
    #[serde(default)]
    pub touchpad_trackball: bool,
    #[serde(default = "default_u16_10")]
    pub touchpad_trackball_friction: u16,
    #[serde(default)]
    pub touchpad_invert_mode: TouchpadInvertMode,
    #[serde(default)]
    pub touchpad_button_activation: TouchpadActivationMode,

    // Giroscopio extendido (campos escalares)
    #[serde(default)]
    pub gyro_trigger_button: Option<GamepadButton>,
    #[serde(default = "default_true")]
    pub gyro_turn_behavior: bool,
    #[serde(default)]
    pub gyro_toggle: bool,
    #[serde(default)]
    pub gyro_eval_cond: GyroEvalCond,
    #[serde(default)]
    pub gyro_steering_wheel_axis: GyroSteeringWheelAxis,
    #[serde(default = "default_u16_360")]
    pub gyro_steering_wheel_range: u16,
    #[serde(default)]
    pub gyro_fuzz: u8,
    #[serde(default)]
    pub gyro_ds3_simulate: bool,

    // Pestaña Otro
    #[serde(default)]
    pub ds4_trigger_output_mode: Ds4TriggerOutputMode,
    #[serde(default)]
    pub rumble_test_duration_sec: u16,
    #[serde(default)]
    pub rumble_invert_motors: bool,
    #[serde(default)]
    pub dualsense_rumble_mode: DualSenseRumbleMode,
    #[serde(default = "default_u8_100")]
    pub dualsense_rumble_intensity_pct: u8,
    #[serde(default)]
    pub dualsense_force_both: bool,
    #[serde(default)]
    pub button_debounce_ms: u16,
    #[serde(default = "default_u8_1")]
    pub readings_controller_slot: u8,
    #[serde(default = "default_u16_25")]
    pub mouse_sensitivity: u16,
    #[serde(default = "default_u16_100")]
    pub mouse_vertical_scale_pct: u16,
    #[serde(default)]
    pub mouse_offset: f32,
    #[serde(default)]
    pub mouse_acceleration: bool,
    #[serde(default)]
    pub touchpad_toggle_enabled: bool,
    #[serde(default = "default_true")]
    pub enable_output_data_to_ds4: bool,
    #[serde(default)]
    pub launch_program_enabled: bool,
    #[serde(default)]
    pub launch_program_path: String,
    #[serde(default)]
    pub idle_disconnect_enabled: bool,
    #[serde(default = "default_u16_5")]
    pub idle_disconnect_mins: u16,
    #[serde(default)]
    pub abs_mouse_enabled: bool,
    #[serde(default = "default_u8_100")]
    pub abs_mouse_max_zone_pct: u8,

    // Destinos opcionales de inclinación de giroscopio y remapeo extendido
    #[serde(default)]
    pub gyro_tilt_up: Option<RemapTarget>,
    #[serde(default)]
    pub gyro_tilt_down: Option<RemapTarget>,
    #[serde(default)]
    pub gyro_tilt_left: Option<RemapTarget>,
    #[serde(default)]
    pub gyro_tilt_right: Option<RemapTarget>,
    #[serde(default)]
    pub extended_remaps: Vec<ExtendedRemapEntry>,
}

impl ProfileConfig {
    /// Nombres visibles de los presets incorporados del Editor de Perfiles.
    pub fn preset_names() -> &'static [&'static str] {
        &[
            "Gamepad (Xbox 360)",
            "DualShock 4 Nativo",
            "FPS Competitivo",
            "Carreras / Simulación",
        ]
    }

    /// Crea un perfil completo a partir del nombre de un preset incorporado.
    pub fn from_preset(preset: &str, name: &str) -> Self {
        let mut p = match preset {
            "DualShock 4 Nativo" => Self::default_ds4_native(),
            "FPS Competitivo" => {
                let mut fps = Self::default_x360();
                fps.ls_axis.deadzone = 0.05;
                fps.rs_axis.deadzone = 0.04;
                fps.rs_axis.output_curve = OutputCurveKind::EnhancedPrecision;
                fps.rs_axis.sensitivity = 1.15;
                fps.rs_axis.anti_snapback = true;
                fps.rs_axis.anti_snapback_delta = 135.0;
                fps.rs_axis.anti_snapback_timeout_ms = 50;
                fps.l2_axis.deadzone = 0.02;
                fps.l2_axis.hair_trigger = true;
                fps.r2_axis.deadzone = 0.02;
                fps.r2_axis.hair_trigger = true;
                fps.rumble_strength_pct = 0;
                fps.lightbar_color = RgbColor::new(0, 229, 255);
                fps.gyro_one_euro = true;
                fps.gyro_mode = GyroOutputMode::DsuOnly;
                fps
            }
            "Carreras / Simulación" => {
                let mut race = Self::default_x360();
                race.ls_axis.deadzone = 0.03;
                race.ls_axis.output_curve = OutputCurveKind::Quadratic;
                race.ls_axis.fuzz = 2;
                race.rs_axis.deadzone = 0.08;
                race.rs_axis.output_curve = OutputCurveKind::Linear;
                race.l2_axis.deadzone = 0.02;
                race.l2_axis.hair_trigger = false;
                race.l2_axis.output_curve = OutputCurveKind::EaseoutQuad;
                race.r2_axis.deadzone = 0.02;
                race.r2_axis.hair_trigger = false;
                race.r2_axis.output_curve = OutputCurveKind::EaseoutQuad;
                race.rumble_strength_pct = 100;
                race.lightbar_color = RgbColor::new(255, 140, 0);
                race
            }
            _ => Self::default_x360(),
        };
        p.name = name.to_string();
        p.sync_from_axes();
        p
    }

    /// Perfil competitivo por defecto con emulación Xbox 360 y 1000 Hz Bluetooth.
    pub fn default_x360() -> Self {
        let ls_axis = StickAxisConfig {
            deadzone: 0.06,
            ..StickAxisConfig::default()
        };
        let rs_axis = StickAxisConfig {
            deadzone: 0.06,
            ..StickAxisConfig::default()
        };
        let l2_axis = TriggerAxisConfig {
            deadzone: 0.02,
            hair_trigger: true,
            ..TriggerAxisConfig::default()
        };
        let r2_axis = TriggerAxisConfig {
            deadzone: 0.02,
            hair_trigger: true,
            ..TriggerAxisConfig::default()
        };
        Self {
            name: "Default".to_string(),
            output_target: OutputTargetKind::Xbox360,
            bt_poll_rate: 1,
            left_stick_deadzone: 0.06,
            left_stick_anti_deadzone: 0.0,
            right_stick_deadzone: 0.06,
            right_stick_anti_deadzone: 0.0,
            trigger_deadzone: 5,
            hair_trigger: true,
            rumble_strength_pct: 100,
            lightbar_color: RgbColor::new(8, 145, 178),
            low_battery_color: RgbColor::RED,
            led_as_battery: true,
            flash_at_battery: 20,
            auto_hidhide: true,
            button_remaps: Vec::new(),
            gyro_one_euro: false,
            touchpad_as_mouse: false,
            touchpad_sensitivity: 1.0,
            disconnect_bt_combo: true,
            ls_axis,
            rs_axis,
            l2_axis,
            r2_axis,
            lightbar_mode: LightbarMode::Normal,
            lightbar_brightness_pct: 100,
            flash_color: RgbColor::RED,
            touchpad_mode: TouchpadMode::Controls,
            touchpad_click_enabled: true,
            touchpad_invert_x: false,
            touchpad_invert_y: false,
            gyro_mode: GyroOutputMode::DsuOnly,
            gyro_min_cutoff: 1.0,
            gyro_beta: 0.007,
            gyro_sensitivity: 1.0,
            gyro_invert_x: false,
            gyro_invert_y: false,
            special_actions: vec![default_disconnect_special_action()],
            disable_virtual_controller: false,
            lightbar_alert_mode: LightbarAlertMode::Pulse,
            lightbar_charging_mode: LightbarChargingMode::Normal,
            lightbar_cycle_sec: 0,
            touchpad_slide_enabled: true,
            touchpad_slide_speed: 100,
            touchpad_tap_enabled: false,
            touchpad_tap_sensitivity: 0,
            touchpad_scroll_enabled: false,
            touchpad_scroll_sensitivity: 0,
            touchpad_passthru_click: false,
            touchpad_start_off: false,
            touchpad_jitter_compensation: true,
            touchpad_double_tap: false,
            touchpad_lower_right_rmb: false,
            touchpad_rotation_deg: 0,
            touchpad_min_threshold: 1.0,
            touchpad_trackball: false,
            touchpad_trackball_friction: 10,
            touchpad_invert_mode: TouchpadInvertMode::None,
            touchpad_button_activation: TouchpadActivationMode::Click,
            gyro_trigger_button: None,
            gyro_turn_behavior: true,
            gyro_toggle: false,
            gyro_eval_cond: GyroEvalCond::And,
            gyro_steering_wheel_axis: GyroSteeringWheelAxis::None,
            gyro_steering_wheel_range: 360,
            gyro_fuzz: 0,
            gyro_ds3_simulate: false,
            ds4_trigger_output_mode: Ds4TriggerOutputMode::DefaultBoth,
            rumble_test_duration_sec: 0,
            rumble_invert_motors: false,
            dualsense_rumble_mode: DualSenseRumbleMode::Accurate,
            dualsense_rumble_intensity_pct: 100,
            dualsense_force_both: false,
            button_debounce_ms: 0,
            readings_controller_slot: 1,
            mouse_sensitivity: 25,
            mouse_vertical_scale_pct: 100,
            mouse_offset: 0.0,
            mouse_acceleration: false,
            touchpad_toggle_enabled: false,
            enable_output_data_to_ds4: true,
            launch_program_enabled: false,
            launch_program_path: String::new(),
            idle_disconnect_enabled: false,
            idle_disconnect_mins: 5,
            abs_mouse_enabled: false,
            abs_mouse_max_zone_pct: 100,
            gyro_tilt_up: None,
            gyro_tilt_down: None,
            gyro_tilt_left: None,
            gyro_tilt_right: None,
            extended_remaps: Vec::new(),
        }
    }

    /// Perfil con salida DualShock 4 nativa para juegos compatibles.
    pub fn default_ds4_native() -> Self {
        let mut p = Self::default_x360();
        p.name = "DS4 Nativo".to_string();
        p.output_target = OutputTargetKind::DualShock4;
        p.l2_axis.hair_trigger = false;
        p.r2_axis.hair_trigger = false;
        p.lightbar_color = RgbColor::BLUE;
        p.sync_from_axes();
        p
    }

    /// Sincroniza los campos legados a partir de las estructuras detalladas de ejes, panel táctil, giroscopio y acciones especiales.
    pub fn sync_from_axes(&mut self) {
        self.bt_poll_rate = self.bt_poll_rate.min(16);
        self.left_stick_deadzone = sanitize_range(self.ls_axis.deadzone, 0.0, 0.95, 0.08);
        self.left_stick_anti_deadzone = sanitize_range(self.ls_axis.anti_deadzone, 0.0, 0.95, 0.0);
        self.right_stick_deadzone = sanitize_range(self.rs_axis.deadzone, 0.0, 0.95, 0.08);
        self.right_stick_anti_deadzone = sanitize_range(self.rs_axis.anti_deadzone, 0.0, 0.95, 0.0);
        let l2_dz = sanitize_range(self.l2_axis.deadzone, 0.0, 0.95, 0.02);
        self.trigger_deadzone = (l2_dz * 255.0).round().clamp(0.0, 255.0) as u8;
        self.hair_trigger = self.l2_axis.hair_trigger;
        self.l2_axis.rapid_trigger_press_sensitivity =
            self.l2_axis.rapid_trigger_press_sensitivity.clamp(1, 120);
        self.l2_axis.rapid_trigger_release_sensitivity =
            self.l2_axis.rapid_trigger_release_sensitivity.clamp(1, 120);
        self.r2_axis.rapid_trigger_press_sensitivity =
            self.r2_axis.rapid_trigger_press_sensitivity.clamp(1, 120);
        self.r2_axis.rapid_trigger_release_sensitivity =
            self.r2_axis.rapid_trigger_release_sensitivity.clamp(1, 120);
        self.touchpad_as_mouse = self.touchpad_mode == TouchpadMode::Mouse;
        self.gyro_min_cutoff = sanitize_range(self.gyro_min_cutoff, 0.05, 50.0, 1.0);
        self.gyro_beta = sanitize_range(self.gyro_beta, 0.0, 10.0, 0.007);
        self.gyro_sensitivity = sanitize_range(self.gyro_sensitivity, 0.1, 10.0, 1.0);
        self.lightbar_brightness_pct = self.lightbar_brightness_pct.min(100);
        self.touchpad_rotation_deg = self.touchpad_rotation_deg.clamp(-180, 180);
        self.touchpad_min_threshold = sanitize_range(self.touchpad_min_threshold, 0.0, 100.0, 1.0);
        self.mouse_offset = sanitize_range(self.mouse_offset, 0.0, 100.0, 0.0);
        self.dualsense_rumble_intensity_pct = self.dualsense_rumble_intensity_pct.min(100);
        self.abs_mouse_max_zone_pct = self.abs_mouse_max_zone_pct.clamp(1, 100);
        self.readings_controller_slot = self.readings_controller_slot.clamp(1, 8);
        self.disconnect_bt_combo = self
            .special_actions
            .iter()
            .any(|a| a.enabled && matches!(a.kind, SpecialActionKind::DisconnectBt));
    }

    /// Migra en memoria un perfil `.toml` antiguo (sin bloques `ls_axis`/`rs_axis`/`l2_axis`/`r2_axis`)
    /// copiando los valores legados hacia las nuevas estructuras sin sobreescribir perfiles ya migrados.
    pub fn upgrade_legacy_if_needed(&mut self) {
        self.bt_poll_rate = self.bt_poll_rate.min(16);
        let default_stick = StickAxisConfig::default();
        if self.ls_axis == default_stick {
            let dz = sanitize_range(self.left_stick_deadzone, 0.0, 0.95, default_stick.deadzone);
            let adz = sanitize_range(
                self.left_stick_anti_deadzone,
                0.0,
                0.95,
                default_stick.anti_deadzone,
            );
            if (dz - default_stick.deadzone).abs() > 1e-6 {
                self.ls_axis.deadzone = dz;
            }
            if (adz - default_stick.anti_deadzone).abs() > 1e-6 {
                self.ls_axis.anti_deadzone = adz;
            }
        }

        if self.rs_axis == default_stick {
            let dz = sanitize_range(self.right_stick_deadzone, 0.0, 0.95, default_stick.deadzone);
            let adz = sanitize_range(
                self.right_stick_anti_deadzone,
                0.0,
                0.95,
                default_stick.anti_deadzone,
            );
            if (dz - default_stick.deadzone).abs() > 1e-6 {
                self.rs_axis.deadzone = dz;
            }
            if (adz - default_stick.anti_deadzone).abs() > 1e-6 {
                self.rs_axis.anti_deadzone = adz;
            }
        }

        let default_trigger = TriggerAxisConfig::default();
        if self.l2_axis == default_trigger && self.r2_axis == default_trigger {
            let default_dz_u8 = (default_trigger.deadzone * 255.0).round() as u8;
            if self.trigger_deadzone != default_dz_u8 {
                let dz = (self.trigger_deadzone as f32 / 255.0).clamp(0.0, 0.95);
                self.l2_axis.deadzone = dz;
                self.r2_axis.deadzone = dz;
            }
            if self.hair_trigger {
                self.l2_axis.hair_trigger = true;
                self.r2_axis.hair_trigger = true;
            }
        }

        if self.touchpad_mode == TouchpadMode::Controls && self.touchpad_as_mouse {
            self.touchpad_mode = TouchpadMode::Mouse;
        }

        if self.touchpad_invert_mode == TouchpadInvertMode::None
            && (self.touchpad_invert_x || self.touchpad_invert_y)
        {
            self.touchpad_invert_mode = match (self.touchpad_invert_x, self.touchpad_invert_y) {
                (true, true) => TouchpadInvertMode::Xy,
                (true, false) => TouchpadInvertMode::X,
                (false, true) => TouchpadInvertMode::Y,
                (false, false) => TouchpadInvertMode::None,
            };
        }

        if self.special_actions.is_empty() && self.disconnect_bt_combo {
            self.special_actions.push(default_disconnect_special_action());
        }
    }
}

/// Detecta nombres reservados de dispositivos Windows (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`),
/// con o sin extensión y sin distinguir mayúsculas/minúsculas.
fn is_windows_reserved_device_name(stem: &str) -> bool {
    let head = stem.split('.').next().unwrap_or(stem).trim_end();
    if head.eq_ignore_ascii_case("CON")
        || head.eq_ignore_ascii_case("PRN")
        || head.eq_ignore_ascii_case("AUX")
        || head.eq_ignore_ascii_case("NUL")
    {
        return true;
    }
    let bytes = head.as_bytes();
    bytes.len() == 4
        && (bytes[..3].eq_ignore_ascii_case(b"COM") || bytes[..3].eq_ignore_ascii_case(b"LPT"))
        && matches!(bytes[3], b'1'..=b'9')
}

/// Normaliza y valida un nombre de perfil (sin extensión `.toml`), bloqueando traversal,
/// caracteres prohibidos en Windows y nombres reservados de dispositivo.
pub fn canonical_profile_stem(name: &str) -> Option<String> {
    let trimmed = name.trim();
    let stem = match trimmed.len().checked_sub(5) {
        Some(idx) if trimmed.as_bytes()[idx..].eq_ignore_ascii_case(b".toml") => &trimmed[..idx],
        _ => trimmed,
    };

    if stem.is_empty()
        || stem.len() > 64
        || stem.ends_with('.')
        || stem.ends_with(' ')
        || stem.contains("..")
        || stem.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'
                )
        })
        || is_windows_reserved_device_name(stem)
    {
        return None;
    }

    Some(stem.to_string())
}

/// Indica si el nombre apunta al perfil protegido `Default` (incluyendo variantes como `Default.toml` o espacios).
pub fn is_default_profile_name(name: &str) -> bool {
    canonical_profile_stem(name).is_some_and(|stem| stem.eq_ignore_ascii_case("Default"))
}

/// Valida y resuelve una ruta de perfil exclusivamente dentro de `profiles_dir` bloqueando path traversal.
pub fn resolve_safe_profile_path(profiles_dir: &Path, profile_name: &str) -> Option<PathBuf> {
    let stem = canonical_profile_stem(profile_name)?;
    let file_name = format!("{stem}.toml");

    let candidate = profiles_dir.join(&file_name);
    if candidate.parent() != Some(profiles_dir) {
        return None;
    }
    Some(candidate)
}

/// Escribe un archivo de texto de forma atómica usando un temporal en el mismo directorio (`<nombre>.tmp.<pid>.<seq>`)
/// y respaldo reversible en caso de fallo de reemplazo sobre un destino existente en Windows.
pub(crate) fn atomic_write_string(path: &Path, body: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("Error creando carpeta: {e}"))?;
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "Ruta de archivo inválida".to_string())?;
    let parent_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let pid = std::process::id();
    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent_dir.join(format!("{file_name}.tmp.{pid}.{seq}"));

    {
        let mut tmp_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| format!("Error creando archivo temporal: {e}"))?;
        if let Err(e) = tmp_file
            .write_all(body.as_bytes())
            .and_then(|()| tmp_file.flush())
            .and_then(|()| tmp_file.sync_all())
        {
            drop(tmp_file);
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Error escribiendo archivo temporal: {e}"));
        }
    }

    if let Err(first_err) = fs::rename(&tmp_path, path) {
        if path.exists() {
            let bak_path = parent_dir.join(format!("{file_name}.bak.{pid}.{seq}"));
            if let Err(bak_err) = fs::rename(path, &bak_path) {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!(
                    "Error reemplazando archivo existente: {first_err} (respaldo: {bak_err})"
                ));
            }
            if let Err(second_err) = fs::rename(&tmp_path, path) {
                let _ = fs::rename(&bak_path, path);
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("Error reemplazando archivo tras respaldo: {second_err}"));
            }
            let _ = fs::remove_file(&bak_path);
        } else {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Error moviendo archivo temporal: {first_err}"));
        }
    }

    Ok(())
}

/// Inicializa la carpeta de perfiles con los presets por defecto si está vacía y devuelve la lista cargada.
pub fn ensure_and_load_profiles(profiles_dir: &Path) -> Vec<ProfileConfig> {
    let _ = fs::create_dir_all(profiles_dir);

    let default_path = resolve_safe_profile_path(profiles_dir, "Default");
    if let Some(ref p) = default_path
        && !p.exists()
    {
        let _ = save_profile(profiles_dir, &ProfileConfig::default_x360());
    }

    let native_path = resolve_safe_profile_path(profiles_dir, "DS4 Nativo");
    if let Some(ref p) = native_path
        && !p.exists()
    {
        let _ = save_profile(profiles_dir, &ProfileConfig::default_ds4_native());
    }

    let mut profiles = Vec::new();
    if let Ok(entries) = fs::read_dir(profiles_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("toml")
                && let Ok(text) = fs::read_to_string(&path)
                && let Ok(mut parsed) = toml::from_str::<ProfileConfig>(&text)
            {
                parsed.upgrade_legacy_if_needed();
                profiles.push(parsed);
            }
        }
    }

    if profiles.is_empty() {
        profiles.push(ProfileConfig::default_x360());
        profiles.push(ProfileConfig::default_ds4_native());
    }
    profiles.sort_by(|a, b| a.name.cmp(&b.name));
    profiles
}

/// Guarda un perfil validando su nombre de archivo antes de escribir atómicamente a disco.
pub fn save_profile(profiles_dir: &Path, profile: &ProfileConfig) -> Result<PathBuf, String> {
    fs::create_dir_all(profiles_dir).map_err(|e| format!("Error creando carpeta: {e}"))?;
    let path = resolve_safe_profile_path(profiles_dir, &profile.name)
        .ok_or_else(|| "Nombre de perfil inválido".to_string())?;
    let serialized =
        toml::to_string_pretty(profile).map_err(|e| format!("Error serializando TOML: {e}"))?;
    atomic_write_string(&path, &serialized)
        .map_err(|e| format!("Error escribiendo perfil: {e}"))?;
    Ok(path)
}

/// Elimina un archivo de perfil validado dentro de `profiles_dir` (protegiendo el perfil `Default`).
pub fn delete_profile(profiles_dir: &Path, profile_name: &str) -> Result<(), String> {
    if is_default_profile_name(profile_name) {
        return Err("No se puede eliminar el perfil Default".to_string());
    }
    let path = resolve_safe_profile_path(profiles_dir, profile_name)
        .ok_or_else(|| "Nombre de perfil inválido".to_string())?;
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Error eliminando perfil: {e}"))?;
    }
    Ok(())
}

/// Renombra un perfil de forma segura dentro de `profiles_dir`.
pub fn rename_profile(
    profiles_dir: &Path,
    old_name: &str,
    new_name: &str,
) -> Result<ProfileConfig, String> {
    if is_default_profile_name(old_name) {
        return Err("No se puede renombrar el perfil Default".to_string());
    }
    let old_path = resolve_safe_profile_path(profiles_dir, old_name)
        .ok_or_else(|| "Nombre de perfil original inválido".to_string())?;
    let new_stem = canonical_profile_stem(new_name)
        .ok_or_else(|| "Nombre de perfil nuevo inválido".to_string())?;
    let new_path = resolve_safe_profile_path(profiles_dir, &new_stem)
        .ok_or_else(|| "Nombre de perfil nuevo inválido".to_string())?;
    if new_path.exists() {
        return Err(format!("Ya existe un perfil llamado '{new_stem}'"));
    }
    let raw = fs::read_to_string(&old_path).map_err(|e| format!("No se pudo leer perfil: {e}"))?;
    let mut prof: ProfileConfig =
        toml::from_str(&raw).map_err(|e| format!("Perfil corrupto: {e}"))?;
    prof.upgrade_legacy_if_needed();
    prof.name = new_stem;
    save_profile(profiles_dir, &prof)?;
    let _ = fs::remove_file(&old_path);
    Ok(prof)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_safe_profile_path_blocks_traversal() {
        let base = Path::new("C:\\Users\\Test\\AppData\\Roaming\\ApexPadRust\\profiles");
        assert!(resolve_safe_profile_path(base, "Default").is_some());
        assert!(resolve_safe_profile_path(base, "DS4 Nativo").is_some());
        assert!(resolve_safe_profile_path(base, "..\\evil").is_none());
        assert!(resolve_safe_profile_path(base, "../evil").is_none());
        assert!(resolve_safe_profile_path(base, "sub/file").is_none());
        assert!(resolve_safe_profile_path(base, "C:abs").is_none());
        assert!(resolve_safe_profile_path(base, "   ").is_none());
    }

    #[test]
    fn save_rename_and_delete_profile_roundtrip() {
        let dir = std::env::temp_dir().join(format!("apexpad_rs_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let loaded = ensure_and_load_profiles(&dir);
        assert!(loaded.iter().any(|p| p.name == "Default"));
        assert!(loaded.iter().any(|p| p.name == "DS4 Nativo"));

        let mut custom = ProfileConfig::default_x360();
        custom.name = "FPS".to_string();
        save_profile(&dir, &custom).expect("save custom");
        let renamed = rename_profile(&dir, "FPS", "Competitivo").expect("rename custom");
        assert_eq!(renamed.name, "Competitivo");
        assert!(delete_profile(&dir, "Default").is_err());
        delete_profile(&dir, "Competitivo").expect("delete custom");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_profile_toml_deserializes_with_phase2_defaults() {
        let legacy = r#"
name = "Legacy"
output_target = "Xbox360"
bt_poll_rate = 1
left_stick_deadzone = 0.06
left_stick_anti_deadzone = 0.0
right_stick_deadzone = 0.06
right_stick_anti_deadzone = 0.0
trigger_deadzone = 5
hair_trigger = true
rumble_strength_pct = 100
led_as_battery = true
flash_at_battery = 20
auto_hidhide = true

[lightbar_color]
r = 8
g = 145
b = 178

[low_battery_color]
r = 255
g = 0
b = 0
"#;
        let parsed: ProfileConfig = toml::from_str(legacy).expect("parse legacy profile");
        assert!(parsed.button_remaps.is_empty());
        assert!(!parsed.gyro_one_euro);
        assert!(!parsed.touchpad_as_mouse);
        assert!((parsed.touchpad_sensitivity - 1.0).abs() < f32::EPSILON);
        assert!(parsed.disconnect_bt_combo);
    }

    #[test]
    fn canonical_profile_stem_blocks_reserved_windows_names_and_illegal_chars() {
        let base = Path::new("C:\\Users\\Test\\AppData\\Roaming\\ApexPadRust\\profiles");

        assert_eq!(canonical_profile_stem("  Default.TOML "), Some("Default".to_string()));
        assert_eq!(canonical_profile_stem("DS4 Nativo.toml"), Some("DS4 Nativo".to_string()));
        assert_eq!(canonical_profile_stem(&"a".repeat(64)), Some("a".repeat(64)));
        assert_eq!(canonical_profile_stem(&"a".repeat(65)), None);

        // Nombres reservados Windows con y sin extensión o mayúsculas mixtas.
        for bad in [
            "CON", "con", "Con.toml", "CON.txt", "PRN", "AUX", "NUL", "nul.TOML",
            "COM1", "com9", "COM3.bak", "LPT1", "lpt9", "CON .txt",
        ] {
            assert_eq!(canonical_profile_stem(bad), None, "debería rechazar {bad:?}");
            assert_eq!(resolve_safe_profile_path(base, bad), None, "ruta {bad:?}");
        }

        // Caracteres prohibidos en Windows, punto/espacio final y controles.
        for bad in [
            "a<b", "a>b", "a\"b", "a|b", "a?b", "a*b", "a:b", "a/b", "a\\b",
            "perfil.", "perfil .toml", "foo..toml", ".toml", "bad\0name", "bad\nname",
        ] {
            assert_eq!(canonical_profile_stem(bad), None, "debería rechazar {bad:?}");
            assert_eq!(resolve_safe_profile_path(base, bad), None, "ruta {bad:?}");
        }
    }

    #[test]
    fn default_profile_protection_blocks_suffix_and_case_bypasses() {
        let dir = std::env::temp_dir().join(format!("apexpad_rs_def_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = ensure_and_load_profiles(&dir);

        for variant in ["Default", "Default.toml", " default ", "DEFAULT.TOML", " Default.ToMl "] {
            assert!(is_default_profile_name(variant), "variant={variant:?}");
            assert!(delete_profile(&dir, variant).is_err(), "delete {variant:?}");
            assert!(rename_profile(&dir, variant, "Otro").is_err(), "rename {variant:?}");
        }
        assert!(dir.join("Default.toml").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_touchpad_and_bt_combo_fields_roundtrip_with_atomic_overwrite() {
        let dir = std::env::temp_dir().join(format!("apexpad_rs_atomic_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let mut profile = ProfileConfig::default_x360();
        profile.name = "TouchMouse".to_string();
        profile.touchpad_as_mouse = true;
        profile.touchpad_sensitivity = 1.75;
        profile.disconnect_bt_combo = false;

        let path = save_profile(&dir, &profile).expect("initial atomic save");

        // Sobrescritura atómica del mismo perfil sin dejar temporales huérfanos.
        profile.touchpad_sensitivity = 2.25;
        save_profile(&dir, &profile).expect("overwrite atomic save");

        let raw = fs::read_to_string(&path).expect("read saved profile");
        let parsed: ProfileConfig = toml::from_str(&raw).expect("parse saved profile");
        assert_eq!(parsed, profile);

        let leftover_tmp = fs::read_dir(&dir)
            .expect("list dir")
            .flatten()
            .any(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.contains(".tmp.") || n.contains(".bak.")
            });
        assert!(!leftover_tmp, "no deben quedar archivos .tmp o .bak");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upgrade_legacy_and_sync_from_axes_preserve_full_compatibility() {
        let legacy = r#"
name = "Viejo"
output_target = "Xbox360"
bt_poll_rate = 1
left_stick_deadzone = 0.14
left_stick_anti_deadzone = 0.12
right_stick_deadzone = 0.05
right_stick_anti_deadzone = 0.08
trigger_deadzone = 20
hair_trigger = true
rumble_strength_pct = 80
led_as_battery = true
flash_at_battery = 25
auto_hidhide = true
touchpad_as_mouse = true

[lightbar_color]
r = 10
g = 20
b = 30

[low_battery_color]
r = 255
g = 0
b = 0
"#;
        let mut parsed: ProfileConfig = toml::from_str(legacy).expect("parse legacy profile");
        parsed.upgrade_legacy_if_needed();

        assert!((parsed.ls_axis.deadzone - 0.14).abs() < 1e-6);
        assert!((parsed.ls_axis.anti_deadzone - 0.12).abs() < 1e-6);
        assert!((parsed.rs_axis.deadzone - 0.05).abs() < 1e-6);
        assert!((parsed.rs_axis.anti_deadzone - 0.08).abs() < 1e-6);
        assert!((parsed.l2_axis.deadzone - (20.0 / 255.0)).abs() < 1e-5);
        assert!(parsed.l2_axis.hair_trigger);
        assert!(parsed.r2_axis.hair_trigger);
        assert_eq!(parsed.touchpad_mode, TouchpadMode::Mouse);
        assert_eq!(parsed.lightbar_brightness_pct, 100);
        assert_eq!(parsed.flash_color, RgbColor::RED);
        assert_eq!(parsed.special_actions.len(), 1);
        assert_eq!(parsed.special_actions[0].kind, SpecialActionKind::DisconnectBt);

        // Modifica ejes avanzados y verifica que sync_from_axes actualice los campos legados.
        parsed.ls_axis.deadzone = 0.11;
        parsed.ls_axis.anti_deadzone = 0.05;
        parsed.rs_axis.deadzone = 0.04;
        parsed.l2_axis.deadzone = 0.10;
        parsed.l2_axis.hair_trigger = false;
        parsed.touchpad_mode = TouchpadMode::Passthru;
        parsed.special_actions.clear();
        parsed.sync_from_axes();

        assert!((parsed.left_stick_deadzone - 0.11).abs() < 1e-6);
        assert!((parsed.left_stick_anti_deadzone - 0.05).abs() < 1e-6);
        assert!((parsed.right_stick_deadzone - 0.04).abs() < 1e-6);
        assert_eq!(parsed.trigger_deadzone, 26);
        assert!(!parsed.hair_trigger);
        assert!(!parsed.touchpad_as_mouse);
        assert!(!parsed.disconnect_bt_combo);

        // Un perfil ya migrado serializado y recargado no debe perder sus valores ni resucitar acciones borradas.
        let encoded = toml::to_string_pretty(&parsed).expect("serialize upgraded profile");
        let mut reloaded: ProfileConfig = toml::from_str(&encoded).expect("reload profile");
        reloaded.upgrade_legacy_if_needed();
        assert_eq!(reloaded, parsed);
    }

    #[test]
    fn presets_output_curves_and_special_actions_roundtrip() {
        assert_eq!(ProfileConfig::preset_names().len(), 4);
        assert_eq!(OutputCurveKind::ALL.len(), 7);
        assert_eq!(OutputCurveKind::CustomBezier.label_es(), "Personalizada");
        for curve in OutputCurveKind::ALL {
            assert!(!curve.label_es().is_empty());
        }

        for preset in ProfileConfig::preset_names() {
            let prof = ProfileConfig::from_preset(preset, "PruebaPreset");
            assert_eq!(prof.name, "PruebaPreset");
            assert!(
                prof.special_actions
                    .iter()
                    .any(|a| a.enabled && a.kind == SpecialActionKind::DisconnectBt),
                "el preset {preset} debe incluir Disconnect Controller por defecto"
            );
            let encoded = toml::to_string_pretty(&prof).expect("serialize preset");
            let decoded: ProfileConfig = toml::from_str(&encoded).expect("deserialize preset");
            assert_eq!(decoded, prof);
        }

        let fps = ProfileConfig::from_preset("FPS Competitivo", "MiFPS");
        assert_eq!(fps.rs_axis.output_curve, OutputCurveKind::EnhancedPrecision);
        assert!(fps.rs_axis.anti_snapback);
        assert_eq!(fps.rumble_strength_pct, 0);

        let race = ProfileConfig::from_preset("Carreras / Simulación", "MiSim");
        assert_eq!(race.ls_axis.output_curve, OutputCurveKind::Quadratic);
        assert!(!race.l2_axis.hair_trigger);
        assert_eq!(race.l2_axis.output_curve, OutputCurveKind::EaseoutQuad);
    }

    #[test]
    fn full_parity_profile_fields_roundtrip_in_toml_with_mixed_remap_targets() {
        use crate::remap::MouseAction;

        let mut p = ProfileConfig::default_x360();
        p.name = "FullParity".to_string();
        p.ls_axis.output_curve = OutputCurveKind::CustomBezier;
        p.ls_axis.custom_bezier = "0.0,0.0, 0.2,0.8, 0.8,0.2, 1.0,1.0".to_string();
        p.l2_axis.output_curve = OutputCurveKind::CustomBezier;
        p.l2_axis.custom_bezier = "0.0,0.0, 0.4,0.1, 0.6,0.9, 1.0,1.0".to_string();
        p.lightbar_alert_mode = LightbarAlertMode::Flash;
        p.lightbar_charging_mode = LightbarChargingMode::Rainbow;
        p.lightbar_cycle_sec = 6;
        p.touchpad_slide_enabled = false;
        p.touchpad_slide_speed = 160;
        p.touchpad_tap_enabled = true;
        p.touchpad_tap_sensitivity = 120;
        p.touchpad_scroll_enabled = true;
        p.touchpad_scroll_sensitivity = 80;
        p.touchpad_passthru_click = true;
        p.touchpad_start_off = true;
        p.touchpad_jitter_compensation = false;
        p.touchpad_double_tap = true;
        p.touchpad_lower_right_rmb = true;
        p.touchpad_rotation_deg = -30;
        p.touchpad_min_threshold = 4.5;
        p.touchpad_trackball = true;
        p.touchpad_trackball_friction = 14;
        p.touchpad_invert_mode = TouchpadInvertMode::Xy;
        p.touchpad_button_activation = TouchpadActivationMode::Touch;
        p.gyro_tilt_up = Some(RemapTarget::Key(0x57)); // W
        p.gyro_tilt_down = Some(RemapTarget::Unbound);
        p.gyro_tilt_left = Some(RemapTarget::Mouse(MouseAction::LeftClick));
        p.gyro_tilt_right = Some(RemapTarget::Button(GamepadButton::R1));
        p.gyro_trigger_button = Some(GamepadButton::L2Btn);
        p.gyro_turn_behavior = false;
        p.gyro_toggle = true;
        p.gyro_eval_cond = GyroEvalCond::Or;
        p.gyro_steering_wheel_axis = GyroSteeringWheelAxis::LeftStickX;
        p.gyro_steering_wheel_range = 540;
        p.gyro_fuzz = 5;
        p.gyro_ds3_simulate = true;
        p.ds4_trigger_output_mode = Ds4TriggerOutputMode::AnalogOnly;
        p.rumble_test_duration_sec = 4;
        p.rumble_invert_motors = true;
        p.dualsense_rumble_mode = DualSenseRumbleMode::Legacy;
        p.dualsense_rumble_intensity_pct = 75;
        p.dualsense_force_both = true;
        p.button_debounce_ms = 25;
        p.readings_controller_slot = 2;
        p.mouse_sensitivity = 40;
        p.mouse_vertical_scale_pct = 120;
        p.mouse_offset = 1.5;
        p.mouse_acceleration = true;
        p.touchpad_toggle_enabled = true;
        p.enable_output_data_to_ds4 = false;
        p.launch_program_enabled = true;
        p.launch_program_path = r"C:\Games\Shooter\game.exe".to_string();
        p.idle_disconnect_enabled = true;
        p.idle_disconnect_mins = 12;
        p.abs_mouse_enabled = true;
        p.abs_mouse_max_zone_pct = 85;
        p.extended_remaps = vec![
            ExtendedRemapEntry {
                from: GamepadButton::Cross,
                target: RemapTarget::Key(0x20),
            },
            ExtendedRemapEntry {
                from: GamepadButton::R1,
                target: RemapTarget::Mouse(MouseAction::MiddleClick),
            },
            ExtendedRemapEntry {
                from: GamepadButton::Ps,
                target: RemapTarget::Unbound,
            },
        ];

        let encoded = toml::to_string_pretty(&p).expect("serialize full parity profile");
        let decoded: ProfileConfig = toml::from_str(&encoded).expect("deserialize full parity profile");
        assert_eq!(decoded, p);
    }

    #[test]
    fn bt_poll_rate_zero_is_preserved_across_normalize_save_load_and_rename() {
        let dir = std::env::temp_dir().join(format!("apexpad_rs_bt0_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let mut p = ProfileConfig::default_x360();
        p.name = "BtZero".to_string();
        p.bt_poll_rate = 0;
        p.sync_from_axes();
        assert_eq!(p.bt_poll_rate, 0);
        p.upgrade_legacy_if_needed();
        assert_eq!(p.bt_poll_rate, 0);

        save_profile(&dir, &p).expect("save bt_poll_rate=0 profile");
        let loaded = ensure_and_load_profiles(&dir);
        let found = loaded
            .iter()
            .find(|item| item.name == "BtZero")
            .expect("loaded BtZero profile");
        assert_eq!(found.bt_poll_rate, 0);

        let renamed = rename_profile(&dir, "BtZero", "BtZeroRenamed").expect("rename BtZero");
        assert_eq!(renamed.bt_poll_rate, 0);

        // Valores fuera de rango se acotan a 16 sin tocar el caso 0.
        let mut over = ProfileConfig::default_x360();
        over.bt_poll_rate = 40;
        over.sync_from_axes();
        assert_eq!(over.bt_poll_rate, 16);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trigger_rapid_trigger_fields_default_safely_clamp_and_roundtrip() {
        let legacy_trigger = r#"
deadzone = 0.05
hair_trigger = false
"#;
        let parsed: TriggerAxisConfig =
            toml::from_str(legacy_trigger).expect("parse legacy trigger without rapid_trigger");
        assert!(!parsed.rapid_trigger);
        assert_eq!(parsed.rapid_trigger_press_sensitivity, 8);
        assert_eq!(parsed.rapid_trigger_release_sensitivity, 8);

        let mut profile = ProfileConfig::default_x360();
        profile.l2_axis.rapid_trigger = true;
        profile.l2_axis.rapid_trigger_press_sensitivity = 0;
        profile.l2_axis.rapid_trigger_release_sensitivity = 250;
        profile.r2_axis.rapid_trigger = true;
        profile.r2_axis.rapid_trigger_press_sensitivity = 12;
        profile.r2_axis.rapid_trigger_release_sensitivity = 6;
        profile.sync_from_axes();
        assert_eq!(profile.l2_axis.rapid_trigger_press_sensitivity, 1);
        assert_eq!(profile.l2_axis.rapid_trigger_release_sensitivity, 120);
        assert_eq!(profile.r2_axis.rapid_trigger_press_sensitivity, 12);
        assert_eq!(profile.r2_axis.rapid_trigger_release_sensitivity, 6);

        let encoded = toml::to_string_pretty(&profile).expect("serialize rapid trigger profile");
        let decoded: ProfileConfig =
            toml::from_str(&encoded).expect("deserialize rapid trigger profile");
        assert_eq!(decoded, profile);
    }
}
