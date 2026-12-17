//! Protocolo binario Nintendo Switch Pro Controller y Joy-Con (L/R):
//! reportes de entrada `0x30` (estándar completo) y `0x3F` (simple fallback), subcomandos `0x01` y HD Rumble `0x10`.
//! Offsets verificados contra `ApexPad/Library/InputDevices/SwitchProDevice.cs` y `JoyConDevice.cs`.

use crate::state::{ControllerKind, ControllerState};

pub const NINTENDO_VID: u16 = 0x057E;
pub const SWITCH_PRO_PID: u16 = 0x2009;
pub const JOYCON_L_PID: u16 = 0x2006;
pub const JOYCON_R_PID: u16 = 0x2007;

pub const FULL_INPUT_REPORT_ID: u8 = 0x30;
pub const SIMPLE_INPUT_REPORT_ID: u8 = 0x3F;
pub const FULL_INPUT_MIN_LEN: usize = 49;
pub const SIMPLE_INPUT_MIN_LEN: usize = 12;

/// Tamaños de buffer de entrada reportados por Windows HID (`SwitchProDevice.cs:173`, `JoyConDevice.cs:205,209`).
pub const BT_INPUT_REPORT_LEN: usize = 362;
pub const USB_INPUT_REPORT_LEN: usize = 64;
/// Tamaño estándar de reporte de salida Bluetooth para subcomandos `0x01` y vibración `0x10` (`SwitchProDevice.cs:174`).
pub const OUTPUT_REPORT_LEN: usize = 49;
/// Tamaño del paquete de handshake propietario USB `0x80` (`SwitchProDevice.cs:793`).
pub const USB_HANDSHAKE_REPORT_LEN: usize = 64;

/// Subcomandos oficiales Nintendo Switch (`SwitchProDevice.cs:46-56`).
pub const SUBCMD_SET_INPUT_MODE: u8 = 0x03;
pub const SUBCMD_SET_PLAYER_LIGHTS: u8 = 0x30;
pub const SUBCMD_ENABLE_IMU: u8 = 0x40;
pub const SUBCMD_ENABLE_VIBRATION: u8 = 0x48;

/// Datos neutros de HD Rumble (4 bytes por motor, silencio absoluto; `SwitchProDevice.cs:142-143, 842-845`).
pub const NEUTRAL_RUMBLE_HALF: [u8; 4] = [0x00, 0x01, 0x40, 0x40];
pub const NEUTRAL_RUMBLE_PAIR: [u8; 8] = [0x00, 0x01, 0x40, 0x40, 0x00, 0x01, 0x40, 0x40];

/// Límites seguros de paso de amplitud en la tabla HD Rumble (Switch Pro <= 89 ~ 800/1003; Joy-Con <= 58 ~ 404/1003).
const PRO_MAX_RUMBLE_STEP: u8 = 89;
const JOYCON_MAX_RUMBLE_STEP: u8 = 58;

/// Identifica si un par VID/PID corresponde a Switch Pro, Joy-Con (L) o Joy-Con (R).
pub const fn detect_switch_kind(vid: u16, pid: u16) -> Option<ControllerKind> {
    if vid != NINTENDO_VID {
        return None;
    }
    match pid {
        SWITCH_PRO_PID => Some(ControllerKind::SwitchPro),
        JOYCON_L_PID => Some(ControllerKind::JoyConL),
        JOYCON_R_PID => Some(ControllerKind::JoyConR),
        _ => None,
    }
}

/// Decodifica el byte 2 de batería del reporte `0x30`:
/// nibble alto bits 7..5 = nivel (`0/25/50/75/100%`), bit 4 (`0x10`) = cargando (`SwitchProDevice.cs:476-488`).
#[inline]
pub fn decode_battery_byte(raw: u8) -> (u8, bool) {
    let charging = (raw & 0x10) != 0;
    let level_steps = (raw & 0xE0) >> 5;
    let pct = level_steps.saturating_mul(25).min(100);
    (pct, charging)
}

