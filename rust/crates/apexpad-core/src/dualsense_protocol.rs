//! Protocolo binario Sony DualSense y DualSense Edge (USB 0x01/0x02 y Bluetooth 0x31 con CRC-32 IEEE).
//! Offsets verificados contra `ApexPad/Library/InputDevices/DualSenseDevice.cs` y `DS4SixAxis.cs`.

use crate::ds4_protocol::{decode_sony_touch_slot, ds4_bt_crc32};
use crate::state::{ConnectionType, ControllerKind, ControllerState, HapticFeedback};

pub const SONY_VID: u16 = 0x054C;
pub const DUALSENSE_PID: u16 = 0x0CE6;
pub const DUALSENSE_EDGE_PID: u16 = 0x0DF2;

pub const USB_INPUT_REPORT_LEN: usize = 64;
pub const BT_INPUT_REPORT_LEN: usize = 78;
pub const BT_SIMPLE_INPUT_REPORT_LEN: usize = 10;
pub const BT_CRC32_OFFSET: usize = 74;

pub const USB_OUTPUT_REPORT_LEN: usize = 48;
pub const BT_OUTPUT_REPORT_LEN: usize = 78;

/// Feature report para leer la MAC de 6 bytes en orden inverso (`DualSenseDevice.cs:163`).
pub const SERIAL_FEATURE_ID: u8 = 0x09;
/// Feature report de calibración IMU; su lectura por BT activa el modo extendido `0x31` (`DualSenseDevice.cs:401`).
pub const CALIBRATION_FEATURE_ID: u8 = 0x05;

const BT_CRC_INPUT_SEED: u8 = 0xA1;
const BT_CRC_OUTPUT_SEED: u8 = 0xA2;

/// Identifica si un par VID/PID corresponde a un mando DualSense o DualSense Edge.
pub const fn detect_dualsense_kind(vid: u16, pid: u16) -> Option<ControllerKind> {
    if vid != SONY_VID {
        return None;
    }
    match pid {
        DUALSENSE_PID => Some(ControllerKind::DualSense),
        DUALSENSE_EDGE_PID => Some(ControllerKind::DualSenseEdge),
        _ => None,
    }
}

/// Calcula el CRC-32 IEEE de un reporte Bluetooth DualSense precedido por su byte de semilla (`0xA1` entrada, `0xA2` salida).
#[inline]
pub fn dualsense_bt_crc32(seed_byte: u8, payload_without_crc: &[u8]) -> u32 {
    ds4_bt_crc32(seed_byte, payload_without_crc)
}

