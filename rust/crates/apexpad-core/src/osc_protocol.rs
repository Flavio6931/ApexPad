//! Implementación pura de OSC 1.0 (OpenSoundControl) en Rust sin dependencias externas.
//!
//! Soporta argumentos `i` (`i32`), `f` (`f32`), `s` (`String`) y `T`/`F` (`bool`) en orden big-endian,
//! con validación estricta de alineación a 4 bytes y tope de argumentos contra paquetes malformados.

use crate::remap::GamepadButton;

/// Número máximo de argumentos permitidos por mensaje OSC decodificado.
pub const MAX_OSC_ARGS: usize = 64;
/// Tamaño máximo permitido de un paquete OSC entrante (en bytes).
pub const MAX_OSC_PACKET_LEN: usize = 4096;
/// Número máximo de slots aceptados por los comandos `/apexpad/*`.
pub const MAX_OSC_SLOTS: usize = 8;

/// Valor de argumento OSC 1.0 soportado.
#[derive(Debug, Clone, PartialEq)]
pub enum OscArg {
    Int(i32),
    Float(f32),
    Str(String),
    Bool(bool),
}

/// Mensaje OSC 1.0 (dirección `/...` + lista de argumentos tipados).
#[derive(Debug, Clone, PartialEq)]
pub struct OscMessage {
    pub address: String,
    pub args: Vec<OscArg>,
}

impl OscMessage {
    /// Crea un mensaje OSC nuevo con la dirección y argumentos dados.
    pub fn new(address: impl Into<String>, args: Vec<OscArg>) -> Self {
        Self {
            address: address.into(),
            args,
        }
    }
}

/// Comando de control de ApexPad extraído desde un mensaje OSC (`/apexpad/*` o `/ds4windows/*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OscControlCommand {
    SelectProfile { slot: usize, profile_name: String },
    TestRumble { slot: usize },
    PulseRumble { slot: usize, heavy: u8, light: u8 },
    InjectButton {
        slot: usize,
        button: GamepadButton,
        pressed: bool,
    },
    SetServiceActive { active: bool },
}

/// Escribe una cadena OSC terminada en NUL con relleno de ceros hasta múltiplo de 4 bytes.
fn write_osc_string(out: &mut Vec<u8>, text: &str) {
    // Eliminamos bytes NUL internos si existieran para nunca producir cadenas OSC corruptas.
    let start = out.len();
    for &b in text.as_bytes() {
        if b != 0 {
            out.push(b);
        }
    }
    // Al menos un byte NUL terminador y relleno hasta múltiplo de 4 bytes.
    out.push(0);
    let written = out.len() - start;
    let rem = written % 4;
    if rem != 0 {
        out.resize(out.len() + (4 - rem), 0);
    }
}

/// Lee una cadena OSC alineada a 4 bytes desde `bytes[*offset..]`, validando UTF-8 y ceros de relleno.
fn read_osc_string<'a>(bytes: &'a [u8], offset: &mut usize) -> Option<&'a str> {
    if *offset >= bytes.len() || !(*offset).is_multiple_of(4) {
        return None;
    }
    let slice = &bytes[*offset..];
    let nul_rel = slice.iter().position(|&b| b == 0)?;
    let text = std::str::from_utf8(&slice[..nul_rel]).ok()?;

    // La longitud alineada incluye el terminador NUL y el padding hasta el siguiente múltiplo de 4.
    let aligned_len = (nul_rel / 4).checked_add(1)?.checked_mul(4)?;
    if aligned_len > slice.len() {
        return None;
    }
    // En OSC 1.0 todos los bytes de padding deben ser NUL.
    if slice[nul_rel..aligned_len].iter().any(|&b| b != 0) {
        return None;
    }

    *offset += aligned_len;
    Some(text)
}

