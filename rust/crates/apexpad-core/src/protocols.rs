//! Despachador unificado de protocolos HID para DS4, DualSense/Edge, Switch Pro y Joy-Con.

use std::sync::atomic::{AtomicU8, Ordering};

use crate::ds4_protocol;
use crate::dualsense_protocol;
use crate::state::{ConnectionType, ControllerKind, ControllerState, HapticFeedback};
use crate::switch_protocol;

static SWITCH_PACKET_COUNTER: AtomicU8 = AtomicU8::new(0);

#[inline]
fn next_switch_packet_counter() -> u8 {
    SWITCH_PACKET_COUNTER.fetch_add(1, Ordering::Relaxed) & 0x0F
}

/// Detecta la familia de mando soportada a partir de VID/PID USB o Bluetooth.
pub const fn detect_supported_kind(vid: u16, pid: u16) -> Option<ControllerKind> {
    if let Some(kind) = ds4_protocol::detect_ds4_kind(vid, pid) {
        return Some(kind);
    }
    if let Some(kind) = dualsense_protocol::detect_dualsense_kind(vid, pid) {
        return Some(kind);
    }
    switch_protocol::detect_switch_kind(vid, pid)
}

/// Decodifica un reporte HID de entrada despachando automáticamente al protocolo correspondiente a `kind`.
pub fn parse_input_report(
    kind: ControllerKind,
    raw: &[u8],
    conn: ConnectionType,
    validate_crc: bool,
) -> Option<ControllerState> {
    match kind {
        ControllerKind::DualShock4V1
        | ControllerKind::DualShock4V2
        | ControllerKind::DualShock4WirelessAdapter => {
            ds4_protocol::parse_ds4_input_report(raw, conn, validate_crc)
        }
        ControllerKind::DualSense | ControllerKind::DualSenseEdge => {
            dualsense_protocol::parse_dualsense_input_report(raw, conn, validate_crc)
        }
        ControllerKind::SwitchPro | ControllerKind::JoyConL | ControllerKind::JoyConR => {
            switch_protocol::parse_switch_input_report(kind, raw)
        }
    }
}

/// Construye el reporte HID de salida (vibración y/o barra de luz) adecuado para el mando y tipo de conexión.
pub fn build_output_report(
    kind: ControllerKind,
    conn: ConnectionType,
    feedback: HapticFeedback,
    bt_poll_rate: u8,
) -> Vec<u8> {
    match kind {
        ControllerKind::DualShock4V1
        | ControllerKind::DualShock4V2
        | ControllerKind::DualShock4WirelessAdapter => match conn {
            ConnectionType::Bluetooth => {
                ds4_protocol::build_bt_output_report(feedback, bt_poll_rate).to_vec()
            }
            ConnectionType::Usb | ConnectionType::SonyAdapter => {
                ds4_protocol::build_usb_output_report(feedback).to_vec()
            }
        },
        ControllerKind::DualSense | ControllerKind::DualSenseEdge => match conn {
            ConnectionType::Bluetooth => {
                dualsense_protocol::build_bt_output_report(feedback).to_vec()
            }
            ConnectionType::Usb | ConnectionType::SonyAdapter => {
                dualsense_protocol::build_usb_output_report(feedback).to_vec()
            }
        },
        ControllerKind::SwitchPro | ControllerKind::JoyConL | ControllerKind::JoyConR => {
            switch_protocol::build_rumble_report_for_kind(
                kind,
                next_switch_packet_counter(),
                feedback.rumble_left_slow,
                feedback.rumble_right_fast,
            )
            .to_vec()
        }
    }
}

