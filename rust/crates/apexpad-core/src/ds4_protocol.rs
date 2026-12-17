//! Protocolo binario DualShock 4 (USB 0x01/0x05 y Bluetooth 0x11 con CRC-32 IEEE).

use crate::state::{ConnectionType, ControllerKind, ControllerState, HapticFeedback};

pub const SONY_VID: u16 = 0x054C;
pub const DS4_V1_PID: u16 = 0x05C4;
pub const DS4_V2_PID: u16 = 0x09CC;
pub const DS4_WA_PID: u16 = 0x0BA0;

pub const USB_INPUT_REPORT_LEN: usize = 64;
pub const BT_INPUT_REPORT_LEN: usize = 547;
pub const BT_INPUT_PAYLOAD_LEN: usize = 78;
pub const BT_SIMPLE_INPUT_REPORT_LEN: usize = 10;
pub const BT_CRC32_OFFSET: usize = 74;

pub const USB_OUTPUT_REPORT_LEN: usize = 32;
pub const BT_OUTPUT_REPORT_LEN: usize = 78;

const BT_CRC_INPUT_SEED: u8 = 0xA1;
const BT_CRC_OUTPUT_SEED: u8 = 0xA2;
const DS4_BATTERY_MAX_BT: u16 = 8;
const DS4_BATTERY_MAX_USB: u16 = 10;

/// Identifica si un par VID/PID corresponde a un mando DualShock 4 soportado.
pub const fn detect_ds4_kind(vid: u16, pid: u16) -> Option<ControllerKind> {
    if vid != SONY_VID {
        return None;
    }
    match pid {
        DS4_V1_PID => Some(ControllerKind::DualShock4V1),
        DS4_V2_PID => Some(ControllerKind::DualShock4V2),
        DS4_WA_PID => Some(ControllerKind::DualShock4WirelessAdapter),
        _ => None,
    }
}

/// Calcula el porcentaje de batería oficial Sony DS4 (USB: 0..10 = 0..100%, 11 = FULL; BT: 0..8 = 0..100%).
#[inline]
pub fn decode_battery_byte(raw: u8) -> (u8, bool) {
    let charging = (raw & 0x10) != 0;
    let max_value = if charging {
        DS4_BATTERY_MAX_USB
    } else {
        DS4_BATTERY_MAX_BT
    };
    let level = (raw & 0x0F) as u16;
    let pct = (level * 100 / max_value).min(100) as u8;
    (pct, charging)
}

/// Calcula el CRC-32 IEEE de un reporte Bluetooth DS4 precedido por su byte de cabecera (0xA1 entrada, 0xA2 salida).
#[inline]
pub fn ds4_bt_crc32(seed_byte: u8, payload_without_crc: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&[seed_byte]);
    hasher.update(payload_without_crc);
    hasher.finalize()
}

/// Decodifica un bloque táctil Sony de 4 bytes (DS4 `data[35..39]`/`data[39..43]` y DualSense `data[33..37]`/`data[37..41]`).
/// Bit 7 del byte 0 = 0 si el dedo está activo (1 = inactivo); X e Y son coordenadas sin signo de 12 bits empaquetadas.
#[inline]
pub(crate) fn decode_sony_touch_slot(slot: &[u8]) -> (bool, u8, u16, u16) {
    let active = (slot[0] & 0x80) == 0;
    let id = slot[0] & 0x7F;
    let x = (((slot[2] as u16) & 0x0F) << 8) | (slot[1] as u16);
    let y = ((slot[3] as u16) << 4) | (((slot[2] as u16) & 0xF0) >> 4);
    (active, id, x, y)
}

/// Decodifica el D-Pad en formato reloj Sony (0 = Norte .. 7 = Noroeste, >= 8 = neutral).
#[inline]
fn decode_sony_dpad(nibble: u8) -> (bool, bool, bool, bool) {
    match nibble {
        0 => (true, false, false, false),
        1 => (true, true, false, false),
        2 => (false, true, false, false),
        3 => (false, true, true, false),
        4 => (false, false, true, false),
        5 => (false, false, true, true),
        6 => (false, false, false, true),
        7 => (true, false, false, true),
        _ => (false, false, false, false),
    }
}