/// Codifica un `OscMessage` al formato binario OSC 1.0 (big-endian, cadenas NUL con padding a 4 bytes).
pub fn encode_osc_message(msg: &OscMessage) -> Vec<u8> {
    let mut out = Vec::with_capacity(msg.address.len() + 16 + msg.args.len() * 8);

    // Asegura prefijo '/' válido si la dirección no comienza por '/'.
    if msg.address.starts_with('/') {
        write_osc_string(&mut out, &msg.address);
    } else {
        let mut prefixed = String::with_capacity(msg.address.len() + 1);
        prefixed.push('/');
        prefixed.push_str(&msg.address);
        write_osc_string(&mut out, &prefixed);
    }

    // Type tag string: `,` seguido de `i`, `f`, `s`, `T` o `F`.
    let mut type_tags = String::with_capacity(1 + msg.args.len());
    type_tags.push(',');
    for arg in &msg.args {
        type_tags.push(match arg {
            OscArg::Int(_) => 'i',
            OscArg::Float(_) => 'f',
            OscArg::Str(_) => 's',
            OscArg::Bool(true) => 'T',
            OscArg::Bool(false) => 'F',
        });
    }
    write_osc_string(&mut out, &type_tags);

    // Payload de argumentos en big-endian IEEE 754 / complemento a dos.
    for arg in &msg.args {
        match arg {
            OscArg::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
            OscArg::Float(v) => out.extend_from_slice(&v.to_be_bytes()),
            OscArg::Str(s) => write_osc_string(&mut out, s),
            OscArg::Bool(_) => {} // `T` y `F` no llevan payload adicional en OSC 1.0
        }
    }

    out
}

/// Decodifica de forma segura un datagrama OSC 1.0 validando alineación a 4 bytes y tope de 64 argumentos.
///
/// Devuelve `None` ante payloads vacíos, truncados, desalineados, con tags desconocidos o basura final.
pub fn decode_osc_message(bytes: &[u8]) -> Option<OscMessage> {
    if bytes.is_empty() || bytes.len() > MAX_OSC_PACKET_LEN || !bytes.len().is_multiple_of(4) {
        return None;
    }

    let mut offset = 0usize;
    let address = read_osc_string(bytes, &mut offset)?;
    if !address.starts_with('/') || address.len() < 2 {
        return None;
    }

    let type_tag_str = read_osc_string(bytes, &mut offset)?;
    let tag_bytes = type_tag_str.as_bytes();
    if tag_bytes.first() != Some(&b',') {
        return None;
    }
    let tags = &tag_bytes[1..];
    if tags.len() > MAX_OSC_ARGS {
        return None;
    }

    let mut args = Vec::with_capacity(tags.len());
    for &tag in tags {
        match tag {
            b'i' => {
                let end = offset.checked_add(4)?;
                if end > bytes.len() {
                    return None;
                }
                let val = i32::from_be_bytes([
                    bytes[offset],
                    bytes[offset + 1],
                    bytes[offset + 2],
                    bytes[offset + 3],
                ]);
                offset = end;
                args.push(OscArg::Int(val));
            }
            b'f' => {
                let end = offset.checked_add(4)?;
                if end > bytes.len() {
                    return None;
                }
                let val = f32::from_be_bytes([
                    bytes[offset],
                    bytes[offset + 1],
                    bytes[offset + 2],
                    bytes[offset + 3],
                ]);
                offset = end;
                args.push(OscArg::Float(val));
            }
            b's' => {
                let s = read_osc_string(bytes, &mut offset)?;
                args.push(OscArg::Str(s.to_owned()));
            }
            b'T' => args.push(OscArg::Bool(true)),
            b'F' => args.push(OscArg::Bool(false)),
            _ => return None,
        }
    }

    // Rechaza bytes sobrantes para evitar aceptar datagramas malformados o concatenados.
    if offset != bytes.len() {
        return None;
    }

    Some(OscMessage {
        address: address.to_owned(),
        args,
    })
}

