//! Modelo unificado de estado de mando multi-protocolo (DualShock 4, DualSense/Edge, Switch Pro y Joy-Con).

use serde::{Deserialize, Serialize};

/// Tipo de conexión física del mando.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionType {
    Usb,
    Bluetooth,
    SonyAdapter,
}

impl ConnectionType {
    /// Etiqueta corta para UI y logs en español.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Bluetooth => "Bluetooth",
            Self::SonyAdapter => "Adaptador Sony",
        }
    }
}

/// Familia de mando soportada por el núcleo multi-protocolo de ApexPad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControllerKind {
    DualShock4V1,
    DualShock4V2,
    DualShock4WirelessAdapter,
    DualSense,
    DualSenseEdge,
    SwitchPro,
    JoyConL,
    JoyConR,
}

impl ControllerKind {
    /// Nombre legible para UI y logs.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::DualShock4V1 => "DS4 v.1",
            Self::DualShock4V2 => "DS4 v.2",
            Self::DualShock4WirelessAdapter => "DS4 WA",
            Self::DualSense => "DualSense",
            Self::DualSenseEdge => "DualSense Edge",
            Self::SwitchPro => "Switch Pro",
            Self::JoyConL => "Joy-Con (L)",
            Self::JoyConR => "Joy-Con (R)",
        }
    }
}

/// Tipo de mando virtual emulado mediante ViGEmBus.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputTargetKind {
    #[default]
    Xbox360,
    DualShock4,
}

/// Color RGB de 8 bits por canal para barra de luz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl RgbColor {
    pub const BLUE: Self = Self { r: 0, g: 0, b: 255 };
    pub const RED: Self = Self { r: 255, g: 0, b: 0 };
    pub const OFF: Self = Self { r: 0, g: 0, b: 0 };

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// Estado completo de botones, ejes, gatillos y batería de un frame HID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControllerState {
    pub lx: u8,
    pub ly: u8,
    pub rx: u8,
    pub ry: u8,
    pub l2: u8,
    pub r2: u8,
    pub dpad_up: bool,
    pub dpad_down: bool,
    pub dpad_left: bool,
    pub dpad_right: bool,
    pub square: bool,
    pub cross: bool,
    pub circle: bool,
    pub triangle: bool,
    pub l1: bool,
    pub r1: bool,
    pub l2_btn: bool,
    pub r2_btn: bool,
    pub share: bool,
    pub options: bool,
    pub l3: bool,
    pub r3: bool,
    pub ps: bool,
    pub touch_button: bool,
    pub frame_counter: u8,
    pub battery: u8,
    pub charging: bool,
    /// Giroscopio crudo `[pitch, yaw, roll]` en cuentas nativas `i16`.
    pub gyro: [i16; 3],
    /// Acelerómetro crudo `[x, y, z]` en cuentas nativas `i16`.
    pub accel: [i16; 3],
    pub touch0_active: bool,
    pub touch0_id: u8,
    pub touch0_x: u16,
    pub touch0_y: u16,
    pub touch1_active: bool,
    pub touch1_id: u8,
    pub touch1_x: u16,
    pub touch1_y: u16,
}

impl Default for ControllerState {
    fn default() -> Self {
        Self {
            lx: 128,
            ly: 128,
            rx: 128,
            ry: 128,
            l2: 0,
            r2: 0,
            dpad_up: false,
            dpad_down: false,
            dpad_left: false,
            dpad_right: false,
            square: false,
            cross: false,
            circle: false,
            triangle: false,
            l1: false,
            r1: false,
            l2_btn: false,
            r2_btn: false,
            share: false,
            options: false,
            l3: false,
            r3: false,
            ps: false,
            touch_button: false,
            frame_counter: 0,
            battery: 0,
            charging: false,
            gyro: [0, 0, 0],
            accel: [0, 0, 0],
            touch0_active: false,
            touch0_id: 0,
            touch0_x: 0,
            touch0_y: 0,
            touch1_active: false,
            touch1_id: 0,
            touch1_x: 0,
            touch1_y: 0,
        }
    }
}

/// Estado de salida háptica/LED hacia el mando físico.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HapticFeedback {
    pub rumble_right_fast: u8,
    pub rumble_left_slow: u8,
    pub lightbar: RgbColor,
    pub flash_on: u8,
    pub flash_off: u8,
}

impl Default for HapticFeedback {
    fn default() -> Self {
        Self {
            rumble_right_fast: 0,
            rumble_left_slow: 0,
            lightbar: RgbColor::BLUE,
            flash_on: 0,
            flash_off: 0,
        }
    }
}
