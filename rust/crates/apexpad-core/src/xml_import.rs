//! Importador seguro de perfiles XML legados `<DS4Windows>` (ApexPad C# / DS4Windows) sin crates externos.
//!
//! Aplica límite estricto de 1 MiB, bloqueo total anti-XXE (`<!DOCTYPE` / `<!ENTITY`) y validación del
//! elemento raíz `<DS4Windows>` para evitar inyecciones o consumo descontrolado de memoria.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::profile::{
    DeadZoneType, LightbarAlertMode, LightbarChargingMode, LightbarMode, OutputCurveKind,
    ProfileConfig, StickOutputMode, TouchpadMode, canonical_profile_stem,
};
use crate::state::{OutputTargetKind, RgbColor};

/// Tamaño máximo permitido para un archivo XML importado (1 MiB).
pub const MAX_XML_IMPORT_BYTES: usize = 1024 * 1024;

/// Profundidad máxima de anidamiento de etiquetas XML permitida durante el análisis.
const MAX_XML_DEPTH: usize = 64;

/// Importa un perfil `<DS4Windows>` desde texto XML en memoria validando seguridad anti-XXE y tope de tamaño.
pub fn import_ds4windows_xml_str(profile_name: &str, xml: &str) -> Result<ProfileConfig, String> {
    if xml.len() > MAX_XML_IMPORT_BYTES {
        return Err(format!(
            "El archivo XML supera el límite máximo permitido de {MAX_XML_IMPORT_BYTES} bytes"
        ));
    }

    let canonical_name = canonical_profile_stem(profile_name)
        .ok_or_else(|| "Nombre de perfil inválido para importación XML".to_string())?;

    let content = xml.strip_prefix('\u{FEFF}').unwrap_or(xml);

    if contains_ascii_case_insensitive(content, b"<!DOCTYPE") {
        return Err("XML rechazado por seguridad: contiene declaración <!DOCTYPE".to_string());
    }
    if contains_ascii_case_insensitive(content, b"<!ENTITY") {
        return Err("XML rechazado por seguridad: contiene declaración <!ENTITY".to_string());
    }

    let mut config = ProfileConfig::default_x360();
    config.name = canonical_name;

    parse_ds4windows_document(content, &mut config)?;
    config.sync_from_axes();
    Ok(config)
}

/// Lee e importa un archivo `.xml` de perfil `<DS4Windows>` desde disco con tope estricto de 1 MiB.
pub fn import_ds4windows_xml_file(path: &Path) -> Result<ProfileConfig, String> {
    let raw_stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Nombre de archivo XML inválido".to_string())?;
    let canonical_name = canonical_profile_stem(raw_stem)
        .ok_or_else(|| "El nombre del archivo XML no es un nombre de perfil válido".to_string())?;

    let file = File::open(path).map_err(|e| format!("Error abriendo archivo XML: {e}"))?;
    if let Ok(meta) = file.metadata()
        && meta.len() > MAX_XML_IMPORT_BYTES as u64
    {
        return Err(format!(
            "El archivo XML supera el límite máximo permitido de {MAX_XML_IMPORT_BYTES} bytes"
        ));
    }

    // Lectura acotada a MAX_XML_IMPORT_BYTES + 1 bytes para prevenir OOM incluso ante archivos que crecen en vuelo.
    let mut raw_bytes = Vec::new();
    file.take((MAX_XML_IMPORT_BYTES as u64) + 1)
        .read_to_end(&mut raw_bytes)
        .map_err(|e| format!("Error leyendo archivo XML: {e}"))?;
    if raw_bytes.len() > MAX_XML_IMPORT_BYTES {
        return Err(format!(
            "El archivo XML supera el límite máximo permitido de {MAX_XML_IMPORT_BYTES} bytes"
        ));
    }

    let xml_text = String::from_utf8(raw_bytes)
        .map_err(|_| "El archivo XML no contiene codificación UTF-8 válida".to_string())?;
    import_ds4windows_xml_str(&canonical_name, &xml_text)
}