/// Decodifica el reporte Bluetooth simple `0x01` de 10 bytes del DualShock 4
/// (fallback antes de activar reportes extendidos `0x11`).
fn parse_bt_simple_report_0x01(raw: &[u8]) -> Option<ControllerState> {
    if raw.len() < BT_SIMPLE_INPUT_REPORT_LEN || raw[0] != 0x01 {
        return None;
    }
    let b5 = raw[5];
    let b6 = raw[6];
    let b7 = raw[7];
    let (dpad_up, dpad_right, dpad_down, dpad_left) = decode_sony_dpad(b5 & 0x0F);

    Some(ControllerState {
        lx: raw[1],
        ly: raw[2],
        rx: raw[3],
        ry: raw[4],
        l2: raw[8],
        r2: raw[9],
        dpad_up,
        dpad_down,
        dpad_left,
        dpad_right,
        triangle: (b5 & (1 << 7)) != 0,
        circle: (b5 & (1 << 6)) != 0,
        cross: (b5 & (1 << 5)) != 0,
        square: (b5 & (1 << 4)) != 0,
        r3: (b6 & (1 << 7)) != 0,
        l3: (b6 & (1 << 6)) != 0,
        options: (b6 & (1 << 5)) != 0,
        share: (b6 & (1 << 4)) != 0,
        r2_btn: (b6 & (1 << 3)) != 0,
        l2_btn: (b6 & (1 << 2)) != 0,
        r1: (b6 & (1 << 1)) != 0,
        l1: (b6 & (1 << 0)) != 0,
        ps: (b7 & (1 << 0)) != 0,
        touch_button: (b7 & 0x02) != 0,
        frame_counter: b7 >> 2,
        ..ControllerState::default()
    })
}

/// Decodifica un reporte HID de entrada DS4 (USB 0x01, Bluetooth extendido 0x11 con validación CRC-32
/// o fallback Bluetooth simple 0x01 de 10 bytes), incluyendo IMU (`data[13..25]`) y primer paquete de
/// panel táctil (`data[35..43]`) si el buffer tiene >= 43 bytes.
pub fn parse_ds4_input_report(
    raw: &[u8],
    connection: ConnectionType,
    validate_bt_crc: bool,
) -> Option<ControllerState> {
    if raw.is_empty() {
        return None;
    }

    let data: &[u8] = match connection {
        ConnectionType::Bluetooth => match raw[0] {
            0x11 => {
                if raw.len() < BT_INPUT_PAYLOAD_LEN {
                    return None;
                }
                if validate_bt_crc {
                    let expected = ds4_bt_crc32(BT_CRC_INPUT_SEED, &raw[..BT_CRC32_OFFSET]);
                    let received = u32::from_le_bytes([
                        raw[BT_CRC32_OFFSET],
                        raw[BT_CRC32_OFFSET + 1],
                        raw[BT_CRC32_OFFSET + 2],
                        raw[BT_CRC32_OFFSET + 3],
                    ]);
                    if received != expected {
                        return None;
                    }
                }
                // En BT 0x11 el bloque de datos estándar comienza en el byte 2 (equivalente al reporte USB; DS4Device.cs:1090).
                &raw[2..]
            }
            0x01 => {
                // Fallback BT simple de 10 bytes antes de activar reportes extendidos 0x11.
                return parse_bt_simple_report_0x01(raw);
            }
            _ => return None,
        },
        ConnectionType::Usb | ConnectionType::SonyAdapter => {
            if raw.len() < 31 || raw[0] != 0x01 {
                return None;
            }
            raw
        }
    };

    if data.len() < 31 {
        return None;
    }

    let b5 = data[5];
    let b6 = data[6];
    let b7 = data[7];
    let (dpad_up, dpad_right, dpad_down, dpad_left) = decode_sony_dpad(b5 & 0x0F);

    // Giroscopio (data[13..19]) y acelerómetro (data[19..25]) LE i16 (DS4Device.cs:1388-1389, DS4SixAxis.cs:399-404).
    let gyro = [
        i16::from_le_bytes([data[13], data[14]]), // pitch
        i16::from_le_bytes([data[15], data[16]]), // yaw
        i16::from_le_bytes([data[17], data[18]]), // roll
    ];
    let accel = [
        i16::from_le_bytes([data[19], data[20]]), // x
        i16::from_le_bytes([data[21], data[22]]), // y
        i16::from_le_bytes([data[23], data[24]]), // z
    ];

    // Primer paquete touchpad de 2 dedos en data[35..43] (DS4Device.cs:1324-1334); opcional para buffers cortos de 31B.
    let (touch0_active, touch0_id, touch0_x, touch0_y, touch1_active, touch1_id, touch1_x, touch1_y) =
        if data.len() >= 43 {
            let (a0, id0, x0, y0) = decode_sony_touch_slot(&data[35..39]);
            let (a1, id1, x1, y1) = decode_sony_touch_slot(&data[39..43]);
            (a0, id0, x0, y0, a1, id1, x1, y1)
        } else {
            (false, 0, 0, 0, false, 0, 0, 0)
        };

    let (battery, charging) = decode_battery_byte(data[30]);

    Some(ControllerState {
        lx: data[1],
        ly: data[2],
        rx: data[3],
        ry: data[4],
        l2: data[8],
        r2: data[9],
        dpad_up,
        dpad_down,
        dpad_left,
        dpad_right,
        triangle: (b5 & (1 << 7)) != 0,
        circle: (b5 & (1 << 6)) != 0,
        cross: (b5 & (1 << 5)) != 0,
        square: (b5 & (1 << 4)) != 0,
        r3: (b6 & (1 << 7)) != 0,
        l3: (b6 & (1 << 6)) != 0,
        options: (b6 & (1 << 5)) != 0,
        share: (b6 & (1 << 4)) != 0,
        r2_btn: (b6 & (1 << 3)) != 0,
        l2_btn: (b6 & (1 << 2)) != 0,
        r1: (b6 & (1 << 1)) != 0,
        l1: (b6 & (1 << 0)) != 0,
        ps: (b7 & (1 << 0)) != 0,
        touch_button: (b7 & 0x02) != 0,
        frame_counter: b7 >> 2,
        battery,
        charging,
        gyro,
        accel,
        touch0_active,
        touch0_id,
        touch0_x,
        touch0_y,
        touch1_active,
        touch1_id,
        touch1_x,
        touch1_y,
    })
}

