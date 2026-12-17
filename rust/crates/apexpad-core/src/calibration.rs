//! Calibración de hardware por dirección MAC (`calibrations.toml`), overrides de debounce por botón
//! y analizadores puros en tiempo real para `Controller Readings` (barrido circular, gatillos, snapback y rebotes).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::ipc::is_button_pressed_in_mask;
use crate::remap::GamepadButton;

/// Límite máximo permitido (en milisegundos) para el override de debounce individual por botón.
pub const MAX_BUTTON_DEBOUNCE_OVERRIDE_MS: u16 = 200;

/// Número de sectores angulares de 10° usados para medir cobertura y circularidad del stick.
const STICK_SWEEP_SECTORS: usize = 36;

/// Radio mínimo en cuentas brutas respecto al centro calibrado para contabilizar un sector como cubierto.
const STICK_SWEEP_MIN_RADIUS: f32 = 24.0;

/// Umbral estricto (en milisegundos) por debajo del cual una repulsación tras soltar se clasifica como rebote.
const BUTTON_BOUNCE_THRESHOLD_MS: u64 = 35;

/// Radio mínimo desde `(128, 128)` para armar la detección de snapback al soltar el stick.
const SNAPBACK_ARM_RADIUS: f32 = 64.0;

/// Deflexión mínima al lado opuesto del centro para clasificar un rebote real frente a ruido en reposo.
const SNAPBACK_REBOUND_MIN_RADIUS: f32 = 12.0;

/// Ventana temporal máxima (en milisegundos) desde el pico de deflexión hasta el rebote opuesto.
const SNAPBACK_MAX_WINDOW_MS: u64 = 150;

/// Radio de tolerancia alrededor de `(128, 128)` para comprobar que el rebote atraviesa el centro.
const SNAPBACK_CENTER_PASS_RADIUS: f32 = 18.0;

#[inline]
fn sanitize_center(center: f32) -> f32 {
    if center.is_finite() {
        center.clamp(32.0, 224.0)
    } else {
        128.0
    }
}

#[inline]
fn calibrate_stick_axis(raw: u8, center: f32, min_val: u8, max_val: u8) -> u8 {
    let c = sanitize_center(center);
    let delta = f32::from(raw) - c;
    if delta.abs() < 1e-6 {
        return 128;
    }

    let norm = if delta > 0.0 {
        let pos_span = (f32::from(max_val) - c).max(16.0);
        (delta / pos_span).clamp(0.0, 1.0)
    } else {
        let neg_span = (c - f32::from(min_val)).max(16.0);
        (delta / neg_span).clamp(-1.0, 0.0)
    };

    let out = if norm >= 0.0 {
        128.0 + norm * 127.0
    } else {
        128.0 + norm * 128.0
    };
    out.round().clamp(0.0, 255.0) as u8
}

#[inline]
const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[inline]
fn segment_passes_near_center(ax: f32, ay: f32, bx: f32, by: f32, radius: f32) -> bool {
    let dx = bx - ax;
    let dy = by - ay;
    let dist_sq = dx * dx + dy * dy;
    if dist_sq <= 1e-6 {
        return false;
    }
    let t = (((128.0 - ax) * dx + (128.0 - ay) * dy) / dist_sq).clamp(0.0, 1.0);
    let cx = ax + t * dx;
    let cy = ay + t * dy;
    let center_dist_sq = (128.0 - cx) * (128.0 - cx) + (128.0 - cy) * (128.0 - cy);
    center_dist_sq <= radius * radius
}

/// Calibración de centro y límites mecánicos para un stick analógico (`LS` o `RS`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StickCalibration {
    pub enabled: bool,
    pub center_x: f32,
    pub center_y: f32,
    pub min_x: u8,
    pub max_x: u8,
    pub min_y: u8,
    pub max_y: u8,
    pub circularity_error_pct: f32,
}

impl Default for StickCalibration {
    fn default() -> Self {
        Self {
            enabled: false,
            center_x: 128.0,
            center_y: 128.0,
            min_x: 0,
            max_x: 255,
            min_y: 0,
            max_y: 255,
            circularity_error_pct: 0.0,
        }
    }
}

impl StickCalibration {
    /// Aplica corrección de centro y semirrangos asimétricos devolviendo `(128, 128)` exacto en reposo calibrado.
    #[inline]
    pub fn apply(&self, raw_x: u8, raw_y: u8) -> (u8, u8) {
        if !self.enabled {
            return (raw_x, raw_y);
        }
        (
            calibrate_stick_axis(raw_x, self.center_x, self.min_x, self.max_x),
            calibrate_stick_axis(raw_y, self.center_y, self.min_y, self.max_y),
        )
    }
}

/// Calibración de reposo y recorrido máximo para un gatillo analógico (`L2` o `R2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TriggerCalibration {
    pub enabled: bool,
    pub rest_min: u8,
    pub full_max: u8,
}

impl Default for TriggerCalibration {
    fn default() -> Self {
        Self {
            enabled: false,
            rest_min: 0,
            full_max: 255,
        }
    }
}

impl TriggerCalibration {
    /// Reajusta el recorrido crudo del gatillo a `0..=255` respetando `rest_min` y `full_max` con tramo mínimo `16`.
    #[inline]
    pub fn apply(&self, raw: u8) -> u8 {
        if !self.enabled {
            return raw;
        }
        if raw <= self.rest_min {
            return 0;
        }
        if raw >= self.full_max {
            return 255;
        }
        let span = (f32::from(self.full_max) - f32::from(self.rest_min)).max(16.0);
        let norm = ((f32::from(raw) - f32::from(self.rest_min)) / span).clamp(0.0, 1.0);
        (norm * 255.0).round().clamp(0.0, 255.0) as u8
    }
}

