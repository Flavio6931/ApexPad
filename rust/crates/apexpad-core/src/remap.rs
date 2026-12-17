//! Remapeo determinista de botones, filtro One Euro (1€) para giroscopio y detector de gestos táctiles.

use std::f32::consts::PI;

use serde::{Deserialize, Serialize};

use crate::state::ControllerState;

/// Botones digitales remapeables de un mando estándar compatible con ApexPad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GamepadButton {
    Cross,
    Circle,
    Square,
    Triangle,
    L1,
    R1,
    L2Btn,
    R2Btn,
    Share,
    Options,
    L3,
    R3,
    Ps,
    TouchButton,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
}

impl GamepadButton {
    /// Lista completa y ordenada de los 18 botones digitales soportados.
    pub const ALL: [GamepadButton; 18] = [
        Self::Cross,
        Self::Circle,
        Self::Square,
        Self::Triangle,
        Self::L1,
        Self::R1,
        Self::L2Btn,
        Self::R2Btn,
        Self::Share,
        Self::Options,
        Self::L3,
        Self::R3,
        Self::Ps,
        Self::TouchButton,
        Self::DpadUp,
        Self::DpadDown,
        Self::DpadLeft,
        Self::DpadRight,
    ];

    /// Etiqueta descriptiva en español para la interfaz de remapeo.
    pub const fn label_es(self) -> &'static str {
        match self {
            Self::Cross => "Cruz (A)",
            Self::Circle => "Círculo (B)",
            Self::Square => "Cuadrado (X)",
            Self::Triangle => "Triángulo (Y)",
            Self::L1 => "L1 (LB)",
            Self::R1 => "R1 (RB)",
            Self::L2Btn => "L2 (LT)",
            Self::R2Btn => "R2 (RT)",
            Self::Share => "Share (Back)",
            Self::Options => "Options (Start)",
            Self::L3 => "L3 (Click izq.)",
            Self::R3 => "R3 (Click der.)",
            Self::Ps => "Botón PS (Guía)",
            Self::TouchButton => "Click táctil",
            Self::DpadUp => "Cruceta Arriba",
            Self::DpadDown => "Cruceta Abajo",
            Self::DpadLeft => "Cruceta Izquierda",
            Self::DpadRight => "Cruceta Derecha",
        }
    }

    /// Convierte un nombre textual de botón (p. ej. desde OSC `/ds4windows/{slot}/press`) a `GamepadButton`.
    pub fn from_name(name: &str) -> Option<Self> {
        let mut norm = String::with_capacity(name.len());
        for ch in name.trim().chars() {
            if ch.is_ascii_alphanumeric() {
                norm.push(ch.to_ascii_lowercase());
            }
        }
        match norm.as_str() {
            "cross" | "a" => Some(Self::Cross),
            "circle" | "b" => Some(Self::Circle),
            "square" | "x" => Some(Self::Square),
            "triangle" | "y" => Some(Self::Triangle),
            "l1" | "lb" => Some(Self::L1),
            "r1" | "rb" => Some(Self::R1),
            "l2" | "l2btn" | "lt" => Some(Self::L2Btn),
            "r2" | "r2btn" | "rt" => Some(Self::R2Btn),
            "share" | "back" | "select" | "create" => Some(Self::Share),
            "options" | "start" => Some(Self::Options),
            "l3" | "ls" => Some(Self::L3),
            "r3" | "rs" => Some(Self::R3),
            "ps" | "guide" => Some(Self::Ps),
            "touchbutton" | "touch" | "touchpad" | "touchclick" => Some(Self::TouchButton),
            "dpadup" | "up" => Some(Self::DpadUp),
            "dpaddown" | "down" => Some(Self::DpadDown),
            "dpadleft" | "left" => Some(Self::DpadLeft),
            "dpadright" | "right" => Some(Self::DpadRight),
            _ => None,
        }
    }

    #[inline]
    pub const fn index(self) -> usize {
        match self {
            Self::Cross => 0,
            Self::Circle => 1,
            Self::Square => 2,
            Self::Triangle => 3,
            Self::L1 => 4,
            Self::R1 => 5,
            Self::L2Btn => 6,
            Self::R2Btn => 7,
            Self::Share => 8,
            Self::Options => 9,
            Self::L3 => 10,
            Self::R3 => 11,
            Self::Ps => 12,
            Self::TouchButton => 13,
            Self::DpadUp => 14,
            Self::DpadDown => 15,
            Self::DpadLeft => 16,
            Self::DpadRight => 17,
        }
    }

    #[inline]
    pub fn get(self, state: &ControllerState) -> bool {
        match self {
            Self::Cross => state.cross,
            Self::Circle => state.circle,
            Self::Square => state.square,
            Self::Triangle => state.triangle,
            Self::L1 => state.l1,
            Self::R1 => state.r1,
            Self::L2Btn => state.l2_btn,
            Self::R2Btn => state.r2_btn,
            Self::Share => state.share,
            Self::Options => state.options,
            Self::L3 => state.l3,
            Self::R3 => state.r3,
            Self::Ps => state.ps,
            Self::TouchButton => state.touch_button,
            Self::DpadUp => state.dpad_up,
            Self::DpadDown => state.dpad_down,
            Self::DpadLeft => state.dpad_left,
            Self::DpadRight => state.dpad_right,
        }
    }

    #[inline]
    pub fn set(self, state: &mut ControllerState, pressed: bool) {
        match self {
            Self::Cross => state.cross = pressed,
            Self::Circle => state.circle = pressed,
            Self::Square => state.square = pressed,
            Self::Triangle => state.triangle = pressed,
            Self::L1 => state.l1 = pressed,
            Self::R1 => state.r1 = pressed,
            Self::L2Btn => state.l2_btn = pressed,
            Self::R2Btn => state.r2_btn = pressed,
            Self::Share => state.share = pressed,
            Self::Options => state.options = pressed,
            Self::L3 => state.l3 = pressed,
            Self::R3 => state.r3 = pressed,
            Self::Ps => state.ps = pressed,
            Self::TouchButton => state.touch_button = pressed,
            Self::DpadUp => state.dpad_up = pressed,
            Self::DpadDown => state.dpad_down = pressed,
            Self::DpadLeft => state.dpad_left = pressed,
            Self::DpadRight => state.dpad_right = pressed,
        }
    }
}