/// Desempaqueta un par de ejes analógicos de 12 bits desde 3 bytes (`SwitchProDevice.cs:533,537`).
#[inline]
pub const fn unpack_12bit_stick(bytes: [u8; 3]) -> (u16, u16) {
    let x = (bytes[0] as u16) | (((bytes[1] as u16) & 0x0F) << 8);
    let y = ((bytes[1] as u16) >> 4) | ((bytes[2] as u16) << 4);
    (x, y)
}

/// Normaliza un eje de 12 bits (`0..=4095`, centro `2048`) al rango estándar `0..=255` centrado exactamente en `128`.
/// Cuando `invert` es `true`, convierte la convención Y+ arriba de Nintendo a Y+ abajo de `ControllerState`.
#[inline]
pub fn normalize_12bit_axis(raw: u16, invert: bool) -> u8 {
    let clamped = raw.min(4095);
    let mapped = if clamped == 2048 {
        128
    } else if clamped < 2048 {
        ((clamped as f32 / 2048.0) * 128.0).round() as u8
    } else {
        (128.0 + ((clamped - 2048) as f32 / 2047.0) * 127.0).round() as u8
    };

    if invert {
        if clamped == 2048 {
            128
        } else if clamped > 2048 {
            (128.0 - ((clamped - 2048) as f32 / 2047.0) * 128.0).round() as u8
        } else {
            (128.0 + ((2048 - clamped) as f32 / 2048.0) * 127.0).round() as u8
        }
    } else {
        mapped
    }
}

/// Decodifica un reporte HID de entrada Nintendo Switch (`0x30` completo >= 49B o `0x3F` simple >= 12B).
pub fn parse_switch_input_report(kind: ControllerKind, raw: &[u8]) -> Option<ControllerState> {
    if !matches!(
        kind,
        ControllerKind::SwitchPro | ControllerKind::JoyConL | ControllerKind::JoyConR
    ) || raw.is_empty()
    {
        return None;
    }

    match raw[0] {
        FULL_INPUT_REPORT_ID => parse_full_report_0x30(kind, raw),
        SIMPLE_INPUT_REPORT_ID => parse_simple_report_0x3f(kind, raw),
        _ => None,
    }
}

