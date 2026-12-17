//! Protocolo IPC ligero (JSON-lines sobre Named Pipe) entre el motor residente y la UI bajo demanda.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::auto_profile::AutoProfileStore;
use crate::calibration::ControllerCalibration;
use crate::profile::ProfileConfig;
use crate::remap::GamepadButton;
use crate::settings::AppSettings;
use crate::state::{ConnectionType, ControllerKind, ControllerState, OutputTargetKind, RgbColor};

pub const IPC_PIPE_NAME: &str = r"\\.\pipe\ApexPad_Rust_IPC_v1";

const fn default_axis_center() -> u8 {
    128
}

/// Máscara de bit (`1 << idx`) correspondiente a un `GamepadButton` dentro de `ControllerSnapshot::buttons_mask`.
/// El orden coincide 1:1 con `GamepadButton::ALL` (bits `0..18`).
#[inline]
pub const fn button_mask_bit(btn: GamepadButton) -> u32 {
    match btn {
        GamepadButton::Cross => 1 << 0,
        GamepadButton::Circle => 1 << 1,
        GamepadButton::Square => 1 << 2,
        GamepadButton::Triangle => 1 << 3,
        GamepadButton::L1 => 1 << 4,
        GamepadButton::R1 => 1 << 5,
        GamepadButton::L2Btn => 1 << 6,
        GamepadButton::R2Btn => 1 << 7,
        GamepadButton::Share => 1 << 8,
        GamepadButton::Options => 1 << 9,
        GamepadButton::L3 => 1 << 10,
        GamepadButton::R3 => 1 << 11,
        GamepadButton::Ps => 1 << 12,
        GamepadButton::TouchButton => 1 << 13,
        GamepadButton::DpadUp => 1 << 14,
        GamepadButton::DpadDown => 1 << 15,
        GamepadButton::DpadLeft => 1 << 16,
        GamepadButton::DpadRight => 1 << 17,
    }
}

/// Comprueba si un botón está activo dentro de una máscara producida por `pack_buttons_mask`.
#[inline]
pub const fn is_button_pressed_in_mask(mask: u32, btn: GamepadButton) -> bool {
    (mask & button_mask_bit(btn)) != 0
}

/// Empaqueta los 18 botones digitales de `ControllerState` en un `u32` (orden `GamepadButton::ALL`, bits `0..18`).
#[inline]
pub fn pack_buttons_mask(s: &ControllerState) -> u32 {
    let mut mask = 0u32;
    if s.cross {
        mask |= button_mask_bit(GamepadButton::Cross);
    }
    if s.circle {
        mask |= button_mask_bit(GamepadButton::Circle);
    }
    if s.square {
        mask |= button_mask_bit(GamepadButton::Square);
    }
    if s.triangle {
        mask |= button_mask_bit(GamepadButton::Triangle);
    }
    if s.l1 {
        mask |= button_mask_bit(GamepadButton::L1);
    }
    if s.r1 {
        mask |= button_mask_bit(GamepadButton::R1);
    }
    if s.l2_btn {
        mask |= button_mask_bit(GamepadButton::L2Btn);
    }
    if s.r2_btn {
        mask |= button_mask_bit(GamepadButton::R2Btn);
    }
    if s.share {
        mask |= button_mask_bit(GamepadButton::Share);
    }
    if s.options {
        mask |= button_mask_bit(GamepadButton::Options);
    }
    if s.l3 {
        mask |= button_mask_bit(GamepadButton::L3);
    }
    if s.r3 {
        mask |= button_mask_bit(GamepadButton::R3);
    }
    if s.ps {
        mask |= button_mask_bit(GamepadButton::Ps);
    }
    if s.touch_button {
        mask |= button_mask_bit(GamepadButton::TouchButton);
    }
    if s.dpad_up {
        mask |= button_mask_bit(GamepadButton::DpadUp);
    }
    if s.dpad_down {
        mask |= button_mask_bit(GamepadButton::DpadDown);
    }
    if s.dpad_left {
        mask |= button_mask_bit(GamepadButton::DpadLeft);
    }
    if s.dpad_right {
        mask |= button_mask_bit(GamepadButton::DpadRight);
    }
    mask
}

/// Información de un monitor físico (o del escritorio virtual completo en índice 0) para ratón absoluto.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub index: u8,
    pub label: String,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// Estado instantáneo de una ranura virtual de salida ViGEmBus (0..8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputSlotSnapshot {
    pub slot: usize,
    pub input_label: String,
    pub current_target: Option<OutputTargetKind>,
    pub permanent: bool,
    pub xinput_index: Option<u8>,
    pub active: bool,
}

/// Información de una ventana visible en ejecución para el selector de perfiles automáticos.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningAppInfo {
    pub exe_path: String,
    pub exe_name: String,
    pub window_title: String,
}