/// Entrada individual de remapeo de botón (`to: None` bloquea/deshabilita el botón físico).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ButtonRemapEntry {
    pub from: GamepadButton,
    pub to: Option<GamepadButton>,
}

/// Aplica los remapeos de botones en una sola pasada simultánea (soporta intercambios y cadenas sin bucles).
pub fn apply_button_remaps(
    state: &ControllerState,
    remaps: &[ButtonRemapEntry],
) -> ControllerState {
    if remaps.is_empty() {
        return *state;
    }

    // Tabla de identidad inicial: cada botón físico mapea a sí mismo salvo override explícito.
    let mut table: [Option<GamepadButton>; 18] = [
        Some(GamepadButton::Cross),
        Some(GamepadButton::Circle),
        Some(GamepadButton::Square),
        Some(GamepadButton::Triangle),
        Some(GamepadButton::L1),
        Some(GamepadButton::R1),
        Some(GamepadButton::L2Btn),
        Some(GamepadButton::R2Btn),
        Some(GamepadButton::Share),
        Some(GamepadButton::Options),
        Some(GamepadButton::L3),
        Some(GamepadButton::R3),
        Some(GamepadButton::Ps),
        Some(GamepadButton::TouchButton),
        Some(GamepadButton::DpadUp),
        Some(GamepadButton::DpadDown),
        Some(GamepadButton::DpadLeft),
        Some(GamepadButton::DpadRight),
    ];

    for entry in remaps {
        table[entry.from.index()] = entry.to;
    }

    let mut out = *state;
    for btn in GamepadButton::ALL {
        btn.set(&mut out, false);
    }

    let l2_remapped_away = table[GamepadButton::L2Btn.index()] != Some(GamepadButton::L2Btn);
    let r2_remapped_away = table[GamepadButton::R2Btn.index()] != Some(GamepadButton::R2Btn);
    let mut other_drives_l2 = false;
    let mut other_drives_r2 = false;

    for src in GamepadButton::ALL {
        if src.get(state)
            && let Some(dst) = table[src.index()]
        {
            dst.set(&mut out, true);
            if dst == GamepadButton::L2Btn && src != GamepadButton::L2Btn {
                other_drives_l2 = true;
            }
            if dst == GamepadButton::R2Btn && src != GamepadButton::R2Btn {
                other_drives_r2 = true;
            }
        }
    }

    // Sincroniza los ejes analógicos L2/R2 con el remapeo digital para no disparar gatillos
    // deshabilitados ni dejar en 0 un gatillo accionado desde otro botón.
    if other_drives_l2 {
        out.l2 = 255;
        out.l2_btn = true;
    } else if l2_remapped_away {
        out.l2 = 0;
    }

    if other_drives_r2 {
        out.r2 = 255;
        out.r2_btn = true;
    } else if r2_remapped_away {
        out.r2 = 0;
    }

    out
}

/// Acciones de ratón asignables mediante remapeo extendido de botones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MouseAction {
    LeftClick,
    RightClick,
    MiddleClick,
    WheelUp,
    WheelDown,
}

impl MouseAction {
    /// Lista ordenada de todas las acciones de ratón soportadas.
    pub const ALL: [Self; 5] = [
        Self::LeftClick,
        Self::RightClick,
        Self::MiddleClick,
        Self::WheelUp,
        Self::WheelDown,
    ];

    /// Etiqueta descriptiva en español para la interfaz.
    pub const fn label_es(self) -> &'static str {
        match self {
            Self::LeftClick => "Clic izquierdo",
            Self::RightClick => "Clic derecho",
            Self::MiddleClick => "Clic central",
            Self::WheelUp => "Rueda arriba",
            Self::WheelDown => "Rueda abajo",
        }
    }
}

/// Destino de un remapeo extendido: botón virtual de mando, tecla virtual (VK), acción de ratón o sin asignar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RemapTarget {
    Button(GamepadButton),
    Key(u16),
    Mouse(MouseAction),
    Unbound,
}

impl RemapTarget {
    /// Etiqueta legible en español del destino de remapeo.
    pub fn label_es(self) -> String {
        match self {
            Self::Button(btn) => btn.label_es().to_string(),
            Self::Key(vk) => format!("Tecla: {}", vk_label(vk)),
            Self::Mouse(action) => format!("Ratón: {}", action.label_es()),
            Self::Unbound => "Sin asignar".to_string(),
        }
    }
}

/// Entrada individual de remapeo extendido (mando, teclado, ratón o deshabilitado).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtendedRemapEntry {
    pub from: GamepadButton,
    pub target: RemapTarget,
}