/// Decodifica el reporte completo `0x30` (>= 49 bytes) con botones, sticks 12-bit, batería e IMU (`bytes 13..25`).
/// Offsets verificados en `SwitchProDevice.cs:476-578` y `JoyConDevice.cs:784-996`.
fn parse_full_report_0x30(kind: ControllerKind, raw: &[u8]) -> Option<ControllerState> {
    if raw.len() < FULL_INPUT_MIN_LEN || raw[0] != FULL_INPUT_REPORT_ID {
        return None;
    }

    let (battery, charging) = decode_battery_byte(raw[2]);
    let mut state = ControllerState {
        frame_counter: raw[1] & 0x7F,
        battery,
        charging,
        ..Default::default()
    };

    let b3 = raw[3];
    let b4 = raw[4];
    let b5 = raw[5];

    // Botones derechos y stick derecho (activos en Switch Pro y Joy-Con R; SwitchProDevice.cs:501-518, JoyConDevice.cs:875-932).
    if matches!(kind, ControllerKind::SwitchPro | ControllerKind::JoyConR) {
        state.square = (b3 & 0x01) != 0; // Y
        state.triangle = (b3 & 0x02) != 0; // X
        state.cross = (b3 & 0x04) != 0; // B
        state.circle = (b3 & 0x08) != 0; // A
        state.r1 = (b3 & 0x40) != 0; // R
        state.r2_btn = (b3 & 0x80) != 0; // ZR
        state.r2 = if state.r2_btn { 255 } else { 0 };

        state.options = (b4 & 0x02) != 0; // Plus
        state.r3 = (b4 & 0x04) != 0; // RStick
        state.ps = (b4 & 0x10) != 0; // Home

        let (rx_raw, ry_raw) = unpack_12bit_stick([raw[9], raw[10], raw[11]]);
        state.rx = normalize_12bit_axis(rx_raw, false);
        state.ry = normalize_12bit_axis(ry_raw, true);
    }

    // Botones izquierdos y stick izquierdo (activos en Switch Pro y Joy-Con L; SwitchProDevice.cs:511-540, JoyConDevice.cs:809-869).
    if matches!(kind, ControllerKind::SwitchPro | ControllerKind::JoyConL) {
        state.share = (b4 & 0x01) != 0; // Minus
        state.l3 = (b4 & 0x08) != 0; // LStick
        // Capture (`0x20`) mapeado a `touch_button` al no existir panel táctil en Switch.
        state.touch_button = (b4 & 0x20) != 0;

        state.dpad_down = (b5 & 0x01) != 0;
        state.dpad_up = (b5 & 0x02) != 0;
        state.dpad_right = (b5 & 0x04) != 0;
        state.dpad_left = (b5 & 0x08) != 0;
        state.l1 = (b5 & 0x40) != 0; // L
        state.l2_btn = (b5 & 0x80) != 0; // ZL
        state.l2 = if state.l2_btn { 255 } else { 0 };

        let (lx_raw, ly_raw) = unpack_12bit_stick([raw[6], raw[7], raw[8]]);
        state.lx = normalize_12bit_axis(lx_raw, false);
        state.ly = normalize_12bit_axis(ly_raw, true);
    }

    // Primer paquete IMU en bytes 13..25 LE i16 (SwitchProDevice.cs:558-570):
    // 13..15 = accel_y, 15..17 = accel_x, 17..19 = accel_z, 19..21 = gyro_roll, 21..23 = gyro_pitch, 23..25 = gyro_yaw.
    let accel_y = i16::from_le_bytes([raw[13], raw[14]]);
    let mut accel_x = i16::from_le_bytes([raw[15], raw[16]]);
    let mut accel_z = i16::from_le_bytes([raw[17], raw[18]]);
    let gyro_roll = i16::from_le_bytes([raw[19], raw[20]]);
    let mut gyro_pitch = i16::from_le_bytes([raw[21], raw[22]]);
    let mut gyro_yaw = i16::from_le_bytes([raw[23], raw[24]]);

    // Joy-Con (R) monta la IMU invertida respecto a Joy-Con (L)/Pro (JoyConDevice.cs:991-996).
    if kind == ControllerKind::JoyConR {
        accel_x = accel_x.saturating_neg();
        accel_z = accel_z.saturating_neg();
        gyro_yaw = gyro_yaw.saturating_neg();
        gyro_pitch = gyro_pitch.saturating_neg();
    }

    state.accel = [accel_x, accel_y, accel_z];
    state.gyro = [gyro_pitch, gyro_yaw, gyro_roll];

    Some(state)
}