/// Busca una subcadena ASCII ignorando mayúsculas/minúsculas sin asignar memoria temporal.
fn contains_ascii_case_insensitive(haystack: &str, needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Recorre de forma lineal un documento XML `<DS4Windows>` y extrae únicamente los hijos directos del nodo raíz.
fn parse_ds4windows_document(xml: &str, config: &mut ProfileConfig) -> Result<(), String> {
    let bytes = xml.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut stack: Vec<&str> = Vec::new();
    let mut root_seen = false;
    let mut root_closed = false;
    let mut child_text = String::new();

    while i < len {
        if bytes[i] == b'<' {
            // Comentario XML: <!-- ... -->
            if bytes[i..].starts_with(b"<!--") {
                let end_rel = find_subslice(&bytes[i + 4..], b"-->")
                    .ok_or_else(|| "Comentario XML sin cerrar".to_string())?;
                i = i + 4 + end_rel + 3;
                continue;
            }

            // Instrucción de procesamiento: <? ... ?>
            if bytes[i..].starts_with(b"<?") {
                let end_rel = find_subslice(&bytes[i + 2..], b"?>")
                    .ok_or_else(|| "Declaración XML <?...?> sin cerrar".to_string())?;
                i = i + 2 + end_rel + 2;
                continue;
            }

            // Sección CDATA: <![CDATA[ ... ]]>
            if bytes[i..].starts_with(b"<![CDATA[") {
                let end_rel = find_subslice(&bytes[i + 9..], b"]]>")
                    .ok_or_else(|| "Sección CDATA sin cerrar".to_string())?;
                if stack.len() == 2 {
                    child_text.push_str(&xml[i + 9..i + 9 + end_rel]);
                }
                i = i + 9 + end_rel + 3;
                continue;
            }

            // Rechaza cualquier otra declaración DTD/SGML (`<!ELEMENT`, `<!ATTLIST`, etc.).
            if bytes[i..].starts_with(b"<!") {
                return Err("XML rechazado por seguridad: declaración <! no permitida".to_string());
            }

            // Etiqueta de apertura, cierre o autocierre respetando comillas en atributos.
            let tag_end = find_tag_end(bytes, i + 1)
                .ok_or_else(|| "Etiqueta XML sin cerrar".to_string())?;
            let inside = xml[i + 1..tag_end].trim();
            i = tag_end + 1;

            if inside.is_empty() {
                return Err("Etiqueta XML vacía".to_string());
            }

            if let Some(closing_raw) = inside.strip_prefix('/') {
                let closing_name = closing_raw.trim();
                let expected = stack.pop().ok_or_else(|| {
                    format!("Etiqueta de cierre inesperada </{closing_name}>")
                })?;
                if expected != closing_name {
                    return Err(format!(
                        "Etiqueta de cierre </{closing_name}> no coincide con <{expected}>"
                    ));
                }
                if stack.len() == 1 {
                    apply_xml_field(closing_name, &child_text, config);
                    child_text.clear();
                } else if stack.is_empty() {
                    root_closed = true;
                }
                continue;
            }

            let (raw_open, self_closing) = match inside.strip_suffix('/') {
                Some(prefix) => (prefix.trim_end(), true),
                None => (inside, false),
            };
            let tag_name = extract_tag_name(raw_open)
                .ok_or_else(|| "Nombre de etiqueta XML inválido".to_string())?;

            if !root_seen {
                if tag_name != "DS4Windows" {
                    return Err(format!(
                        "Elemento raíz inesperado <{tag_name}>: se esperaba <DS4Windows>"
                    ));
                }
                root_seen = true;
                if self_closing {
                    root_closed = true;
                } else {
                    stack.push(tag_name);
                }
                continue;
            }

            if root_closed {
                return Err("XML inválido: contenido de etiquetas fuera de <DS4Windows>".to_string());
            }

            if !self_closing {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err("XML rechazado: profundidad máxima de anidamiento excedida".to_string());
                }
                if stack.len() == 1 {
                    child_text.clear();
                }
                stack.push(tag_name);
            }
        } else {
            let next_lt = bytes[i..]
                .iter()
                .position(|&b| b == b'<')
                .map_or(len, |rel| i + rel);
            let segment = &xml[i..next_lt];
            if stack.len() == 2 {
                child_text.push_str(&unescape_basic_xml_entities(segment));
            } else if (!root_seen || root_closed) && !segment.trim().is_empty() {
                return Err("XML inválido: texto inesperado fuera del elemento raíz".to_string());
            }
            i = next_lt;
        }
    }

    if !root_seen {
        return Err("XML inválido: falta el elemento raíz <DS4Windows>".to_string());
    }
    if !stack.is_empty() || !root_closed {
        return Err("XML truncado: elemento raíz <DS4Windows> sin cerrar".to_string());
    }

    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let mut idx = start;
    while idx < bytes.len() {
        let b = bytes[idx];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None => match b {
                b'"' | b'\'' => quote = Some(b),
                b'>' => return Some(idx),
                b'<' => return None,
                _ => {}
            },
        }
        idx += 1;
    }
    None
}

fn extract_tag_name(raw_open: &str) -> Option<&str> {
    let end = raw_open
        .bytes()
        .position(|b| b.is_ascii_whitespace())
        .unwrap_or(raw_open.len());
    let name = &raw_open[..end];
    if name.is_empty() {
        return None;
    }
    let first = name.as_bytes()[0];
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
    {
        return None;
    }
    Some(name)
}