/// Interpreta un mensaje OSC en un comando de control de ApexPad (`/apexpad/*` y `/ds4windows/{slot}/*`).
pub fn parse_control_command(msg: &OscMessage) -> Option<OscControlCommand> {
    if let Some(rest) = msg.address.strip_prefix("/ds4windows/") {
        return parse_ds4windows_command(rest, &msg.args);
    }

    match msg.address.as_str() {
        "/apexpad/profile" => {
            if msg.args.len() != 2 {
                return None;
            }
            let OscArg::Int(slot_i32) = msg.args[0] else {
                return None;
            };
            let OscArg::Str(raw_name) = &msg.args[1] else {
                return None;
            };
            let slot = parse_slot_index(slot_i32)?;
            let profile_name = crate::profile::canonical_profile_stem(raw_name)?;
            Some(OscControlCommand::SelectProfile { slot, profile_name })
        }
        "/apexpad/rumble" => {
            if msg.args.len() != 1 {
                return None;
            }
            let OscArg::Int(slot_i32) = msg.args[0] else {
                return None;
            };
            let slot = parse_slot_index(slot_i32)?;
            Some(OscControlCommand::TestRumble { slot })
        }
        "/apexpad/service" => {
            if msg.args.len() != 1 {
                return None;
            }
            let active = match msg.args[0] {
                OscArg::Bool(b) => b,
                OscArg::Int(0) => false,
                OscArg::Int(1) => true,
                _ => return None,
            };
            Some(OscControlCommand::SetServiceActive { active })
        }
        _ => None,
    }
}

/// Parsea comandos OSC compatibles con ApexPad C# / DS4Windows bajo `/ds4windows/{slot}/{action}`.
fn parse_ds4windows_command(rest: &str, args: &[OscArg]) -> Option<OscControlCommand> {
    let mut parts = rest.split('/');
    let slot_str = parts.next()?;
    let action = parts.next()?;
    if parts.next().is_some()
        || slot_str.is_empty()
        || !slot_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let slot = parse_slot_index(slot_str.parse::<i32>().ok()?)?;

    match action {
        "profile" => {
            if args.len() != 1 {
                return None;
            }
            let OscArg::Str(raw_name) = &args[0] else {
                return None;
            };
            let profile_name = crate::profile::canonical_profile_stem(raw_name)?;
            Some(OscControlCommand::SelectProfile { slot, profile_name })
        }
        "rumble" => {
            if args.len() != 2 {
                return None;
            }
            let OscArg::Int(heavy) = args[0] else {
                return None;
            };
            let OscArg::Int(light) = args[1] else {
                return None;
            };
            if !(0..=255).contains(&heavy) || !(0..=255).contains(&light) {
                return None;
            }
            Some(OscControlCommand::PulseRumble {
                slot,
                heavy: heavy as u8,
                light: light as u8,
            })
        }
        "press" => {
            if args.len() != 2 {
                return None;
            }
            let OscArg::Str(btn_name) = &args[0] else {
                return None;
            };
            let button = GamepadButton::from_name(btn_name)?;
            let pressed = match args[1] {
                OscArg::Int(0) => false,
                OscArg::Int(1) => true,
                OscArg::Bool(b) => b,
                _ => return None,
            };
            Some(OscControlCommand::InjectButton {
                slot,
                button,
                pressed,
            })
        }
        _ => None,
    }
}