/// Decodifica el reporte simple HID `0x3F` (>= 12 bytes) como fallback antes de activar modo completo `0x30`.
/// Layout estándar Nintendo HID `0x3F`: [0]=0x3F, [1..3]=botones, [3]=hat D-Pad, [4..12]=LX/LY/RX/RY u16 LE.
fn parse_simple_report_0x3f(kind: ControllerKind, raw: &[u8]) -> Option<ControllerState> {
    if raw.len() < SIMPLE_INPUT_MIN_LEN || raw[0] != SIMPLE_INPUT_REPORT_ID {
        return None;
    }

    let mut state = ControllerState::default();
    let b1 = raw[1];
    let b2 = raw[2];
    let hat = raw[3] & 0x0F;

    let (dpad_up, dpad_right, dpad_down, dpad_left) = match hat {
        0 => (true, false, false, false),
        1 => (true, true, false, false),
        2 => (false, true, false, false),
        3 => (false, true, true, false),
        4 => (false, false, true, false),
        5 => (false, false, true, true),
        6 => (false, false, false, true),
        7 => (true, false, false, true),
        _ => (false, false, false, false),
    };

    state.dpad_up = dpad_up;
    state.dpad_right = dpad_right;
    state.dpad_down = dpad_down;
    state.dpad_left = dpad_left;

    state.cross = (b1 & 0x01) != 0; // B
    state.circle = (b1 & 0x02) != 0; // A
    state.square = (b1 & 0x04) != 0; // Y
    state.triangle = (b1 & 0x08) != 0; // X
    state.l1 = (b1 & 0x10) != 0; // L / SL
    state.r1 = (b1 & 0x20) != 0; // R / SR
    state.l2_btn = (b1 & 0x40) != 0; // ZL
    state.r2_btn = (b1 & 0x80) != 0; // ZR
    state.l2 = if state.l2_btn { 255 } else { 0 };
    state.r2 = if state.r2_btn { 255 } else { 0 };

    state.share = (b2 & 0x01) != 0; // Minus
    state.options = (b2 & 0x02) != 0; // Plus
    state.l3 = (b2 & 0x04) != 0;
    state.r3 = (b2 & 0x08) != 0;
    state.ps = (b2 & 0x10) != 0; // Home
    state.touch_button = (b2 & 0x20) != 0; // Capture

    // Ejes u16 LE (0..=65535, centro 0x8000): el byte alto da 0..=255 con centro exacto en 128.
    if matches!(kind, ControllerKind::SwitchPro | ControllerKind::JoyConL) {
        state.lx = (u16::from_le_bytes([raw[4], raw[5]]) >> 8) as u8;
        state.ly = (u16::from_le_bytes([raw[6], raw[7]]) >> 8) as u8;
    }
    if matches!(kind, ControllerKind::SwitchPro | ControllerKind::JoyConR) {
        state.rx = (u16::from_le_bytes([raw[8], raw[9]]) >> 8) as u8;
        state.ry = (u16::from_le_bytes([raw[10], raw[11]]) >> 8) as u8;
    }

    Some(state)
}

/// Codifica 4 bytes de vibración HD Rumble para un motor (320 Hz, tabla de `SwitchProDevice.cs:65-99, 944-968`).
/// Con `strength == 0` retorna la secuencia neutra `[0x00, 0x01, 0x40, 0x40]`.
pub fn encode_hd_rumble_motor(strength: u8, max_step: u8) -> [u8; 4] {
    if strength == 0 || max_step == 0 {
        return NEUTRAL_RUMBLE_HALF;
    }
    let cap = max_step.min(100) as u32;
    let step = (((strength as u32) * cap) / 255).clamp(1, cap) as u8;

    // Patrón exacto de `fixedRumbleTable` (SwitchProDevice.cs:65-99):
    // high = step * 2, low_lo = 0x40 + step / 2, low_hi = 0x80 si step es impar.
    let amp_high = step * 2;
    let amp_low_lo = 0x40u8.wrapping_add(step / 2);
    let amp_low_hi = if (step & 1) != 0 { 0x80u8 } else { 0x00u8 };

    // Frecuencia base 320 Hz: freq_data_high = 0x0001, freq_data_low = 0x60 (SwitchProDevice.cs:944-968).
    [
        0x00,
        0x01u8.wrapping_add(amp_high),
        0x60u8.wrapping_add(amp_low_hi),
        amp_low_lo,
    ]
}

/// Construye un reporte de salida de subcomando `0x01` (49 bytes) con datos de vibración neutra (`SwitchProDevice.cs:872-880`).
pub fn build_subcommand_report(
    packet_counter: u8,
    subcommand: u8,
    args: &[u8],
) -> [u8; OUTPUT_REPORT_LEN] {
    let mut buf = [0u8; OUTPUT_REPORT_LEN];
    buf[0] = 0x01;
    buf[1] = packet_counter & 0x0F;
    buf[2..10].copy_from_slice(&NEUTRAL_RUMBLE_PAIR);
    buf[10] = subcommand;
    let max_args = OUTPUT_REPORT_LEN - 11;
    let copy_len = args.len().min(max_args);
    buf[11..11 + copy_len].copy_from_slice(&args[..copy_len]);
    buf
}