fn unescape_basic_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Mapea una etiqueta hija directa de `<DS4Windows>` hacia `ProfileConfig` saneando rangos y formatos.
fn apply_xml_field(tag: &str, raw_value: &str, config: &mut ProfileConfig) {
    let val = raw_value.trim();
    if val.is_empty() {
        return;
    }

    match tag.to_ascii_lowercase().as_str() {
        "outputcontdevice" => {
            config.output_target = if val.eq_ignore_ascii_case("DS4") {
                OutputTargetKind::DualShock4
            } else {
                OutputTargetKind::Xbox360
            };
        }
        "dinputonly" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.disable_virtual_controller = flag;
            }
        }
        "lsoutputmode" => {
            if let Some(mode) = parse_stick_output_mode(val) {
                config.ls_axis.output_mode = mode;
            }
        }
        "rsoutputmode" => {
            if let Some(mode) = parse_stick_output_mode(val) {
                config.rs_axis.output_mode = mode;
            }
        }
        "lsdeadzone" => {
            if let Some(dz) = parse_scaled_percent(val) {
                config.ls_axis.deadzone = dz;
            }
        }
        "rsdeadzone" => {
            if let Some(dz) = parse_scaled_percent(val) {
                config.rs_axis.deadzone = dz;
            }
        }
        "lsantideadzone" => {
            if let Some(adz) = parse_scaled_percent(val) {
                config.ls_axis.anti_deadzone = adz;
            }
        }
        "rsantideadzone" => {
            if let Some(adz) = parse_scaled_percent(val) {
                config.rs_axis.anti_deadzone = adz;
            }
        }
        "lsmaxzone" => {
            if let Some(mz) = parse_ratio_or_percent(val, 0.05, 1.0) {
                config.ls_axis.max_zone = mz;
            }
        }
        "rsmaxzone" => {
            if let Some(mz) = parse_ratio_or_percent(val, 0.05, 1.0) {
                config.rs_axis.max_zone = mz;
            }
        }
        "lsmaxoutput" => {
            if let Some(mo) = parse_ratio_or_percent(val, 0.0, 1.0) {
                config.ls_axis.max_output = mo;
            }
        }
        "rsmaxoutput" => {
            if let Some(mo) = parse_ratio_or_percent(val, 0.0, 1.0) {
                config.rs_axis.max_output = mo;
            }
        }
        "lsmaxoutputforce" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.ls_axis.max_output_force = flag;
            }
        }
        "rsmaxoutputforce" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.rs_axis.max_output_force = flag;
            }
        }
        "lsdeadzonetype" => {
            if let Some(dt) = parse_deadzone_type(val) {
                config.ls_axis.deadzone_type = dt;
            }
        }
        "rsdeadzonetype" => {
            if let Some(dt) = parse_deadzone_type(val) {
                config.rs_axis.deadzone_type = dt;
            }
        }
        "lsoutputcurvename" | "lsoutputcurvemode" => {
            if let Some(curve) = parse_output_curve(val) {
                config.ls_axis.output_curve = curve;
            }
        }
        "rsoutputcurvename" | "rsoutputcurvemode" => {
            if let Some(curve) = parse_output_curve(val) {
                config.rs_axis.output_curve = curve;
            }
        }
        "lsrotation" => {
            if let Some(deg) = parse_rotation_deg(val) {
                config.ls_axis.rotation_deg = deg;
            }
        }
        "rsrotation" => {
            if let Some(deg) = parse_rotation_deg(val) {
                config.rs_axis.rotation_deg = deg;
            }
        }
        "lssquarestick" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.ls_axis.square_stick = flag;
            }
        }
        "rssquarestick" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.rs_axis.square_stick = flag;
            }
        }
        "squarestickroundness" | "lssquarestickroundness" => {
            if let Some(r) = parse_finite_clamped(val, 0.0, 1000.0) {
                config.ls_axis.square_stick_roundness = r;
            }
        }
        "squarerstickroundness" | "rssquarestickroundness" => {
            if let Some(r) = parse_finite_clamped(val, 0.0, 1000.0) {
                config.rs_axis.square_stick_roundness = r;
            }
        }
        "lssens" => {
            if let Some(s) = parse_finite_clamped(val, 0.1, 5.0) {
                config.ls_axis.sensitivity = s;
            }
        }
        "rssens" => {
            if let Some(s) = parse_finite_clamped(val, 0.1, 5.0) {
                config.rs_axis.sensitivity = s;
            }
        }
        "l2sens" => {
            if let Some(s) = parse_finite_clamped(val, 0.1, 5.0) {
                config.l2_axis.sensitivity = s;
            }
        }
        "r2sens" => {
            if let Some(s) = parse_finite_clamped(val, 0.1, 5.0) {
                config.r2_axis.sensitivity = s;
            }
        }
        "sensitivity" => {
            let mut parts = val.split('|');
            if let Some(ls) = parts.next().and_then(|p| parse_finite_clamped(p.trim(), 0.1, 5.0)) {
                config.ls_axis.sensitivity = ls;
            }
            if let Some(rs) = parts.next().and_then(|p| parse_finite_clamped(p.trim(), 0.1, 5.0)) {
                config.rs_axis.sensitivity = rs;
            }
            if let Some(l2) = parts.next().and_then(|p| parse_finite_clamped(p.trim(), 0.1, 5.0)) {
                config.l2_axis.sensitivity = l2;
            }
            if let Some(r2) = parts.next().and_then(|p| parse_finite_clamped(p.trim(), 0.1, 5.0)) {
                config.r2_axis.sensitivity = r2;
            }
        }
        "lsvertscale" | "lsverticalscale" => {
            if let Some(vs) = parse_vertical_scale(val) {
                config.ls_axis.vertical_scale = vs;
            }
        }
        "rsvertscale" | "rsverticalscale" => {
            if let Some(vs) = parse_vertical_scale(val) {
                config.rs_axis.vertical_scale = vs;
            }
        }
        "lsfuzz" => {
            if let Ok(fuzz) = val.parse::<i32>() {
                config.ls_axis.fuzz = fuzz.clamp(0, 100) as u8;
            }
        }
        "rsfuzz" => {
            if let Ok(fuzz) = val.parse::<i32>() {
                config.rs_axis.fuzz = fuzz.clamp(0, 100) as u8;
            }
        }
        "lsantisnapback" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.ls_axis.anti_snapback = flag;
            }
        }
        "rsantisnapback" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.rs_axis.anti_snapback = flag;
            }
        }
        "lsantisnapbackdelta" => {
            if let Some(d) = parse_finite_clamped(val, 1.0, 255.0) {
                config.ls_axis.anti_snapback_delta = d;
            }
        }
        "rsantisnapbackdelta" => {
            if let Some(d) = parse_finite_clamped(val, 1.0, 255.0) {
                config.rs_axis.anti_snapback_delta = d;
            }
        }
        "lsantisnapbacktimeout" => {
            if let Ok(t) = val.parse::<i32>() {
                config.ls_axis.anti_snapback_timeout_ms = t.clamp(1, 5000) as u16;
            }
        }
        "rsantisnapbacktimeout" => {
            if let Ok(t) = val.parse::<i32>() {
                config.rs_axis.anti_snapback_timeout_ms = t.clamp(1, 5000) as u16;
            }
        }
        "lefttriggermiddle" => {
            if let Ok(raw_dz) = val.parse::<i32>() {
                config.l2_axis.deadzone = (raw_dz.clamp(0, 255) as f32 / 255.0).clamp(0.0, 0.95);
            }
        }
        "righttriggermiddle" => {
            if let Ok(raw_dz) = val.parse::<i32>() {
                config.r2_axis.deadzone = (raw_dz.clamp(0, 255) as f32 / 255.0).clamp(0.0, 0.95);
            }
        }
        "l2deadzone" => {
            if let Some(dz) = parse_ratio_or_percent(val, 0.0, 0.95) {
                config.l2_axis.deadzone = dz;
            }
        }
        "r2deadzone" => {
            if let Some(dz) = parse_ratio_or_percent(val, 0.0, 0.95) {
                config.r2_axis.deadzone = dz;
            }
        }
        "l2antideadzone" => {
            if let Some(adz) = parse_scaled_percent(val) {
                config.l2_axis.anti_deadzone = adz;
            }
        }
        "r2antideadzone" => {
            if let Some(adz) = parse_scaled_percent(val) {
                config.r2_axis.anti_deadzone = adz;
            }
        }
        "l2maxzone" => {
            if let Some(mz) = parse_ratio_or_percent(val, 0.05, 1.0) {
                config.l2_axis.max_zone = mz;
            }
        }
        "r2maxzone" => {
            if let Some(mz) = parse_ratio_or_percent(val, 0.05, 1.0) {
                config.r2_axis.max_zone = mz;
            }
        }
        "l2maxoutput" => {
            if let Some(mo) = parse_ratio_or_percent(val, 0.0, 1.0) {
                config.l2_axis.max_output = mo;
            }
        }
        "r2maxoutput" => {
            if let Some(mo) = parse_ratio_or_percent(val, 0.0, 1.0) {
                config.r2_axis.max_output = mo;
            }
        }
        "l2outputcurvename" | "l2outputcurvemode" => {
            if let Some(curve) = parse_output_curve(val) {
                config.l2_axis.output_curve = curve;
            }
        }
        "r2outputcurvename" | "r2outputcurvemode" => {
            if let Some(curve) = parse_output_curve(val) {
                config.r2_axis.output_curve = curve;
            }
        }
        "l2hairtrigger" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.l2_axis.hair_trigger = flag;
            }
        }
        "r2hairtrigger" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.r2_axis.hair_trigger = flag;
            }
        }
        "btpollrate" => {
            if let Ok(rate) = val.parse::<i32>() {
                config.bt_poll_rate = rate.clamp(0, 4) as u8;
            }
        }
        "color" => {
            if let Some(rgb) = parse_rgb_csv(val) {
                config.lightbar_color = rgb;
            }
        }
        "lowcolor" => {
            if let Some(rgb) = parse_rgb_csv(val) {
                config.low_battery_color = rgb;
            }
        }
        "flashcolor" => {
            if let Some(rgb) = parse_rgb_csv(val) {
                config.flash_color = rgb;
            }
        }
        "lightbarmode" => {
            config.lightbar_mode = if val.eq_ignore_ascii_case("Passthru") {
                LightbarMode::Passthru
            } else {
                LightbarMode::Normal
            };
        }
        "ledasbatteryindicator" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.led_as_battery = flag;
            }
        }
        "flashat" | "flashbatteryat" => {
            if let Ok(pct) = val.parse::<i32>() {
                config.flash_at_battery = pct.clamp(0, 100) as u8;
            }
        }
        "touchpadoutputmode" => {
            config.touchpad_mode = if val.eq_ignore_ascii_case("Mouse") {
                TouchpadMode::Mouse
            } else if val.eq_ignore_ascii_case("Passthru") {
                TouchpadMode::Passthru
            } else {
                TouchpadMode::Controls
            };
        }
        "rumbleboost" => {
            if let Ok(boost) = val.parse::<i32>() {
                config.rumble_strength_pct = boost.clamp(0, 100) as u8;
            }
        }
        "buttondebouncems" | "debouncingms" => {
            if let Ok(ms) = val.parse::<i32>() {
                config.button_debounce_ms = ms.clamp(0, 1000) as u16;
            }
        }
        "touchpadjittercompensation" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.touchpad_jitter_compensation = flag;
            }
        }
        "trackballmode" => {
            if let Some(flag) = parse_xml_bool(val) {
                config.touchpad_trackball = flag;
            }
        }
        "trackballfriction" => {
            if let Ok(friction) = val.parse::<i32>() {
                config.touchpad_trackball_friction = friction.clamp(1, 20) as u16;
            }
        }
        "gyromousesensitivity" => {
            if let Some(sens) = parse_gyro_sensitivity(val) {
                config.gyro_sensitivity = sens;
            }
        }
        "idledisconnecttimeout" => {
            if let Ok(secs) = val.parse::<i32>() {
                if secs <= 0 {
                    config.idle_disconnect_enabled = false;
                } else {
                    config.idle_disconnect_enabled = true;
                    config.idle_disconnect_mins = (secs / 60).clamp(1, 60) as u16;
                }
            }
        }
        "lightbarchargingmode" | "chargingtype" => {
            if let Some(mode) = parse_lightbar_charging_mode(val) {
                config.lightbar_charging_mode = mode;
            }
        }
        "flashtype" | "lightbaralertmode" => {
            if let Some(mode) = parse_lightbar_alert_mode(val) {
                config.lightbar_alert_mode = mode;
            }
        }
        "rainbow" | "lightbarcyclesec" => {
            if let Ok(secs) = val.parse::<i32>() {
                config.lightbar_cycle_sec = secs.clamp(0, 60) as u16;
            }
        }
        "lscustomcurve" => {
            config.ls_axis.custom_bezier = val.to_string();
        }
        "rscustomcurve" => {
            config.rs_axis.custom_bezier = val.to_string();
        }
        "l2customcurve" => {
            config.l2_axis.custom_bezier = val.to_string();
        }
        "r2customcurve" => {
            config.r2_axis.custom_bezier = val.to_string();
        }
        _ => {}
    }
}