/// Devuelve la clave canónica de almacenamiento en TOML/JSON para cada `GamepadButton`.
#[inline]
pub const fn button_storage_key(btn: GamepadButton) -> &'static str {
    match btn {
        GamepadButton::Cross => "Cross",
        GamepadButton::Circle => "Circle",
        GamepadButton::Square => "Square",
        GamepadButton::Triangle => "Triangle",
        GamepadButton::L1 => "L1",
        GamepadButton::R1 => "R1",
        GamepadButton::L2Btn => "L2Btn",
        GamepadButton::R2Btn => "R2Btn",
        GamepadButton::Share => "Share",
        GamepadButton::Options => "Options",
        GamepadButton::L3 => "L3",
        GamepadButton::R3 => "R3",
        GamepadButton::Ps => "Ps",
        GamepadButton::TouchButton => "TouchButton",
        GamepadButton::DpadUp => "DpadUp",
        GamepadButton::DpadDown => "DpadDown",
        GamepadButton::DpadLeft => "DpadLeft",
        GamepadButton::DpadRight => "DpadRight",
    }
}

/// Calibración de hardware completa asociada a un mando físico (sticks, gatillos y debounce por botón).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ControllerCalibration {
    pub ls: StickCalibration,
    pub rs: StickCalibration,
    pub l2: TriggerCalibration,
    pub r2: TriggerCalibration,
    pub button_debounce_overrides: BTreeMap<String, u16>,
}

impl ControllerCalibration {
    /// Convierte el mapa de overrides por botón a un arreglo fijo en el orden exacto de `GamepadButton::ALL` (zero-alloc en ruta caliente).
    pub fn to_debounce_override_array(&self) -> [Option<u16>; 18] {
        let mut out = [None; 18];
        for (key, &ms) in &self.button_debounce_overrides {
            if let Some(btn) = GamepadButton::from_name(key) {
                out[btn.index()] = Some(ms.min(MAX_BUTTON_DEBOUNCE_OVERRIDE_MS));
            }
        }
        // Prioriza claves canónicas si el archivo fue editado manualmente con alias duplicados.
        for btn in GamepadButton::ALL {
            if let Some(&ms) = self.button_debounce_overrides.get(button_storage_key(btn)) {
                out[btn.index()] = Some(ms.min(MAX_BUTTON_DEBOUNCE_OVERRIDE_MS));
            }
        }
        out
    }

    /// Asigna o elimina el override de debounce (`0..=200` ms) para un botón concreto; `Some(0)` fuerza respuesta instantánea.
    pub fn set_button_debounce_override(&mut self, btn: GamepadButton, ms: Option<u16>) {
        self.button_debounce_overrides
            .retain(|k, _| GamepadButton::from_name(k) != Some(btn));
        if let Some(val) = ms {
            self.button_debounce_overrides.insert(
                button_storage_key(btn).to_string(),
                val.min(MAX_BUTTON_DEBOUNCE_OVERRIDE_MS),
            );
        }
    }

    /// Consulta el override de debounce (`0..=200` ms) configurado para un botón, o `None` si hereda el valor global del perfil.
    pub fn button_debounce_override(&self, btn: GamepadButton) -> Option<u16> {
        if let Some(&ms) = self.button_debounce_overrides.get(button_storage_key(btn)) {
            return Some(ms.min(MAX_BUTTON_DEBOUNCE_OVERRIDE_MS));
        }
        self.button_debounce_overrides
            .iter()
            .find_map(|(k, &ms)| {
                (GamepadButton::from_name(k) == Some(btn))
                    .then_some(ms.min(MAX_BUTTON_DEBOUNCE_OVERRIDE_MS))
            })
    }
}

/// Almacén persistente de calibraciones por dirección MAC normalizada (`calibrations.toml`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CalibrationStore {
    pub controllers: BTreeMap<String, ControllerCalibration>,
}

/// Normaliza una dirección MAC (`AA:BB:CC:DD:EE:FF`, `aa-bb-...` o `aabbccddeeff`) al formato canónico en mayúsculas con `:`.
/// Devuelve `None` si la cadena no contiene exactamente 12 dígitos hexadecimales válidos.
pub fn normalize_calibration_mac(mac: &str) -> Option<String> {
    let mut digits = [0u8; 12];
    let mut count = 0usize;

    for b in mac.bytes() {
        if matches!(b, b':' | b'-' | b' ' | b'\t' | b'\r' | b'\n') {
            continue;
        }
        let nibble = hex_nibble(b)?;
        if count >= 12 {
            return None;
        }
        digits[count] = nibble;
        count += 1;
    }

    if count != 12 {
        return None;
    }

    let bytes: [u8; 6] = std::array::from_fn(|i| (digits[i * 2] << 4) | digits[i * 2 + 1]);
    Some(format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    ))
}

/// Carga `calibrations.toml` normalizando las claves MAC o devuelve un almacén vacío si no existe o está dañado.
pub fn load_calibrations(path: &Path) -> CalibrationStore {
    let Ok(txt) = fs::read_to_string(path) else {
        return CalibrationStore::default();
    };
    let Ok(parsed) = toml::from_str::<CalibrationStore>(&txt) else {
        return CalibrationStore::default();
    };
    let mut normalized = BTreeMap::new();
    for (mac, cal) in parsed.controllers {
        if let Some(key) = normalize_calibration_mac(&mac) {
            normalized.insert(key, cal);
        }
    }
    CalibrationStore {
        controllers: normalized,
    }
}