/// Catálogo de teclas virtuales Windows (`VK_*`) frecuentes para el selector de remapeo.
pub const COMMON_VK_KEYS: &[(u16, &str)] = &[
    (0x20, "Space"),
    (0x0D, "Enter"),
    (0x1B, "Esc"),
    (0x09, "Tab"),
    (0x08, "Backspace"),
    (0x10, "Shift"),
    (0xA0, "LShift"),
    (0xA1, "RShift"),
    (0x11, "Ctrl"),
    (0xA2, "LCtrl"),
    (0xA3, "RCtrl"),
    (0x12, "Alt"),
    (0xA4, "LAlt"),
    (0xA5, "RAlt"),
    (0x25, "Left"),
    (0x26, "Up"),
    (0x27, "Right"),
    (0x28, "Down"),
    (0x2D, "Insert"),
    (0x2E, "Delete"),
    (0x24, "Home"),
    (0x23, "End"),
    (0x21, "PgUp"),
    (0x22, "PgDn"),
    (0x30, "0"),
    (0x31, "1"),
    (0x32, "2"),
    (0x33, "3"),
    (0x34, "4"),
    (0x35, "5"),
    (0x36, "6"),
    (0x37, "7"),
    (0x38, "8"),
    (0x39, "9"),
    (0x41, "A"),
    (0x42, "B"),
    (0x43, "C"),
    (0x44, "D"),
    (0x45, "E"),
    (0x46, "F"),
    (0x47, "G"),
    (0x48, "H"),
    (0x49, "I"),
    (0x4A, "J"),
    (0x4B, "K"),
    (0x4C, "L"),
    (0x4D, "M"),
    (0x4E, "N"),
    (0x4F, "O"),
    (0x50, "P"),
    (0x51, "Q"),
    (0x52, "R"),
    (0x53, "S"),
    (0x54, "T"),
    (0x55, "U"),
    (0x56, "V"),
    (0x57, "W"),
    (0x58, "X"),
    (0x59, "Y"),
    (0x5A, "Z"),
    (0x70, "F1"),
    (0x71, "F2"),
    (0x72, "F3"),
    (0x73, "F4"),
    (0x74, "F5"),
    (0x75, "F6"),
    (0x76, "F7"),
    (0x77, "F8"),
    (0x78, "F9"),
    (0x79, "F10"),
    (0x7A, "F11"),
    (0x7B, "F12"),
];

/// Devuelve el nombre limpio de un código Virtual-Key Windows (`A–Z`, `0–9`, `F1–F12`, `Space`, `Enter`,
/// `Esc`, `Tab`, `Shift`, `Ctrl`, `Alt`, flechas y teclas de navegación).
pub fn vk_label(vk: u16) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        0x08 => "Backspace".to_string(),
        0x09 => "Tab".to_string(),
        0x0D => "Enter".to_string(),
        0x10 => "Shift".to_string(),
        0x11 => "Ctrl".to_string(),
        0x12 => "Alt".to_string(),
        0x14 => "CapsLock".to_string(),
        0x1B => "Esc".to_string(),
        0x20 => "Space".to_string(),
        0x21 => "PgUp".to_string(),
        0x22 => "PgDn".to_string(),
        0x23 => "End".to_string(),
        0x24 => "Home".to_string(),
        0x25 => "Left".to_string(),
        0x26 => "Up".to_string(),
        0x27 => "Right".to_string(),
        0x28 => "Down".to_string(),
        0x2D => "Insert".to_string(),
        0x2E => "Delete".to_string(),
        0xA0 => "LShift".to_string(),
        0xA1 => "RShift".to_string(),
        0xA2 => "LCtrl".to_string(),
        0xA3 => "RCtrl".to_string(),
        0xA4 => "LAlt".to_string(),
        0xA5 => "RAlt".to_string(),
        _ => format!("VK_0x{vk:02X}"),
    }
}