/// Construye el subcomando `0x03` para seleccionar modo de reporte de entrada (p. ej. `0x30` estándar completo).
pub fn build_set_input_mode_report(packet_counter: u8, mode: u8) -> [u8; OUTPUT_REPORT_LEN] {
    build_subcommand_report(packet_counter, SUBCMD_SET_INPUT_MODE, &[mode])
}

/// Construye el subcomando `0x40` para habilitar o deshabilitar la IMU (giroscopio + acelerómetro).
pub fn build_enable_imu_report(packet_counter: u8, enable: bool) -> [u8; OUTPUT_REPORT_LEN] {
    build_subcommand_report(packet_counter, SUBCMD_ENABLE_IMU, &[u8::from(enable)])
}

/// Construye el subcomando `0x48` para habilitar o deshabilitar el motor HD Rumble.
pub fn build_enable_vibration_report(packet_counter: u8, enable: bool) -> [u8; OUTPUT_REPORT_LEN] {
    build_subcommand_report(packet_counter, SUBCMD_ENABLE_VIBRATION, &[u8::from(enable)])
}

/// Construye un reporte de vibración `0x10` (49 bytes) con contador `0..=15` y codificación HD Rumble básica.
pub fn build_rumble_report(
    packet_counter: u8,
    left_strength: u8,
    right_strength: u8,
) -> [u8; OUTPUT_REPORT_LEN] {
    build_rumble_report_for_kind(
        ControllerKind::SwitchPro,
        packet_counter,
        left_strength,
        right_strength,
    )
}

/// Construye un reporte de vibración `0x10` respetando el motor físico y el límite seguro según tipo (Pro vs Joy-Con L/R).
pub fn build_rumble_report_for_kind(
    kind: ControllerKind,
    packet_counter: u8,
    left_strength: u8,
    right_strength: u8,
) -> [u8; OUTPUT_REPORT_LEN] {
    let mut buf = [0u8; OUTPUT_REPORT_LEN];
    buf[0] = 0x10;
    buf[1] = packet_counter & 0x0F;

    let (left_bytes, right_bytes) = match kind {
        ControllerKind::JoyConL => (
            encode_hd_rumble_motor(left_strength, JOYCON_MAX_RUMBLE_STEP),
            NEUTRAL_RUMBLE_HALF,
        ),
        ControllerKind::JoyConR => (
            NEUTRAL_RUMBLE_HALF,
            encode_hd_rumble_motor(right_strength, JOYCON_MAX_RUMBLE_STEP),
        ),
        _ => (
            encode_hd_rumble_motor(left_strength, PRO_MAX_RUMBLE_STEP),
            encode_hd_rumble_motor(right_strength, PRO_MAX_RUMBLE_STEP),
        ),
    };

    buf[2..6].copy_from_slice(&left_bytes);
    buf[6..10].copy_from_slice(&right_bytes);
    buf
}