fn parse_scaled_percent(raw: &str) -> Option<f32> {
    let parsed = raw.parse::<f32>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    Some((parsed.clamp(0.0, 100.0) / 100.0).clamp(0.0, 0.95))
}

fn parse_ratio_or_percent(raw: &str, min: f32, max: f32) -> Option<f32> {
    let parsed = raw.parse::<f32>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    let norm = if parsed > 1.0 {
        parsed / 100.0
    } else {
        parsed
    };
    Some(norm.clamp(min, max))
}

fn parse_vertical_scale(raw: &str) -> Option<f32> {
    let parsed = raw.parse::<f32>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    let norm = if parsed > 4.0 {
        parsed / 100.0
    } else {
        parsed
    };
    Some(norm.clamp(0.0, 4.0))
}

fn parse_finite_clamped(raw: &str, min: f32, max: f32) -> Option<f32> {
    let parsed = raw.parse::<f32>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    Some(parsed.clamp(min, max))
}

fn parse_rotation_deg(raw: &str) -> Option<i16> {
    let parsed = raw.parse::<f32>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    Some(parsed.round().clamp(-180.0, 180.0) as i16)
}

fn parse_stick_output_mode(raw: &str) -> Option<StickOutputMode> {
    if raw.eq_ignore_ascii_case("None") {
        Some(StickOutputMode::None)
    } else if raw.eq_ignore_ascii_case("FlickStick") {
        Some(StickOutputMode::FlickStick)
    } else if raw.eq_ignore_ascii_case("Controls") {
        Some(StickOutputMode::Controls)
    } else {
        None
    }
}