/// Entrada cronológica del registro del motor para la pestaña Registro.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub timestamp: String,
    pub message: String,
    pub warning: bool,
}

/// Instantánea en vivo de un mando conectado para la tabla clásica de Mandos y `Controller Readings`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControllerSnapshot {
    pub slot: usize,
    pub kind: ControllerKind,
    pub mac: String,
    pub connection: ConnectionType,
    pub output_target: OutputTargetKind,
    pub battery: u8,
    pub charging: bool,
    pub latency_ms: f32,
    pub poll_hz: u32,
    pub hidhide_hidden: bool,
    pub linked_profile: bool,
    pub profile_name: String,
    pub lightbar: RgbColor,
    pub lx: u8,
    pub ly: u8,
    pub rx: u8,
    pub ry: u8,
    pub l2: u8,
    pub r2: u8,
    #[serde(default = "default_axis_center")]
    pub raw_lx: u8,
    #[serde(default = "default_axis_center")]
    pub raw_ly: u8,
    #[serde(default = "default_axis_center")]
    pub raw_rx: u8,
    #[serde(default = "default_axis_center")]
    pub raw_ry: u8,
    #[serde(default)]
    pub raw_l2: u8,
    #[serde(default)]
    pub raw_r2: u8,
    #[serde(default)]
    pub gyro: [i16; 3],
    #[serde(default)]
    pub accel: [i16; 3],
    #[serde(default)]
    pub touch0_active: bool,
    #[serde(default)]
    pub touch0_x: u16,
    #[serde(default)]
    pub touch0_y: u16,
    #[serde(default)]
    pub touch1_active: bool,
    #[serde(default)]
    pub touch1_x: u16,
    #[serde(default)]
    pub touch1_y: u16,
    #[serde(default)]
    pub buttons_mask: u32,
}

/// Estado completo del motor residente enviado a la UI bajo demanda.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineSnapshot {
    pub service_active: bool,
    pub vigem_connected: bool,
    pub hidhide_available: bool,
    pub settings: AppSettings,
    pub engine_pid: u32,
    pub engine_ram_mb: f32,
    pub profiles_dir: String,
    pub log_path: String,
    pub controllers: Vec<ControllerSnapshot>,
    pub profiles: Vec<ProfileConfig>,
    pub logs: Vec<LogEntry>,
    pub last_status: String,
    #[serde(default)]
    pub auto_profiles: AutoProfileStore,
    #[serde(default)]
    pub udp_active: bool,
    #[serde(default)]
    pub osc_active: bool,
    #[serde(default)]
    pub active_foreground_app: String,
    #[serde(default)]
    pub output_slots: Vec<OutputSlotSnapshot>,
    #[serde(default)]
    pub monitors: Vec<MonitorInfo>,
    #[serde(default)]
    pub latest_release_info: Option<String>,
    /// Calibraciones de hardware persistidas por dirección MAC normalizada (`AA:BB:CC:DD:EE:FF`).
    #[serde(default)]
    pub calibrations: BTreeMap<String, ControllerCalibration>,
}

/// Comandos aceptados por el motor residente desde la interfaz `--ui`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum IpcRequest {
    GetSnapshot,
    SetServiceActive { active: bool },
    UpdateSettings { settings: AppSettings },
    SelectProfile { slot: usize, profile_name: String },
    SetLinkedProfile { slot: usize, linked: bool },
    SetSlotLightbarColor { slot: usize, color: RgbColor },
    PreviewSlotLightbar { slot: usize, color: Option<RgbColor> },
    ClearSlotLightbarColor { slot: usize },
    UpdateProfile { profile: ProfileConfig },
    DuplicateProfile { source_name: String, new_name: String },
    RenameProfile { old_name: String, new_name: String },
    DeleteProfile { name: String },
    SaveAutoProfiles { store: AutoProfileStore },
    ListRunningApps,
    TestRumble { slot: usize },
    TestRumbleMotor { slot: usize, heavy: u8, light: u8 },
    DisconnectSlot { slot: usize },
    SlotConnect {
        slot: usize,
        target: OutputTargetKind,
        permanent: bool,
    },
    SlotDisconnect { slot: usize },
    CalibrateGyro { slot: usize },
    CalibrateStickCenter { slot: usize },
    SaveControllerCalibration {
        mac: String,
        calibration: ControllerCalibration,
    },
    ResetControllerCalibration { mac: String },
    CheckUpdates,
    ClearLogs,
    StopEngine,
}