#[inline]
fn parse_slot_index(slot: i32) -> Option<usize> {
    if !(0..MAX_OSC_SLOTS as i32).contains(&slot) {
        return None;
    }
    Some(slot as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc_roundtrip_all_supported_types() {
        let msg = OscMessage::new(
            "/apexpad/test",
            vec![
                OscArg::Int(-42),
                OscArg::Int(0),
                OscArg::Int(i32::MAX),
                OscArg::Float(3.5),
                OscArg::Float(-0.125),
                OscArg::Str("Perfil Competitivo".to_string()),
                OscArg::Bool(true),
                OscArg::Bool(false),
            ],
        );

        let encoded = encode_osc_message(&msg);
        assert_eq!(encoded.len() % 4, 0);

        let decoded = decode_osc_message(&encoded).expect("valid OSC message");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn osc_string_padding_handles_lengths_1_to_4() {
        // Verifica el padding exacto para longitudes 0, 1, 2, 3 y 4 bytes:
        // "" -> 4B, "a" -> 4B, "ab" -> 4B, "abc" -> 4B, "abcd" -> 8B.
        let cases = [
            ("", 4usize),
            ("a", 4),
            ("ab", 4),
            ("abc", 4),
            ("abcd", 8),
        ];

        for (text, expected_str_bytes) in cases {
            let msg = OscMessage::new("/p", vec![OscArg::Str(text.to_string())]);
            let bytes = encode_osc_message(&msg);
            // "/p\0\0" (4B) + ",s\0\0" (4B) + expected_str_bytes
            assert_eq!(bytes.len(), 4 + 4 + expected_str_bytes, "text={text:?}");
            let decoded = decode_osc_message(&bytes).expect("roundtrip");
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn osc_decode_rejects_malformed_truncated_and_excessive_args() {
        // Vacío y desalineado
        assert_eq!(decode_osc_message(&[]), None);
        assert_eq!(decode_osc_message(b"/a\0"), None);
        assert_eq!(decode_osc_message(b"/a\0\0,\0"), None);

        // Sin '/' inicial
        assert_eq!(decode_osc_message(b"foo\0,\0\0\0"), None);
        // Solo '/' sin nombre
        assert_eq!(decode_osc_message(b"/\0\0\0,\0\0\0"), None);
        // Sin coma de type tag
        assert_eq!(decode_osc_message(b"/ok\0i\0\0\0\0\0\0\x01"), None);
        // Padding no-NUL corrupto
        assert_eq!(decode_osc_message(b"/ok\0,\0\x01\0"), None);
        // Tag desconocido
        assert_eq!(decode_osc_message(b"/ok\0,b\0\0\0\0\0\0"), None);

        // Truncado a mitad de un entero o string
        let valid = encode_osc_message(&OscMessage::new(
            "/apexpad/profile",
            vec![OscArg::Int(0), OscArg::Str("FPS".into())],
        ));
        for cut in 0..valid.len() {
            assert_eq!(decode_osc_message(&valid[..cut]), None, "cut={cut}");
        }

        // Basura extra al final
        let mut trailing = valid.clone();
        trailing.extend_from_slice(&[0u8; 4]);
        assert_eq!(decode_osc_message(&trailing), None);

        // Límite exacto de 64 argumentos permitido, 65 rechazado
        let ok_64 = encode_osc_message(&OscMessage::new(
            "/many",
            vec![OscArg::Bool(true); MAX_OSC_ARGS],
        ));
        assert_eq!(decode_osc_message(&ok_64).map(|m| m.args.len()), Some(MAX_OSC_ARGS));

        let too_many = encode_osc_message(&OscMessage::new(
            "/many",
            vec![OscArg::Bool(true); MAX_OSC_ARGS + 1],
        ));
        assert_eq!(decode_osc_message(&too_many), None);
    }

    #[test]
    fn parse_control_commands_supports_all_routes_and_validates_bounds() {
        let p = OscMessage::new(
            "/apexpad/profile",
            vec![OscArg::Int(2), OscArg::Str("Shooter Pro".into())],
        );
        assert_eq!(
            parse_control_command(&p),
            Some(OscControlCommand::SelectProfile {
                slot: 2,
                profile_name: "Shooter Pro".to_string(),
            })
        );

        // Rechaza slot negativo, >= 8, vacío, >64 chars, caracteres Windows, nombres reservados o traversal.
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/apexpad/profile",
                vec![OscArg::Int(-1), OscArg::Str("Default".into())]
            )),
            None
        );
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/apexpad/profile",
                vec![OscArg::Int(8), OscArg::Str("Default".into())]
            )),
            None
        );
        for invalid_name in [
            "../evil".to_string(),
            "C:abs".to_string(),
            "CON".to_string(),
            "nul.toml".to_string(),
            "COM1".to_string(),
            "bad<name>".to_string(),
            "perfil.".to_string(),
            "a".repeat(65),
        ] {
            assert_eq!(
                parse_control_command(&OscMessage::new(
                    "/apexpad/profile",
                    vec![OscArg::Int(0), OscArg::Str(invalid_name.clone())]
                )),
                None,
                "debería rechazar nombre OSC {invalid_name:?}"
            );
        }
        // Normaliza sufijo .toml y espacios igual que profile::resolve_safe_profile_path.
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/apexpad/profile",
                vec![OscArg::Int(1), OscArg::Str("  FPS.TOML ".into())]
            )),
            Some(OscControlCommand::SelectProfile {
                slot: 1,
                profile_name: "FPS".to_string(),
            })
        );

        // Rumble
        assert_eq!(
            parse_control_command(&OscMessage::new("/apexpad/rumble", vec![OscArg::Int(0)])),
            Some(OscControlCommand::TestRumble { slot: 0 })
        );
        assert_eq!(
            parse_control_command(&OscMessage::new("/apexpad/rumble", vec![OscArg::Int(9)])),
            None
        );

        // Service (Int 0/1 y Bool)
        assert_eq!(
            parse_control_command(&OscMessage::new("/apexpad/service", vec![OscArg::Int(1)])),
            Some(OscControlCommand::SetServiceActive { active: true })
        );
        assert_eq!(
            parse_control_command(&OscMessage::new("/apexpad/service", vec![OscArg::Int(0)])),
            Some(OscControlCommand::SetServiceActive { active: false })
        );
        assert_eq!(
            parse_control_command(&OscMessage::new("/apexpad/service", vec![OscArg::Int(2)])),
            None
        );
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/apexpad/service",
                vec![OscArg::Bool(true)]
            )),
            Some(OscControlCommand::SetServiceActive { active: true })
        );
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/apexpad/service",
                vec![OscArg::Bool(false)]
            )),
            Some(OscControlCommand::SetServiceActive { active: false })
        );

        // Ruta desconocida
        assert_eq!(
            parse_control_command(&OscMessage::new("/other/route", vec![OscArg::Int(1)])),
            None
        );
    }

    #[test]
    fn parse_ds4windows_osc_protocol_routes_and_validates_bounds() {
        // /ds4windows/{slot}/profile
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/ds4windows/0/profile",
                vec![OscArg::Str("FPS.toml".into())]
            )),
            Some(OscControlCommand::SelectProfile {
                slot: 0,
                profile_name: "FPS".to_string(),
            })
        );
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/ds4windows/8/profile",
                vec![OscArg::Str("Default".into())]
            )),
            None
        );
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/ds4windows/0/profile",
                vec![OscArg::Str("../evil".into())]
            )),
            None
        );

        // /ds4windows/{slot}/rumble
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/ds4windows/3/rumble",
                vec![OscArg::Int(200), OscArg::Int(80)]
            )),
            Some(OscControlCommand::PulseRumble {
                slot: 3,
                heavy: 200,
                light: 80,
            })
        );
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/ds4windows/3/rumble",
                vec![OscArg::Int(256), OscArg::Int(0)]
            )),
            None
        );
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/ds4windows/3/rumble",
                vec![OscArg::Int(-1), OscArg::Int(0)]
            )),
            None
        );

        // /ds4windows/{slot}/press
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/ds4windows/1/press",
                vec![OscArg::Str("Cross".into()), OscArg::Int(1)]
            )),
            Some(OscControlCommand::InjectButton {
                slot: 1,
                button: GamepadButton::Cross,
                pressed: true,
            })
        );
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/ds4windows/2/press",
                vec![OscArg::Str("dpad_up".into()), OscArg::Int(0)]
            )),
            Some(OscControlCommand::InjectButton {
                slot: 2,
                button: GamepadButton::DpadUp,
                pressed: false,
            })
        );
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/ds4windows/1/press",
                vec![OscArg::Str("Cross".into()), OscArg::Int(2)]
            )),
            None
        );
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/ds4windows/1/press",
                vec![OscArg::Str("UnknownBtn".into()), OscArg::Int(1)]
            )),
            None
        );
        assert_eq!(
            parse_control_command(&OscMessage::new(
                "/ds4windows/1/press/extra",
                vec![OscArg::Str("Cross".into()), OscArg::Int(1)]
            )),
            None
        );
    }
}