fn parse_deadzone_type(raw: &str) -> Option<DeadZoneType> {
    if raw.eq_ignore_ascii_case("Axial") {
        Some(DeadZoneType::Axial)
    } else if raw.eq_ignore_ascii_case("Radial") {
        Some(DeadZoneType::Radial)
    } else {
        None
    }
}

fn parse_output_curve(raw: &str) -> Option<OutputCurveKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "linear" | "lineal" => Some(OutputCurveKind::Linear),
        "enhanced-precision"
        | "enhancedprecision"
        | "enhanced precision"
        | "precisión mejorada"
        | "precision mejorada" => Some(OutputCurveKind::EnhancedPrecision),
        "quadratic" | "cuadrática" | "cuadratica" => Some(OutputCurveKind::Quadratic),
        "cubic" | "cúbica" | "cubica" => Some(OutputCurveKind::Cubic),
        "easeout-quad"
        | "easeoutquad"
        | "easeout quad"
        | "suavizado cuadrático"
        | "suavizado cuadratico" => Some(OutputCurveKind::EaseoutQuad),
        "easeout-cubic"
        | "easeoutcubic"
        | "easeout cubic"
        | "suavizado cúbico"
        | "suavizado cubico" => Some(OutputCurveKind::EaseoutCubic),
        "custom" | "custombezier" | "custom-bezier" | "custom bezier" | "personalizada" => {
            Some(OutputCurveKind::CustomBezier)
        }
        _ => None,
    }
}