/// Construye el reporte de salida USB (0x05, 32 bytes) con vibración, barra de luz y control de parpadeo.
pub fn build_usb_output_report(feedback: HapticFeedback) -> [u8; USB_OUTPUT_REPORT_LEN] {
    let mut buf = [0u8; USB_OUTPUT_REPORT_LEN];
    buf[0] = 0x05;
    // En USB 0x05 usar siempre 0x07 (rumble 0x01 | lightbar 0x02 | flash 0x04, estándar oficial Sony/DS4Windows)
    // garantiza compatibilidad total con placas DS4 v1/v2 oficiales y terceros sin tocar volúmenes de audio (0xF0).
    buf[1] = 0x07;
    buf[2] = 0x04;
    buf[4] = feedback.rumble_right_fast;
    buf[5] = feedback.rumble_left_slow;
    buf[6] = feedback.lightbar.r;
    buf[7] = feedback.lightbar.g;
    buf[8] = feedback.lightbar.b;
    buf[9] = feedback.flash_on;
    buf[10] = feedback.flash_off;
    buf
}

/// Construye el reporte de salida Bluetooth (0x11, 78 bytes exactos) con CRC-32 IEEE y tasa de sondeo
/// (`0` produce `out[1] == 0xC0` sin throttle ~1000 Hz; `1..=16` fija intervalo en milisegundos).
pub fn build_bt_output_report(
    feedback: HapticFeedback,
    bt_poll_rate: u8,
) -> [u8; BT_OUTPUT_REPORT_LEN] {
    let mut buf = [0u8; BT_OUTPUT_REPORT_LEN];
    let features = if feedback.flash_on == 0 && feedback.flash_off == 0 {
        // Omitir bit 0x04 sin destello activo evita bloqueo de barra de luz en mandos DS4 BT.
        0x03
    } else {
        0x07
    };
    buf[0] = 0x11;
    buf[1] = 0xC0 | (bt_poll_rate.min(16));
    buf[3] = features;
    buf[4] = 0x04;
    buf[6] = feedback.rumble_right_fast;
    buf[7] = feedback.rumble_left_slow;
    buf[8] = feedback.lightbar.r;
    buf[9] = feedback.lightbar.g;
    buf[10] = feedback.lightbar.b;
    buf[11] = feedback.flash_on;
    buf[12] = feedback.flash_off;

    let crc = ds4_bt_crc32(BT_CRC_OUTPUT_SEED, &buf[..BT_CRC32_OFFSET]);
    buf[BT_CRC32_OFFSET..BT_OUTPUT_REPORT_LEN].copy_from_slice(&crc.to_le_bytes());
    buf
}