/// Decodifica los bytes de batería del DualSense (`data[53]` nivel/estado y `data[54]` alimentación USB).
/// Nivel en nibble bajo `0..=10` escalado a `0..=100%` (tope 100%); estado `0x20` indica carga completa (`DualSenseDevice.cs:729-750`).
#[inline]
pub fn decode_battery_bytes(bat0: u8, bat1: u8) -> (u8, bool) {
    let status = (bat0 >> 4) & 0x0F;
    let level = (bat0 & 0x0F).min(10);
    let pct = if status == 0x02 {
        100
    } else {
        (level.saturating_mul(10)).min(100)
    };
    // status 0x01 = cargando, 0x02 = batería llena en alimentación, bat1 bit 0x08 = alimentación USB presente.
    let charging = status == 0x01 || status == 0x02 || (bat1 & 0x08) != 0;
    (pct, charging)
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

/// Decodifica un reporte HID de entrada DualSense/Edge:
/// - USB: reporte `0x01` (>= 64 bytes).
/// - Bluetooth extendido: reporte `0x31` (>= 78 bytes, CRC-32 IEEE semilla `0xA1` en `raw[74..78]`, offset de datos +1).
/// - Bluetooth simple (fallback antes de leer feature `0x05`): reporte `0x01` (>= 10 bytes, layout compacto tipo HID gamepad).
pub fn parse_dualsense_input_report(
    raw: &[u8],
    connection: ConnectionType,
    validate_bt_crc: bool,
) -> Option<ControllerState> {
    if raw.is_empty() {
        return None;
    }

    let data: &[u8] = match connection {
        ConnectionType::Bluetooth => match raw[0] {
            0x31 => {
                if raw.len() < BT_INPUT_REPORT_LEN {
                    return None;
                }
                if validate_bt_crc {
                    let expected = dualsense_bt_crc32(BT_CRC_INPUT_SEED, &raw[..BT_CRC32_OFFSET]);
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
                // En DualSense BT 0x31 el payload está desplazado +1 byte respecto al reporte USB 0x01 (DualSenseDevice.cs:531).
                &raw[1..]
            }
            0x01 => {
                // Fallback BT simple de 10 bytes antes de activar reportes extendidos 0x31 vía Feature 0x05.
                return parse_bt_simple_report_0x01(raw);
            }
            _ => return None,
        },
        ConnectionType::Usb | ConnectionType::SonyAdapter => {
            if raw.len() < USB_INPUT_REPORT_LEN || raw[0] != 0x01 {
                return None;
            }
            raw
        }
    };

    // Necesitamos hasta data[54] inclusive para sticks, botones, IMU, touchpad y batería.
    if data.len() < 55 {
        return None;
    }

    // Offsets verificados en DualSenseDevice.cs:671-718 (con reportOffset ya descontado en `data`).
    let b8 = data[8];
    let b9 = data[9];
    let b10 = data[10];
    let (dpad_up, dpad_right, dpad_down, dpad_left) = decode_sony_dpad(b8 & 0x0F);

    // IMU: giroscopio en data[16..22] y acelerómetro en data[22..28] LE i16 (DualSenseDevice.cs:857-872, DS4SixAxis.cs:399-404).
    let gyro = [
        i16::from_le_bytes([data[16], data[17]]), // pitch
        i16::from_le_bytes([data[18], data[19]]), // yaw
        i16::from_le_bytes([data[20], data[21]]), // roll
    ];
    let accel = [
        i16::from_le_bytes([data[22], data[23]]), // x
        i16::from_le_bytes([data[24], data[25]]), // y
        i16::from_le_bytes([data[26], data[27]]), // z
    ];

    // Touchpad 2 dedos en TOUCHPAD_DATA_OFFSET = 33 (DualSenseDevice.cs:160, 819-829).
    let (touch0_active, touch0_id, touch0_x, touch0_y) = decode_sony_touch_slot(&data[33..37]);
    let (touch1_active, touch1_id, touch1_x, touch1_y) = decode_sony_touch_slot(&data[37..41]);

    // Batería en data[53] (nivel/estado) y data[54] (cable USB; DualSenseDevice.cs:729-750).
    let (battery, charging) = decode_battery_bytes(data[53], data[54]);

    Some(ControllerState {
        lx: data[1],
        ly: data[2],
        rx: data[3],
        ry: data[4],
        l2: data[5],
        r2: data[6],
        dpad_up,
        dpad_down,
        dpad_left,
        dpad_right,
        triangle: (b8 & (1 << 7)) != 0,
        circle: (b8 & (1 << 6)) != 0,
        cross: (b8 & (1 << 5)) != 0,
        square: (b8 & (1 << 4)) != 0,
        r3: (b9 & (1 << 7)) != 0,
        l3: (b9 & (1 << 6)) != 0,
        options: (b9 & (1 << 5)) != 0,
        share: (b9 & (1 << 4)) != 0,
        r2_btn: (b9 & (1 << 3)) != 0,
        l2_btn: (b9 & (1 << 2)) != 0,
        r1: (b9 & (1 << 1)) != 0,
        l1: (b9 & (1 << 0)) != 0,
        ps: (b10 & (1 << 0)) != 0,
        touch_button: (b10 & 0x02) != 0,
        frame_counter: data[7] & 0x7F,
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

/// Decodifica el reporte Bluetooth simple `0x01` de 10 bytes del DualSense (descriptor HID compatible antes de leer Feature `0x05`).
/// Layout: [0]=0x01, [1..5]=LX/LY/RX/RY, [5]=dpad+face, [6]=shoulders/misc, [7]=PS/touch/counter, [8]=L2, [9]=R2.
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

/// Construye el reporte de salida USB DualSense (`0x02`, 48 bytes) con vibración compatible y barra de luz RGB.
/// Offsets verificados en `DualSenseDevice.cs:1049-1145`.
pub fn build_usb_output_report(feedback: HapticFeedback) -> [u8; USB_OUTPUT_REPORT_LEN] {
    let mut buf = [0u8; USB_OUTPUT_REPORT_LEN];
    buf[0] = 0x02; // Report ID USB
    buf[1] = 0x03; // valid_flag0: 0x01 (compat vibration) | 0x02 (haptics select)
    buf[2] = 0x04; // valid_flag1: 0x04 (lightbar LED control)
    buf[3] = feedback.rumble_right_fast;
    buf[4] = feedback.rumble_left_slow;
    buf[39] = 0x02; // valid_flag2: habilitar control de pulso LED para liberar el azul inicial
    buf[42] = 0x02; // lightbar_setup: fade-out de pulso azul inicial -> aplicar RGB configurado
    buf[45] = feedback.lightbar.r;
    buf[46] = feedback.lightbar.g;
    buf[47] = feedback.lightbar.b;
    buf
}

/// Construye el reporte de salida Bluetooth DualSense (`0x31`, 78 bytes) con vibración compatible, barra de luz RGB y CRC-32 semilla `0xA2`.
/// Offsets verificados en `DualSenseDevice.cs:1184-1322`.
pub fn build_bt_output_report(feedback: HapticFeedback) -> [u8; BT_OUTPUT_REPORT_LEN] {
    let mut buf = [0u8; BT_OUTPUT_REPORT_LEN];
    buf[0] = 0x31; // Report ID BT
    buf[1] = 0x02; // Sub-header de datos BT (DualSenseDevice.cs:1185)
    buf[2] = 0x03; // valid_flag0: 0x01 | 0x02 (compat rumble)
    buf[3] = 0x04; // valid_flag1: 0x04 (lightbar RGB)
    buf[4] = feedback.rumble_right_fast;
    buf[5] = feedback.rumble_left_slow;
    buf[40] = 0x02; // valid_flag2: control de pulso LED
    buf[43] = 0x02; // lightbar_setup: fade-out de pulso inicial
    buf[46] = feedback.lightbar.r;
    buf[47] = feedback.lightbar.g;
    buf[48] = feedback.lightbar.b;

    let crc = dualsense_bt_crc32(BT_CRC_OUTPUT_SEED, &buf[..BT_CRC32_OFFSET]);
    buf[BT_CRC32_OFFSET..BT_OUTPUT_REPORT_LEN].copy_from_slice(&crc.to_le_bytes());
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::RgbColor;

    #[test]
    fn detect_dualsense_and_edge_vid_pid() {
        assert_eq!(
            detect_dualsense_kind(SONY_VID, DUALSENSE_PID),
            Some(ControllerKind::DualSense)
        );
        assert_eq!(
            detect_dualsense_kind(SONY_VID, DUALSENSE_EDGE_PID),
            Some(ControllerKind::DualSenseEdge)
        );
        assert_eq!(detect_dualsense_kind(SONY_VID, 0x09CC), None);
        assert_eq!(detect_dualsense_kind(0x057E, DUALSENSE_PID), None);
    }

    #[test]
    fn battery_decoding_scales_0_to_10_capped_100_with_charging() {
        assert_eq!(decode_battery_bytes(0x00, 0x00), (0, false));
        assert_eq!(decode_battery_bytes(0x05, 0x00), (50, false));
        assert_eq!(decode_battery_bytes(0x0A, 0x00), (100, false));
        assert_eq!(decode_battery_bytes(0x0F, 0x00), (100, false));
        assert_eq!(decode_battery_bytes(0x16, 0x00), (60, true));
        assert_eq!(decode_battery_bytes(0x07, 0x08), (70, true));
        assert_eq!(decode_battery_bytes(0x20, 0x08), (100, true));
    }

    #[test]
    fn parse_usb_report_decodes_full_state_imu_touchpad_and_battery() {
        let mut raw = [0u8; USB_INPUT_REPORT_LEN];
        raw[0] = 0x01;
        raw[1] = 210; // LX
        raw[2] = 44; // LY
        raw[3] = 15; // RX
        raw[4] = 240; // RY
        raw[5] = 180; // L2
        raw[6] = 255; // R2
        raw[7] = 150; // Frame counter -> 150 & 0x7F = 22
        raw[8] = (1 << 5) | 0x02; // Cross + Dpad Right
        raw[9] = (1 << 0) | (1 << 5) | (1 << 6); // L1 + Options + L3
        raw[10] = 0x01 | 0x02; // PS + TouchButton

        // Gyro en raw[16..22] y Accel en raw[22..28]
        raw[16..18].copy_from_slice(&(-100i16).to_le_bytes());
        raw[18..20].copy_from_slice(&250i16.to_le_bytes());
        raw[20..22].copy_from_slice(&(-77i16).to_le_bytes());
        raw[22..24].copy_from_slice(&400i16.to_le_bytes());
        raw[24..26].copy_from_slice(&(-8192i16).to_le_bytes());
        raw[26..28].copy_from_slice(&99i16.to_le_bytes());

        // Touch0 activo en raw[33..37]: id=12, X=1024 (0x400), Y=512 (0x200)
        raw[33] = 12;
        raw[34] = 0x00;
        raw[35] = 0x04;
        raw[36] = 0x20;
        // Touch1 inactivo en raw[37..41]: id=3, X=100 (0x064), Y=200 (0x0C8)
        raw[37] = 0x80 | 3;
        raw[38] = 0x64;
        raw[39] = 0x80; // Y[3:0]=8, X[11:8]=0
        raw[40] = 0x0C; // Y[11:4]=0x0C

        raw[53] = 0x18; // Charging 80%
        raw[54] = 0x08; // USB power bit

        let st = parse_dualsense_input_report(&raw, ConnectionType::Usb, true)
            .expect("valid DualSense USB report");
        assert_eq!((st.lx, st.ly, st.rx, st.ry), (210, 44, 15, 240));
        assert_eq!((st.l2, st.r2), (180, 255));
        assert_eq!(st.frame_counter, 22);
        assert!(st.cross && st.dpad_right && !st.dpad_up && !st.dpad_down && !st.dpad_left);
        assert!(st.l1 && st.options && st.l3 && st.ps && st.touch_button);
        assert_eq!(st.gyro, [-100, 250, -77]);
        assert_eq!(st.accel, [400, -8192, 99]);
        assert!(st.touch0_active);
        assert_eq!((st.touch0_id, st.touch0_x, st.touch0_y), (12, 1024, 512));
        assert!(!st.touch1_active);
        assert_eq!((st.touch1_id, st.touch1_x, st.touch1_y), (3, 100, 200));
        assert_eq!(st.battery, 80);
        assert!(st.charging);
    }

    #[test]
    fn parse_bt_report_0x31_validates_crc32_and_handles_simple_0x01_fallback() {
        let mut raw = [0u8; BT_INPUT_REPORT_LEN];
        raw[0] = 0x31;
        raw[1] = 0x00; // Byte BT extra (reportOffset = 1)
        raw[2] = 128; // LX
        raw[3] = 128; // LY
        raw[4] = 128; // RX
        raw[5] = 128; // RY
        raw[6] = 10; // L2
        raw[7] = 200; // R2
        raw[9] = (1 << 7) | 0x08; // Triangle + neutral dpad
        raw[54] = 0x06; // 60% discharging
        raw[55] = 0x00;

        let crc = dualsense_bt_crc32(BT_CRC_INPUT_SEED, &raw[..BT_CRC32_OFFSET]);
        raw[BT_CRC32_OFFSET..BT_INPUT_REPORT_LEN].copy_from_slice(&crc.to_le_bytes());

        let parsed = parse_dualsense_input_report(&raw, ConnectionType::Bluetooth, true)
            .expect("valid BT 0x31 report");
        assert!(parsed.triangle);
        assert_eq!((parsed.l2, parsed.r2), (10, 200));
        assert_eq!(parsed.battery, 60);
        assert!(!parsed.charging);

        // Corrupción de un byte debe invalidar CRC cuando validate_bt_crc=true.
        raw[20] ^= 0x55;
        assert!(parse_dualsense_input_report(&raw, ConnectionType::Bluetooth, true).is_none());
        // Con validate_bt_crc=false se acepta para diagnóstico.
        assert!(parse_dualsense_input_report(&raw, ConnectionType::Bluetooth, false).is_some());

        // Fallback BT simple 0x01 de 10 bytes (antes de activar 0x31 vía feature 0x05).
        let simple = [0x01u8, 64, 192, 128, 128, (1 << 4) | 0x04, 0x02, 0x01, 55, 220];
        let st = parse_dualsense_input_report(&simple, ConnectionType::Bluetooth, true)
            .expect("valid BT simple 0x01 fallback");
        assert_eq!((st.lx, st.ly, st.l2, st.r2), (64, 192, 55, 220));
        assert!(st.square && st.dpad_down && st.r1 && st.ps);
    }

    #[test]
    fn build_usb_and_bt_output_reports_encode_flags_rumble_lightbar_and_crc() {
        let fb = HapticFeedback {
            rumble_right_fast: 90,
            rumble_left_slow: 180,
            lightbar: RgbColor::new(12, 34, 56),
            flash_on: 0,
            flash_off: 0,
        };

        let usb = build_usb_output_report(fb);
        assert_eq!(usb.len(), USB_OUTPUT_REPORT_LEN);
        assert_eq!((usb[0], usb[1], usb[2]), (0x02, 0x03, 0x04));
        assert_eq!((usb[3], usb[4]), (90, 180));
        assert_eq!((usb[45], usb[46], usb[47]), (12, 34, 56));

        let bt = build_bt_output_report(fb);
        assert_eq!(bt.len(), BT_OUTPUT_REPORT_LEN);
        assert_eq!((bt[0], bt[1], bt[2], bt[3]), (0x31, 0x02, 0x03, 0x04));
        assert_eq!((bt[4], bt[5]), (90, 180));
        assert_eq!((bt[46], bt[47], bt[48]), (12, 34, 56));

        let expected = dualsense_bt_crc32(BT_CRC_OUTPUT_SEED, &bt[..BT_CRC32_OFFSET]);
        let stored = u32::from_le_bytes([bt[74], bt[75], bt[76], bt[77]]);
        assert_eq!(stored, expected);
    }
}