fn parse_gyro_sensitivity(raw: &str) -> Option<f32> {
    let parsed = raw.parse::<f32>().ok()?;
    if !parsed.is_finite() || parsed <= 0.0 {
        return None;
    }
    let norm = if parsed > 10.0 {
        parsed / 100.0
    } else {
        parsed
    };
    Some(norm.clamp(0.1, 10.0))
}

fn parse_lightbar_charging_mode(raw: &str) -> Option<LightbarChargingMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "normal" => Some(LightbarChargingMode::Normal),
        "1" | "pulse" | "fade" | "pulso" => Some(LightbarChargingMode::Pulse),
        "2" | "rainbow" | "arcoiris" | "arcoíris" => Some(LightbarChargingMode::Rainbow),
        "3" | "battery" | "color" | "bateria" | "batería" => Some(LightbarChargingMode::Battery),
        _ => None,
    }
}

fn parse_lightbar_alert_mode(raw: &str) -> Option<LightbarAlertMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "pulse" | "pulso" => Some(LightbarAlertMode::Pulse),
        "1" | "flash" | "parpadear" => Some(LightbarAlertMode::Flash),
        _ => None,
    }
}

fn parse_rgb_csv(raw: &str) -> Option<RgbColor> {
    let mut parts = raw.split(',');
    let r = parts.next()?.trim().parse::<u8>().ok()?;
    let g = parts.next()?.trim().parse::<u8>().ok()?;
    let b = parts.next()?.trim().parse::<u8>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(RgbColor::new(r, g, b))
}