/// Respuesta del motor residente a cada petición IPC.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IpcResponse {
    Snapshot(Box<EngineSnapshot>),
    RunningApps { apps: Vec<RunningAppInfo> },
    Ok { message: String },
    Error { message: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_buttons_mask_maps_all_18_buttons_uniquely() {
        assert_eq!(pack_buttons_mask(&ControllerState::default()), 0);

        let all_pressed = ControllerState {
            cross: true,
            circle: true,
            square: true,
            triangle: true,
            l1: true,
            r1: true,
            l2_btn: true,
            r2_btn: true,
            share: true,
            options: true,
            l3: true,
            r3: true,
            ps: true,
            touch_button: true,
            dpad_up: true,
            dpad_down: true,
            dpad_left: true,
            dpad_right: true,
            ..ControllerState::default()
        };
        let full_mask = pack_buttons_mask(&all_pressed);
        assert_eq!(full_mask, (1u32 << 18) - 1);
        for btn in GamepadButton::ALL {
            assert!(is_button_pressed_in_mask(full_mask, btn));
        }

        let combo = ControllerState {
            ps: true,
            options: true,
            ..ControllerState::default()
        };
        let combo_mask = pack_buttons_mask(&combo);
        assert!(is_button_pressed_in_mask(combo_mask, GamepadButton::Ps));
        assert!(is_button_pressed_in_mask(combo_mask, GamepadButton::Options));
        assert!(!is_button_pressed_in_mask(combo_mask, GamepadButton::Cross));
    }

    #[test]
    fn snapshot_legacy_fields_deserialize_with_reading_defaults_and_rumble_motor_roundtrips() {
        let legacy_snap = r#"
slot = 0
kind = "DualShock4V2"
mac = "AA:BB:CC:DD:EE:FF"
connection = "Usb"
output_target = "Xbox360"
battery = 90
charging = false
latency_ms = 1.0
poll_hz = 1000
hidhide_hidden = true
linked_profile = false
profile_name = "Default"
lx = 128
ly = 128
rx = 128
ry = 128
l2 = 0
r2 = 0

[lightbar]
r = 8
g = 145
b = 178
"#;
        let snap: ControllerSnapshot =
            toml::from_str(legacy_snap).expect("deserialize legacy snapshot");
        assert_eq!((snap.raw_lx, snap.raw_ly, snap.raw_rx, snap.raw_ry), (128, 128, 128, 128));
        assert_eq!((snap.raw_l2, snap.raw_r2), (0, 0));
        assert_eq!(snap.gyro, [0, 0, 0]);
        assert_eq!(snap.accel, [0, 0, 0]);
        assert!(!snap.touch0_active && !snap.touch1_active);
        assert_eq!(snap.buttons_mask, 0);

        let req = IpcRequest::TestRumbleMotor {
            slot: 1,
            heavy: 200,
            light: 120,
        };
        let encoded = toml::to_string(&req).expect("serialize TestRumbleMotor");
        let decoded: IpcRequest = toml::from_str(&encoded).expect("deserialize TestRumbleMotor");
        match decoded {
            IpcRequest::TestRumbleMotor { slot, heavy, light } => {
                assert_eq!((slot, heavy, light), (1, 200, 120));
            }
            other => panic!("variante inesperada: {other:?}"),
        }
    }

    #[test]
    fn ipc_new_requests_and_engine_snapshot_defaults_roundtrip() {
        let requests = [
            IpcRequest::DisconnectSlot { slot: 2 },
            IpcRequest::SlotConnect {
                slot: 0,
                target: OutputTargetKind::DualShock4,
                permanent: true,
            },
            IpcRequest::SlotDisconnect { slot: 0 },
            IpcRequest::PreviewSlotLightbar {
                slot: 0,
                color: Some(RgbColor::new(255, 40, 12)),
            },
            IpcRequest::PreviewSlotLightbar {
                slot: 0,
                color: None,
            },
            IpcRequest::ClearSlotLightbarColor { slot: 0 },
            IpcRequest::CalibrateGyro { slot: 1 },
            IpcRequest::CheckUpdates,
        ];
        for req in requests {
            let encoded = toml::to_string(&req).expect("serialize ipc request");
            let _decoded: IpcRequest = toml::from_str(&encoded).expect("deserialize ipc request");
        }

        let snap = EngineSnapshot {
            service_active: true,
            vigem_connected: true,
            hidhide_available: false,
            settings: AppSettings::default(),
            engine_pid: 1234,
            engine_ram_mb: 12.5,
            profiles_dir: "profiles".to_string(),
            log_path: "log.txt".to_string(),
            controllers: Vec::new(),
            profiles: Vec::new(),
            logs: Vec::new(),
            last_status: "OK".to_string(),
            auto_profiles: AutoProfileStore::default(),
            udp_active: false,
            osc_active: false,
            active_foreground_app: String::new(),
            output_slots: vec![OutputSlotSnapshot {
                slot: 0,
                input_label: "DS4 v.2 #1".to_string(),
                current_target: Some(OutputTargetKind::Xbox360),
                permanent: true,
                xinput_index: Some(0),
                active: true,
            }],
            monitors: vec![MonitorInfo {
                index: 0,
                label: "0: Todos los monitores".to_string(),
                left: 0,
                top: 0,
                width: 1920,
                height: 1080,
            }],
            latest_release_info: Some("v0.2.1".to_string()),
            calibrations: BTreeMap::new(),
        };
        let encoded = toml::to_string_pretty(&snap).expect("serialize engine snapshot");
        let decoded: EngineSnapshot = toml::from_str(&encoded).expect("deserialize engine snapshot");
        assert_eq!(decoded.output_slots, snap.output_slots);
        assert_eq!(decoded.monitors, snap.monitors);
        assert_eq!(decoded.latest_release_info.as_deref(), Some("v0.2.1"));
        assert!(decoded.calibrations.is_empty());
    }

    #[test]
    fn ipc_calibration_requests_and_snapshot_calibrations_roundtrip() {
        use crate::calibration::{StickCalibration, TriggerCalibration};

        let mut cal = ControllerCalibration {
            ls: StickCalibration {
                enabled: true,
                center_x: 133.0,
                center_y: 124.0,
                min_x: 5,
                max_x: 250,
                min_y: 4,
                max_y: 251,
                circularity_error_pct: 1.5,
            },
            l2: TriggerCalibration {
                enabled: true,
                rest_min: 6,
                full_max: 244,
            },
            ..ControllerCalibration::default()
        };
        cal.set_button_debounce_override(GamepadButton::Triangle, Some(0));
        cal.set_button_debounce_override(GamepadButton::Cross, Some(20));

        let reqs = [
            IpcRequest::CalibrateStickCenter { slot: 0 },
            IpcRequest::SaveControllerCalibration {
                mac: "AA:BB:CC:DD:EE:FF".to_string(),
                calibration: cal.clone(),
            },
            IpcRequest::ResetControllerCalibration {
                mac: "AA:BB:CC:DD:EE:FF".to_string(),
            },
        ];
        for req in reqs {
            let encoded = toml::to_string(&req).expect("serialize calibration ipc request");
            let decoded: IpcRequest =
                toml::from_str(&encoded).expect("deserialize calibration ipc request");
            match (req, decoded) {
                (
                    IpcRequest::CalibrateStickCenter { slot: a },
                    IpcRequest::CalibrateStickCenter { slot: b },
                ) => assert_eq!(a, b),
                (
                    IpcRequest::SaveControllerCalibration {
                        mac: m1,
                        calibration: c1,
                    },
                    IpcRequest::SaveControllerCalibration {
                        mac: m2,
                        calibration: c2,
                    },
                ) => {
                    assert_eq!(m1, m2);
                    assert_eq!(c1, c2);
                }
                (
                    IpcRequest::ResetControllerCalibration { mac: m1 },
                    IpcRequest::ResetControllerCalibration { mac: m2 },
                ) => assert_eq!(m1, m2),
                other => panic!("variante inesperada en roundtrip IPC: {other:?}"),
            }
        }

        let mut calibrations = BTreeMap::new();
        calibrations.insert("AA:BB:CC:DD:EE:FF".to_string(), cal.clone());
        let snap = EngineSnapshot {
            service_active: true,
            vigem_connected: true,
            hidhide_available: true,
            settings: AppSettings::default(),
            engine_pid: 42,
            engine_ram_mb: 3.1,
            profiles_dir: "profiles".to_string(),
            log_path: "log.txt".to_string(),
            controllers: Vec::new(),
            profiles: Vec::new(),
            logs: Vec::new(),
            last_status: "OK".to_string(),
            auto_profiles: AutoProfileStore::default(),
            udp_active: false,
            osc_active: false,
            active_foreground_app: String::new(),
            output_slots: Vec::new(),
            monitors: Vec::new(),
            latest_release_info: None,
            calibrations,
        };
        let encoded = toml::to_string_pretty(&snap).expect("serialize snapshot with calibrations");
        let decoded: EngineSnapshot =
            toml::from_str(&encoded).expect("deserialize snapshot with calibrations");
        assert_eq!(
            decoded.calibrations.get("AA:BB:CC:DD:EE:FF"),
            Some(&cal)
        );

        // Retrocompatibilidad: un EngineSnapshot sin bloque `[calibrations]` deserializa vacío por #[serde(default)].
        let stripped = encoded
            .split("[calibrations")
            .next()
            .expect("strip calibrations section");
        let decoded_legacy: EngineSnapshot =
            toml::from_str(stripped).expect("deserialize legacy snapshot without calibrations");
        assert!(decoded_legacy.calibrations.is_empty());
    }
}