/// Evalúa los remapeos extendidos en una sola pasada simultánea, limpiando en el mando virtual los botones
/// redirigidos a teclado/ratón/sin asignar (sincronizando `l2`/`r2` analógicos) y devolviendo las teclas VK
/// y acciones de ratón activas en este frame.
pub fn evaluate_extended_remaps(
    state: &ControllerState,
    ext_remaps: &[ExtendedRemapEntry],
) -> (ControllerState, Vec<u16>, Vec<MouseAction>) {
    if ext_remaps.is_empty() {
        return (*state, Vec::new(), Vec::new());
    }

    let mut table: [RemapTarget; 18] = [
        RemapTarget::Button(GamepadButton::Cross),
        RemapTarget::Button(GamepadButton::Circle),
        RemapTarget::Button(GamepadButton::Square),
        RemapTarget::Button(GamepadButton::Triangle),
        RemapTarget::Button(GamepadButton::L1),
        RemapTarget::Button(GamepadButton::R1),
        RemapTarget::Button(GamepadButton::L2Btn),
        RemapTarget::Button(GamepadButton::R2Btn),
        RemapTarget::Button(GamepadButton::Share),
        RemapTarget::Button(GamepadButton::Options),
        RemapTarget::Button(GamepadButton::L3),
        RemapTarget::Button(GamepadButton::R3),
        RemapTarget::Button(GamepadButton::Ps),
        RemapTarget::Button(GamepadButton::TouchButton),
        RemapTarget::Button(GamepadButton::DpadUp),
        RemapTarget::Button(GamepadButton::DpadDown),
        RemapTarget::Button(GamepadButton::DpadLeft),
        RemapTarget::Button(GamepadButton::DpadRight),
    ];

    for entry in ext_remaps {
        table[entry.from.index()] = entry.target;
    }

    let mut out = *state;
    for btn in GamepadButton::ALL {
        btn.set(&mut out, false);
    }

    let l2_remapped_away =
        table[GamepadButton::L2Btn.index()] != RemapTarget::Button(GamepadButton::L2Btn);
    let r2_remapped_away =
        table[GamepadButton::R2Btn.index()] != RemapTarget::Button(GamepadButton::R2Btn);
    let mut other_drives_l2 = false;
    let mut other_drives_r2 = false;
    let mut active_keys = Vec::new();
    let mut active_mouse = Vec::new();

    for src in GamepadButton::ALL {
        if !src.get(state) {
            continue;
        }
        match table[src.index()] {
            RemapTarget::Button(dst) => {
                dst.set(&mut out, true);
                if dst == GamepadButton::L2Btn && src != GamepadButton::L2Btn {
                    other_drives_l2 = true;
                }
                if dst == GamepadButton::R2Btn && src != GamepadButton::R2Btn {
                    other_drives_r2 = true;
                }
            }
            RemapTarget::Key(vk) => {
                if vk != 0 && !active_keys.contains(&vk) {
                    active_keys.push(vk);
                }
            }
            RemapTarget::Mouse(action) => {
                if !active_mouse.contains(&action) {
                    active_mouse.push(action);
                }
            }
            RemapTarget::Unbound => {}
        }
    }

    if other_drives_l2 {
        out.l2 = 255;
        out.l2_btn = true;
    } else if l2_remapped_away {
        out.l2 = 0;
    }

    if other_drives_r2 {
        out.r2 = 255;
        out.r2_btn = true;
    } else if r2_remapped_away {
        out.r2 = 0;
    }

    (out, active_keys, active_mouse)
}

/// Filtro adaptativo 1€ (One Euro Filter) para suavizado de baja latencia de señales ruidosas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OneEuroFilter {
    pub min_cutoff: f32,
    pub beta: f32,
    pub d_cutoff: f32,
    initialized: bool,
    x_prev: f32,
    dx_prev: f32,
}

impl Default for OneEuroFilter {
    fn default() -> Self {
        Self::new(1.0, 0.007, 1.0)
    }
}

impl OneEuroFilter {
    /// Crea un filtro 1€ validando que los parámetros de corte sean positivos y finitos.
    pub fn new(min_cutoff: f32, beta: f32, d_cutoff: f32) -> Self {
        Self {
            min_cutoff: sanitize_positive(min_cutoff, 1.0),
            beta: sanitize_non_negative(beta, 0.007),
            d_cutoff: sanitize_positive(d_cutoff, 1.0),
            initialized: false,
            x_prev: 0.0,
            dx_prev: 0.0,
        }
    }

    /// Filtra una muestra escalar dado el intervalo `dt_sec` en segundos.
    pub fn filter(&mut self, value: f32, dt_sec: f32) -> f32 {
        if !value.is_finite() {
            return if self.initialized { self.x_prev } else { 0.0 };
        }
        if !self.initialized {
            self.initialized = true;
            self.x_prev = value;
            self.dx_prev = 0.0;
            return value;
        }
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return self.x_prev;
        }

        let d_cutoff = sanitize_positive(self.d_cutoff, 1.0);
        let min_cutoff = sanitize_positive(self.min_cutoff, 1.0);
        let beta = sanitize_non_negative(self.beta, 0.0);

        let dx = (value - self.x_prev) / dt_sec;
        let a_d = smoothing_factor(dt_sec, d_cutoff);
        let dx_hat = a_d * dx + (1.0 - a_d) * self.dx_prev;

        let cutoff = min_cutoff + beta * dx_hat.abs();
        let a = smoothing_factor(dt_sec, cutoff);
        let x_hat = a * value + (1.0 - a) * self.x_prev;

        if !x_hat.is_finite() || !dx_hat.is_finite() {
            return self.x_prev;
        }

        self.x_prev = x_hat;
        self.dx_prev = dx_hat;
        x_hat
    }

    /// Reinicia el estado interno para iniciar una nueva secuencia sin arrastre previo.
    pub fn reset(&mut self) {
        self.initialized = false;
        self.x_prev = 0.0;
        self.dx_prev = 0.0;
    }
}

/// Banco de tres filtros 1€ independientes para suavizar los ejes `[pitch, yaw, roll]` del giroscopio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GyroFilter3D {
    axes: [OneEuroFilter; 3],
}

impl Default for GyroFilter3D {
    fn default() -> Self {
        Self::new(1.0, 0.007, 1.0)
    }
}

impl GyroFilter3D {
    /// Crea un filtro 3D con los mismos parámetros `min_cutoff`, `beta` y `d_cutoff` en los tres ejes.
    pub fn new(min_cutoff: f32, beta: f32, d_cutoff: f32) -> Self {
        let base = OneEuroFilter::new(min_cutoff, beta, d_cutoff);
        Self {
            axes: [base, base, base],
        }
    }

    /// Filtra un vector 3D crudo del giroscopio con paso temporal `dt_sec`.
    pub fn filter(&mut self, raw: [f32; 3], dt_sec: f32) -> [f32; 3] {
        [
            self.axes[0].filter(raw[0], dt_sec),
            self.axes[1].filter(raw[1], dt_sec),
            self.axes[2].filter(raw[2], dt_sec),
        ]
    }

    /// Reinicia el estado interno de los tres ejes.
    pub fn reset(&mut self) {
        for axis in &mut self.axes {
            axis.reset();
        }
    }
}