/// Persiste `calibrations.toml` en disco de forma atómica (temporal + rename), garantizando cero corrupción parcial.
pub fn save_calibrations(path: &Path, store: &CalibrationStore) -> Result<(), String> {
    let body = toml::to_string_pretty(store)
        .map_err(|e| format!("Error serializando calibraciones: {e}"))?;
    crate::profile::atomic_write_string(path, &body)
        .map_err(|e| format!("Error guardando calibrations.toml: {e}"))
}

/// Rastreador en vivo del barrido 360° de un stick (36 sectores de 10°, topes min/max y error de circularidad).
#[derive(Debug, Clone)]
pub struct StickSweepTracker {
    center_x: f32,
    center_y: f32,
    min_x: u8,
    max_x: u8,
    min_y: u8,
    max_y: u8,
    sample_count: u32,
    /// Desplazamiento `(dx, dy)` máximo observado respecto al centro en cada sector de 10°.
    sectors: [Option<(f32, f32)>; STICK_SWEEP_SECTORS],
}

impl StickSweepTracker {
    /// Inicializa un barrido de stick a partir del centro medido en reposo `(center_x, center_y)`.
    pub fn new(center_x: f32, center_y: f32) -> Self {
        let cx = sanitize_center(center_x);
        let cy = sanitize_center(center_y);
        let cx_u8 = cx.round().clamp(0.0, 255.0) as u8;
        let cy_u8 = cy.round().clamp(0.0, 255.0) as u8;
        Self {
            center_x: cx,
            center_y: cy,
            min_x: cx_u8,
            max_x: cx_u8,
            min_y: cy_u8,
            max_y: cy_u8,
            sample_count: 0,
            sectors: [None; STICK_SWEEP_SECTORS],
        }
    }

    /// Registra una muestra cruda `(raw_x, raw_y)` actualizando límites y el alcance radial de su sector angular.
    pub fn record(&mut self, raw_x: u8, raw_y: u8) {
        self.sample_count = self.sample_count.saturating_add(1);
        self.min_x = self.min_x.min(raw_x);
        self.max_x = self.max_x.max(raw_x);
        self.min_y = self.min_y.min(raw_y);
        self.max_y = self.max_y.max(raw_y);

        let dx = f32::from(raw_x) - self.center_x;
        let dy = f32::from(raw_y) - self.center_y;
        let dist_sq = dx * dx + dy * dy;
        if dist_sq < STICK_SWEEP_MIN_RADIUS * STICK_SWEEP_MIN_RADIUS {
            return;
        }

        let deg = dy.atan2(dx).to_degrees().rem_euclid(360.0);
        let sector = ((deg / 10.0).floor() as usize) % STICK_SWEEP_SECTORS;
        let replace = match self.sectors[sector] {
            None => true,
            Some((prev_dx, prev_dy)) => dist_sq > (prev_dx * prev_dx + prev_dy * prev_dy),
        };
        if replace {
            self.sectors[sector] = Some((dx, dy));
        }
    }

    /// Devuelve cuántos de los 36 sectores de 10° han recibido lecturas fuera del centro.
    pub fn sectors_covered(&self) -> u8 {
        self.sectors.iter().filter(|s| s.is_some()).count() as u8
    }

    /// Calcula el error medio de circularidad (`|r_sector - 1.0| * 100.0`) normalizado por los semirrangos capturados.
    pub fn circularity_error_pct(&self) -> f32 {
        let neg_x = (self.center_x - f32::from(self.min_x)).max(16.0);
        let pos_x = (f32::from(self.max_x) - self.center_x).max(16.0);
        let neg_y = (self.center_y - f32::from(self.min_y)).max(16.0);
        let pos_y = (f32::from(self.max_y) - self.center_y).max(16.0);

        let mut sum_err = 0.0f32;
        let mut count = 0u32;
        for sector in self.sectors.into_iter().flatten() {
            let (dx, dy) = sector;
            let nx = if dx >= 0.0 { dx / pos_x } else { dx / neg_x };
            let ny = if dy >= 0.0 { dy / pos_y } else { dy / neg_y };
            let r = (nx * nx + ny * ny).sqrt();
            if r.is_finite() {
                sum_err += (r - 1.0).abs() * 100.0;
                count += 1;
            }
        }

        if count == 0 {
            0.0
        } else {
            sum_err / (count as f32)
        }
    }

    /// Devuelve los límites capturados `(min_x, max_x, min_y, max_y)`.
    pub fn bounds(&self) -> (u8, u8, u8, u8) {
        (self.min_x, self.max_x, self.min_y, self.max_y)
    }

    /// Construye la `StickCalibration` habilitada a partir del centro y barrido capturados.
    pub fn finalize(&self) -> StickCalibration {
        let (min_x, max_x, min_y, max_y) = if self.sample_count == 0 {
            (0, 255, 0, 255)
        } else {
            (self.min_x, self.max_x, self.min_y, self.max_y)
        };
        StickCalibration {
            enabled: true,
            center_x: self.center_x,
            center_y: self.center_y,
            min_x,
            max_x,
            min_y,
            max_y,
            circularity_error_pct: self.circularity_error_pct(),
        }
    }
}

/// Rastreador en vivo del recorrido mínimo/máximo de un gatillo analógico (`L2` o `R2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TriggerSweepTracker {
    rest_min: u8,
    full_max: u8,
}

impl TriggerSweepTracker {
    /// Inicializa el rastreador con la lectura en reposo medida `rest_min`.
    pub const fn new(rest_min: u8) -> Self {
        Self {
            rest_min,
            full_max: rest_min,
        }
    }

    /// Registra una lectura cruda del gatillo actualizando el recorrido máximo alcanzado.
    #[inline]
    pub fn record(&mut self, raw: u8) {
        if raw > self.full_max {
            self.full_max = raw;
        }
    }