fn parse_xml_bool(raw: &str) -> Option<bool> {
    if raw.eq_ignore_ascii_case("true") || raw == "1" {
        Some(true)
    } else if raw.eq_ignore_ascii_case("false") || raw == "0" {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn imports_real_ds4windows_xml_profile_faithfully() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<!-- DS4Windows Configuration Data -->
<DS4Windows app_version="1.0.1" config_version="5">
  <Color>0,0,255</Color>
  <RumbleBoost>140</RumbleBoost>
  <ledAsBatteryIndicator>False</ledAsBatteryIndicator>
  <flashBatteryAt>15</flashBatteryAt>
  <LowColor>255,32,16</LowColor>
  <LSDeadZone>10</LSDeadZone>
  <RSDeadZone>12</RSDeadZone>
  <LSAntiDeadZone>20</LSAntiDeadZone>
  <RSAntiDeadZone>25</RSAntiDeadZone>
  <LSAxialDeadOptions>
    <DeadZoneX>99</DeadZoneX>
    <Color>1,2,3</Color>
  </LSAxialDeadOptions>
  <TouchpadOutputMode>Mouse</TouchpadOutputMode>
  <BTPollRate>2</BTPollRate>
  <OutputContDevice>DS4</OutputContDevice>
  <Control />
  <ShiftControl />
</DS4Windows>"#;

        let prof = import_ds4windows_xml_str("Importado", xml).expect("valid DS4Windows XML");
        assert_eq!(prof.name, "Importado");
        assert_eq!(prof.output_target, OutputTargetKind::DualShock4);
        assert!((prof.left_stick_deadzone - 0.10).abs() < 1e-6);
        assert!((prof.right_stick_deadzone - 0.12).abs() < 1e-6);
        assert!((prof.left_stick_anti_deadzone - 0.20).abs() < 1e-6);
        assert!((prof.right_stick_anti_deadzone - 0.25).abs() < 1e-6);
        assert_eq!(prof.bt_poll_rate, 2);
        assert_eq!(prof.lightbar_color, RgbColor::new(0, 0, 255));
        assert_eq!(prof.low_battery_color, RgbColor::new(255, 32, 16));
        assert!(!prof.led_as_battery);
        assert_eq!(prof.flash_at_battery, 15);
        assert!(prof.touchpad_as_mouse);
        assert_eq!(prof.rumble_strength_pct, 100); // clamped a 0..=100

        // También acepta alias PascalCase `LedAsBatteryIndicator`, `FlashAt` y target por defecto Xbox360.
        let xml_x360 = r#"<DS4Windows>
            <OutputContDevice>X360</OutputContDevice>
            <LedAsBatteryIndicator>True</LedAsBatteryIndicator>
            <FlashAt>30</FlashAt>
            <BTPollRate>0</BTPollRate>
            <TouchpadOutputMode>Controls</TouchpadOutputMode>
            <RumbleBoost>65</RumbleBoost>
        </DS4Windows>"#;
        let p2 = import_ds4windows_xml_str("X360Perfil", xml_x360).expect("valid X360 XML");
        assert_eq!(p2.output_target, OutputTargetKind::Xbox360);
        assert!(p2.led_as_battery);
        assert_eq!(p2.flash_at_battery, 30);
        assert_eq!(p2.bt_poll_rate, 0);
        assert!(!p2.touchpad_as_mouse);
        assert_eq!(p2.rumble_strength_pct, 65);
    }

    #[test]
    fn rejects_xxe_doctype_entity_and_invalid_root() {
        let xxe_doctype = r#"<?xml version="1.0"?>
<!DOCTYPE foo [ <!ENTITY xxe SYSTEM "file:///C:/Windows/win.ini"> ]>
<DS4Windows><Color>&xxe;</Color></DS4Windows>"#;
        assert!(import_ds4windows_xml_str("Bad", xxe_doctype).is_err());

        let xxe_lower = "<!doctype ds4><DS4Windows></DS4Windows>";
        assert!(import_ds4windows_xml_str("Bad", xxe_lower).is_err());

        let xxe_entity_only = "<!ENTITY secret 'abc'><DS4Windows></DS4Windows>";
        assert!(import_ds4windows_xml_str("Bad", xxe_entity_only).is_err());

        let wrong_root = "<Profile><Color>0,0,255</Color></Profile>";
        assert!(import_ds4windows_xml_str("Bad", wrong_root).is_err());

        let unclosed_root = "<DS4Windows><Color>0,0,255</Color>";
        assert!(import_ds4windows_xml_str("Bad", unclosed_root).is_err());
    }

    #[test]
    fn rejects_xml_larger_than_one_mib_in_memory_and_from_file() {
        let oversized = format!(
            "<DS4Windows><Pad>{}</Pad></DS4Windows>",
            "A".repeat(MAX_XML_IMPORT_BYTES)
        );
        assert!(oversized.len() > MAX_XML_IMPORT_BYTES);
        assert!(import_ds4windows_xml_str("Huge", &oversized).is_err());

        let dir = std::env::temp_dir().join(format!("apexpad_xml_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");

        let big_path = dir.join("HugeFile.xml");
        fs::write(&big_path, oversized.as_bytes()).expect("write big xml");
        assert!(import_ds4windows_xml_file(&big_path).is_err());

        let valid_path = dir.join("ShooterDS4.xml");
        let valid_xml = "\u{FEFF}<DS4Windows><OutputContDevice>DS4</OutputContDevice><LSDeadZone>10</LSDeadZone><Color>0,0,255</Color></DS4Windows>";
        fs::write(&valid_path, valid_xml.as_bytes()).expect("write valid xml");
        let imported = import_ds4windows_xml_file(&valid_path).expect("import valid file");
        assert_eq!(imported.name, "ShooterDS4");
        assert_eq!(imported.output_target, OutputTargetKind::DualShock4);
        assert!((imported.left_stick_deadzone - 0.10).abs() < 1e-6);
        assert_eq!(imported.lightbar_color, RgbColor::new(0, 0, 255));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn imports_full_axis_config_curves_triggers_touchpad_and_lightbar_mode() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<DS4Windows app_version="1.0.1" config_version="5">
  <LightbarMode>Passthru</LightbarMode>
  <FlashColor>255,200,0</FlashColor>
  <TouchpadOutputMode>Passthru</TouchpadOutputMode>
  <LSDeadZone>9</LSDeadZone>
  <RSDeadZone>7</RSDeadZone>
  <LSAntiDeadZone>15</LSAntiDeadZone>
  <RSAntiDeadZone>12</RSAntiDeadZone>
  <LSDeadZoneType>Axial</LSDeadZoneType>
  <RSDeadZoneType>Radial</RSDeadZoneType>
  <LSMaxZone>85</LSMaxZone>
  <RSMaxZone>90</RSMaxZone>
  <LSMaxOutput>95</LSMaxOutput>
  <RSMaxOutput>80</RSMaxOutput>
  <LSMaxOutputForce>True</LSMaxOutputForce>
  <LSOutputCurveName>enhanced-precision</LSOutputCurveName>
  <RSOutputCurveName>EaseoutCubic</RSOutputCurveName>
  <LSRotation>-45</LSRotation>
  <RSRotation>90</RSRotation>
  <LSSquareStick>True</LSSquareStick>
  <RSSquareStick>False</RSSquareStick>
  <SquareStickRoundness>7.5</SquareStickRoundness>
  <LSSens>1.4</LSSens>
  <RSSens>0.85</RSSens>
  <LSVertScale>120</LSVertScale>
  <RSVertScale>0.75</RSVertScale>
  <LSFuzz>4</LSFuzz>
  <RSAntiSnapback>True</RSAntiSnapback>
  <RSAntiSnapbackDelta>140</RSAntiSnapbackDelta>
  <RSAntiSnapbackTimeout>60</RSAntiSnapbackTimeout>
  <LeftTriggerMiddle>15</LeftTriggerMiddle>
  <RightTriggerMiddle>10</RightTriggerMiddle>
  <L2MaxZone>80</L2MaxZone>
  <R2MaxOutput>90</R2MaxOutput>
  <L2OutputCurveMode>quadratic</L2OutputCurveMode>
  <R2OutputCurveName>easeout-quad</R2OutputCurveName>
</DS4Windows>"#;

        let prof = import_ds4windows_xml_str("FullAxes", xml).expect("import full axis xml");
        assert_eq!(prof.lightbar_mode, LightbarMode::Passthru);
        assert_eq!(prof.flash_color, RgbColor::new(255, 200, 0));
        assert_eq!(prof.touchpad_mode, TouchpadMode::Passthru);
        assert!(!prof.touchpad_as_mouse);

        assert_eq!(prof.ls_axis.deadzone_type, DeadZoneType::Axial);
        assert_eq!(prof.rs_axis.deadzone_type, DeadZoneType::Radial);
        assert!((prof.ls_axis.deadzone - 0.09).abs() < 1e-6);
        assert!((prof.left_stick_deadzone - 0.09).abs() < 1e-6);
        assert!((prof.rs_axis.deadzone - 0.07).abs() < 1e-6);
        assert!((prof.right_stick_deadzone - 0.07).abs() < 1e-6);
        assert!((prof.ls_axis.anti_deadzone - 0.15).abs() < 1e-6);
        assert!((prof.left_stick_anti_deadzone - 0.15).abs() < 1e-6);
        assert!((prof.ls_axis.max_zone - 0.85).abs() < 1e-6);
        assert!((prof.rs_axis.max_zone - 0.90).abs() < 1e-6);
        assert!((prof.ls_axis.max_output - 0.95).abs() < 1e-6);
        assert!((prof.rs_axis.max_output - 0.80).abs() < 1e-6);
        assert!(prof.ls_axis.max_output_force);
        assert_eq!(prof.ls_axis.output_curve, OutputCurveKind::EnhancedPrecision);
        assert_eq!(prof.rs_axis.output_curve, OutputCurveKind::EaseoutCubic);
        assert_eq!(prof.ls_axis.rotation_deg, -45);
        assert_eq!(prof.rs_axis.rotation_deg, 90);
        assert!(prof.ls_axis.square_stick);
        assert!(!prof.rs_axis.square_stick);
        assert!((prof.ls_axis.square_stick_roundness - 7.5).abs() < 1e-6);
        assert!((prof.ls_axis.sensitivity - 1.4).abs() < 1e-6);
        assert!((prof.rs_axis.sensitivity - 0.85).abs() < 1e-6);
        assert!((prof.ls_axis.vertical_scale - 1.2).abs() < 1e-6);
        assert!((prof.rs_axis.vertical_scale - 0.75).abs() < 1e-6);
        assert_eq!(prof.ls_axis.fuzz, 4);
        assert!(prof.rs_axis.anti_snapback);
        assert!((prof.rs_axis.anti_snapback_delta - 140.0).abs() < 1e-6);
        assert_eq!(prof.rs_axis.anti_snapback_timeout_ms, 60);

        assert!((prof.l2_axis.deadzone - (15.0 / 255.0)).abs() < 1e-5);
        assert_eq!(prof.trigger_deadzone, 15);
        assert!((prof.r2_axis.deadzone - (10.0 / 255.0)).abs() < 1e-5);
        assert!((prof.l2_axis.max_zone - 0.80).abs() < 1e-6);
        assert!((prof.r2_axis.max_output - 0.90).abs() < 1e-6);
        assert_eq!(prof.l2_axis.output_curve, OutputCurveKind::Quadratic);
        assert_eq!(prof.r2_axis.output_curve, OutputCurveKind::EaseoutQuad);
    }

    #[test]
    fn imports_extended_debounce_touchpad_gyro_idle_and_charging_xml_fields() {
        let xml = r#"<DS4Windows>
            <ButtonDebounceMs>18</ButtonDebounceMs>
            <RumbleBoost>75</RumbleBoost>
            <TouchpadJitterCompensation>False</TouchpadJitterCompensation>
            <TrackballMode>True</TrackballMode>
            <GyroMouseSensitivity>150</GyroMouseSensitivity>
            <IdleDisconnectTimeout>300</IdleDisconnectTimeout>
            <LightbarChargingMode>Rainbow</LightbarChargingMode>
            <LSOutputCurveName>Custom</LSOutputCurveName>
            <LSCustomCurve>0.0,0.0, 0.2,0.7, 0.8,0.3, 1.0,1.0</LSCustomCurve>
        </DS4Windows>"#;

        let prof = import_ds4windows_xml_str("ExtendedXml", xml).expect("import extended xml");
        assert_eq!(prof.button_debounce_ms, 18);
        assert_eq!(prof.rumble_strength_pct, 75);
        assert!(!prof.touchpad_jitter_compensation);
        assert!(prof.touchpad_trackball);
        assert!((prof.gyro_sensitivity - 1.5).abs() < 1e-6);
        assert!(prof.idle_disconnect_enabled);
        assert_eq!(prof.idle_disconnect_mins, 5);
        assert_eq!(prof.lightbar_charging_mode, LightbarChargingMode::Rainbow);
        assert_eq!(prof.ls_axis.output_curve, OutputCurveKind::CustomBezier);
        assert_eq!(
            prof.ls_axis.custom_bezier,
            "0.0,0.0, 0.2,0.7, 0.8,0.3, 1.0,1.0"
        );

        // Verifica alias C# clásicos (`DebouncingMs`, `ChargingType`, `IdleDisconnectTimeout=0`).
        let xml_legacy = r#"<DS4Windows>
            <DebouncingMs>30</DebouncingMs>
            <ChargingType>1</ChargingType>
            <IdleDisconnectTimeout>0</IdleDisconnectTimeout>
            <GyroMouseSensitivity>2.2</GyroMouseSensitivity>
        </DS4Windows>"#;
        let p2 = import_ds4windows_xml_str("LegacyAliases", xml_legacy).expect("import legacy xml");
        assert_eq!(p2.button_debounce_ms, 30);
        assert_eq!(p2.lightbar_charging_mode, LightbarChargingMode::Pulse);
        assert!(!p2.idle_disconnect_enabled);
        assert!((p2.gyro_sensitivity - 2.2).abs() < 1e-6);
    }
}