#[inline]
fn smoothing_factor(dt_sec: f32, cutoff_hz: f32) -> f32 {
    let r = 2.0 * PI * cutoff_hz * dt_sec;
    r / (r + 1.0)
}

#[inline]
fn sanitize_positive(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 1e-6 {
        value
    } else {
        fallback
    }
}

#[inline]
fn sanitize_non_negative(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}

/// Dirección detectada en un deslizamiento horizontal sobre el panel táctil.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchSwipe {
    Left,
    Right,
}

/// Detector de gestos de deslizamiento horizontal en el panel táctil para cambio rápido de perfil.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchSwipeDetector {
    min_horizontal_px: i32,
    max_vertical_px: i32,
    cooldown_ms: u64,
    tracking: bool,
    start_x: u16,
    start_y: u16,
    triggered_this_touch: bool,
    last_trigger_ms: Option<u64>,
}

impl Default for TouchSwipeDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchSwipeDetector {
    pub const DEFAULT_MIN_HORIZONTAL_PX: i32 = 450;
    pub const DEFAULT_MAX_VERTICAL_PX: i32 = 280;
    pub const DEFAULT_COOLDOWN_MS: u64 = 600;

    /// Crea un detector con umbral horizontal >= 450 px, desvío vertical acotado y cooldown de 600 ms.
    pub const fn new() -> Self {
        Self {
            min_horizontal_px: Self::DEFAULT_MIN_HORIZONTAL_PX,
            max_vertical_px: Self::DEFAULT_MAX_VERTICAL_PX,
            cooldown_ms: Self::DEFAULT_COOLDOWN_MS,
            tracking: false,
            start_x: 0,
            start_y: 0,
            triggered_this_touch: false,
            last_trigger_ms: None,
        }
    }

    /// Crea un detector con umbrales personalizados.
    pub const fn with_thresholds(
        min_horizontal_px: i32,
        max_vertical_px: i32,
        cooldown_ms: u64,
    ) -> Self {
        Self {
            min_horizontal_px: if min_horizontal_px > 0 {
                min_horizontal_px
            } else {
                1
            },
            max_vertical_px: if max_vertical_px >= 0 {
                max_vertical_px
            } else {
                0
            },
            cooldown_ms,
            tracking: false,
            start_x: 0,
            start_y: 0,
            triggered_this_touch: false,
            last_trigger_ms: None,
        }
    }

    /// Procesa una muestra de contacto táctil `(active, x, y, now_ms)` y devuelve el gesto si se dispara.
    pub fn update(&mut self, active: bool, x: u16, y: u16, now_ms: u64) -> Option<TouchSwipe> {
        if !active {
            self.tracking = false;
            self.triggered_this_touch = false;
            return None;
        }

        if !self.tracking {
            self.tracking = true;
            self.start_x = x;
            self.start_y = y;
            self.triggered_this_touch = false;
            return None;
        }

        if self.triggered_this_touch {
            return None;
        }

        let dx = (x as i32) - (self.start_x as i32);
        let dy = (y as i32) - (self.start_y as i32);

        if dy.abs() > self.max_vertical_px || dx.abs() < self.min_horizontal_px {
            return None;
        }

        if let Some(prev_ms) = self.last_trigger_ms
            && now_ms.saturating_sub(prev_ms) < self.cooldown_ms
        {
            return None;
        }

        self.triggered_this_touch = true;
        self.last_trigger_ms = Some(now_ms);
        Some(if dx > 0 {
            TouchSwipe::Right
        } else {
            TouchSwipe::Left
        })
    }

    /// Procesa una muestra táctil de 2 dedos y detecta deslizamiento horizontal usando su punto medio.
    /// Solo rastrea mientras ambos dedos están activos, evitando cambios accidentales al usar el
    /// panel táctil con un solo dedo como ratón.
    #[allow(clippy::too_many_arguments)]
    pub fn update_two_finger(
        &mut self,
        t0_active: bool,
        t0_x: u16,
        t0_y: u16,
        t1_active: bool,
        t1_x: u16,
        t1_y: u16,
        now_ms: u64,
    ) -> Option<TouchSwipe> {
        if !(t0_active && t1_active) {
            return self.update(false, 0, 0, now_ms);
        }
        let mid_x = (((t0_x as u32) + (t1_x as u32)) / 2) as u16;
        let mid_y = (((t0_y as u32) + (t1_y as u32)) / 2) as u16;
        self.update(true, mid_x, mid_y, now_ms)
    }