    /// Devuelve el piso de reposo configurado para el gatillo.
    #[inline]
    pub const fn rest_min(&self) -> u8 {
        self.rest_min
    }

    /// Devuelve el tope máximo capturado hasta el momento.
    #[inline]
    pub const fn full_max(&self) -> u8 {
        self.full_max
    }

    /// Genera la `TriggerCalibration` habilitada; si el gatillo nunca se pulsó usa `255` como tope seguro.
    pub const fn finalize(&self) -> TriggerCalibration {
        let full_max = if self.full_max > self.rest_min {
            self.full_max
        } else {
            255
        };
        TriggerCalibration {
            enabled: true,
            rest_min: self.rest_min,
            full_max,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum SnapbackPhase {
    Idle,
    Armed {
        peak_x: f32,
        peak_y: f32,
        peak_r: f32,
        peak_ms: u64,
    },
    InRebound {
        peak_x: f32,
        peak_y: f32,
        peak_ms: u64,
        event_max_delta: f32,
        event_dt_ms: u64,
    },
}

/// Analizador en tiempo real de rebotes de stick (snapback) para diagnosticar y sugerir `(delta, timeout_ms)`.
#[derive(Debug, Clone)]
pub struct SnapbackAnalyzer {
    phase: SnapbackPhase,
    detected_rebounds: u32,
    max_rebound_delta: f32,
    min_completed_event_delta: Option<f32>,
    max_rebound_dt_ms: u64,
}

impl Default for SnapbackAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapbackAnalyzer {
    /// Crea un analizador limpio listo para registrar pruebas de soltado rápido del stick.
    pub const fn new() -> Self {
        Self {
            phase: SnapbackPhase::Idle,
            detected_rebounds: 0,
            max_rebound_delta: 0.0,
            min_completed_event_delta: None,
            max_rebound_dt_ms: 0,
        }
    }

    /// Reinicia contadores, picos registrados y la máquina de estados interna.
    pub fn reset(&mut self) {
        self.phase = SnapbackPhase::Idle;
        self.detected_rebounds = 0;
        self.max_rebound_delta = 0.0;
        self.min_completed_event_delta = None;
        self.max_rebound_dt_ms = 0;
    }

    fn commit_rebound_event(&mut self, event_max_delta: f32, event_dt_ms: u64) {
        self.min_completed_event_delta = Some(match self.min_completed_event_delta {
            Some(prev) => prev.min(event_max_delta),
            None => event_max_delta,
        });
        self.max_rebound_dt_ms = self.max_rebound_dt_ms.max(event_dt_ms);
    }

    /// Registra una muestra `(x, y)` con marca de tiempo `now_ms` detectando rebotes rápidos que cruzan `(128, 128)`.
    pub fn record(&mut self, x: u8, y: u8, now_ms: u64) {
        let fx = f32::from(x);
        let fy = f32::from(y);
        let cx = fx - 128.0;
        let cy = fy - 128.0;
        let r = (cx * cx + cy * cy).sqrt();

        match self.phase {
            SnapbackPhase::Idle => {
                if r >= SNAPBACK_ARM_RADIUS {
                    self.phase = SnapbackPhase::Armed {
                        peak_x: fx,
                        peak_y: fy,
                        peak_r: r,
                        peak_ms: now_ms,
                    };
                }
            }
            SnapbackPhase::Armed {
                peak_x,
                peak_y,
                peak_r,
                peak_ms,
            } => {
                if now_ms < peak_ms {
                    self.phase = SnapbackPhase::Idle;
                    return;
                }
                let dt = now_ms - peak_ms;
                let px = peak_x - 128.0;
                let py = peak_y - 128.0;
                let dot = px * cx + py * cy;

                if dot >= 0.0 {
                    // Sigue en el mismo hemisferio: actualiza pico si continúa cerca o más allá del máximo.
                    if r >= SNAPBACK_ARM_RADIUS && r + 8.0 >= peak_r {
                        self.phase = SnapbackPhase::Armed {
                            peak_x: fx,
                            peak_y: fy,
                            peak_r: r.max(peak_r),
                            peak_ms: now_ms,
                        };
                    } else if dt > SNAPBACK_MAX_WINDOW_MS {
                        self.phase = if r >= SNAPBACK_ARM_RADIUS {
                            SnapbackPhase::Armed {
                                peak_x: fx,
                                peak_y: fy,
                                peak_r: r,
                                peak_ms: now_ms,
                            }
                        } else {
                            SnapbackPhase::Idle
                        };
                    }
                    return;
                }

                // Cruzó al hemisferio opuesto.
                if dt > SNAPBACK_MAX_WINDOW_MS {
                    self.phase = if r >= SNAPBACK_ARM_RADIUS {
                        SnapbackPhase::Armed {
                            peak_x: fx,
                            peak_y: fy,
                            peak_r: r,
                            peak_ms: now_ms,
                        }
                    } else {
                        SnapbackPhase::Idle
                    };
                    return;
                }

                if r >= SNAPBACK_REBOUND_MIN_RADIUS
                    && segment_passes_near_center(
                        peak_x,
                        peak_y,
                        fx,
                        fy,
                        SNAPBACK_CENTER_PASS_RADIUS,
                    )
                {
                    let delta = ((peak_x - fx).powi(2) + (peak_y - fy).powi(2)).sqrt();
                    self.detected_rebounds = self.detected_rebounds.saturating_add(1);
                    if delta > self.max_rebound_delta {
                        self.max_rebound_delta = delta;
                    }
                    self.max_rebound_dt_ms = self.max_rebound_dt_ms.max(dt);
                    self.phase = SnapbackPhase::InRebound {
                        peak_x,
                        peak_y,
                        peak_ms,
                        event_max_delta: delta,
                        event_dt_ms: dt,
                    };
                }
            }
            SnapbackPhase::InRebound {
                peak_x,
                peak_y,
                peak_ms,
                mut event_max_delta,
                mut event_dt_ms,
            } => {
                if now_ms < peak_ms {
                    self.commit_rebound_event(event_max_delta, event_dt_ms);
                    self.phase = SnapbackPhase::Idle;
                    return;
                }
                let dt = now_ms - peak_ms;
                let px = peak_x - 128.0;
                let py = peak_y - 128.0;
                let dot = px * cx + py * cy;

                if dt <= SNAPBACK_MAX_WINDOW_MS && dot < 0.0 && r >= SNAPBACK_REBOUND_MIN_RADIUS {
                    let delta = ((peak_x - fx).powi(2) + (peak_y - fy).powi(2)).sqrt();
                    if delta > event_max_delta {
                        event_max_delta = delta;
                        event_dt_ms = dt;
                    }
                    if delta > self.max_rebound_delta {
                        self.max_rebound_delta = delta;
                    }
                    self.max_rebound_dt_ms = self.max_rebound_dt_ms.max(event_dt_ms);
                    self.phase = SnapbackPhase::InRebound {
                        peak_x,
                        peak_y,
                        peak_ms,
                        event_max_delta,
                        event_dt_ms,
                    };
                } else {
                    self.commit_rebound_event(event_max_delta, event_dt_ms);
                    self.phase = if r >= SNAPBACK_ARM_RADIUS {
                        SnapbackPhase::Armed {
                            peak_x: fx,
                            peak_y: fy,
                            peak_r: r,
                            peak_ms: now_ms,
                        }
                    } else {
                        SnapbackPhase::Idle
                    };
                }
            }
        }
    }

    /// Devuelve el número total de episodios de rebote (snapback) detectados.
    #[inline]
    pub const fn detected_rebounds(&self) -> u32 {
        self.detected_rebounds
    }

    /// Devuelve la mayor distancia euclidiana pico-a-rebote observada (en cuentas `0..255`).
    #[inline]
    pub const fn max_rebound_delta(&self) -> f32 {
        self.max_rebound_delta
    }

    /// Sugiere `(anti_snapback_delta, anti_snapback_timeout_ms)` con margen seguro si se detectó algún rebote.
    pub fn suggested_config(&self) -> Option<(f32, u16)> {
        if self.detected_rebounds == 0 {
            return None;
        }
        let mut min_event_delta = self.min_completed_event_delta;
        let mut max_dt = self.max_rebound_dt_ms;
        if let SnapbackPhase::InRebound {
            event_max_delta,
            event_dt_ms,
            ..
        } = self.phase
        {
            min_event_delta = Some(match min_event_delta {
                Some(prev) => prev.min(event_max_delta),
                None => event_max_delta,
            });
            max_dt = max_dt.max(event_dt_ms);
        }

        let base_delta = min_event_delta.unwrap_or(self.max_rebound_delta);
        let suggested_delta = (base_delta * 0.85).round().clamp(80.0, 220.0);
        let suggested_timeout = max_dt.saturating_add(20).clamp(35, 150) as u16;
        Some((suggested_delta, suggested_timeout))
    }
}

/// Detector en tiempo real de rebotes eléctricos (chatter `< 35 ms`) para cada uno de los 18 botones digitales.
#[derive(Debug, Clone)]
pub struct ButtonBounceTracker {
    prev_pressed: [bool; 18],
    last_release_ms: [Option<u64>; 18],
    press_counts: [u32; 18],
    bounce_counts: [u32; 18],
    shortest_bounce_ms: [Option<u16>; 18],
    longest_bounce_ms: [Option<u16>; 18],
}

impl Default for ButtonBounceTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ButtonBounceTracker {
    /// Crea un detector limpio de pulsaciones y rebotes para los 18 botones de `GamepadButton::ALL`.
    pub const fn new() -> Self {
        Self {
            prev_pressed: [false; 18],
            last_release_ms: [None; 18],
            press_counts: [0; 18],
            bounce_counts: [0; 18],
            shortest_bounce_ms: [None; 18],
            longest_bounce_ms: [None; 18],
        }
    }

    /// Reinicia todos los contadores, tiempos de rebote y flancos previos.
    pub fn reset(&mut self) {
        self.prev_pressed = [false; 18];
        self.last_release_ms = [None; 18];
        self.press_counts = [0; 18];
        self.bounce_counts = [0; 18];
        self.shortest_bounce_ms = [None; 18];
        self.longest_bounce_ms = [None; 18];
    }

    /// Procesa una máscara empaquetada de 18 bits (`pack_buttons_mask`) en el instante `now_ms`.
    pub fn record_mask(&mut self, buttons_mask: u32, now_ms: u64) {
        for btn in GamepadButton::ALL {
            let idx = btn.index();
            let pressed = is_button_pressed_in_mask(buttons_mask, btn);
            let was_pressed = self.prev_pressed[idx];

            if pressed && !was_pressed {
                self.press_counts[idx] = self.press_counts[idx].saturating_add(1);
                if let Some(rel_ms) = self.last_release_ms[idx]
                    && now_ms >= rel_ms
                {
                    let dt = now_ms - rel_ms;
                    if dt < BUTTON_BOUNCE_THRESHOLD_MS {
                        let dt_u16 = dt as u16;
                        self.bounce_counts[idx] = self.bounce_counts[idx].saturating_add(1);
                        self.shortest_bounce_ms[idx] = Some(match self.shortest_bounce_ms[idx] {
                            Some(prev) => prev.min(dt_u16),
                            None => dt_u16,
                        });
                        self.longest_bounce_ms[idx] = Some(match self.longest_bounce_ms[idx] {
                            Some(prev) => prev.max(dt_u16),
                            None => dt_u16,
                        });
                    }
                }
            } else if !pressed && was_pressed {
                self.last_release_ms[idx] = Some(now_ms);
            }

            self.prev_pressed[idx] = pressed;
        }
    }

    /// Devuelve el total de pulsaciones (flancos ascendentes) registradas en `btn`.
    #[inline]
    pub const fn press_count(&self, btn: GamepadButton) -> u32 {
        self.press_counts[btn.index()]
    }

    /// Devuelve el número de rebotes (`< 35 ms` entre soltar y volver a pulsar) detectados en `btn`.
    #[inline]
    pub const fn bounce_count(&self, btn: GamepadButton) -> u32 {
        self.bounce_counts[btn.index()]
    }

    /// Devuelve la duración (en ms) del rebote más corto observado en `btn`, o `None` si no hubo rebotes.
    #[inline]
    pub const fn shortest_bounce_ms(&self, btn: GamepadButton) -> Option<u16> {
        self.shortest_bounce_ms[btn.index()]
    }

    /// Sugiere un tiempo de debounce individual (en ms) superior al peor rebote observado en `btn`.
    #[inline]
    pub fn suggested_debounce_ms(&self, btn: GamepadButton) -> Option<u16> {
        let idx = btn.index();
        if self.bounce_counts[idx] == 0 {
            return None;
        }
        let worst = self.longest_bounce_ms[idx]?;
        Some(worst.saturating_add(8).clamp(10, 60))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::button_mask_bit;

    #[test]
    fn stick_calibration_fixes_center_drift_asymmetric_bounds_and_hostile_floats() {
        let disabled = StickCalibration {
            enabled: false,
            center_x: 150.0,
            center_y: 110.0,
            min_x: 20,
            max_x: 230,
            min_y: 15,
            max_y: 240,
            circularity_error_pct: 4.0,
        };
        assert_eq!(disabled.apply(150, 110), (150, 110));
        assert_eq!(disabled.apply(20, 240), (20, 240));

        // Stick con drift de centro (+12 en X, -8 en Y) y topes asimétricos.
        let cal = StickCalibration {
            enabled: true,
            center_x: 140.0,
            center_y: 120.0,
            min_x: 12,
            max_x: 244,
            min_y: 8,
            max_y: 246,
            circularity_error_pct: 1.2,
        };
        assert_eq!(cal.apply(140, 120), (128, 128));
        assert_eq!(cal.apply(12, 8), (0, 0));
        assert_eq!(cal.apply(0, 0), (0, 0));
        assert_eq!(cal.apply(244, 246), (255, 255));
        assert_eq!(cal.apply(255, 255), (255, 255));

        // Punto medio exacto en cada semirrango asimétrico.
        // X neg: 140 - 64 = 76 -> norm -0.5 -> 64; X pos: 140 + 52 = 192 -> norm +0.5 -> 192.
        assert_eq!(cal.apply(76, 120), (64, 128));
        assert_eq!(cal.apply(192, 120), (192, 128));

        // Identidad exacta cuando está calibrado al estándar (128, 0..=255).
        let identity = StickCalibration {
            enabled: true,
            ..StickCalibration::default()
        };
        for v in [0u8, 32, 64, 127, 128, 129, 192, 255] {
            assert_eq!(identity.apply(v, 255 - v), (v, 255 - v));
        }

        // Valores hostiles (NaN, Inf, centro extremo y semirrango colapsado) jamás producen NaN ni pánico.
        let hostile = StickCalibration {
            enabled: true,
            center_x: f32::NAN,
            center_y: f32::INFINITY,
            min_x: 128,
            max_x: 128,
            min_y: 250,
            max_y: 10,
            circularity_error_pct: f32::NAN,
        };
        assert_eq!(hostile.apply(128, 128), (128, 128));
        let (hx, hy) = hostile.apply(144, 112);
        assert_eq!(hx, 255); // +16 sobre semirrango mínimo 16.0 -> +1.0 -> 255
        assert_eq!(hy, 0); // -16 sobre semirrango mínimo 16.0 -> -1.0 -> 0
    }

    #[test]
    fn trigger_calibration_rescales_range_and_respects_min_span() {
        let disabled = TriggerCalibration {
            enabled: false,
            rest_min: 18,
            full_max: 220,
        };
        assert_eq!(disabled.apply(10), 10);
        assert_eq!(disabled.apply(220), 220);

        let cal = TriggerCalibration {
            enabled: true,
            rest_min: 15,
            full_max: 235,
        };
        assert_eq!(cal.apply(0), 0);
        assert_eq!(cal.apply(15), 0);
        assert_eq!(cal.apply(125), 128);
        assert_eq!(cal.apply(235), 255);
        assert_eq!(cal.apply(255), 255);

        // Tramo estrecho (<16) usa .max(16) sin dividir por cero.
        let narrow = TriggerCalibration {
            enabled: true,
            rest_min: 10,
            full_max: 20,
        };
        assert_eq!(narrow.apply(10), 0);
        assert_eq!(narrow.apply(14), 64);
        assert_eq!(narrow.apply(20), 255);

        // Barrido de gatillo con TriggerSweepTracker.
        let mut sweep = TriggerSweepTracker::new(12);
        sweep.record(100);
        sweep.record(232);
        sweep.record(180);
        assert_eq!(sweep.rest_min(), 12);
        assert_eq!(sweep.full_max(), 232);
        let fin = sweep.finalize();
        assert!(fin.enabled);
        assert_eq!((fin.rest_min, fin.full_max), (12, 232));

        // Sin pulsar el gatillo, finalize usa tope seguro 255.
        let untouched = TriggerSweepTracker::new(8).finalize();
        assert_eq!((untouched.rest_min, untouched.full_max), (8, 255));
    }

    #[test]
    fn stick_sweep_tracker_covers_36_sectors_and_measures_circularity() {
        // Barrido circular elíptico/asimétrico sobre 360° debe cubrir 36/36 sectores con error mínimo.
        let cx = 132.0f32;
        let cy = 124.0f32;
        let mut tracker = StickSweepTracker::new(cx, cy);
        // Ruido cercano al centro no debe contabilizar sectores.
        tracker.record(133, 125);
        tracker.record(130, 122);
        assert_eq!(tracker.sectors_covered(), 0);

        for step in 0..360 {
            let rad = (step as f32).to_radians();
            let dx = if rad.cos() >= 0.0 {
                114.0 * rad.cos()
            } else {
                122.0 * rad.cos()
            };
            let dy = if rad.sin() >= 0.0 {
                120.0 * rad.sin()
            } else {
                110.0 * rad.sin()
            };
            let x = (cx + dx).round().clamp(0.0, 255.0) as u8;
            let y = (cy + dy).round().clamp(0.0, 255.0) as u8;
            tracker.record(x, y);
        }

        assert_eq!(tracker.sectors_covered(), 36);
        let (min_x, max_x, min_y, max_y) = tracker.bounds();
        assert_eq!((min_x, max_x, min_y, max_y), (10, 246, 14, 244));
        let err = tracker.circularity_error_pct();
        assert!(
            err < 1.5,
            "un barrido circular perfecto normalizado debe tener error < 1.5%, obtenido {err}"
        );
        let cal = tracker.finalize();
        assert!(cal.enabled);
        assert_eq!((cal.min_x, cal.max_x, cal.min_y, cal.max_y), (10, 246, 14, 244));
        assert!((cal.circularity_error_pct - err).abs() < 1e-6);

        // Barrido cuadrado (esquinas sobresalen hasta sqrt(2) ≈ 1.414) debe arrojar error apreciable (>8%).
        let mut square_tracker = StickSweepTracker::new(128.0, 128.0);
        for v in 8u8..=248u8 {
            square_tracker.record(v, 8);
            square_tracker.record(v, 248);
            square_tracker.record(8, v);
            square_tracker.record(248, v);
        }
        assert_eq!(square_tracker.sectors_covered(), 36);
        assert!(
            square_tracker.circularity_error_pct() > 8.0,
            "un barrido cuadrado debe reportar error de circularidad elevado: {}",
            square_tracker.circularity_error_pct()
        );
    }

    #[test]
    fn snapback_analyzer_detects_rebounds_ignores_slow_moves_and_suggests_working_config() {
        let mut analyzer = SnapbackAnalyzer::new();
        assert_eq!(analyzer.detected_rebounds(), 0);
        assert_eq!(analyzer.suggested_config(), None);

        // Movimiento lento cruzando el centro (>150 ms) no es snapback.
        analyzer.record(255, 128, 0);
        analyzer.record(128, 128, 180);
        analyzer.record(90, 128, 220);
        assert_eq!(analyzer.detected_rebounds(), 0);
        assert_eq!(analyzer.suggested_config(), None);

        // Episodio 1: soltado rápido desde (255, 128) que rebota a (92, 128) y luego (88, 128) en 22 ms.
        analyzer.record(255, 128, 500);
        analyzer.record(255, 128, 550); // mantenido hasta t=550
        analyzer.record(170, 128, 558);
        analyzer.record(128, 128, 564);
        analyzer.record(92, 128, 569);
        analyzer.record(88, 128, 572); // mismo rebote, mayor delta = 167.0
        analyzer.record(128, 128, 590);
        assert_eq!(analyzer.detected_rebounds(), 1);
        assert!((analyzer.max_rebound_delta() - 167.0).abs() < 1e-4);

        // Episodio 2: rebote vertical desde (128, 0) a (128, 175) en 28 ms (delta = 175.0).
        analyzer.record(128, 0, 800);
        analyzer.record(128, 175, 828);
        analyzer.record(128, 128, 860);
        assert_eq!(analyzer.detected_rebounds(), 2);
        assert!((analyzer.max_rebound_delta() - 175.0).abs() < 1e-4);

        let (suggested_delta, suggested_timeout) =
            analyzer.suggested_config().expect("debe sugerir configuración");
        assert!(
            (80.0..167.0).contains(&suggested_delta),
            "delta sugerido={suggested_delta}"
        );
        assert!(
            (28..=150).contains(&suggested_timeout),
            "timeout sugerido={suggested_timeout}"
        );

        analyzer.reset();
        assert_eq!(analyzer.detected_rebounds(), 0);
        assert_eq!(analyzer.max_rebound_delta(), 0.0);
        assert_eq!(analyzer.suggested_config(), None);
    }

    #[test]
    fn button_bounce_tracker_tracks_triangle_and_other_buttons_independently() {
        let mut tracker = ButtonBounceTracker::new();
        let tri = button_mask_bit(GamepadButton::Triangle);
        let cross = button_mask_bit(GamepadButton::Cross);

        // Pulsación limpia en Cross (>= 35 ms entre soltar y pulsar): 0 rebotes.
        tracker.record_mask(cross, 10);
        tracker.record_mask(0, 40);
        tracker.record_mask(cross, 75); // exactamente 35 ms -> NO rebote
        tracker.record_mask(0, 100);
        assert_eq!(tracker.press_count(GamepadButton::Cross), 2);
        assert_eq!(tracker.bounce_count(GamepadButton::Cross), 0);
        assert_eq!(tracker.shortest_bounce_ms(GamepadButton::Cross), None);
        assert_eq!(tracker.suggested_debounce_ms(GamepadButton::Cross), None);

        // Rebotes en Triangle (< 35 ms: 14 ms y 9 ms) + pulsación limpia (50 ms).
        tracker.record_mask(tri, 200);
        tracker.record_mask(0, 230);
        tracker.record_mask(tri, 244); // 14 ms -> rebote #1
        tracker.record_mask(0, 260);
        tracker.record_mask(tri, 269); // 9 ms -> rebote #2
        tracker.record_mask(0, 290);
        tracker.record_mask(tri, 340); // 50 ms -> normal
        tracker.record_mask(0, 360);

        assert_eq!(tracker.press_count(GamepadButton::Triangle), 4);
        assert_eq!(tracker.bounce_count(GamepadButton::Triangle), 2);
        assert_eq!(tracker.shortest_bounce_ms(GamepadButton::Triangle), Some(9));
        let suggested = tracker
            .suggested_debounce_ms(GamepadButton::Triangle)
            .expect("debe sugerir debounce para Triangle");
        assert!(
            suggested > 14 && suggested <= MAX_BUTTON_DEBOUNCE_OVERRIDE_MS,
            "suggested={suggested}"
        );

        tracker.reset();
        assert_eq!(tracker.press_count(GamepadButton::Triangle), 0);
        assert_eq!(tracker.bounce_count(GamepadButton::Triangle), 0);
        assert_eq!(tracker.shortest_bounce_ms(GamepadButton::Triangle), None);
    }

    #[test]
    fn normalize_mac_and_calibration_store_atomic_toml_roundtrip() {
        assert_eq!(
            normalize_calibration_mac("aa:bb:cc:dd:ee:ff"),
            Some("AA:BB:CC:DD:EE:FF".to_string())
        );
        assert_eq!(
            normalize_calibration_mac("  12-34-56-ab-cd-ef  "),
            Some("12:34:56:AB:CD:EF".to_string())
        );
        assert_eq!(
            normalize_calibration_mac("001122334455"),
            Some("00:11:22:33:44:55".to_string())
        );
        for bad in ["", "   ", "AA:BB:CC", "ZZ:BB:CC:DD:EE:FF", "AA:BB:CC:DD:EE:FF:00"] {
            assert_eq!(normalize_calibration_mac(bad), None, "debió rechazar {bad:?}");
        }

        let mut cal = ControllerCalibration {
            ls: StickCalibration {
                enabled: true,
                center_x: 134.5,
                center_y: 123.25,
                min_x: 6,
                max_x: 249,
                min_y: 5,
                max_y: 250,
                circularity_error_pct: 2.4,
            },
            rs: StickCalibration {
                enabled: true,
                center_x: 126.0,
                center_y: 131.0,
                min_x: 4,
                max_x: 251,
                min_y: 3,
                max_y: 252,
                circularity_error_pct: 1.8,
            },
            l2: TriggerCalibration {
                enabled: true,
                rest_min: 7,
                full_max: 242,
            },
            r2: TriggerCalibration {
                enabled: true,
                rest_min: 4,
                full_max: 248,
            },
            button_debounce_overrides: BTreeMap::new(),
        };
        cal.set_button_debounce_override(GamepadButton::Triangle, Some(0));
        cal.set_button_debounce_override(GamepadButton::Cross, Some(25));
        cal.set_button_debounce_override(GamepadButton::L1, Some(999)); // se acota a 200
        assert_eq!(cal.button_debounce_override(GamepadButton::Triangle), Some(0));
        assert_eq!(cal.button_debounce_override(GamepadButton::Cross), Some(25));
        assert_eq!(cal.button_debounce_override(GamepadButton::L1), Some(200));
        assert_eq!(cal.button_debounce_override(GamepadButton::Circle), None);

        let arr = cal.to_debounce_override_array();
        assert_eq!(arr[GamepadButton::Triangle.index()], Some(0));
        assert_eq!(arr[GamepadButton::Cross.index()], Some(25));
        assert_eq!(arr[GamepadButton::L1.index()], Some(200));
        assert_eq!(arr[GamepadButton::Circle.index()], None);

        let mut store = CalibrationStore::default();
        store
            .controllers
            .insert("AA:BB:CC:DD:EE:FF".to_string(), cal.clone());

        let dir = std::env::temp_dir().join(format!("apexpad_cal_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("calibrations.toml");

        save_calibrations(&path, &store).expect("initial save calibrations");
        let mut updated = store.clone();
        updated
            .controllers
            .get_mut("AA:BB:CC:DD:EE:FF")
            .unwrap()
            .set_button_debounce_override(GamepadButton::Cross, None);
        save_calibrations(&path, &updated).expect("atomic overwrite calibrations");

        let loaded = load_calibrations(&path);
        assert_eq!(loaded, updated);
        assert_eq!(
            loaded.controllers["AA:BB:CC:DD:EE:FF"]
                .button_debounce_override(GamepadButton::Triangle),
            Some(0)
        );
        assert_eq!(
            loaded.controllers["AA:BB:CC:DD:EE:FF"].button_debounce_override(GamepadButton::Cross),
            None
        );

        let leftover = fs::read_dir(&dir)
            .expect("list dir")
            .flatten()
            .any(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.contains(".tmp.") || n.contains(".bak.")
            });
        assert!(!leftover, "no deben quedar temporales tras escritura atómica");
        let _ = fs::remove_dir_all(&dir);
    }
}