/// Retorna la longitud mínima recomendada del buffer de lectura HID para la combinación mando/conexión.
pub const fn required_input_buffer_len(kind: ControllerKind, conn: ConnectionType) -> usize {
    match kind {
        ControllerKind::DualShock4V1
        | ControllerKind::DualShock4V2
        | ControllerKind::DualShock4WirelessAdapter => match conn {
            ConnectionType::Bluetooth => ds4_protocol::BT_INPUT_REPORT_LEN,
            ConnectionType::Usb | ConnectionType::SonyAdapter => ds4_protocol::USB_INPUT_REPORT_LEN,
        },
        ControllerKind::DualSense | ControllerKind::DualSenseEdge => match conn {
            ConnectionType::Bluetooth => dualsense_protocol::BT_INPUT_REPORT_LEN,
            ConnectionType::Usb | ConnectionType::SonyAdapter => {
                dualsense_protocol::USB_INPUT_REPORT_LEN
            }
        },
        ControllerKind::SwitchPro | ControllerKind::JoyConL | ControllerKind::JoyConR => match conn
        {
            ConnectionType::Bluetooth => switch_protocol::BT_INPUT_REPORT_LEN,
            ConnectionType::Usb | ConnectionType::SonyAdapter => {
                switch_protocol::USB_INPUT_REPORT_LEN
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::RgbColor;

    #[test]
    fn detect_supported_kind_covers_all_families() {
        assert_eq!(
            detect_supported_kind(0x054C, 0x05C4),
            Some(ControllerKind::DualShock4V1)
        );
        assert_eq!(
            detect_supported_kind(0x054C, 0x09CC),
            Some(ControllerKind::DualShock4V2)
        );
        assert_eq!(
            detect_supported_kind(0x054C, 0x0BA0),
            Some(ControllerKind::DualShock4WirelessAdapter)
        );
        assert_eq!(
            detect_supported_kind(0x054C, 0x0CE6),
            Some(ControllerKind::DualSense)
        );
        assert_eq!(
            detect_supported_kind(0x054C, 0x0DF2),
            Some(ControllerKind::DualSenseEdge)
        );
        assert_eq!(
            detect_supported_kind(0x057E, 0x2009),
            Some(ControllerKind::SwitchPro)
        );
        assert_eq!(
            detect_supported_kind(0x057E, 0x2006),
            Some(ControllerKind::JoyConL)
        );
        assert_eq!(
            detect_supported_kind(0x057E, 0x2007),
            Some(ControllerKind::JoyConR)
        );
        assert_eq!(detect_supported_kind(0x1234, 0x5678), None);
    }

    #[test]
    fn parse_input_report_dispatches_per_family() {
        let mut ds4 = [0u8; 64];
        ds4[0] = 0x01;
        ds4[5] = (1 << 5) | 0x08;
        let st_ds4 = parse_input_report(
            ControllerKind::DualShock4V2,
            &ds4,
            ConnectionType::Usb,
            true,
        )
        .expect("DS4 USB");
        assert!(st_ds4.cross);

        let mut ds5 = [0u8; 64];
        ds5[0] = 0x01;
        ds5[8] = (1 << 6) | 0x08;
        let st_ds5 = parse_input_report(
            ControllerKind::DualSense,
            &ds5,
            ConnectionType::Usb,
            true,
        )
        .expect("DualSense USB");
        assert!(st_ds5.circle);

        let mut sw = [0u8; 49];
        sw[0] = 0x30;
        sw[3] = 0x02; // X -> triangle
        sw[6..12].copy_from_slice(&[0x00, 0x08, 0x80, 0x00, 0x08, 0x80]);
        let st_sw = parse_input_report(
            ControllerKind::SwitchPro,
            &sw,
            ConnectionType::Bluetooth,
            true,
        )
        .expect("Switch Pro 0x30");
        assert!(st_sw.triangle);
    }

    #[test]
    fn build_output_report_and_buffer_lengths_match_protocols() {
        let fb = HapticFeedback {
            rumble_right_fast: 100,
            rumble_left_slow: 200,
            lightbar: RgbColor::new(1, 2, 3),
            flash_on: 0,
            flash_off: 0,
        };

        let ds4_usb = build_output_report(ControllerKind::DualShock4V2, ConnectionType::Usb, fb, 0);
        assert_eq!((ds4_usb.len(), ds4_usb[0]), (32, 0x05));

        let ds4_bt =
            build_output_report(ControllerKind::DualShock4V2, ConnectionType::Bluetooth, fb, 4);
        assert_eq!((ds4_bt.len(), ds4_bt[0]), (78, 0x11));

        let ds5_usb = build_output_report(ControllerKind::DualSense, ConnectionType::Usb, fb, 0);
        assert_eq!((ds5_usb.len(), ds5_usb[0]), (48, 0x02));

        let ds5_bt =
            build_output_report(ControllerKind::DualSenseEdge, ConnectionType::Bluetooth, fb, 0);
        assert_eq!((ds5_bt.len(), ds5_bt[0]), (78, 0x31));

        let sw_out =
            build_output_report(ControllerKind::SwitchPro, ConnectionType::Bluetooth, fb, 0);
        assert_eq!((sw_out.len(), sw_out[0]), (49, 0x10));
        assert!(sw_out[1] <= 0x0F);

        assert_eq!(
            required_input_buffer_len(ControllerKind::DualShock4V2, ConnectionType::Bluetooth),
            547
        );
        assert_eq!(
            required_input_buffer_len(ControllerKind::DualSense, ConnectionType::Bluetooth),
            78
        );
        assert_eq!(
            required_input_buffer_len(ControllerKind::DualSense, ConnectionType::Usb),
            64
        );
        assert_eq!(
            required_input_buffer_len(ControllerKind::SwitchPro, ConnectionType::Bluetooth),
            362
        );
        assert_eq!(
            required_input_buffer_len(ControllerKind::JoyConL, ConnectionType::Usb),
            64
        );
    }
}