/// Construye un paquete propietario USB `0x80` de 64 bytes (`0x02` = handshake, `0x04` = desactivar timeout HID; `SwitchProDevice.cs:801,818`).
pub fn build_usb_handshake_report(command: u8) -> [u8; USB_HANDSHAKE_REPORT_LEN] {
    let mut buf = [0u8; USB_HANDSHAKE_REPORT_LEN];
    buf[0] = 0x80;
    buf[1] = command;
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_12bit_stick(x: u16, y: u16) -> [u8; 3] {
        let x = x & 0x0FFF;
        let y = y & 0x0FFF;
        [
            (x & 0xFF) as u8,
            (((x >> 8) & 0x0F) as u8) | (((y & 0x0F) as u8) << 4),
            (y >> 4) as u8,
        ]
    }

    #[test]
    fn detect_switch_pro_and_joycons() {
        assert_eq!(
            detect_switch_kind(NINTENDO_VID, SWITCH_PRO_PID),
            Some(ControllerKind::SwitchPro)
        );
        assert_eq!(
            detect_switch_kind(NINTENDO_VID, JOYCON_L_PID),
            Some(ControllerKind::JoyConL)
        );
        assert_eq!(
            detect_switch_kind(NINTENDO_VID, JOYCON_R_PID),
            Some(ControllerKind::JoyConR)
        );
        assert_eq!(detect_switch_kind(0x054C, SWITCH_PRO_PID), None);
    }

    #[test]
    fn battery_nibble_decodes_steps_and_charging_bit() {
        assert_eq!(decode_battery_byte(0x00), (0, false));
        assert_eq!(decode_battery_byte(0x20), (25, false));
        assert_eq!(decode_battery_byte(0x40), (50, false));
        assert_eq!(decode_battery_byte(0x60), (75, false));
        assert_eq!(decode_battery_byte(0x80), (100, false));
        assert_eq!(decode_battery_byte(0x90), (100, true));
        assert_eq!(decode_battery_byte(0x50), (50, true));
        assert_eq!(decode_battery_byte(0xF0), (100, true));
    }

    #[test]
    fn sticks_12bit_unpack_and_normalize_centered_at_128() {
        let center = pack_12bit_stick(2048, 2048);
        assert_eq!(center, [0x00, 0x08, 0x80]);
        assert_eq!(unpack_12bit_stick(center), (2048, 2048));
        assert_eq!(normalize_12bit_axis(2048, false), 128);
        assert_eq!(normalize_12bit_axis(2048, true), 128);

        assert_eq!(normalize_12bit_axis(0, false), 0);
        assert_eq!(normalize_12bit_axis(4095, false), 255);
        // Eje Y invertido: 4095 arriba en Switch -> 0 en ControllerState; 0 abajo -> 255.
        assert_eq!(normalize_12bit_axis(4095, true), 0);
        assert_eq!(normalize_12bit_axis(0, true), 255);
    }

    #[test]
    fn parse_full_report_0x30_decodes_buttons_sticks_battery_and_imu() {
        let mut raw = [0u8; FULL_INPUT_MIN_LEN];
        raw[0] = 0x30;
        raw[1] = 0x2A; // timer
        raw[2] = 0x70; // 75% + charging (0x60 | 0x10)
        raw[3] = 0x08 | 0x40 | 0x80; // A (circle) + R (r1) + ZR (r2)
        raw[4] = 0x01 | 0x02 | 0x10; // Minus (share) + Plus (options) + Home (ps)
        raw[5] = 0x02 | 0x08 | 0x40 | 0x80; // Up + Left + L (l1) + ZL (l2)
        raw[6..9].copy_from_slice(&pack_12bit_stick(4095, 4095)); // LX=255, LY=0 (arriba)
        raw[9..12].copy_from_slice(&pack_12bit_stick(2048, 0)); // RX=128, RY=255 (abajo)

        // IMU en bytes 13..25: accel_y, accel_x, accel_z, gyro_roll, gyro_pitch, gyro_yaw
        raw[13..15].copy_from_slice(&(-100i16).to_le_bytes()); // accel_y
        raw[15..17].copy_from_slice(&200i16.to_le_bytes()); // accel_x
        raw[17..19].copy_from_slice(&4096i16.to_le_bytes()); // accel_z
        raw[19..21].copy_from_slice(&(-30i16).to_le_bytes()); // gyro_roll
        raw[21..23].copy_from_slice(&450i16.to_le_bytes()); // gyro_pitch
        raw[23..25].copy_from_slice(&(-900i16).to_le_bytes()); // gyro_yaw

        let st = parse_switch_input_report(ControllerKind::SwitchPro, &raw)
            .expect("valid Switch Pro 0x30 report");
        assert_eq!(st.frame_counter, 0x2A);
        assert_eq!((st.battery, st.charging), (75, true));
        assert!(st.circle && st.r1 && st.r2_btn && st.r2 == 255);
        assert!(st.share && st.options && st.ps);
        assert!(st.dpad_up && st.dpad_left && st.l1 && st.l2_btn && st.l2 == 255);
        assert_eq!((st.lx, st.ly, st.rx, st.ry), (255, 0, 128, 255));
        assert_eq!(st.accel, [200, -100, 4096]);
        assert_eq!(st.gyro, [450, -900, -30]);

        // En Joy-Con (L) el stick derecho permanece centrado (128, 128) aunque bytes 9..12 sean cero.
        let mut jc_l = [0u8; FULL_INPUT_MIN_LEN];
        jc_l[0] = 0x30;
        jc_l[5] = 0x02; // Dpad Up
        jc_l[6..9].copy_from_slice(&pack_12bit_stick(2048, 2048));
        let st_l = parse_switch_input_report(ControllerKind::JoyConL, &jc_l).expect("valid JC-L");
        assert!(st_l.dpad_up);
        assert_eq!((st_l.lx, st_l.ly, st_l.rx, st_l.ry), (128, 128, 128, 128));
    }

    #[test]
    fn parse_simple_report_0x3f_fallback() {
        let mut raw = [0u8; SIMPLE_INPUT_MIN_LEN];
        raw[0] = 0x3F;
        raw[1] = 0x01 | 0x10 | 0x80; // B (cross) + L (l1) + ZR (r2)
        raw[2] = 0x02 | 0x10; // Plus (options) + Home (ps)
        raw[3] = 0x06; // Dpad Left
        raw[4..6].copy_from_slice(&0x8000u16.to_le_bytes()); // LX=128
        raw[6..8].copy_from_slice(&0x0000u16.to_le_bytes()); // LY=0
        raw[8..10].copy_from_slice(&0xFFFFu16.to_le_bytes()); // RX=255
        raw[10..12].copy_from_slice(&0x8000u16.to_le_bytes()); // RY=128

        let st = parse_switch_input_report(ControllerKind::SwitchPro, &raw)
            .expect("valid 0x3F report");
        assert!(st.cross && st.l1 && st.r2_btn && st.r2 == 255);
        assert!(st.options && st.ps && st.dpad_left);
        assert_eq!((st.lx, st.ly, st.rx, st.ry), (128, 0, 255, 128));
    }

    #[test]
    fn build_subcommands_and_hd_rumble_reports() {
        let mode = build_set_input_mode_report(17, FULL_INPUT_REPORT_ID);
        assert_eq!(mode[0], 0x01);
        assert_eq!(mode[1], 1); // 17 & 0x0F
        assert_eq!(&mode[2..10], &NEUTRAL_RUMBLE_PAIR);
        assert_eq!((mode[10], mode[11]), (SUBCMD_SET_INPUT_MODE, 0x30));

        let imu = build_enable_imu_report(2, true);
        assert_eq!((imu[0], imu[1], imu[10], imu[11]), (0x01, 2, SUBCMD_ENABLE_IMU, 1));

        let vib = build_enable_vibration_report(3, true);
        assert_eq!(
            (vib[0], vib[1], vib[10], vib[11]),
            (0x01, 3, SUBCMD_ENABLE_VIBRATION, 1)
        );

        let neutral = build_rumble_report(0x1F, 0, 0);
        assert_eq!((neutral[0], neutral[1]), (0x10, 0x0F));
        assert_eq!(&neutral[2..10], &NEUTRAL_RUMBLE_PAIR);

        let active = build_rumble_report(4, 255, 128);
        assert_eq!((active[0], active[1]), (0x10, 4));
        assert_ne!(&active[2..6], &NEUTRAL_RUMBLE_HALF);
        assert_ne!(&active[6..10], &NEUTRAL_RUMBLE_HALF);

        let jc_r_rumble = build_rumble_report_for_kind(ControllerKind::JoyConR, 5, 255, 200);
        assert_eq!(&jc_r_rumble[2..6], &NEUTRAL_RUMBLE_HALF);
        assert_ne!(&jc_r_rumble[6..10], &NEUTRAL_RUMBLE_HALF);

        // Paquetes truncados o ID desconocido deben devolverse como None sin panic.
        assert!(parse_switch_input_report(ControllerKind::SwitchPro, &[0x30; 10]).is_none());
        assert!(parse_switch_input_report(ControllerKind::SwitchPro, &[0x3F; 6]).is_none());
        assert!(parse_switch_input_report(ControllerKind::DualSense, &[0x30; 49]).is_none());
    }
}