    /// Reinicia el seguimiento táctil y el historial de cooldown.
    pub fn reset(&mut self) {
        self.tracking = false;
        self.start_x = 0;
        self.start_y = 0;
        self.triggered_this_touch = false;
        self.last_trigger_ms = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_catalog_and_spanish_labels_are_complete() {
        assert_eq!(GamepadButton::ALL.len(), 18);
        for (i, btn) in GamepadButton::ALL.iter().enumerate() {
            assert_eq!(btn.index(), i);
            assert!(!btn.label_es().is_empty());
        }
    }

    #[test]
    fn remap_swaps_cross_and_circle_without_touching_axes() {
        let raw = ControllerState {
            cross: true,
            lx: 200,
            l2: 180,
            ..Default::default()
        };

        let remaps = [
            ButtonRemapEntry {
                from: GamepadButton::Cross,
                to: Some(GamepadButton::Circle),
            },
            ButtonRemapEntry {
                from: GamepadButton::Circle,
                to: Some(GamepadButton::Cross),
            },
        ];

        let mapped = apply_button_remaps(&raw, &remaps);
        assert!(!mapped.cross);
        assert!(mapped.circle);
        assert_eq!(mapped.lx, 200);
        assert_eq!(mapped.l2, 180);

        let raw_b = ControllerState {
            circle: true,
            ..Default::default()
        };
        let mapped_b = apply_button_remaps(&raw_b, &remaps);
        assert!(mapped_b.cross);
        assert!(!mapped_b.circle);
    }

    #[test]
    fn remap_disables_button_when_target_is_none() {
        let raw = ControllerState {
            ps: true,
            l1: true,
            ..Default::default()
        };

        let remaps = [ButtonRemapEntry {
            from: GamepadButton::Ps,
            to: None,
        }];

        let mapped = apply_button_remaps(&raw, &remaps);
        assert!(!mapped.ps);
        assert!(mapped.l1);
    }

    #[test]
    fn remap_chain_and_cycle_evaluate_simultaneously_without_loops() {
        let raw = ControllerState {
            cross: true,
            square: true,
            ..Default::default()
        };

        // Cadena cíclica Cross -> Circle -> Square -> Cross.
        let remaps = [
            ButtonRemapEntry {
                from: GamepadButton::Cross,
                to: Some(GamepadButton::Circle),
            },
            ButtonRemapEntry {
                from: GamepadButton::Circle,
                to: Some(GamepadButton::Square),
            },
            ButtonRemapEntry {
                from: GamepadButton::Square,
                to: Some(GamepadButton::Cross),
            },
        ];

        let mapped = apply_button_remaps(&raw, &remaps);
        // Cross pasa a Circle y Square pasa a Cross en una sola pasada sin re-evaluación recursiva.
        assert!(mapped.circle);
        assert!(mapped.cross);
        assert!(!mapped.square);
    }

    #[test]
    fn one_euro_filter_smooths_jitter_and_converges_to_step() {
        let mut filter = GyroFilter3D::new(1.0, 0.05, 1.0);
        let dt = 0.004; // 250 Hz

        // Ruido alternante pequeño alrededor de 0 debe atenuarse significativamente.
        let mut max_abs_filtered = 0.0f32;
        let _ = filter.filter([0.0, 0.0, 0.0], dt);
        for i in 0..100 {
            let noise = if i % 2 == 0 { 10.0 } else { -10.0 };
            let out = filter.filter([noise, 0.0, -noise], dt);
            max_abs_filtered = max_abs_filtered.max(out[0].abs());
        }
        assert!(
            max_abs_filtered < 2.0,
            "jitter debería atenuarse (<2.0), obtenido {max_abs_filtered}"
        );

        // Escalón constante hacia 100.0 debe converger rápidamente y ser finito.
        filter.reset();
        let mut last = [0.0; 3];
        let _ = filter.filter([0.0, 0.0, 0.0], dt);
        for _ in 0..300 {
            last = filter.filter([100.0, -50.0, 25.0], dt);
        }
        assert!((last[0] - 100.0).abs() < 0.5, "pitch={}", last[0]);
        assert!((last[1] + 50.0).abs() < 0.5, "yaw={}", last[1]);
        assert!((last[2] - 25.0).abs() < 0.5, "roll={}", last[2]);

        // Entradas no finitas, dt <= 0 o dt subnormal extremo no envenenan el estado con NaN/Inf.
        let safe = filter.filter([f32::NAN, f32::INFINITY, 10.0], 0.0);
        assert!(safe.iter().all(|v| v.is_finite()));
        let subnormal = filter.filter([1.0e38, -1.0e38, 1.0], f32::from_bits(1));
        assert!(subnormal.iter().all(|v| v.is_finite()));
        let after = filter.filter([10.0, -5.0, 2.0], dt);
        assert!(after.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn touch_swipe_detects_left_right_rejects_vertical_and_enforces_cooldown() {
        let mut detector = TouchSwipeDetector::new();

        // Deslizamiento hacia la derecha >= 450 px.
        assert_eq!(detector.update(true, 300, 400, 100), None);
        assert_eq!(detector.update(true, 550, 410, 120), None);
        assert_eq!(
            detector.update(true, 760, 420, 140),
            Some(TouchSwipe::Right)
        );
        // Mientras el dedo siga apoyado no dispara de nuevo.
        assert_eq!(detector.update(true, 1200, 420, 900), None);

        // Levanta dedo e intenta swipe inmediato dentro del cooldown (600 ms).
        assert_eq!(detector.update(false, 0, 0, 200), None);
        assert_eq!(detector.update(true, 1000, 400, 250), None);
        assert_eq!(detector.update(true, 500, 400, 500), None); // 500 - 140 = 360 < 600 ms

        // Tras vencer el cooldown, detecta swipe hacia la izquierda.
        assert_eq!(detector.update(false, 0, 0, 700), None);
        assert_eq!(detector.update(true, 1000, 400, 750), None);
        assert_eq!(detector.update(true, 540, 430, 780), Some(TouchSwipe::Left));

        // Un gesto con demasiado desplazamiento vertical se rechaza aunque dx >= 450.
        assert_eq!(detector.update(false, 0, 0, 1500), None);
        assert_eq!(detector.update(true, 200, 100, 1600), None);
        assert_eq!(detector.update(true, 800, 500, 1650), None);
    }

    #[test]
    fn button_remap_entries_roundtrip_in_toml() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Wrapper {
            remaps: Vec<ButtonRemapEntry>,
        }

        let original = Wrapper {
            remaps: vec![
                ButtonRemapEntry {
                    from: GamepadButton::Cross,
                    to: Some(GamepadButton::Circle),
                },
                ButtonRemapEntry {
                    from: GamepadButton::Ps,
                    to: None,
                },
            ],
        };
        let encoded = toml::to_string_pretty(&original).expect("serialize remaps");
        let decoded: Wrapper = toml::from_str(&encoded).expect("deserialize remaps");
        assert_eq!(decoded, original);
    }

    #[test]
    fn remap_syncs_l2_and_r2_analog_axes_for_disable_redirect_and_preserve() {
        // 1) Deshabilitar L2Btn y R2Btn pone a 0 sus ejes analógicos aunque el mando envíe presión.
        let pressed = ControllerState {
            l2: 220,
            l2_btn: true,
            r2: 195,
            r2_btn: true,
            ..Default::default()
        };
        let disable_triggers = [
            ButtonRemapEntry {
                from: GamepadButton::L2Btn,
                to: None,
            },
            ButtonRemapEntry {
                from: GamepadButton::R2Btn,
                to: None,
            },
        ];
        let out_disabled = apply_button_remaps(&pressed, &disable_triggers);
        assert_eq!((out_disabled.l2, out_disabled.r2), (0, 0));
        assert!(!out_disabled.l2_btn && !out_disabled.r2_btn);

        // 2) Remapear L2Btn -> Cross dispara Cross y suprime el eje analógico original L2.
        let redirect_l2 = [ButtonRemapEntry {
            from: GamepadButton::L2Btn,
            to: Some(GamepadButton::Cross),
        }];
        let out_redirect = apply_button_remaps(&pressed, &redirect_l2);
        assert!(out_redirect.cross);
        assert_eq!(out_redirect.l2, 0);
        assert!(!out_redirect.l2_btn);
        // R2 no remapeado conserva intacto su valor analógico.
        assert_eq!(out_redirect.r2, 195);
        assert!(out_redirect.r2_btn);

        // 3) Otro botón remapeado hacia L2Btn/R2Btn impulsa el gatillo a 255 cuando está activo,
        // pero conserva el valor analógico original cuando no se pulsa.
        let cross_to_l2_circle_to_r2 = [
            ButtonRemapEntry {
                from: GamepadButton::Cross,
                to: Some(GamepadButton::L2Btn),
            },
            ButtonRemapEntry {
                from: GamepadButton::Circle,
                to: Some(GamepadButton::R2Btn),
            },
        ];
        let analog_only = ControllerState {
            l2: 130,
            l2_btn: true,
            r2: 90,
            r2_btn: true,
            ..Default::default()
        };
        let out_analog = apply_button_remaps(&analog_only, &cross_to_l2_circle_to_r2);
        assert_eq!((out_analog.l2, out_analog.r2), (130, 90));
        assert!(out_analog.l2_btn && out_analog.r2_btn);

        let digital_drive = ControllerState {
            cross: true,
            circle: true,
            l2: 40,
            r2: 0,
            ..Default::default()
        };
        let out_driven = apply_button_remaps(&digital_drive, &cross_to_l2_circle_to_r2);
        assert_eq!((out_driven.l2, out_driven.r2), (255, 255));
        assert!(out_driven.l2_btn && out_driven.r2_btn);
        assert!(!out_driven.cross && !out_driven.circle);

        // 4) Intercambio L2Btn <-> R2Btn: solo R2 sale en 255 cuando se presiona L2.
        let swap_triggers = [
            ButtonRemapEntry {
                from: GamepadButton::L2Btn,
                to: Some(GamepadButton::R2Btn),
            },
            ButtonRemapEntry {
                from: GamepadButton::R2Btn,
                to: Some(GamepadButton::L2Btn),
            },
        ];
        let only_l2 = ControllerState {
            l2: 200,
            l2_btn: true,
            ..Default::default()
        };
        let out_swap = apply_button_remaps(&only_l2, &swap_triggers);
        assert_eq!((out_swap.l2, out_swap.l2_btn), (0, false));
        assert_eq!((out_swap.r2, out_swap.r2_btn), (255, true));
    }

    #[test]
    fn two_finger_touch_swipe_ignores_single_finger_and_tracks_midpoint() {
        let mut detector = TouchSwipeDetector::new();

        // Un solo dedo deslizando > 800 px (modo ratón) jamás debe disparar cambio de perfil.
        assert_eq!(detector.update_two_finger(true, 200, 400, false, 0, 0, 100), None);
        assert_eq!(detector.update_two_finger(true, 700, 400, false, 0, 0, 120), None);
        assert_eq!(detector.update_two_finger(true, 1100, 400, false, 0, 0, 140), None);
        // Solo el segundo dedo tampoco dispara.
        assert_eq!(detector.update_two_finger(false, 0, 0, true, 200, 400, 200), None);
        assert_eq!(detector.update_two_finger(false, 0, 0, true, 900, 400, 240), None);

        // Dos dedos activos simultáneos deslizando a la derecha (punto medio: 300 -> 780).
        assert_eq!(
            detector.update_two_finger(true, 250, 400, true, 350, 420, 300),
            None
        );
        assert_eq!(
            detector.update_two_finger(true, 500, 405, true, 600, 425, 320),
            None
        );
        assert_eq!(
            detector.update_two_finger(true, 730, 410, true, 830, 430, 340),
            Some(TouchSwipe::Right)
        );
        // Mientras ambos dedos sigan apoyados no vuelve a disparar.
        assert_eq!(
            detector.update_two_finger(true, 1200, 410, true, 1300, 430, 1100),
            None
        );

        // Al levantar un dedo se reinicia el gesto; tras cooldown detecta swipe a la izquierda.
        assert_eq!(
            detector.update_two_finger(true, 1200, 410, false, 0, 0, 1120),
            None
        );
        assert_eq!(
            detector.update_two_finger(true, 1100, 400, true, 1200, 420, 1150),
            None
        );
        assert_eq!(
            detector.update_two_finger(true, 620, 410, true, 720, 430, 1180),
            Some(TouchSwipe::Left)
        );

        // Pellizco (dedos en direcciones opuestas) mantiene el punto medio quieto y no dispara.
        assert_eq!(detector.update_two_finger(false, 0, 0, false, 0, 0, 1900), None);
        assert_eq!(
            detector.update_two_finger(true, 800, 400, true, 1000, 400, 2000),
            None
        );
        assert_eq!(
            detector.update_two_finger(true, 200, 400, true, 1600, 400, 2050),
            None
        );
    }

    #[test]
    fn vk_labels_and_common_keys_catalog_are_consistent() {
        assert!(!COMMON_VK_KEYS.is_empty());
        for &(vk, expected) in COMMON_VK_KEYS {
            assert_eq!(vk_label(vk), expected, "vk=0x{vk:02X}");
        }
        assert_eq!(vk_label(0x41), "A");
        assert_eq!(vk_label(0x5A), "Z");
        assert_eq!(vk_label(0x30), "0");
        assert_eq!(vk_label(0x39), "9");
        assert_eq!(vk_label(0x70), "F1");
        assert_eq!(vk_label(0x7B), "F12");
        assert_eq!(vk_label(0x20), "Space");
        assert_eq!(vk_label(0x0D), "Enter");
        assert_eq!(vk_label(0x1B), "Esc");
        assert_eq!(vk_label(0x09), "Tab");
        assert_eq!(vk_label(0x10), "Shift");
        assert_eq!(vk_label(0x11), "Ctrl");
        assert_eq!(vk_label(0x12), "Alt");
        assert_eq!(vk_label(0x25), "Left");
        assert_eq!(vk_label(0x26), "Up");
        assert_eq!(vk_label(0x27), "Right");
        assert_eq!(vk_label(0x28), "Down");
        assert_eq!(vk_label(0xFE), "VK_0xFE");
    }

    #[test]
    fn extended_remaps_route_gamepad_keys_mouse_unbound_and_sync_triggers() {
        let ext_remaps = [
            ExtendedRemapEntry {
                from: GamepadButton::Cross,
                target: RemapTarget::Key(0x20), // Space
            },
            ExtendedRemapEntry {
                from: GamepadButton::L2Btn,
                target: RemapTarget::Mouse(MouseAction::RightClick),
            },
            ExtendedRemapEntry {
                from: GamepadButton::R2Btn,
                target: RemapTarget::Mouse(MouseAction::LeftClick),
            },
            ExtendedRemapEntry {
                from: GamepadButton::Square,
                target: RemapTarget::Button(GamepadButton::L2Btn),
            },
            ExtendedRemapEntry {
                from: GamepadButton::Ps,
                target: RemapTarget::Unbound,
            },
            ExtendedRemapEntry {
                from: GamepadButton::DpadUp,
                target: RemapTarget::Mouse(MouseAction::WheelUp),
            },
        ];

        // 1) Cross -> Space, L2/R2 -> ratón (ejes analógicos se ponen a 0), Ps -> Unbound, DpadUp -> WheelUp.
        let raw = ControllerState {
            cross: true,
            l2: 210,
            l2_btn: true,
            r2: 180,
            r2_btn: true,
            ps: true,
            dpad_up: true,
            l1: true,
            ..Default::default()
        };
        let (out, keys, mouse) = evaluate_extended_remaps(&raw, &ext_remaps);
        assert!(!out.cross);
        assert!(!out.ps);
        assert!(!out.dpad_up);
        assert!(out.l1);
        assert_eq!((out.l2, out.l2_btn), (0, false));
        assert_eq!((out.r2, out.r2_btn), (0, false));
        assert_eq!(keys, vec![0x20]);
        assert_eq!(
            mouse,
            vec![
                MouseAction::RightClick,
                MouseAction::LeftClick,
                MouseAction::WheelUp
            ]
        );

        // 2) Square -> L2Btn impulsa l2 a 255 aunque L2Btn físico esté redirigido a ratón.
        let square_raw = ControllerState {
            square: true,
            ..Default::default()
        };
        let (out_sq, keys_sq, mouse_sq) = evaluate_extended_remaps(&square_raw, &ext_remaps);
        assert!(!out_sq.square);
        assert_eq!((out_sq.l2, out_sq.l2_btn), (255, true));
        assert!(keys_sq.is_empty());
        assert!(mouse_sq.is_empty());

        // 3) Roundtrip TOML de ExtendedRemapEntry con todas las variantes de RemapTarget.
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct ExtWrapper {
            extended_remaps: Vec<ExtendedRemapEntry>,
        }
        let wrapped = ExtWrapper {
            extended_remaps: ext_remaps.to_vec(),
        };
        let encoded = toml::to_string_pretty(&wrapped).expect("serialize extended remaps");
        let decoded: ExtWrapper = toml::from_str(&encoded).expect("deserialize extended remaps");
        assert_eq!(decoded, wrapped);
    }
}