/// Parsea una dirección MAC de 6 bytes en orden inverso proveniente del reporte de característica 0x12 (USB) o 0x81 (BT).
pub fn format_mac_from_feature_report(report: &[u8]) -> Option<String> {
    if report.len() < 7 {
        return None;
    }
    let mac_bytes = &report[1..7];
    if mac_bytes.iter().all(|&b| b == 0) {
        return None;
    }
    Some(format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        mac_bytes[5], mac_bytes[4], mac_bytes[3], mac_bytes[2], mac_bytes[1], mac_bytes[0]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::RgbColor;

    #[test]
    fn battery_usb_and_bt_scales_match_sony_spec() {
        assert_eq!(decode_battery_byte(0x16), (60, true));
        assert_eq!(decode_battery_byte(0x19), (90, true));
        assert_eq!(decode_battery_byte(0x1A), (100, true));
        assert_eq!(decode_battery_byte(0x1B), (100, true));
        assert_eq!(decode_battery_byte(0x04), (50, false));
        assert_eq!(decode_battery_byte(0x08), (100, false));
    }

    #[test]
    fn ham_seed_matches_legacy_apexpad_constant() {
        // Verifica paridad exacta de la semilla CRC-32 de entrada BT con DS4Device.HamSeed (2351727372).
        let mut h = crc32fast::Hasher::new();
        h.update(&[BT_CRC_INPUT_SEED]);
        assert_eq!(!h.finalize(), 2351727372u32);
    }

    #[test]
    fn parse_usb_report_decodes_axes_buttons_dpad_and_battery() {
        let mut raw = [0u8; USB_INPUT_REPORT_LEN];
        raw[0] = 0x01;
        raw[1] = 200; // LX
        raw[2] = 50; // LY
        raw[3] = 10; // RX
        raw[4] = 250; // RY
        raw[5] = (1 << 5) | 0x01; // Cross + Dpad Up-Right
        raw[6] = (1 << 1) | (1 << 5); // R1 + Options
        raw[7] = 0x01 | (12 << 2); // PS + frame counter 12
        raw[8] = 180; // L2
        raw[9] = 255; // R2
        raw[30] = 0x1A; // USB 100%

        let st = parse_ds4_input_report(&raw, ConnectionType::Usb, true).expect("valid USB report");
        assert_eq!((st.lx, st.ly, st.rx, st.ry), (200, 50, 10, 250));
        assert_eq!((st.l2, st.r2), (180, 255));
        assert!(st.cross && st.dpad_up && st.dpad_right && !st.dpad_down && !st.dpad_left);
        assert!(st.r1 && st.options && st.ps);
        assert_eq!(st.frame_counter, 12);
        assert_eq!(st.battery, 100);
        assert!(st.charging);
    }

    #[test]
    fn parse_bt_report_validates_crc32_and_rejects_corruption() {
        let mut raw = [0u8; BT_INPUT_PAYLOAD_LEN];
        raw[0] = 0x11;
        raw[1] = 0xC0;
        raw[2] = 0x00;
        raw[3] = 128; // LX
        raw[4] = 128; // LY
        raw[5] = 128; // RX
        raw[6] = 128; // RY
        raw[7] = (1 << 7) | 0x08; // Triangle + centered dpad
        raw[32] = 0x06; // BT 75%

        let crc = ds4_bt_crc32(BT_CRC_INPUT_SEED, &raw[..BT_CRC32_OFFSET]);
        raw[BT_CRC32_OFFSET..BT_INPUT_PAYLOAD_LEN].copy_from_slice(&crc.to_le_bytes());

        let parsed = parse_ds4_input_report(&raw, ConnectionType::Bluetooth, true)
            .expect("valid BT report");
        assert!(parsed.triangle);
        assert_eq!(parsed.battery, 75);
        assert!(!parsed.charging);

        raw[10] ^= 0xFF;
        assert!(parse_ds4_input_report(&raw, ConnectionType::Bluetooth, true).is_none());
    }

    #[test]
    fn build_usb_output_report_sets_exact_length_flags_and_rgb() {
        let fb = HapticFeedback {
            rumble_right_fast: 80,
            rumble_left_slow: 220,
            lightbar: RgbColor::new(255, 40, 12),
            flash_on: 0,
            flash_off: 0,
        };
        let out = build_usb_output_report(fb);
        assert_eq!(out.len(), USB_OUTPUT_REPORT_LEN);
        assert_eq!(out[0], 0x05);
        assert_eq!(out[1], 0x07);
        assert_eq!(out[2], 0x04);
        assert_eq!((out[4], out[5], out[6], out[7], out[8]), (80, 220, 255, 40, 12));
        assert_eq!((out[9], out[10]), (0, 0));
    }

    #[test]
    fn build_bt_output_report_sets_exact_length_flags_and_crc() {
        let fb = HapticFeedback {
            rumble_right_fast: 120,
            rumble_left_slow: 200,
            lightbar: RgbColor::new(10, 20, 30),
            flash_on: 0,
            flash_off: 0,
        };
        let out = build_bt_output_report(fb, 1);
        assert_eq!(out.len(), 78);
        assert_eq!(out[0], 0x11);
        assert_eq!(out[1], 0xC1);
        assert_eq!(out[3], 0x03);
        assert_eq!((out[6], out[7], out[8], out[9], out[10]), (120, 200, 10, 20, 30));

        let expected = ds4_bt_crc32(BT_CRC_OUTPUT_SEED, &out[..74]);
        let stored = u32::from_le_bytes([out[74], out[75], out[76], out[77]]);
        assert_eq!(stored, expected);
    }

    #[test]
    fn build_bt_output_report_zero_poll_rate_produces_0xc0_and_valid_crc() {
        let fb = HapticFeedback {
            rumble_right_fast: 50,
            rumble_left_slow: 180,
            lightbar: RgbColor::new(0, 229, 255),
            flash_on: 0,
            flash_off: 0,
        };
        let out = build_bt_output_report(fb, 0);
        assert_eq!(out.len(), BT_OUTPUT_REPORT_LEN);
        assert_eq!(out[0], 0x11);
        assert_eq!(out[1], 0xC0);
        assert_eq!(out[3], 0x03);
        assert_eq!((out[6], out[7], out[8], out[9], out[10]), (50, 180, 0, 229, 255));

        let expected_crc = ds4_bt_crc32(BT_CRC_OUTPUT_SEED, &out[..BT_CRC32_OFFSET]);
        let stored_crc = u32::from_le_bytes([out[74], out[75], out[76], out[77]]);
        assert_eq!(stored_crc, expected_crc);
    }

    #[test]
    fn parse_usb_report_decodes_imu_touchpad_and_short_31b_compatibility() {
        let mut raw = [0u8; USB_INPUT_REPORT_LEN];
        raw[0] = 0x01;
        raw[5] = 0x08; // Dpad centrado
        raw[30] = 0x08; // BT/100%

        // Gyro LE i16 en data[13..19]: pitch=-320, yaw=1024, roll=-15
        raw[13..15].copy_from_slice(&(-320i16).to_le_bytes());
        raw[15..17].copy_from_slice(&1024i16.to_le_bytes());
        raw[17..19].copy_from_slice(&(-15i16).to_le_bytes());
        // Accel LE i16 en data[19..25]: x=512, y=-8192, z=120
        raw[19..21].copy_from_slice(&512i16.to_le_bytes());
        raw[21..23].copy_from_slice(&(-8192i16).to_le_bytes());
        raw[23..25].copy_from_slice(&120i16.to_le_bytes());

        // Touch 0 activo (bit 7 = 0), id = 42, X = 1919 (0x77F), Y = 941 (0x3AD)
        raw[35] = 42;
        raw[36] = 0x7F; // X[7:0]
        raw[37] = 0xD7; // Y[3:0]=0xD en nibble alto, X[11:8]=0x7 en nibble bajo
        raw[38] = 0x3A; // Y[11:4]=0x3A

        // Touch 1 inactivo (bit 7 = 1), id = 7, X = 300 (0x12C), Y = 500 (0x1F4)
        raw[39] = 0x80 | 7;
        raw[40] = 0x2C;
        raw[41] = 0x41; // Y[3:0]=0x4, X[11:8]=0x1
        raw[42] = 0x1F; // Y[11:4]=0x1F

        let st = parse_ds4_input_report(&raw, ConnectionType::Usb, true).expect("valid 64B report");
        assert_eq!(st.gyro, [-320, 1024, -15]);
        assert_eq!(st.accel, [512, -8192, 120]);
        assert!(st.touch0_active);
        assert_eq!((st.touch0_id, st.touch0_x, st.touch0_y), (42, 1919, 941));
        assert!(!st.touch1_active);
        assert_eq!((st.touch1_id, st.touch1_x, st.touch1_y), (7, 300, 500));

        // Compatibilidad con buffers cortos de 31 bytes: conserva IMU y deja touchpad inactivo en cero.
        let short = parse_ds4_input_report(&raw[..31], ConnectionType::Usb, true)
            .expect("valid 31B report");
        assert_eq!(short.gyro, [-320, 1024, -15]);
        assert_eq!(short.accel, [512, -8192, 120]);
        assert!(!short.touch0_active && !short.touch1_active);
        assert_eq!((short.touch0_x, short.touch0_y, short.touch1_x, short.touch1_y), (0, 0, 0, 0));
    }

    #[test]
    fn parse_bt_simple_report_0x01_fallback_handles_compact_and_padded_buffers() {
        // Reporte BT simple 0x01 de 10 bytes antes de conmutar al modo extendido 0x11.
        let simple = [
            0x01u8,
            40,                   // LX
            215,                  // LY
            12,                   // RX
            244,                  // RY
            (1 << 5) | 0x06,      // Cross + Dpad Left
            (1 << 0) | (1 << 5),  // L1 + Options
            0x01 | 0x02 | (9 << 2), // PS + TouchButton + frame 9
            77,                   // L2
            210,                  // R2
        ];

        let st = parse_ds4_input_report(&simple, ConnectionType::Bluetooth, true)
            .expect("valid BT simple 0x01 fallback");
        assert_eq!((st.lx, st.ly, st.rx, st.ry), (40, 215, 12, 244));
        assert_eq!((st.l2, st.r2), (77, 210));
        assert!(st.cross && st.dpad_left && !st.dpad_up && !st.dpad_down && !st.dpad_right);
        assert!(st.l1 && st.options && st.ps && st.touch_button);
        assert_eq!(st.frame_counter, 9);
        assert_eq!(st.battery, 0);
        assert!(!st.charging);

        // En Windows HID el buffer de lectura BT DS4 suele venir rellenado a 547 bytes.
        let mut padded = [0u8; BT_INPUT_REPORT_LEN];
        padded[..simple.len()].copy_from_slice(&simple);
        let st_padded = parse_ds4_input_report(&padded, ConnectionType::Bluetooth, true)
            .expect("valid padded BT simple 0x01 fallback");
        assert_eq!(st_padded, st);

        // Buffers truncados (<10B), vacíos o report IDs desconocidos se rechazan.
        assert!(parse_ds4_input_report(&[], ConnectionType::Bluetooth, true).is_none());
        assert!(parse_ds4_input_report(&simple[..9], ConnectionType::Bluetooth, true).is_none());
        assert!(parse_ds4_input_report(&[0x12u8; 78], ConnectionType::Bluetooth, true).is_none());
    }
}
