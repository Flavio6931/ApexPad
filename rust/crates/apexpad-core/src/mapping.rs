//! Mapeo competitivo sin asignaciones: deadzone radial/axial, curvas de salida, rotación, stick cuadrado,
//! fuzz, anti-snapback, gatillos avanzados, escalado X360 y barra de luz.

use std::collections::VecDeque;
use std::f32::consts::PI;

use crate::calibration::{ControllerCalibration, MAX_BUTTON_DEBOUNCE_OVERRIDE_MS};
use crate::profile::{
    DEFAULT_CUSTOM_BEZIER, DeadZoneType, Ds4TriggerOutputMode, LightbarAlertMode,
    LightbarChargingMode, OutputCurveKind, ProfileConfig, StickAxisConfig, StickOutputMode,
    TriggerAxisConfig,
};
use crate::remap::{GamepadButton, apply_button_remaps};
use crate::state::{ControllerState, RgbColor};

/// Límite máximo de muestras recientes en el búfer de anti-snapback por stick para acotar memoria.
const MAX_SNAPBACK_SAMPLES: usize = 256;

/// Muestra temporal de posición cruda de stick para detección de anti-snapback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TimedStickSample {
    x: u8,
    y: u8,
    timestamp_ms: u64,
}

/// Estado temporal de fuzz y anti-snapback para un stick individual.
#[derive(Debug, Clone)]
struct StickRuntimeState {
    last_fuzz_x: u8,
    last_fuzz_y: u8,
    snapback_history: VecDeque<TimedStickSample>,
}

impl Default for StickRuntimeState {
    fn default() -> Self {
        Self {
            last_fuzz_x: 128,
            last_fuzz_y: 128,
            snapback_history: VecDeque::new(),
        }
    }
}

impl StickRuntimeState {
    /// Reinicia el estado de fuzz e historial anti-snapback al centro `(128, 128)`.
    fn reset(&mut self) {
        self.last_fuzz_x = 128;
        self.last_fuzz_y = 128;
        self.snapback_history.clear();
    }

    /// Suprime rebotes rápidos que cruzan el centro dentro de `timeout_ms` con desplazamiento `>= delta`.
    fn apply_anti_snapback(
        &mut self,
        x: u8,
        y: u8,
        cfg: &StickAxisConfig,
        now_ms: u64,
    ) -> (u8, u8) {
        let delta = sanitize_range(cfg.anti_snapback_delta, 1.0, 255.0, 135.0);
        self.apply_anti_snapback_params(
            x,
            y,
            cfg.anti_snapback,
            cfg.anti_snapback_timeout_ms as u64,
            delta * delta,
            now_ms,
        )
    }

    /// Variante sin lectura de `StickAxisConfig` usada tanto en la ruta estándar como en la precompilada.
    fn apply_anti_snapback_params(
        &mut self,
        x: u8,
        y: u8,
        enabled: bool,
        timeout_ms: u64,
        delta_sq: f32,
        now_ms: u64,
    ) -> (u8, u8) {
        if !enabled {
            if !self.snapback_history.is_empty() {
                self.snapback_history.clear();
            }
            return (x, y);
        }

        // Descarta entradas expiradas o con marca futura (p. ej. reinicio de reloj).
        while let Some(front) = self.snapback_history.front() {
            if front.timestamp_ms > now_ms
                || now_ms.saturating_sub(front.timestamp_ms) > timeout_ms
            {
                self.snapback_history.pop_front();
            } else {
                break;
            }
        }

        let fx = x as f32;
        let fy = y as f32;
        let suppressed = self.snapback_history.iter().any(|old| {
            let ox = old.x as f32;
            let oy = old.y as f32;
            let dx = ox - fx;
            let dy = oy - fy;
            let dist_sq = dx * dx + dy * dy;
            if dist_sq >= delta_sq && dist_sq > 1e-6 {
                // Comprueba si el segmento entre la muestra previa y la actual atraviesa un radio de 15 u alrededor de (128, 128).
                let t = (((128.0 - fx) * dx + (128.0 - fy) * dy) / dist_sq).clamp(0.0, 1.0);
                let cx = fx + t * dx;
                let cy = fy + t * dy;
                let center_dist_sq = (128.0 - cx) * (128.0 - cx) + (128.0 - cy) * (128.0 - cy);
                center_dist_sq <= 15.0 * 15.0
            } else {
                false
            }
        });

        if self.snapback_history.len() >= MAX_SNAPBACK_SAMPLES {
            self.snapback_history.pop_front();
        }
        self.snapback_history.push_back(TimedStickSample {
            x,
            y,
            timestamp_ms: now_ms,
        });

        if suppressed { (128, 128) } else { (x, y) }
    }

    /// Filtra micro-oscilaciones menores o iguales a `fuzz` cuentas brutas respetando topes 0 y 255.
    fn apply_fuzz(&mut self, x: u8, y: u8, fuzz: u8) -> (u8, u8) {
        if fuzz == 0 {
            self.last_fuzz_x = x;
            self.last_fuzz_y = y;
            return (x, y);
        }

        let delta = fuzz.min(100) as i32;
        let dx = (x as i32) - (self.last_fuzz_x as i32);
        let dy = (y as i32) - (self.last_fuzz_y as i32);
        let mag_sq = dx * dx + dy * dy;
        let delta_sq = delta * delta;

        if x == 0 || x == 255 || mag_sq > delta_sq {
            self.last_fuzz_x = x;
        }
        if y == 0 || y == 255 || mag_sq > delta_sq {
            self.last_fuzz_y = y;
        }

        (self.last_fuzz_x, self.last_fuzz_y)
    }
}

/// Estado por botón para debouncing independiente (18 botones digitales de `GamepadButton::ALL`).
#[derive(Debug, Default, Clone)]
struct ButtonDebounceState {
    stable_state: [bool; 18],
    last_change_ms: [Option<u64>; 18],
}

impl ButtonDebounceState {
    /// Reinicia el estado estabilizado y las marcas de tiempo de todos los botones.
    fn reset(&mut self) {
        self.stable_state = [false; 18];
        self.last_change_ms = [None; 18];
    }

    /// Estabiliza flancos rápidos por botón aplicando `per_button_overrides[idx]` (`Some(0)` fuerza respuesta instantánea)
    /// o el `debounce_ms` global del perfil cuando el override es `None`.
    fn apply(
        &mut self,
        state: &mut ControllerState,
        debounce_ms: u16,
        per_button_overrides: &[Option<u16>; 18],
        now_ms: u64,
    ) {
        for btn in GamepadButton::ALL {
            let idx = btn.index();
            let effective_ms = match per_button_overrides[idx] {
                Some(ms) => ms.min(MAX_BUTTON_DEBOUNCE_OVERRIDE_MS),
                None => debounce_ms,
            };
            let raw_pressed = btn.get(state);
            if effective_ms == 0 {
                self.stable_state[idx] = raw_pressed;
                self.last_change_ms[idx] = None;
                continue;
            }
            let window = u64::from(effective_ms);
            if raw_pressed != self.stable_state[idx] {
                let within_lockout = self.last_change_ms[idx]
                    .is_some_and(|last| now_ms >= last && now_ms.saturating_sub(last) < window);
                if !within_lockout {
                    self.stable_state[idx] = raw_pressed;
                    self.last_change_ms[idx] = Some(now_ms);
                }
            }
            btn.set(state, self.stable_state[idx]);
        }
    }
}

/// Estado dinámico zero-alloc de Rapid Trigger para un gatillo analógico (`L2` o `R2`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RapidTriggerState {
    active: bool,
    peak_high: u8,
    trough_low: u8,
}

impl RapidTriggerState {
    /// Reinicia el estado dinámico de Rapid Trigger a reposo inactivo.
    #[inline]
    pub fn reset(&mut self) {
        self.active = false;
        self.peak_high = 0;
        self.trough_low = 0;
    }
}

#[inline]
fn eval_rapid_trigger(
    raw: u8,
    deadzone: f32,
    active_output: u8,
    press_sens: u8,
    release_sens: u8,
    state: &mut RapidTriggerState,
) -> u8 {
    let norm = f32::from(raw) / 255.0;
    if raw == 0 || norm <= deadzone {
        state.active = false;
        state.trough_low = raw;
        state.peak_high = raw;
        return 0;
    }

    let press = press_sens.clamp(1, 120);
    let release = release_sens.clamp(1, 120);

    if state.active {
        if raw > state.peak_high {
            state.peak_high = raw;
        }
        if state.peak_high.saturating_sub(raw) >= release {
            state.active = false;
            state.trough_low = raw;
            0
        } else {
            active_output
        }
    } else {
        if raw < state.trough_low {
            state.trough_low = raw;
        }
        if raw.saturating_sub(state.trough_low) >= press {
            state.active = true;
            state.peak_high = raw;
            active_output
        } else {
            0
        }
    }
}

/// Estado persistente por slot de mando para filtros temporales (`fuzz`, `anti_snapback`, Rapid Trigger y debouncing).
#[derive(Debug, Default, Clone)]
pub struct AxisRuntimeState {
    ls: StickRuntimeState,
    rs: StickRuntimeState,
    l2_rt: RapidTriggerState,
    r2_rt: RapidTriggerState,
    buttons: ButtonDebounceState,
}

impl AxisRuntimeState {
    /// Reinicia el estado interno de ambos sticks, Rapid Trigger de L2/R2 y el debouncing de botones.
    pub fn reset(&mut self) {
        self.ls.reset();
        self.rs.reset();
        self.l2_rt.reset();
        self.r2_rt.reset();
        self.buttons.reset();
    }
}

/// Parsea una especificación de curva Bézier cúbica (`"x0,y0, x1,y1, x2,y2, x3,y3"` en `0.0..=1.0`).
/// Ante entradas malformadas o no finitas devuelve la curva lineal identidad por defecto.
pub fn parse_bezier_points(spec: &str) -> [(f32, f32); 4] {
    const LINEAR_DEFAULT: [(f32, f32); 4] = [(0.0, 0.0), (0.25, 0.25), (0.75, 0.75), (1.0, 1.0)];

    let mut vals = [0.0f32; 8];
    let mut count = 0usize;
    for token in spec
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
    {
        if count >= 8 {
            return LINEAR_DEFAULT;
        }
        let Ok(parsed) = token.parse::<f32>() else {
            return LINEAR_DEFAULT;
        };
        if !parsed.is_finite() {
            return LINEAR_DEFAULT;
        }
        vals[count] = parsed.clamp(0.0, 1.0);
        count += 1;
    }

    if count != 8 {
        return LINEAR_DEFAULT;
    }

    [
        (vals[0], vals[1]),
        (vals[2], vals[3]),
        (vals[4], vals[5]),
        (vals[6], vals[7]),
    ]
}

#[inline]
fn bezier_1d(t: f32, p0: f32, p1: f32, p2: f32, p3: f32) -> f32 {
    let u = 1.0 - t;
    let uu = u * u;
    let tt = t * t;
    (uu * u * p0) + (3.0 * uu * t * p1) + (3.0 * u * tt * p2) + (tt * t * p3)
}

/// Evalúa una curva Bézier cúbica ya parseada en `0.0..=1.0` por bisección determinista (anti-`NaN`).
fn eval_bezier_points(v: f32, pts: [(f32, f32); 4]) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    let x = v.clamp(0.0, 1.0);
    let [p0, p1, p2, p3] = pts;

    if x <= p0.0 {
        return p0.1.clamp(0.0, 1.0);
    }
    if x >= p3.0 {
        return p3.1.clamp(0.0, 1.0);
    }
    if p3.0 <= p0.0 + 1e-6 {
        let y = bezier_1d(x, p0.1, p1.1, p2.1, p3.1);
        return if y.is_finite() { y.clamp(0.0, 1.0) } else { 0.0 };
    }

    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        let bx = bezier_1d(mid, p0.0, p1.0, p2.0, p3.0);
        if bx < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let t = 0.5 * (lo + hi);
    let y = bezier_1d(t, p0.1, p1.1, p2.1, p3.1);
    if y.is_finite() {
        y.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Evalúa una curva Bézier cúbica personalizada en `0.0..=1.0` resolviendo `B_x(t) = v` por bisección determinista (anti-`NaN`).
pub fn eval_custom_bezier(v: f32, spec: &str) -> f32 {
    eval_bezier_points(v, parse_bezier_points(spec))
}

/// Número de muestras de las tablas LUT precalculadas de curva (`0/256 ..= 256/256`).
const CURVE_LUT_LEN: usize = 257;

/// Precalcula una LUT de 257 puntos uniformes en `[0.0, 1.0]` evaluando `CustomBezier` una sola vez al compilar.
fn build_curve_lut(curve: OutputCurveKind, custom_bezier: &str) -> [f32; CURVE_LUT_LEN] {
    let mut lut = [0.0f32; CURVE_LUT_LEN];
    if curve == OutputCurveKind::CustomBezier {
        let pts = parse_bezier_points(custom_bezier);
        for (i, slot) in lut.iter_mut().enumerate() {
            let x = (i as f32) / 256.0;
            *slot = eval_bezier_points(x, pts);
        }
    } else {
        for (i, slot) in lut.iter_mut().enumerate() {
            let x = (i as f32) / 256.0;
            *slot = eval_output_curve(x, curve);
        }
    }
    lut
}

/// Indica si `rescaled` cae en el único intervalo extremo de una Bézier con tangente casi vertical.
#[inline]
fn is_in_steep_bezier_edge(
    rescaled: f32,
    pts: [(f32, f32); 4],
    steep_start: bool,
    steep_end: bool,
) -> bool {
    (steep_start && rescaled > pts[0].0 && rescaled < pts[0].0 + (1.0 / 256.0))
        || (steep_end && rescaled < pts[3].0 && rescaled > pts[3].0 - (1.0 / 256.0))
}

/// Evalúa en O(1) una LUT de 257 puntos en `[0.0, 1.0]` mediante interpolación lineal acotada.
#[inline]
fn eval_curve_lut(lut: &[f32; CURVE_LUT_LEN], v: f32) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    if v <= 0.0 {
        return lut[0];
    }
    if v >= 1.0 {
        return lut[256];
    }
    let scaled = v * 256.0;
    let idx = (scaled as usize).min(255);
    let frac = scaled - (idx as f32);
    let y0 = lut[idx];
    let y1 = lut[idx + 1];
    (y0 + (y1 - y0) * frac).clamp(0.0, 1.0)
}

/// Evalúa una curva de respuesta monótona en `0.0..=1.0`, devolviendo `0.0` en `0.0` (o no finito) y `1.0` en `1.0`.
#[inline]
pub fn eval_output_curve(v: f32, curve: OutputCurveKind) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    let x = v.clamp(0.0, 1.0);
    let y = match curve {
        OutputCurveKind::Linear => x,
        OutputCurveKind::EnhancedPrecision => {
            if x <= 0.4 {
                0.8 * x
            } else if x <= 0.75 {
                x - 0.08
            } else {
                x * 1.32 - 0.32
            }
        }
        OutputCurveKind::Quadratic => x * x,
        OutputCurveKind::Cubic => x * x * x,
        OutputCurveKind::EaseoutQuad => x * (2.0 - x),
        OutputCurveKind::EaseoutCubic => {
            let u = x - 1.0;
            u * u * u + 1.0
        }
        OutputCurveKind::CustomBezier => eval_custom_bezier(x, DEFAULT_CUSTOM_BEZIER),
    };
    y.clamp(0.0, 1.0)
}

#[inline]
fn eval_axis_curve(v: f32, curve: OutputCurveKind, custom_bezier: &str) -> f32 {
    if curve == OutputCurveKind::CustomBezier {
        eval_custom_bezier(v, custom_bezier)
    } else {
        eval_output_curve(v, curve)
    }
}

/// Aplica el pipeline completo de configuración de stick en orden determinista y libre de `NaN`/`inf`:
/// `OutputMode::None`, inversión X/Y, rotación, zona muerta (`Radial`/`Axial`) + `max_zone`, curva,
/// sensibilidad, escala vertical, stick cuadrado, `anti_deadzone` y `max_output` (+ `max_output_force`).
pub fn apply_stick_axis(raw_x: u8, raw_y: u8, cfg: &StickAxisConfig) -> (u8, u8) {
    if cfg.output_mode == StickOutputMode::None {
        return (128, 128);
    }

    let mut nx = normalize_axis(raw_x);
    let mut ny = normalize_axis(raw_y);

    if cfg.invert_x {
        nx = -nx;
    }
    if cfg.invert_y {
        ny = -ny;
    }

    if cfg.rotation_deg != 0 {
        let deg = cfg.rotation_deg.clamp(-180, 180) as f32;
        let (sin_a, cos_a) = deg.to_radians().sin_cos();
        let rx = nx * cos_a - ny * sin_a;
        let ry = nx * sin_a + ny * cos_a;
        nx = rx;
        ny = ry;
    }

    let dz = sanitize_range(cfg.deadzone, 0.0, 0.95, 0.0);
    let max_zone = sanitize_range(cfg.max_zone, 0.05, 1.0, 1.0).max(dz + 1e-4);
    let adz = sanitize_range(cfg.anti_deadzone, 0.0, 0.95, 0.0);
    let max_out = sanitize_range(cfg.max_output, 0.0, 1.0, 1.0);
    let sens = sanitize_range(cfg.sensitivity, 0.1, 5.0, 1.0);
    let vscale = sanitize_range(cfg.vertical_scale, 0.0, 4.0, 1.0);
    let roundness = sanitize_range(cfg.square_stick_roundness, 0.0, 1000.0, 5.0);

    let (mut ox, mut oy) = match cfg.deadzone_type {
        DeadZoneType::Radial => {
            let mag = (nx * nx + ny * ny).sqrt();
            if !mag.is_finite() || mag <= dz || mag < 1e-6 {
                return (128, 128);
            }
            let unit_x = nx / mag;
            let unit_y = ny / mag;
            let rescaled = ((mag.min(max_zone) - dz) / (max_zone - dz)).clamp(0.0, 1.0);
            let curved = eval_axis_curve(rescaled, cfg.output_curve, &cfg.custom_bezier);
            (unit_x * curved, unit_y * curved)
        }
        DeadZoneType::Axial => {
            let ax = apply_axial_1d(nx, dz, max_zone, cfg.output_curve, &cfg.custom_bezier);
            let ay = apply_axial_1d(ny, dz, max_zone, cfg.output_curve, &cfg.custom_bezier);
            if ax == 0.0 && ay == 0.0 {
                return (128, 128);
            }
            (ax, ay)
        }
    };

    // Sensibilidad preservando el círculo unitario en modo Radial para mantener intacta la geometría de stick cuadrado.
    if (sens - 1.0).abs() > 1e-6 {
        match cfg.deadzone_type {
            DeadZoneType::Radial => {
                let mag = (ox * ox + oy * oy).sqrt();
                if mag > 1e-6 {
                    let scaled_mag = (mag * sens).min(1.0);
                    let k = scaled_mag / mag;
                    ox *= k;
                    oy *= k;
                }
            }
            DeadZoneType::Axial => {
                ox = (ox * sens).clamp(-1.0, 1.0);
                oy = (oy * sens).clamp(-1.0, 1.0);
            }
        }
    }

    // Escala vertical independiente sobre el eje Y.
    if (vscale - 1.0).abs() > 1e-6 {
        oy = (oy * vscale).clamp(-1.0, 1.0);
    }

    // Proyección círculo -> cuadrado con redondez configurable (equivalente exacto y sin singularidades a DS4SquareStick).
    if cfg.square_stick {
        let max_abs = ox.abs().max(oy.abs());
        if max_abs > 1e-6 {
            let length = (ox * ox + oy * oy).sqrt();
            let temp_val = (length / max_abs).max(1.0);
            let sq_x = ox * temp_val;
            let sq_y = oy * temp_val;
            let factor = length.min(1.0).powf(roundness);
            ox = (ox + (sq_x - ox) * factor).clamp(-1.0, 1.0);
            oy = (oy + (sq_y - oy) * factor).clamp(-1.0, 1.0);
        }
    }

    // Anti-deadzone vectorial (Radial) o por eje (Axial).
    if adz > 0.0 {
        match cfg.deadzone_type {
            DeadZoneType::Radial => {
                let mag = (ox * ox + oy * oy).sqrt();
                if mag > 1e-6 && mag < 1.0 {
                    let new_mag = (adz + mag * (1.0 - adz)).min(1.0);
                    let scale = new_mag / mag;
                    ox = (ox * scale).clamp(-1.0, 1.0);
                    oy = (oy * scale).clamp(-1.0, 1.0);
                }
            }
            DeadZoneType::Axial => {
                if ox.abs() > 1e-6 {
                    ox = (adz + ox.abs() * (1.0 - adz)).min(1.0).copysign(ox);
                }
                if oy.abs() > 1e-6 {
                    oy = (adz + oy.abs() * (1.0 - adz)).min(1.0).copysign(oy);
                }
            }
        }
    }

    // Límite de salida máxima (`max_output_force` confina siempre a círculo de radio `max_out`).
    if max_out < 1.0 || cfg.max_output_force {
        if cfg.deadzone_type == DeadZoneType::Radial || cfg.max_output_force {
            let mag = (ox * ox + oy * oy).sqrt();
            if mag > max_out && mag > 1e-6 {
                let scale = max_out / mag;
                ox *= scale;
                oy *= scale;
            }
        } else {
            ox = ox.clamp(-max_out, max_out);
            oy = oy.clamp(-max_out, max_out);
        }
    }

    (
        denormalize_axis(ox.clamp(-1.0, 1.0)),
        denormalize_axis(oy.clamp(-1.0, 1.0)),
    )
}

/// Aplica el pipeline completo de un gatillo analógico (`deadzone`, `max_zone`, `hair_trigger`,
/// curva de salida, sensibilidad, `anti_deadzone` y `max_output`).
#[inline]
pub fn apply_trigger_axis(raw: u8, cfg: &TriggerAxisConfig) -> u8 {
    let dz = sanitize_range(cfg.deadzone, 0.0, 0.95, 0.0);
    let max_zone = sanitize_range(cfg.max_zone, 0.05, 1.0, 1.0).max(dz + 1e-4);
    let adz = sanitize_range(cfg.anti_deadzone, 0.0, 0.95, 0.0);
    let max_out = sanitize_range(cfg.max_output, 0.0, 1.0, 1.0);
    let sens = sanitize_range(cfg.sensitivity, 0.1, 5.0, 1.0);

    let norm = (raw as f32) / 255.0;
    if raw == 0 || norm <= dz {
        return 0;
    }
    if cfg.hair_trigger {
        return (max_out * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    let rescaled = ((norm.min(max_zone) - dz) / (max_zone - dz)).clamp(0.0, 1.0);
    let curved = eval_axis_curve(rescaled, cfg.output_curve, &cfg.custom_bezier);
    let scaled = (curved * sens).clamp(0.0, 1.0);
    let with_adz = if adz > 0.0 && scaled > 0.0 {
        (adz + scaled * (1.0 - adz)).min(1.0)
    } else {
        scaled
    };
    let final_norm = with_adz.min(max_out).clamp(0.0, 1.0);
    (final_norm * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Aplica zona muerta radial vectorial y anti-deadzone sobre un par de ejes (0..255, centro 128).
/// Valores no finitos (`NaN`, `±inf`) en `deadzone` o `anti_deadzone` se sanean a `0.0`.
#[inline]
pub fn apply_radial_stick(x: u8, y: u8, deadzone: f32, anti_deadzone: f32) -> (u8, u8) {
    let cfg = StickAxisConfig {
        deadzone,
        anti_deadzone,
        ..StickAxisConfig::default()
    };
    apply_stick_axis(x, y, &cfg)
}

/// Aplica deadzone y modo Hair Trigger a un gatillo analógico (0..255).
#[inline]
pub fn apply_trigger(value: u8, deadzone: u8, hair_trigger: bool) -> u8 {
    if value <= deadzone {
        return 0;
    }
    if hair_trigger {
        return 255;
    }
    let span = 255u16.saturating_sub(deadzone as u16).max(1);
    let scaled = ((value - deadzone) as u16) * 255 / span;
    scaled.min(255) as u8
}

/// Escala un eje 0..255 al rango i16 de Xbox 360 (-32768..32767) con cero exacto en el centro e inversión opcional de Y.
#[inline]
pub fn scale_axis_x360(value: u8, flip_y: bool) -> i16 {
    let centered = (value as i32) - 128;
    if centered == 0 {
        return 0;
    }
    let norm = if centered > 0 {
        centered as f32 / 127.0
    } else {
        centered as f32 / 128.0
    };
    let signed = if flip_y { -norm } else { norm };
    let mapped = if signed >= 0.0 {
        (signed * 32767.0).round()
    } else {
        (signed * 32768.0).round()
    };
    mapped.clamp(i16::MIN as f32, i16::MAX as f32) as i16
}

/// Resuelve la configuración efectiva de un stick respetando cambios legados directos cuando el bloque
/// avanzado permanece en su valor base sin modificar.
fn resolve_effective_stick(
    axis: &StickAxisConfig,
    legacy_deadzone: f32,
    legacy_anti_deadzone: f32,
) -> StickAxisConfig {
    let mut cfg = axis.clone();
    let default_axis = StickAxisConfig::default();
    let x360_base = StickAxisConfig {
        deadzone: 0.06,
        ..StickAxisConfig::default()
    };
    let is_pristine_base = *axis == default_axis || *axis == x360_base;

    if !legacy_deadzone.is_finite()
        || (is_pristine_base && (legacy_deadzone - cfg.deadzone).abs() > 1e-6)
    {
        cfg.deadzone = legacy_deadzone;
    }
    if !legacy_anti_deadzone.is_finite()
        || (is_pristine_base && (legacy_anti_deadzone - cfg.anti_deadzone).abs() > 1e-6)
    {
        cfg.anti_deadzone = legacy_anti_deadzone;
    }
    cfg
}

/// Resuelve la configuración efectiva de gatillos L2/R2 respetando cambios legados directos sobre
/// `trigger_deadzone` o `hair_trigger` cuando ambos gatillos permanecen en su estado base.
fn resolve_effective_triggers(profile: &ProfileConfig) -> (TriggerAxisConfig, TriggerAxisConfig) {
    let mut l2 = profile.l2_axis.clone();
    let mut r2 = profile.r2_axis.clone();

    let base_false = TriggerAxisConfig::default();
    let base_true = TriggerAxisConfig {
        hair_trigger: true,
        ..TriggerAxisConfig::default()
    };
    let both_pristine =
        (l2 == base_false || l2 == base_true) && (r2 == base_false || r2 == base_true) && l2 == r2;

    if both_pristine {
        let current_dz_u8 = (l2.deadzone * 255.0).round().clamp(0.0, 255.0) as u8;
        if current_dz_u8 != profile.trigger_deadzone {
            let dz = (profile.trigger_deadzone as f32 / 255.0).clamp(0.0, 0.95);
            l2.deadzone = dz;
            r2.deadzone = dz;
        }
        if l2.hair_trigger != profile.hair_trigger {
            l2.hair_trigger = profile.hair_trigger;
            r2.hair_trigger = profile.hair_trigger;
        }
    }

    (l2, r2)
}

/// Configuración precompilada de un stick analógico (`LS` o `RS`) con LUT de 257 puntos
/// y parámetros geométricos/trigonométricos saneados para evaluación zero-alloc.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledStickAxis {
    pub output_mode: StickOutputMode,
    pub deadzone_type: DeadZoneType,
    pub deadzone: f32,
    pub max_zone: f32,
    pub inv_zone_span: f32,
    pub anti_deadzone: f32,
    pub max_output: f32,
    pub max_output_force: bool,
    pub vertical_scale: f32,
    pub has_vertical_scale: bool,
    pub sensitivity: f32,
    pub has_sensitivity: bool,
    pub square_stick: bool,
    pub square_stick_roundness: f32,
    pub has_rotation: bool,
    pub rot_sin: f32,
    pub rot_cos: f32,
    pub fuzz: u8,
    pub anti_snapback: bool,
    pub anti_snapback_delta_sq: f32,
    pub anti_snapback_timeout_ms: u64,
    pub invert_x: bool,
    pub invert_y: bool,
    /// LUT de 257 puntos uniformes en `[0.0, 1.0]` para la curva de respuesta del stick.
    pub curve_lut: [f32; 257],
    output_curve: OutputCurveKind,
    bezier_pts: [(f32, f32); 4],
    tiny_curve_threshold: f32,
    steep_bezier_start: bool,
    steep_bezier_end: bool,
}

impl CompiledStickAxis {
    /// Precompila una configuración de stick resolviendo constantes y generando la LUT de curva.
    pub fn from_config(cfg: &StickAxisConfig) -> Self {
        let deadzone = sanitize_range(cfg.deadzone, 0.0, 0.95, 0.0);
        let max_zone = sanitize_range(cfg.max_zone, 0.05, 1.0, 1.0).max(deadzone + 1e-4);
        let inv_zone_span = 1.0 / (max_zone - deadzone);
        let anti_deadzone = sanitize_range(cfg.anti_deadzone, 0.0, 0.95, 0.0);
        let max_output = sanitize_range(cfg.max_output, 0.0, 1.0, 1.0);
        let sensitivity = sanitize_range(cfg.sensitivity, 0.1, 5.0, 1.0);
        let vertical_scale = sanitize_range(cfg.vertical_scale, 0.0, 4.0, 1.0);
        let square_stick_roundness = sanitize_range(cfg.square_stick_roundness, 0.0, 1000.0, 5.0);
        let has_rotation = cfg.rotation_deg != 0;
        let (rot_sin, rot_cos) = if has_rotation {
            (cfg.rotation_deg.clamp(-180, 180) as f32)
                .to_radians()
                .sin_cos()
        } else {
            (0.0, 1.0)
        };
        let delta = sanitize_range(cfg.anti_snapback_delta, 1.0, 255.0, 135.0);
        let bezier_pts = if cfg.output_curve == OutputCurveKind::CustomBezier {
            parse_bezier_points(&cfg.custom_bezier)
        } else {
            [(0.0, 0.0), (0.25, 0.25), (0.75, 0.75), (1.0, 1.0)]
        };
        let steep_bezier_start = cfg.output_curve == OutputCurveKind::CustomBezier
            && (bezier_pts[1].0 - bezier_pts[0].0).abs() < 0.02;
        let steep_bezier_end = cfg.output_curve == OutputCurveKind::CustomBezier
            && (bezier_pts[3].0 - bezier_pts[2].0).abs() < 0.02;
        let tiny_curve_threshold = if anti_deadzone > 0.0 {
            let min_y_scale = if vertical_scale > 1e-6 {
                vertical_scale.min(1.0)
            } else {
                1.0
            };
            let min_scale = (sensitivity.min(1.0) * min_y_scale).max(1e-3);
            (1e-4 / min_scale).min(0.05)
        } else {
            0.0
        };

        Self {
            output_mode: cfg.output_mode,
            deadzone_type: cfg.deadzone_type,
            deadzone,
            max_zone,
            inv_zone_span,
            anti_deadzone,
            max_output,
            max_output_force: cfg.max_output_force,
            vertical_scale,
            has_vertical_scale: (vertical_scale - 1.0).abs() > 1e-6,
            sensitivity,
            has_sensitivity: (sensitivity - 1.0).abs() > 1e-6,
            square_stick: cfg.square_stick,
            square_stick_roundness,
            has_rotation,
            rot_sin,
            rot_cos,
            fuzz: cfg.fuzz,
            anti_snapback: cfg.anti_snapback,
            anti_snapback_delta_sq: delta * delta,
            anti_snapback_timeout_ms: cfg.anti_snapback_timeout_ms as u64,
            invert_x: cfg.invert_x,
            invert_y: cfg.invert_y,
            curve_lut: build_curve_lut(cfg.output_curve, &cfg.custom_bezier),
            output_curve: cfg.output_curve,
            bezier_pts,
            tiny_curve_threshold,
            steep_bezier_start,
            steep_bezier_end,
        }
    }

    /// Evalúa la curva en O(1) mediante la LUT de 257 puntos, refinando únicamente en la franja
    /// sub-umbral del escalón `anti_deadzone` o en extremos singulares de tangente vertical en Bézier.
    #[inline]
    fn eval_curve(&self, rescaled: f32) -> f32 {
        if is_in_steep_bezier_edge(
            rescaled,
            self.bezier_pts,
            self.steep_bezier_start,
            self.steep_bezier_end,
        ) {
            return eval_bezier_points(rescaled, self.bezier_pts);
        }
        let y = eval_curve_lut(&self.curve_lut, rescaled);
        if y < self.tiny_curve_threshold {
            if self.output_curve == OutputCurveKind::CustomBezier {
                eval_bezier_points(rescaled, self.bezier_pts)
            } else {
                eval_output_curve(rescaled, self.output_curve)
            }
        } else {
            y
        }
    }

    #[inline]
    fn apply_axial_1d(&self, v: f32) -> f32 {
        let av = v.abs();
        if !av.is_finite() || av <= self.deadzone || av < 1e-6 {
            return 0.0;
        }
        let rescaled =
            ((av.min(self.max_zone) - self.deadzone) * self.inv_zone_span).clamp(0.0, 1.0);
        self.eval_curve(rescaled).copysign(v)
    }

    /// Evalúa el pipeline completo del stick en ruta caliente usando la LUT precalculada sin asignaciones.
    #[inline]
    pub fn apply(&self, raw_x: u8, raw_y: u8) -> (u8, u8) {
        if self.output_mode == StickOutputMode::None {
            return (128, 128);
        }

        let mut nx = normalize_axis(raw_x);
        let mut ny = normalize_axis(raw_y);

        if self.invert_x {
            nx = -nx;
        }
        if self.invert_y {
            ny = -ny;
        }

        if self.has_rotation {
            let rx = nx * self.rot_cos - ny * self.rot_sin;
            let ry = nx * self.rot_sin + ny * self.rot_cos;
            nx = rx;
            ny = ry;
        }

        let (mut ox, mut oy) = match self.deadzone_type {
            DeadZoneType::Radial => {
                let mag = (nx * nx + ny * ny).sqrt();
                if !mag.is_finite() || mag <= self.deadzone || mag < 1e-6 {
                    return (128, 128);
                }
                let inv_mag = 1.0 / mag;
                let unit_x = nx * inv_mag;
                let unit_y = ny * inv_mag;
                let rescaled =
                    ((mag.min(self.max_zone) - self.deadzone) * self.inv_zone_span).clamp(0.0, 1.0);
                let curved = self.eval_curve(rescaled);
                (unit_x * curved, unit_y * curved)
            }
            DeadZoneType::Axial => {
                let ax = self.apply_axial_1d(nx);
                let ay = self.apply_axial_1d(ny);
                if ax == 0.0 && ay == 0.0 {
                    return (128, 128);
                }
                (ax, ay)
            }
        };

        if self.has_sensitivity {
            match self.deadzone_type {
                DeadZoneType::Radial => {
                    let mag = (ox * ox + oy * oy).sqrt();
                    if mag > 1e-6 {
                        let scaled_mag = (mag * self.sensitivity).min(1.0);
                        let k = scaled_mag / mag;
                        ox *= k;
                        oy *= k;
                    }
                }
                DeadZoneType::Axial => {
                    ox = (ox * self.sensitivity).clamp(-1.0, 1.0);
                    oy = (oy * self.sensitivity).clamp(-1.0, 1.0);
                }
            }
        }

        if self.has_vertical_scale {
            oy = (oy * self.vertical_scale).clamp(-1.0, 1.0);
        }

        if self.square_stick {
            let max_abs = ox.abs().max(oy.abs());
            if max_abs > 1e-6 {
                let length = (ox * ox + oy * oy).sqrt();
                let temp_val = (length / max_abs).max(1.0);
                let sq_x = ox * temp_val;
                let sq_y = oy * temp_val;
                let factor = length.min(1.0).powf(self.square_stick_roundness);
                ox = (ox + (sq_x - ox) * factor).clamp(-1.0, 1.0);
                oy = (oy + (sq_y - oy) * factor).clamp(-1.0, 1.0);
            }
        }

        if self.anti_deadzone > 0.0 {
            match self.deadzone_type {
                DeadZoneType::Radial => {
                    let mag = (ox * ox + oy * oy).sqrt();
                    if mag > 1e-6 && mag < 1.0 {
                        let new_mag = (self.anti_deadzone + mag * (1.0 - self.anti_deadzone)).min(1.0);
                        let scale = new_mag / mag;
                        ox = (ox * scale).clamp(-1.0, 1.0);
                        oy = (oy * scale).clamp(-1.0, 1.0);
                    }
                }
                DeadZoneType::Axial => {
                    if ox.abs() > 1e-6 {
                        ox = (self.anti_deadzone + ox.abs() * (1.0 - self.anti_deadzone))
                            .min(1.0)
                            .copysign(ox);
                    }
                    if oy.abs() > 1e-6 {
                        oy = (self.anti_deadzone + oy.abs() * (1.0 - self.anti_deadzone))
                            .min(1.0)
                            .copysign(oy);
                    }
                }
            }
        }

        if self.max_output < 1.0 || self.max_output_force {
            if self.deadzone_type == DeadZoneType::Radial || self.max_output_force {
                let mag = (ox * ox + oy * oy).sqrt();
                if mag > self.max_output && mag > 1e-6 {
                    let scale = self.max_output / mag;
                    ox *= scale;
                    oy *= scale;
                }
            } else {
                ox = ox.clamp(-self.max_output, self.max_output);
                oy = oy.clamp(-self.max_output, self.max_output);
            }
        }

        (
            denormalize_axis(ox.clamp(-1.0, 1.0)),
            denormalize_axis(oy.clamp(-1.0, 1.0)),
        )
    }
}

/// Configuración precompilada de un gatillo analógico (`L2` o `R2`) con LUT de 257 puntos
/// y soporte zero-alloc de Rapid Trigger en la ruta caliente.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledTriggerAxis {
    pub deadzone: f32,
    pub max_zone: f32,
    pub inv_zone_span: f32,
    pub anti_deadzone: f32,
    pub max_output: f32,
    pub hair_trigger_output: u8,
    pub sensitivity: f32,
    pub hair_trigger: bool,
    pub rapid_trigger: bool,
    pub rapid_trigger_press_sens: u8,
    pub rapid_trigger_release_sens: u8,
    /// LUT de 257 puntos uniformes en `[0.0, 1.0]` para la curva de respuesta del gatillo.
    pub curve_lut: [f32; 257],
    bezier_pts: [(f32, f32); 4],
    steep_bezier_start: bool,
    steep_bezier_end: bool,
}

impl CompiledTriggerAxis {
    /// Precompila una configuración de gatillo saneando límites y generando la LUT de curva.
    pub fn from_config(cfg: &TriggerAxisConfig) -> Self {
        let deadzone = sanitize_range(cfg.deadzone, 0.0, 0.95, 0.0);
        let max_zone = sanitize_range(cfg.max_zone, 0.05, 1.0, 1.0).max(deadzone + 1e-4);
        let inv_zone_span = 1.0 / (max_zone - deadzone);
        let anti_deadzone = sanitize_range(cfg.anti_deadzone, 0.0, 0.95, 0.0);
        let max_output = sanitize_range(cfg.max_output, 0.0, 1.0, 1.0);
        let hair_trigger_output = (max_output * 255.0).round().clamp(0.0, 255.0) as u8;
        let sensitivity = sanitize_range(cfg.sensitivity, 0.1, 5.0, 1.0);
        let rapid_trigger_press_sens = cfg.rapid_trigger_press_sensitivity.clamp(1, 120);
        let rapid_trigger_release_sens = cfg.rapid_trigger_release_sensitivity.clamp(1, 120);
        let bezier_pts = if cfg.output_curve == OutputCurveKind::CustomBezier {
            parse_bezier_points(&cfg.custom_bezier)
        } else {
            [(0.0, 0.0), (0.25, 0.25), (0.75, 0.75), (1.0, 1.0)]
        };
        let steep_bezier_start = cfg.output_curve == OutputCurveKind::CustomBezier
            && (bezier_pts[1].0 - bezier_pts[0].0).abs() < 0.02;
        let steep_bezier_end = cfg.output_curve == OutputCurveKind::CustomBezier
            && (bezier_pts[3].0 - bezier_pts[2].0).abs() < 0.02;

        Self {
            deadzone,
            max_zone,
            inv_zone_span,
            anti_deadzone,
            max_output,
            hair_trigger_output,
            sensitivity,
            hair_trigger: cfg.hair_trigger,
            rapid_trigger: cfg.rapid_trigger,
            rapid_trigger_press_sens,
            rapid_trigger_release_sens,
            curve_lut: build_curve_lut(cfg.output_curve, &cfg.custom_bezier),
            bezier_pts,
            steep_bezier_start,
            steep_bezier_end,
        }
    }

    /// Evalúa el gatillo con soporte zero-alloc de Rapid Trigger; cuando `rapid_trigger == false` delega a `apply`.
    #[inline]
    pub fn apply_with_rapid_trigger(&self, raw: u8, state: &mut RapidTriggerState) -> u8 {
        if self.rapid_trigger {
            eval_rapid_trigger(
                raw,
                self.deadzone,
                self.hair_trigger_output,
                self.rapid_trigger_press_sens,
                self.rapid_trigger_release_sens,
                state,
            )
        } else {
            state.reset();
            self.apply(raw)
        }
    }

    /// Evalúa el pipeline completo del gatillo en ruta caliente usando la LUT precalculada sin asignaciones.
    #[inline]
    pub fn apply(&self, raw: u8) -> u8 {
        let norm = (raw as f32) / 255.0;
        if raw == 0 || norm <= self.deadzone {
            return 0;
        }
        if self.hair_trigger {
            return self.hair_trigger_output;
        }

        let rescaled =
            ((norm.min(self.max_zone) - self.deadzone) * self.inv_zone_span).clamp(0.0, 1.0);
        let curved = if is_in_steep_bezier_edge(
            rescaled,
            self.bezier_pts,
            self.steep_bezier_start,
            self.steep_bezier_end,
        ) {
            eval_bezier_points(rescaled, self.bezier_pts)
        } else {
            eval_curve_lut(&self.curve_lut, rescaled)
        };
        let scaled = (curved * self.sensitivity).clamp(0.0, 1.0);
        let with_adz = if self.anti_deadzone > 0.0 && scaled > 0.0 {
            (self.anti_deadzone + scaled * (1.0 - self.anti_deadzone)).min(1.0)
        } else {
            scaled
        };
        let final_norm = with_adz.min(self.max_output).clamp(0.0, 1.0);
        (final_norm * 255.0).round().clamp(0.0, 255.0) as u8
    }
}

/// Perfil precompilado con ejes LS/RS y gatillos L2/R2 resueltos junto a sus tablas LUT de 257 puntos,
/// listo para mapear estados en ruta caliente sin `String` ni `clone()`.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledProfile {
    pub ls: CompiledStickAxis,
    pub rs: CompiledStickAxis,
    pub l2: CompiledTriggerAxis,
    pub r2: CompiledTriggerAxis,
}

/// Precompila un `ProfileConfig` fusionando campos legados y generando las LUT de curva para LS, RS, L2 y R2.
pub fn compile_profile(profile: &ProfileConfig) -> CompiledProfile {
    let ls_cfg = resolve_effective_stick(
        &profile.ls_axis,
        profile.left_stick_deadzone,
        profile.left_stick_anti_deadzone,
    );
    let rs_cfg = resolve_effective_stick(
        &profile.rs_axis,
        profile.right_stick_deadzone,
        profile.right_stick_anti_deadzone,
    );
    let (l2_cfg, r2_cfg) = resolve_effective_triggers(profile);

    CompiledProfile {
        ls: CompiledStickAxis::from_config(&ls_cfg),
        rs: CompiledStickAxis::from_config(&rs_cfg),
        l2: CompiledTriggerAxis::from_config(&l2_cfg),
        r2: CompiledTriggerAxis::from_config(&r2_cfg),
    }
}

/// Aplica la calibración física de sticks (`LS`/`RS`) y gatillos (`L2`/`R2`) en ruta caliente sin asignaciones,
/// antes de cualquier deadzone, curva o filtro de perfil.
#[inline]
pub fn apply_hardware_calibration(
    raw: &ControllerState,
    cal: &ControllerCalibration,
) -> ControllerState {
    let mut out = *raw;
    let (lx, ly) = cal.ls.apply(raw.lx, raw.ly);
    let (rx, ry) = cal.rs.apply(raw.rx, raw.ry);
    out.lx = lx;
    out.ly = ly;
    out.rx = rx;
    out.ry = ry;
    out.l2 = cal.l2.apply(raw.l2);
    out.r2 = cal.r2.apply(raw.r2);
    out
}

/// Aplica calibración física opcional, overrides de debounce por botón, Rapid Trigger y el perfil precompilado
/// en ruta caliente sin asignaciones ni clonaciones.
pub fn map_controller_state_calibrated(
    raw: &ControllerState,
    cal: Option<&ControllerCalibration>,
    button_debounce_overrides: &[Option<u16>; 18],
    compiled: &CompiledProfile,
    profile: &ProfileConfig,
    runtime: &mut AxisRuntimeState,
    now_ms: u64,
) -> ControllerState {
    let src = match cal {
        Some(c) => apply_hardware_calibration(raw, c),
        None => *raw,
    };
    let mut out = src;

    let (ls_sb_x, ls_sb_y) = runtime.ls.apply_anti_snapback_params(
        src.lx,
        src.ly,
        compiled.ls.anti_snapback,
        compiled.ls.anti_snapback_timeout_ms,
        compiled.ls.anti_snapback_delta_sq,
        now_ms,
    );
    let (ls_fz_x, ls_fz_y) = runtime.ls.apply_fuzz(ls_sb_x, ls_sb_y, compiled.ls.fuzz);
    let (lx, ly) = compiled.ls.apply(ls_fz_x, ls_fz_y);

    let (rs_sb_x, rs_sb_y) = runtime.rs.apply_anti_snapback_params(
        src.rx,
        src.ry,
        compiled.rs.anti_snapback,
        compiled.rs.anti_snapback_timeout_ms,
        compiled.rs.anti_snapback_delta_sq,
        now_ms,
    );
    let (rs_fz_x, rs_fz_y) = runtime.rs.apply_fuzz(rs_sb_x, rs_sb_y, compiled.rs.fuzz);
    let (rx, ry) = compiled.rs.apply(rs_fz_x, rs_fz_y);

    out.lx = lx;
    out.ly = ly;
    out.rx = rx;
    out.ry = ry;
    out.l2 = compiled
        .l2
        .apply_with_rapid_trigger(src.l2, &mut runtime.l2_rt);
    out.r2 = compiled
        .r2
        .apply_with_rapid_trigger(src.r2, &mut runtime.r2_rt);
    out.l2_btn = out.l2 > 0;
    out.r2_btn = out.r2 > 0;
    runtime.buttons.apply(
        &mut out,
        profile.button_debounce_ms,
        button_debounce_overrides,
        now_ms,
    );
    let mut mapped = apply_button_remaps(&out, &profile.button_remaps);
    apply_ds4_trigger_mode(&mut mapped, profile.ds4_trigger_output_mode);
    mapped
}

/// Aplica el perfil precompilado al estado crudo del mando en ruta caliente sin asignaciones ni clonaciones,
/// usando estado temporal por slot para `fuzz`, `anti_snapback`, Rapid Trigger y debouncing de botones.
pub fn map_controller_state_compiled(
    raw: &ControllerState,
    compiled: &CompiledProfile,
    profile: &ProfileConfig,
    runtime: &mut AxisRuntimeState,
    now_ms: u64,
) -> ControllerState {
    map_controller_state_calibrated(raw, None, &[None; 18], compiled, profile, runtime, now_ms)
}

#[inline]
fn apply_trigger_axis_with_runtime(
    raw: u8,
    cfg: &TriggerAxisConfig,
    state: &mut RapidTriggerState,
) -> u8 {
    if cfg.rapid_trigger {
        let dz = sanitize_range(cfg.deadzone, 0.0, 0.95, 0.0);
        let max_out = sanitize_range(cfg.max_output, 0.0, 1.0, 1.0);
        let active_output = (max_out * 255.0).round().clamp(0.0, 255.0) as u8;
        eval_rapid_trigger(
            raw,
            dz,
            active_output,
            cfg.rapid_trigger_press_sensitivity,
            cfg.rapid_trigger_release_sensitivity,
            state,
        )
    } else {
        state.reset();
        apply_trigger_axis(raw, cfg)
    }
}

/// Aplica el perfil activo al estado crudo del mando utilizando estado temporal por slot para `fuzz`, `anti_snapback`, Rapid Trigger y debounce.
pub fn map_controller_state_with_runtime(
    raw: &ControllerState,
    profile: &ProfileConfig,
    runtime: &mut AxisRuntimeState,
    now_ms: u64,
) -> ControllerState {
    let mut out = *raw;
    let ls_cfg = resolve_effective_stick(
        &profile.ls_axis,
        profile.left_stick_deadzone,
        profile.left_stick_anti_deadzone,
    );
    let rs_cfg = resolve_effective_stick(
        &profile.rs_axis,
        profile.right_stick_deadzone,
        profile.right_stick_anti_deadzone,
    );
    let (l2_cfg, r2_cfg) = resolve_effective_triggers(profile);

    let (ls_sb_x, ls_sb_y) = runtime
        .ls
        .apply_anti_snapback(raw.lx, raw.ly, &ls_cfg, now_ms);
    let (ls_fz_x, ls_fz_y) = runtime.ls.apply_fuzz(ls_sb_x, ls_sb_y, ls_cfg.fuzz);
    let (lx, ly) = apply_stick_axis(ls_fz_x, ls_fz_y, &ls_cfg);

    let (rs_sb_x, rs_sb_y) = runtime
        .rs
        .apply_anti_snapback(raw.rx, raw.ry, &rs_cfg, now_ms);
    let (rs_fz_x, rs_fz_y) = runtime.rs.apply_fuzz(rs_sb_x, rs_sb_y, rs_cfg.fuzz);
    let (rx, ry) = apply_stick_axis(rs_fz_x, rs_fz_y, &rs_cfg);

    out.lx = lx;
    out.ly = ly;
    out.rx = rx;
    out.ry = ry;
    out.l2 = apply_trigger_axis_with_runtime(raw.l2, &l2_cfg, &mut runtime.l2_rt);
    out.r2 = apply_trigger_axis_with_runtime(raw.r2, &r2_cfg, &mut runtime.r2_rt);
    out.l2_btn = out.l2 > 0;
    out.r2_btn = out.r2 > 0;
    runtime
        .buttons
        .apply(&mut out, profile.button_debounce_ms, &[None; 18], now_ms);
    let mut mapped = apply_button_remaps(&out, &profile.button_remaps);
    apply_ds4_trigger_mode(&mut mapped, profile.ds4_trigger_output_mode);
    mapped
}

/// Aplica el perfil activo al estado crudo del mando físico sin filtros temporales de estado.
pub fn map_controller_state(raw: &ControllerState, profile: &ProfileConfig) -> ControllerState {
    let mut out = *raw;
    let ls_cfg = resolve_effective_stick(
        &profile.ls_axis,
        profile.left_stick_deadzone,
        profile.left_stick_anti_deadzone,
    );
    let rs_cfg = resolve_effective_stick(
        &profile.rs_axis,
        profile.right_stick_deadzone,
        profile.right_stick_anti_deadzone,
    );
    let (l2_cfg, r2_cfg) = resolve_effective_triggers(profile);

    let (lx, ly) = apply_stick_axis(raw.lx, raw.ly, &ls_cfg);
    let (rx, ry) = apply_stick_axis(raw.rx, raw.ry, &rs_cfg);
    out.lx = lx;
    out.ly = ly;
    out.rx = rx;
    out.ry = ry;
    out.l2 = apply_trigger_axis(raw.l2, &l2_cfg);
    out.r2 = apply_trigger_axis(raw.r2, &r2_cfg);
    out.l2_btn = out.l2 > 0;
    out.r2_btn = out.r2 > 0;
    let mut mapped = apply_button_remaps(&out, &profile.button_remaps);
    apply_ds4_trigger_mode(&mut mapped, profile.ds4_trigger_output_mode);
    mapped
}

/// Ajusta los gatillos L2/R2 del estado virtual según el modo DS4 configurado
/// (`AnalogOnly` limpia `l2_btn`/`r2_btn`; `ButtonOnly` convierte a `0`/`255` digital).
pub fn apply_ds4_trigger_mode(state: &mut ControllerState, mode: Ds4TriggerOutputMode) {
    match mode {
        Ds4TriggerOutputMode::DefaultBoth => {}
        Ds4TriggerOutputMode::AnalogOnly => {
            state.l2_btn = false;
            state.r2_btn = false;
        }
        Ds4TriggerOutputMode::ButtonOnly => {
            let l2_pressed = state.l2_btn || state.l2 > 0;
            state.l2_btn = l2_pressed;
            state.l2 = if l2_pressed { 255 } else { 0 };

            let r2_pressed = state.r2_btn || state.r2 > 0;
            state.r2_btn = r2_pressed;
            state.r2 = if r2_pressed { 255 } else { 0 };
        }
    }
}

/// Calcula el color efectivo de la barra de luz según perfil, batería, modo de carga (Rainbow/Pulse/Battery),
/// modo de alerta (Pulse/Flash), `flash_color` y brillo máximo `lightbar_brightness_pct`.
pub fn compute_lightbar_color(
    profile: &ProfileConfig,
    battery: u8,
    charging: bool,
    elapsed_ms: u64,
) -> RgbColor {
    let level = battery.min(100) as f32 / 100.0;
    let battery_color = lerp_rgb(profile.low_battery_color, profile.lightbar_color, level);
    let base_color = if profile.lightbar_cycle_sec > 0 {
        rainbow_color(elapsed_ms, profile.lightbar_cycle_sec)
    } else if profile.led_as_battery {
        battery_color
    } else {
        profile.lightbar_color
    };

    let mut color = if charging {
        match profile.lightbar_charging_mode {
            LightbarChargingMode::Normal => base_color,
            LightbarChargingMode::Rainbow => rainbow_color(elapsed_ms, profile.lightbar_cycle_sec),
            LightbarChargingMode::Pulse => {
                let period_ms = u64::from(profile.lightbar_cycle_sec.max(2)) * 1000;
                let phase = (elapsed_ms % period_ms) as f32 / period_ms as f32;
                let factor = 0.5 * (1.0 - (2.0 * PI * phase).cos());
                let pulse_base = if profile.led_as_battery {
                    battery_color
                } else {
                    profile.lightbar_color
                };
                lerp_rgb(RgbColor::OFF, pulse_base, factor)
            }
            LightbarChargingMode::Battery => battery_color,
        }
    } else if battery <= profile.flash_at_battery {
        match profile.lightbar_alert_mode {
            LightbarAlertMode::Pulse => {
                // Onda senoidal suave de 1.6 s (0 en 0 ms, pico 1.0 en 800 ms).
                let phase = (elapsed_ms % 1600) as f32 / 1600.0;
                let factor = 0.5 * (1.0 - (2.0 * PI * phase).cos());
                lerp_rgb(RgbColor::OFF, profile.flash_color, factor)
            }
            LightbarAlertMode::Flash => {
                // Parpadeo binario limpio de 1.0 s (encendido 500 ms, apagado 500 ms).
                if (elapsed_ms % 1000) < 500 {
                    profile.flash_color
                } else {
                    RgbColor::OFF
                }
            }
        }
    } else {
        base_color
    };

    let brightness_pct = profile.lightbar_brightness_pct.min(100);
    if brightness_pct < 100 {
        let scale = brightness_pct as f32 / 100.0;
        color = RgbColor {
            r: (color.r as f32 * scale).round().clamp(0.0, 255.0) as u8,
            g: (color.g as f32 * scale).round().clamp(0.0, 255.0) as u8,
            b: (color.b as f32 * scale).round().clamp(0.0, 255.0) as u8,
        };
    }

    color
}

/// Rueda cromática HSV→RGB continua con periodo `cycle_sec.max(2)` segundos.
#[inline]
fn rainbow_color(elapsed_ms: u64, cycle_sec: u16) -> RgbColor {
    let period_ms = u64::from(cycle_sec.max(2)) * 1000;
    let hue_deg = ((elapsed_ms % period_ms) as f32 / period_ms as f32) * 360.0;
    hsv_to_rgb(hue_deg, 1.0, 1.0)
}

#[inline]
fn hsv_to_rgb(hue_deg: f32, sat: f32, val: f32) -> RgbColor {
    let h = hue_deg.rem_euclid(360.0);
    let c = val.clamp(0.0, 1.0) * sat.clamp(0.0, 1.0);
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = val.clamp(0.0, 1.0) - c;
    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    RgbColor {
        r: ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        g: ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        b: ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    }
}

#[inline]
fn apply_axial_1d(
    v: f32,
    dz: f32,
    max_zone: f32,
    curve: OutputCurveKind,
    custom_bezier: &str,
) -> f32 {
    let av = v.abs();
    if !av.is_finite() || av <= dz || av < 1e-6 {
        return 0.0;
    }
    let rescaled = ((av.min(max_zone) - dz) / (max_zone - dz)).clamp(0.0, 1.0);
    eval_axis_curve(rescaled, curve, custom_bezier).copysign(v)
}

#[inline]
fn sanitize_range(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

#[inline]
fn normalize_axis(value: u8) -> f32 {
    let centered = (value as i32) - 128;
    if centered >= 0 {
        centered as f32 / 127.0
    } else {
        centered as f32 / 128.0
    }
}

#[inline]
fn denormalize_axis(norm: f32) -> u8 {
    if !norm.is_finite() {
        return 128;
    }
    let v = if norm >= 0.0 {
        128.0 + norm * 127.0
    } else {
        128.0 + norm * 128.0
    };
    v.round().clamp(0.0, 255.0) as u8
}

#[inline]
fn lerp_rgb(a: RgbColor, b: RgbColor, t: f32) -> RgbColor {
    let k = t.clamp(0.0, 1.0);
    RgbColor {
        r: (a.r as f32 + (b.r as f32 - a.r as f32) * k).round() as u8,
        g: (a.g as f32 + (b.g as f32 - a.g as f32) * k).round() as u8,
        b: (a.b as f32 + (b.b as f32 - a.b as f32) * k).round() as u8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radial_deadzone_zeros_center_and_preserves_edges() {
        assert_eq!(apply_radial_stick(132, 125, 0.08, 0.0), (128, 128));
        assert_eq!(apply_radial_stick(255, 128, 0.10, 0.0), (255, 128));
        assert_eq!(apply_radial_stick(0, 128, 0.10, 0.0), (0, 128));
        let (ax, ay) = apply_radial_stick(145, 128, 0.08, 0.20);
        assert!(ax > 150 && ay == 128);
    }

    #[test]
    fn hair_trigger_snaps_above_deadzone() {
        assert_eq!(apply_trigger(10, 12, true), 0);
        assert_eq!(apply_trigger(13, 12, true), 255);
        assert_eq!(apply_trigger(13, 12, false), 1);
        assert_eq!(apply_trigger(255, 12, false), 255);
    }

    #[test]
    fn x360_axis_scale_inverts_y_correctly() {
        assert_eq!(scale_axis_x360(128, false), 0);
        assert_eq!(scale_axis_x360(255, false), i16::MAX);
        assert_eq!(scale_axis_x360(0, false), i16::MIN);
        assert_eq!(scale_axis_x360(0, true), i16::MAX);
        assert_eq!(scale_axis_x360(255, true), i16::MIN);
    }

    #[test]
    fn lightbar_blends_by_battery_and_pulses_low() {
        let profile = ProfileConfig::default_x360();
        let full = compute_lightbar_color(&profile, 100, false, 0);
        assert_eq!(full, profile.lightbar_color);
        let half = compute_lightbar_color(&profile, 50, false, 0);
        assert_eq!(half, RgbColor::new(132, 73, 89));
        let low_off = compute_lightbar_color(&profile, 15, false, 0);
        let low_peak = compute_lightbar_color(&profile, 15, false, 800);
        assert_eq!(low_off, RgbColor::OFF);
        assert_eq!(low_peak, profile.low_battery_color);
    }

    #[test]
    fn map_controller_state_applies_button_remaps_alongside_axes_and_triggers() {
        use crate::remap::{ButtonRemapEntry, GamepadButton};

        let mut profile = ProfileConfig::default_x360();
        profile.button_remaps = vec![
            ButtonRemapEntry {
                from: GamepadButton::Cross,
                to: Some(GamepadButton::R1),
            },
            ButtonRemapEntry {
                from: GamepadButton::R1,
                to: Some(GamepadButton::Cross),
            },
            ButtonRemapEntry {
                from: GamepadButton::Ps,
                to: None,
            },
        ];

        let raw = ControllerState {
            lx: 130, // dentro de deadzone 0.06 -> 128
            r2: 20,  // por encima de trigger_deadzone 5 con hair_trigger -> 255
            cross: true,
            ps: true,
            ..ControllerState::default()
        };

        let mapped = map_controller_state(&raw, &profile);
        assert_eq!(mapped.lx, 128);
        assert_eq!(mapped.r2, 255);
        assert!(mapped.r2_btn);
        assert!(!mapped.cross);
        assert!(mapped.r1);
        assert!(!mapped.ps);
    }

    #[test]
    fn radial_deadzone_sanitizes_nan_and_infinity_without_locking_stick() {
        // NaN o infinito jamás deben clavar el stick en (0, 0).
        assert_eq!(apply_radial_stick(128, 128, f32::NAN, f32::NAN), (128, 128));
        assert_eq!(apply_radial_stick(200, 128, f32::NAN, 0.0), (200, 128));
        assert_eq!(apply_radial_stick(200, 128, 0.0, f32::NAN), (200, 128));
        assert_eq!(
            apply_radial_stick(200, 128, f32::INFINITY, f32::NEG_INFINITY),
            (200, 128)
        );

        let mut profile = ProfileConfig::default_x360();
        profile.left_stick_deadzone = f32::NAN;
        profile.left_stick_anti_deadzone = f32::INFINITY;
        profile.right_stick_deadzone = f32::NEG_INFINITY;
        profile.right_stick_anti_deadzone = f32::NAN;

        let raw = ControllerState {
            lx: 200,
            ly: 128,
            rx: 128,
            ry: 64,
            ..ControllerState::default()
        };
        let mapped = map_controller_state(&raw, &profile);
        assert_eq!((mapped.lx, mapped.ly), (200, 128));
        assert_eq!((mapped.rx, mapped.ry), (128, 64));
    }

    #[test]
    fn map_controller_state_harmonizes_trigger_remaps_with_deadzone_and_hair_trigger() {
        use crate::remap::{ButtonRemapEntry, GamepadButton};

        // Caso A: L2 deshabilitado (`L2Btn -> None`) y Cross remapeado a L2 (`Cross -> L2Btn`).
        let mut profile = ProfileConfig::default_x360();
        profile.trigger_deadzone = 10;
        profile.hair_trigger = true;
        profile.button_remaps = vec![
            ButtonRemapEntry {
                from: GamepadButton::L2Btn,
                to: None,
            },
            ButtonRemapEntry {
                from: GamepadButton::Cross,
                to: Some(GamepadButton::L2Btn),
            },
        ];

        // Apretar L2 físico no debe disparar el gatillo porque L2Btn está deshabilitado.
        let only_l2 = ControllerState {
            l2: 200,
            ..ControllerState::default()
        };
        let mapped_disabled = map_controller_state(&only_l2, &profile);
        assert_eq!(mapped_disabled.l2, 0);
        assert!(!mapped_disabled.l2_btn);

        // Pulsar Cross sí dispara L2 al máximo (255) aunque raw.l2 sea 0.
        let cross_pressed = ControllerState {
            cross: true,
            l2: 0,
            ..ControllerState::default()
        };
        let mapped_cross = map_controller_state(&cross_pressed, &profile);
        assert_eq!(mapped_cross.l2, 255);
        assert!(mapped_cross.l2_btn);
        assert!(!mapped_cross.cross);

        // Caso B: L2 remapeado a Cross respeta trigger_deadzone y no dispara el gatillo L2.
        profile.hair_trigger = false;
        profile.button_remaps = vec![ButtonRemapEntry {
            from: GamepadButton::L2Btn,
            to: Some(GamepadButton::Cross),
        }];
        let below_dz = ControllerState {
            l2: 10,
            r2: 132,
            ..ControllerState::default()
        };
        let mapped_below = map_controller_state(&below_dz, &profile);
        assert!(!mapped_below.cross);
        assert_eq!(mapped_below.l2, 0);
        assert!(mapped_below.r2 > 0 && mapped_below.r2 < 255);

        let above_dz = ControllerState {
            l2: 80,
            ..ControllerState::default()
        };
        let mapped_above = map_controller_state(&above_dz, &profile);
        assert!(mapped_above.cross);
        assert_eq!(mapped_above.l2, 0);
        assert!(!mapped_above.l2_btn);
    }

    #[test]
    fn output_curves_are_monotonic_bounded_and_match_expected_shapes() {
        for curve in OutputCurveKind::ALL {
            assert!((eval_output_curve(0.0, curve) - 0.0).abs() < 1e-6);
            assert!((eval_output_curve(1.0, curve) - 1.0).abs() < 1e-6);
            assert_eq!(eval_output_curve(f32::NAN, curve), 0.0);
            assert_eq!(eval_output_curve(f32::INFINITY, curve), 0.0);
            assert_eq!(eval_output_curve(-0.5, curve), 0.0);
            assert!((eval_output_curve(2.5, curve) - 1.0).abs() < 1e-6);

            let mut prev = 0.0f32;
            for step in 0..=100 {
                let x = step as f32 / 100.0;
                let y = eval_output_curve(x, curve);
                assert!(y.is_finite() && (0.0..=1.0).contains(&y));
                assert!(
                    y + 1e-6 >= prev,
                    "curva {curve:?} no monótona en x={x}: {y} < {prev}"
                );
                prev = y;
            }
        }

        assert!((eval_output_curve(0.4, OutputCurveKind::EnhancedPrecision) - 0.32).abs() < 1e-6);
        assert!((eval_output_curve(0.75, OutputCurveKind::EnhancedPrecision) - 0.67).abs() < 1e-6);
        assert!((eval_output_curve(0.5, OutputCurveKind::Quadratic) - 0.25).abs() < 1e-6);
        assert!((eval_output_curve(0.5, OutputCurveKind::Cubic) - 0.125).abs() < 1e-6);
        assert!((eval_output_curve(0.5, OutputCurveKind::EaseoutQuad) - 0.75).abs() < 1e-6);
        assert!((eval_output_curve(0.5, OutputCurveKind::EaseoutCubic) - 0.875).abs() < 1e-6);
    }

    #[test]
    fn stick_axis_distinguishes_axial_vs_radial_and_supports_none_and_invert() {
        // Entrada con X grande (0.50) y Y pequeño (0.10) bajo deadzone = 0.20.
        let radial_cfg = StickAxisConfig {
            deadzone_type: DeadZoneType::Radial,
            deadzone: 0.20,
            ..StickAxisConfig::default()
        };
        let axial_cfg = StickAxisConfig {
            deadzone_type: DeadZoneType::Axial,
            deadzone: 0.20,
            ..StickAxisConfig::default()
        };

        let (rx, ry) = apply_stick_axis(192, 141, &radial_cfg);
        let (ax, ay) = apply_stick_axis(192, 141, &axial_cfg);
        assert!(rx > 128 && ry > 128, "Radial debe conservar Y fuera de centro: ({rx}, {ry})");
        assert!(ax > 128 && ay == 128, "Axial debe anular Y dentro de su deadzone: ({ax}, {ay})");

        // OutputMode::None siempre centra el stick.
        let none_cfg = StickAxisConfig {
            output_mode: StickOutputMode::None,
            ..StickAxisConfig::default()
        };
        assert_eq!(apply_stick_axis(255, 0, &none_cfg), (128, 128));

        // Inversión independiente de X e Y en Radial (ejes cardinales) y Axial (esquinas completas).
        let inv_cfg = StickAxisConfig {
            deadzone: 0.0,
            invert_x: true,
            invert_y: true,
            ..StickAxisConfig::default()
        };
        assert_eq!(apply_stick_axis(255, 128, &inv_cfg), (0, 128));
        assert_eq!(apply_stick_axis(128, 0, &inv_cfg), (128, 255));
        let inv_axial = StickAxisConfig {
            deadzone_type: DeadZoneType::Axial,
            ..inv_cfg
        };
        assert_eq!(apply_stick_axis(255, 0, &inv_axial), (0, 255));
    }

    #[test]
    fn stick_axis_rotation_90_square_stick_vertical_scale_sensitivity_and_max_output() {
        // Rotación +90°: derecha (255, 128) -> abajo (128, 255); arriba (128, 0) -> derecha (255, 128).
        let rot90 = StickAxisConfig {
            deadzone: 0.0,
            rotation_deg: 90,
            ..StickAxisConfig::default()
        };
        assert_eq!(apply_stick_axis(255, 128, &rot90), (128, 255));
        assert_eq!(apply_stick_axis(128, 0, &rot90), (255, 128));

        // Stick cuadrado: una diagonal sobre el borde circular (~0.707, ~0.707) alcanza la esquina (255, 255).
        let diag_x = 218u8; // (218-128)/127 ≈ 0.7087
        let diag_y = 218u8;
        let round_cfg = StickAxisConfig {
            deadzone: 0.0,
            square_stick: false,
            ..StickAxisConfig::default()
        };
        let square_cfg = StickAxisConfig {
            deadzone: 0.0,
            square_stick: true,
            square_stick_roundness: 5.0,
            ..StickAxisConfig::default()
        };
        let (ux, uy) = apply_stick_axis(diag_x, diag_y, &round_cfg);
        let (sx, sy) = apply_stick_axis(diag_x, diag_y, &square_cfg);
        assert!(sx > ux && sy > uy, "square_stick debe expandir diagonales: ({sx},{sy}) vs ({ux},{uy})");
        assert_eq!((sx, sy), (255, 255));
        // Ejes cardinales no se deforman.
        assert_eq!(apply_stick_axis(255, 128, &square_cfg), (255, 128));
        assert_eq!(apply_stick_axis(128, 0, &square_cfg), (128, 0));

        // max_output_force confina incluso la esquina cuadrada de vuelta al círculo unitario.
        let forced_cfg = StickAxisConfig {
            max_output_force: true,
            ..square_cfg.clone()
        };
        let (fx, fy) = apply_stick_axis(diag_x, diag_y, &forced_cfg);
        assert!(fx < 230 && fy < 230, "max_output_force debe confinar al círculo: ({fx},{fy})");

        // Escala vertical 0.5 reduce a la mitad el eje Y sin alterar X.
        let vscale_cfg = StickAxisConfig {
            deadzone: 0.0,
            vertical_scale: 0.5,
            ..StickAxisConfig::default()
        };
        let (vx, vy) = apply_stick_axis(255, 128, &vscale_cfg);
        assert_eq!((vx, vy), (255, 128));
        let (_, vy_down) = apply_stick_axis(128, 255, &vscale_cfg);
        assert!((vy_down as i32 - 192).abs() <= 1, "vy_down={vy_down}");

        // Sensibilidad 2.0 duplica deflexión media y max_output 0.5 limita la salida final.
        let sens_cfg = StickAxisConfig {
            deadzone: 0.0,
            sensitivity: 2.0,
            ..StickAxisConfig::default()
        };
        let (sens_x, _) = apply_stick_axis(160, 128, &sens_cfg); // +32 -> +64 (~192)
        assert!((sens_x as i32 - 192).abs() <= 1, "sens_x={sens_x}");

        let cap_cfg = StickAxisConfig {
            deadzone: 0.0,
            max_output: 0.5,
            ..StickAxisConfig::default()
        };
        let (cap_x, _) = apply_stick_axis(255, 128, &cap_cfg);
        assert!((cap_x as i32 - 192).abs() <= 1, "cap_x={cap_x}");
    }

    #[test]
    fn trigger_axis_applies_curve_deadzone_max_zone_anti_deadzone_sensitivity_and_hair_trigger() {
        let quad_cfg = TriggerAxisConfig {
            deadzone: 0.0,
            max_zone: 1.0,
            anti_deadzone: 0.0,
            max_output: 1.0,
            sensitivity: 1.0,
            output_curve: OutputCurveKind::Quadratic,
            hair_trigger: false,
            ..TriggerAxisConfig::default()
        };
        let linear_cfg = TriggerAxisConfig {
            output_curve: OutputCurveKind::Linear,
            ..quad_cfg.clone()
        };
        let mid_quad = apply_trigger_axis(128, &quad_cfg);
        let mid_lin = apply_trigger_axis(128, &linear_cfg);
        assert!(mid_quad < mid_lin && (mid_quad as i32 - 64).abs() <= 2);
        assert_eq!(apply_trigger_axis(0, &quad_cfg), 0);
        assert_eq!(apply_trigger_axis(255, &quad_cfg), 255);

        let tuned = TriggerAxisConfig {
            deadzone: 0.10,
            max_zone: 0.80,
            anti_deadzone: 0.20,
            max_output: 0.90,
            sensitivity: 1.0,
            output_curve: OutputCurveKind::Linear,
            hair_trigger: false,
            ..TriggerAxisConfig::default()
        };
        assert_eq!(apply_trigger_axis(25, &tuned), 0); // <= 0.10
        let just_above = apply_trigger_axis(30, &tuned);
        assert!(just_above >= 50, "anti_deadzone 0.20 debe elevar el piso: {just_above}");
        let capped = apply_trigger_axis(255, &tuned);
        assert!((capped as i32 - 230).abs() <= 1, "max_output 0.90 -> ~230, obtenido {capped}");

        let hair = TriggerAxisConfig {
            deadzone: 0.05,
            max_output: 0.80,
            hair_trigger: true,
            ..TriggerAxisConfig::default()
        };
        assert_eq!(apply_trigger_axis(10, &hair), 0);
        assert_eq!(apply_trigger_axis(20, &hair), 204);
    }

    #[test]
    fn runtime_state_enforces_fuzz_and_anti_snapback() {
        let mut profile = ProfileConfig::default_x360();
        profile.ls_axis = StickAxisConfig {
            deadzone: 0.0,
            fuzz: 8,
            ..StickAxisConfig::default()
        };
        profile.rs_axis = StickAxisConfig {
            deadzone: 0.0,
            anti_snapback: true,
            anti_snapback_delta: 135.0,
            anti_snapback_timeout_ms: 50,
            ..StickAxisConfig::default()
        };
        profile.sync_from_axes();

        let mut rt = AxisRuntimeState::default();

        // Fuzz en LS: cambio menor o igual a 8 desde (128,128) se suprime.
        let s1 = ControllerState {
            lx: 133,
            ly: 128,
            ..ControllerState::default()
        };
        let o1 = map_controller_state_with_runtime(&s1, &profile, &mut rt, 0);
        assert_eq!(o1.lx, 128);

        // Cambio mayor a 8 actualiza el valor retenido.
        let s2 = ControllerState {
            lx: 160,
            ly: 128,
            ..ControllerState::default()
        };
        let o2 = map_controller_state_with_runtime(&s2, &profile, &mut rt, 10);
        assert_eq!(o2.lx, 160);

        // Micro-variación posterior (160 -> 164, delta 4 <= 8) mantiene 160.
        let s3 = ControllerState {
            lx: 164,
            ly: 128,
            ..ControllerState::default()
        };
        let o3 = map_controller_state_with_runtime(&s3, &profile, &mut rt, 20);
        assert_eq!(o3.lx, 160);

        // Extremo 255 siempre pasa de inmediato aunque el salto fuera <= fuzz.
        let s4 = ControllerState {
            lx: 255,
            ly: 128,
            ..ControllerState::default()
        };
        let o4 = map_controller_state_with_runtime(&s4, &profile, &mut rt, 30);
        assert_eq!(o4.lx, 255);

        // Anti-snapback en RS: desplazamiento a derecha (255, 128) en t=100 ms y rebote rápido a (90, 128) en t=120 ms.
        let rs_right = ControllerState {
            rx: 255,
            ry: 128,
            ..ControllerState::default()
        };
        let out_right = map_controller_state_with_runtime(&rs_right, &profile, &mut rt, 100);
        assert_eq!(out_right.rx, 255);

        let rs_rebound = ControllerState {
            rx: 90,
            ry: 128,
            ..ControllerState::default()
        };
        let out_rebound = map_controller_state_with_runtime(&rs_rebound, &profile, &mut rt, 120);
        assert_eq!(
            (out_rebound.rx, out_rebound.ry),
            (128, 128),
            "rebote rápido cruzando el centro debe suprimirse"
        );

        // Pasado el timeout (>50 ms), empujar conscientemente hacia (90, 128) sí produce salida.
        let out_after_timeout =
            map_controller_state_with_runtime(&rs_rebound, &profile, &mut rt, 200);
        assert_eq!(out_after_timeout.rx, 90);
    }

    #[test]
    fn nan_and_infinity_in_stick_and_trigger_configs_never_produce_garbage() {
        let hostile_stick = StickAxisConfig {
            deadzone: f32::NAN,
            max_zone: f32::INFINITY,
            anti_deadzone: f32::NEG_INFINITY,
            max_output: f32::NAN,
            vertical_scale: f32::INFINITY,
            sensitivity: f32::NAN,
            square_stick: true,
            square_stick_roundness: f32::NAN,
            anti_snapback: true,
            anti_snapback_delta: f32::NAN,
            ..StickAxisConfig::default()
        };
        let (x, y) = apply_stick_axis(200, 128, &hostile_stick);
        assert_eq!((x, y), (200, 128));
        assert_eq!(apply_stick_axis(128, 128, &hostile_stick), (128, 128));

        let hostile_trigger = TriggerAxisConfig {
            deadzone: f32::NAN,
            max_zone: f32::NEG_INFINITY,
            anti_deadzone: f32::INFINITY,
            max_output: f32::NAN,
            sensitivity: f32::NAN,
            output_curve: OutputCurveKind::Cubic,
            hair_trigger: false,
            ..TriggerAxisConfig::default()
        };
        assert_eq!(apply_trigger_axis(0, &hostile_trigger), 0);
        assert_eq!(apply_trigger_axis(255, &hostile_trigger), 255);
    }

    #[test]
    fn lightbar_applies_brightness_and_custom_flash_color() {
        let mut profile = ProfileConfig::default_x360();
        profile.led_as_battery = false;
        profile.lightbar_color = RgbColor::new(100, 200, 50);
        profile.lightbar_brightness_pct = 50;
        profile.flash_color = RgbColor::new(200, 100, 0);

        assert_eq!(
            compute_lightbar_color(&profile, 80, false, 0),
            RgbColor::new(50, 100, 25)
        );
        // En batería baja pulsa con `flash_color` escalado por el brillo al 50%.
        assert_eq!(
            compute_lightbar_color(&profile, 10, false, 800),
            RgbColor::new(100, 50, 0)
        );

        profile.lightbar_brightness_pct = 0;
        assert_eq!(compute_lightbar_color(&profile, 100, false, 0), RgbColor::OFF);
    }

    #[test]
    fn custom_bezier_parses_evaluates_safely_and_drives_sticks_and_triggers() {
        // Parseo válido y fallback ante basura/NaN.
        let pts = parse_bezier_points("0.0,0.0, 0.2,0.8, 0.8,0.2, 1.0,1.0");
        assert_eq!(pts, [(0.0, 0.0), (0.2, 0.8), (0.8, 0.2), (1.0, 1.0)]);
        let fallback = parse_bezier_points("basura, NaN, 1.0");
        assert_eq!(fallback, [(0.0, 0.0), (0.25, 0.25), (0.75, 0.75), (1.0, 1.0)]);

        // Curva identidad por defecto.
        assert!((eval_custom_bezier(0.0, DEFAULT_CUSTOM_BEZIER) - 0.0).abs() < 1e-6);
        assert!((eval_custom_bezier(0.5, DEFAULT_CUSTOM_BEZIER) - 0.5).abs() < 1e-4);
        assert!((eval_custom_bezier(1.0, DEFAULT_CUSTOM_BEZIER) - 1.0).abs() < 1e-6);
        assert_eq!(eval_custom_bezier(f32::NAN, DEFAULT_CUSTOM_BEZIER), 0.0);
        assert_eq!(eval_custom_bezier(f32::INFINITY, DEFAULT_CUSTOM_BEZIER), 0.0);

        // Curva cóncava (respuesta rápida al inicio) vs convexa (precisión al centro).
        let fast_spec = "0.0,0.0, 0.0,0.8, 0.4,1.0, 1.0,1.0";
        let slow_spec = "0.0,0.0, 0.6,0.0, 1.0,0.2, 1.0,1.0";
        let y_fast = eval_custom_bezier(0.5, fast_spec);
        let y_slow = eval_custom_bezier(0.5, slow_spec);
        assert!(y_fast > 0.75, "y_fast={y_fast}");
        assert!(y_slow < 0.25, "y_slow={y_slow}");

        // Integración en apply_stick_axis y apply_trigger_axis.
        let stick_fast = StickAxisConfig {
            deadzone: 0.0,
            output_curve: OutputCurveKind::CustomBezier,
            custom_bezier: fast_spec.to_string(),
            ..StickAxisConfig::default()
        };
        let stick_slow = StickAxisConfig {
            deadzone: 0.0,
            output_curve: OutputCurveKind::CustomBezier,
            custom_bezier: slow_spec.to_string(),
            ..StickAxisConfig::default()
        };
        let (fx, _) = apply_stick_axis(192, 128, &stick_fast);
        let (sx, _) = apply_stick_axis(192, 128, &stick_slow);
        assert!(fx > sx + 50, "fx={fx} debería superar ampliamente a sx={sx}");

        let trig_fast = TriggerAxisConfig {
            deadzone: 0.0,
            output_curve: OutputCurveKind::CustomBezier,
            custom_bezier: fast_spec.to_string(),
            ..TriggerAxisConfig::default()
        };
        let trig_slow = TriggerAxisConfig {
            deadzone: 0.0,
            output_curve: OutputCurveKind::CustomBezier,
            custom_bezier: slow_spec.to_string(),
            ..TriggerAxisConfig::default()
        };
        let tf = apply_trigger_axis(128, &trig_fast);
        let ts = apply_trigger_axis(128, &trig_slow);
        assert!(tf > ts + 100, "tf={tf}, ts={ts}");
    }

    #[test]
    fn button_debouncing_stabilizes_chatter_without_affecting_zero_ms() {
        let mut profile = ProfileConfig::default_x360();
        let mut rt = AxisRuntimeState::default();

        // Con 0 ms los flancos pasan inmediatamente aunque ocurran en el mismo milisegundo.
        profile.button_debounce_ms = 0;
        let pressed = ControllerState {
            cross: true,
            ..ControllerState::default()
        };
        let released = ControllerState::default();
        assert!(map_controller_state_with_runtime(&pressed, &profile, &mut rt, 10).cross);
        assert!(!map_controller_state_with_runtime(&released, &profile, &mut rt, 10).cross);
        assert!(map_controller_state_with_runtime(&pressed, &profile, &mut rt, 10).cross);

        // Con 30 ms los rebotes rápidos por debajo de 30 ms se estabilizan.
        rt.reset();
        profile.button_debounce_ms = 30;
        assert!(map_controller_state_with_runtime(&pressed, &profile, &mut rt, 100).cross);
        // Rebote rápido a false tras 10 ms (<30 ms) se suprime -> sigue true.
        assert!(map_controller_state_with_runtime(&released, &profile, &mut rt, 110).cross);
        // Rebote rápido a false tras 29 ms (<30 ms) se suprime -> sigue true.
        assert!(map_controller_state_with_runtime(&released, &profile, &mut rt, 129).cross);
        // Tras 30 ms (>=30 ms) el flanco de liberación sí se confirma.
        assert!(!map_controller_state_with_runtime(&released, &profile, &mut rt, 130).cross);
        // Rebote rápido a true tras 15 ms (<30 ms) se suprime -> sigue false.
        assert!(!map_controller_state_with_runtime(&pressed, &profile, &mut rt, 145).cross);
        // Tras otros 30 ms (>=30 ms) vuelve a registrar la pulsación.
        assert!(map_controller_state_with_runtime(&pressed, &profile, &mut rt, 160).cross);
    }

    #[test]
    fn lightbar_charging_modes_rainbow_pulse_battery_and_flash_alert() {
        let mut profile = ProfileConfig::default_x360();
        profile.lightbar_color = RgbColor::new(0, 200, 100);
        profile.low_battery_color = RgbColor::new(200, 0, 0);
        profile.flash_color = RgbColor::new(255, 80, 0);
        profile.lightbar_brightness_pct = 100;
        profile.led_as_battery = false;

        // Rainbow al cargar: ciclo mínimo 2 s -> 0 ms rojo, 1000 ms cian, 667 ms verde.
        profile.lightbar_charging_mode = LightbarChargingMode::Rainbow;
        profile.lightbar_cycle_sec = 0; // usa max(2) = 2000 ms
        assert_eq!(
            compute_lightbar_color(&profile, 50, true, 0),
            RgbColor::new(255, 0, 0)
        );
        assert_eq!(
            compute_lightbar_color(&profile, 50, true, 1000),
            RgbColor::new(0, 255, 255)
        );

        // Rainbow con 6 s/ciclo y brillo al 50%.
        profile.lightbar_cycle_sec = 6;
        profile.lightbar_brightness_pct = 50;
        assert_eq!(
            compute_lightbar_color(&profile, 50, true, 2000),
            RgbColor::new(0, 128, 0)
        );

        // Pulse al cargar (onda senoidal suave): 0 en 0 ms, pico en mitad del ciclo.
        profile.lightbar_charging_mode = LightbarChargingMode::Pulse;
        profile.lightbar_cycle_sec = 4;
        profile.lightbar_brightness_pct = 100;
        assert_eq!(compute_lightbar_color(&profile, 50, true, 0), RgbColor::OFF);
        assert_eq!(
            compute_lightbar_color(&profile, 50, true, 2000),
            profile.lightbar_color
        );
        let mid_pulse = compute_lightbar_color(&profile, 50, true, 1000);
        assert_eq!(mid_pulse, RgbColor::new(0, 100, 50));

        // Battery al cargar: mezcla low_battery_color -> lightbar_color aunque led_as_battery sea false.
        profile.lightbar_charging_mode = LightbarChargingMode::Battery;
        assert_eq!(
            compute_lightbar_color(&profile, 50, true, 0),
            RgbColor::new(100, 100, 50)
        );

        // Alerta de batería baja en modo Flash (parpadeo binario estricto).
        profile.lightbar_cycle_sec = 0;
        profile.lightbar_alert_mode = LightbarAlertMode::Flash;
        assert_eq!(
            compute_lightbar_color(&profile, 10, false, 100),
            profile.flash_color
        );
        assert_eq!(
            compute_lightbar_color(&profile, 10, false, 600),
            RgbColor::OFF
        );
    }

    #[test]
    fn apply_ds4_trigger_mode_handles_default_analog_only_and_button_only() {
        let base = ControllerState {
            l2: 120,
            l2_btn: true,
            r2: 0,
            r2_btn: true,
            ..ControllerState::default()
        };

        let mut both = base;
        apply_ds4_trigger_mode(&mut both, Ds4TriggerOutputMode::DefaultBoth);
        assert_eq!((both.l2, both.l2_btn, both.r2, both.r2_btn), (120, true, 0, true));

        let mut analog = base;
        apply_ds4_trigger_mode(&mut analog, Ds4TriggerOutputMode::AnalogOnly);
        assert_eq!((analog.l2, analog.l2_btn, analog.r2, analog.r2_btn), (120, false, 0, false));

        let mut button_only = ControllerState {
            l2: 30,
            l2_btn: false,
            r2: 0,
            r2_btn: false,
            ..ControllerState::default()
        };
        apply_ds4_trigger_mode(&mut button_only, Ds4TriggerOutputMode::ButtonOnly);
        assert_eq!(
            (button_only.l2, button_only.l2_btn, button_only.r2, button_only.r2_btn),
            (255, true, 0, false)
        );
    }

    #[test]
    fn compiled_profile_matches_runtime_within_1_lsb_across_curves_and_triggers() {
        let curve_cases: &[(OutputCurveKind, &str)] = &[
            (OutputCurveKind::Linear, DEFAULT_CUSTOM_BEZIER),
            (OutputCurveKind::Quadratic, DEFAULT_CUSTOM_BEZIER),
            (OutputCurveKind::Cubic, DEFAULT_CUSTOM_BEZIER),
            (OutputCurveKind::EaseoutQuad, DEFAULT_CUSTOM_BEZIER),
            (OutputCurveKind::EaseoutCubic, DEFAULT_CUSTOM_BEZIER),
            (OutputCurveKind::EnhancedPrecision, DEFAULT_CUSTOM_BEZIER),
            (
                OutputCurveKind::CustomBezier,
                "0.0,0.0, 0.2,0.8, 0.8,0.2, 1.0,1.0",
            ),
            (
                OutputCurveKind::CustomBezier,
                "0.0,0.0, 0.4,0.1, 0.6,0.9, 1.0,1.0",
            ),
            (
                OutputCurveKind::CustomBezier,
                "0.0,0.0, 0.1,0.75, 0.45,1.0, 1.0,1.0",
            ),
            (
                OutputCurveKind::CustomBezier,
                "0.0,0.0, 0.0,0.8, 0.4,1.0, 1.0,1.0",
            ),
            (
                OutputCurveKind::CustomBezier,
                "0.0,0.0, 0.6,0.0, 1.0,0.2, 1.0,1.0",
            ),
        ];

        for &(curve, bezier_spec) in curve_cases {
            for &hair_trigger in &[false, true] {
                let mut profile = ProfileConfig::default_x360();
                profile.ls_axis = StickAxisConfig {
                    deadzone_type: DeadZoneType::Radial,
                    deadzone: 0.07,
                    max_zone: 0.94,
                    anti_deadzone: 0.08,
                    max_output: 0.96,
                    sensitivity: 1.15,
                    vertical_scale: 0.85,
                    output_curve: curve,
                    custom_bezier: bezier_spec.to_string(),
                    ..StickAxisConfig::default()
                };
                profile.rs_axis = StickAxisConfig {
                    deadzone_type: DeadZoneType::Axial,
                    deadzone: 0.05,
                    max_zone: 0.92,
                    anti_deadzone: 0.06,
                    max_output: 0.95,
                    sensitivity: 1.25,
                    output_curve: curve,
                    custom_bezier: bezier_spec.to_string(),
                    ..StickAxisConfig::default()
                };
                profile.l2_axis = TriggerAxisConfig {
                    deadzone: 0.04,
                    max_zone: 0.90,
                    anti_deadzone: 0.05,
                    max_output: 0.95,
                    sensitivity: 1.1,
                    output_curve: curve,
                    hair_trigger,
                    custom_bezier: bezier_spec.to_string(),
                    ..TriggerAxisConfig::default()
                };
                profile.r2_axis = TriggerAxisConfig {
                    deadzone: 0.08,
                    max_zone: 1.0,
                    anti_deadzone: 0.0,
                    max_output: 1.0,
                    sensitivity: 1.0,
                    output_curve: curve,
                    hair_trigger: !hair_trigger,
                    custom_bezier: bezier_spec.to_string(),
                    ..TriggerAxisConfig::default()
                };
                profile.sync_from_axes();

                let compiled = compile_profile(&profile);
                let mut rt_ref = AxisRuntimeState::default();
                let mut rt_cmp = AxisRuntimeState::default();

                for v in 0u8..=255u8 {
                    let sweeps = [
                        (v, 128u8, v, 128u8),
                        (128u8, v, 128u8, v),
                        (v, v, v, 255 - v),
                        (v, 200u8, 60u8, v),
                    ];
                    for (lx, ly, rx, ry) in sweeps {
                        let raw = ControllerState {
                            lx,
                            ly,
                            rx,
                            ry,
                            l2: v,
                            r2: 255 - v,
                            ..ControllerState::default()
                        };
                        let expected =
                            map_controller_state_with_runtime(&raw, &profile, &mut rt_ref, 0);
                        let actual = map_controller_state_compiled(
                            &raw,
                            &compiled,
                            &profile,
                            &mut rt_cmp,
                            0,
                        );
                        assert!(
                            (actual.lx as i16 - expected.lx as i16).abs() <= 1,
                            "LS.x divergencia > 1 LSB en curve={curve:?} v={v}: actual={} expected={}",
                            actual.lx,
                            expected.lx
                        );
                        assert!(
                            (actual.ly as i16 - expected.ly as i16).abs() <= 1,
                            "LS.y divergencia > 1 LSB en curve={curve:?} v={v}: actual={} expected={}",
                            actual.ly,
                            expected.ly
                        );
                        assert!(
                            (actual.rx as i16 - expected.rx as i16).abs() <= 1,
                            "RS.x divergencia > 1 LSB en curve={curve:?} v={v}: actual={} expected={}",
                            actual.rx,
                            expected.rx
                        );
                        assert!(
                            (actual.ry as i16 - expected.ry as i16).abs() <= 1,
                            "RS.y divergencia > 1 LSB en curve={curve:?} v={v}: actual={} expected={}",
                            actual.ry,
                            expected.ry
                        );
                        assert!(
                            (actual.l2 as i16 - expected.l2 as i16).abs() <= 1,
                            "L2 divergencia > 1 LSB en curve={curve:?} hair={hair_trigger} v={v}: actual={} expected={}",
                            actual.l2,
                            expected.l2
                        );
                        assert!(
                            (actual.r2 as i16 - expected.r2 as i16).abs() <= 1,
                            "R2 divergencia > 1 LSB en curve={curve:?} hair={} v={v}: actual={} expected={}",
                            !hair_trigger,
                            actual.r2,
                            expected.r2
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn compiled_profile_matches_runtime_for_square_stick_rotation_radial_axial_and_stateful_filters() {
        use crate::remap::{ButtonRemapEntry, GamepadButton};

        for &dz_type in &[DeadZoneType::Radial, DeadZoneType::Axial] {
            for &force_circle in &[false, true] {
                let mut profile = ProfileConfig::default_x360();
                profile.ls_axis = StickAxisConfig {
                    deadzone_type: dz_type,
                    deadzone: 0.06,
                    max_zone: 0.95,
                    anti_deadzone: 0.10,
                    max_output: 0.90,
                    max_output_force: force_circle,
                    sensitivity: 1.2,
                    vertical_scale: 0.9,
                    output_curve: OutputCurveKind::EnhancedPrecision,
                    square_stick: true,
                    square_stick_roundness: 5.0,
                    rotation_deg: 35,
                    invert_x: true,
                    invert_y: false,
                    fuzz: 4,
                    anti_snapback: true,
                    anti_snapback_delta: 135.0,
                    anti_snapback_timeout_ms: 50,
                    ..StickAxisConfig::default()
                };
                profile.rs_axis = StickAxisConfig {
                    output_mode: StickOutputMode::None,
                    ..StickAxisConfig::default()
                };
                profile.l2_axis.hair_trigger = true;
                profile.l2_axis.max_output = 0.80;
                profile.button_debounce_ms = 20;
                profile.ds4_trigger_output_mode = Ds4TriggerOutputMode::DefaultBoth;
                profile.button_remaps = vec![ButtonRemapEntry {
                    from: GamepadButton::Cross,
                    to: Some(GamepadButton::R1),
                }];
                profile.sync_from_axes();

                let compiled = compile_profile(&profile);
                let mut rt_ref = AxisRuntimeState::default();
                let mut rt_cmp = AxisRuntimeState::default();

                for step in 0u8..=255u8 {
                    let now_ms = u64::from(step) * 5;
                    let raw = ControllerState {
                        lx: step,
                        ly: 255 - step,
                        rx: step,
                        ry: step,
                        l2: step,
                        r2: step,
                        cross: (step % 7) < 3,
                        ..ControllerState::default()
                    };
                    let expected =
                        map_controller_state_with_runtime(&raw, &profile, &mut rt_ref, now_ms);
                    let actual = map_controller_state_compiled(
                        &raw,
                        &compiled,
                        &profile,
                        &mut rt_cmp,
                        now_ms,
                    );
                    assert!(
                        (actual.lx as i16 - expected.lx as i16).abs() <= 1,
                        "SquareStick LS.x dz={dz_type:?} force={force_circle} step={step}: {} vs {}",
                        actual.lx,
                        expected.lx
                    );
                    assert!(
                        (actual.ly as i16 - expected.ly as i16).abs() <= 1,
                        "SquareStick LS.y dz={dz_type:?} force={force_circle} step={step}: {} vs {}",
                        actual.ly,
                        expected.ly
                    );
                    assert_eq!((actual.rx, actual.ry), (128, 128));
                    assert_eq!(actual.l2, expected.l2);
                    assert_eq!(actual.r2, expected.r2);
                    assert_eq!(actual.cross, expected.cross);
                    assert_eq!(actual.r1, expected.r1);
                }
            }
        }
    }

    #[test]
    fn compiled_profile_merges_legacy_fields_and_sanitizes_hostile_floats() {
        let mut legacy = ProfileConfig::default_x360();
        legacy.left_stick_deadzone = 0.25;
        legacy.left_stick_anti_deadzone = 0.15;
        legacy.trigger_deadzone = 30;
        legacy.hair_trigger = false;
        let compiled = compile_profile(&legacy);

        let mut rt_ref = AxisRuntimeState::default();
        let mut rt_cmp = AxisRuntimeState::default();
        for v in 0u8..=255u8 {
            let raw = ControllerState {
                lx: v,
                ly: 128,
                l2: v,
                r2: v,
                ..ControllerState::default()
            };
            let expected = map_controller_state_with_runtime(&raw, &legacy, &mut rt_ref, 0);
            let actual = map_controller_state_compiled(&raw, &compiled, &legacy, &mut rt_cmp, 0);
            assert!((actual.lx as i16 - expected.lx as i16).abs() <= 1);
            assert!((actual.l2 as i16 - expected.l2 as i16).abs() <= 1);
            assert!((actual.r2 as i16 - expected.r2 as i16).abs() <= 1);
        }

        let mut hostile = ProfileConfig::default_x360();
        hostile.left_stick_deadzone = f32::NAN;
        hostile.left_stick_anti_deadzone = f32::INFINITY;
        hostile.right_stick_deadzone = f32::NEG_INFINITY;
        hostile.l2_axis.deadzone = f32::NAN;
        hostile.l2_axis.output_curve = OutputCurveKind::CustomBezier;
        hostile.l2_axis.custom_bezier = "NaN, inf, basura".to_string();
        let compiled_hostile = compile_profile(&hostile);
        assert!(compiled_hostile.ls.curve_lut.iter().all(|v| v.is_finite()));
        assert!(compiled_hostile.l2.curve_lut.iter().all(|v| v.is_finite()));

        let raw = ControllerState {
            lx: 200,
            ly: 128,
            rx: 128,
            ry: 64,
            l2: 180,
            ..ControllerState::default()
        };
        let mut rt_a = AxisRuntimeState::default();
        let mut rt_b = AxisRuntimeState::default();
        let expected = map_controller_state_with_runtime(&raw, &hostile, &mut rt_a, 0);
        let actual = map_controller_state_compiled(&raw, &compiled_hostile, &hostile, &mut rt_b, 0);
        assert_eq!((actual.lx, actual.ly, actual.rx, actual.ry), (expected.lx, expected.ly, expected.rx, expected.ry));
        assert!((actual.l2 as i16 - expected.l2 as i16).abs() <= 1);
    }

    #[test]
    fn rapid_trigger_in_compiled_trigger_axis_actuates_and_releases_mid_travel() {
        let cfg = TriggerAxisConfig {
            deadzone: 0.02, // ~5 cuentas crudas
            max_output: 0.90, // 230
            rapid_trigger: true,
            rapid_trigger_press_sensitivity: 10,
            rapid_trigger_release_sensitivity: 8,
            ..TriggerAxisConfig::default()
        };
        let compiled = CompiledTriggerAxis::from_config(&cfg);
        assert!(compiled.rapid_trigger);
        assert_eq!(compiled.rapid_trigger_press_sens, 10);
        assert_eq!(compiled.rapid_trigger_release_sens, 8);

        let mut rt = RapidTriggerState::default();
        // Dentro de deadzone -> siempre 0.
        assert_eq!(compiled.apply_with_rapid_trigger(0, &mut rt), 0);
        assert_eq!(compiled.apply_with_rapid_trigger(5, &mut rt), 0);
        // Sube 7 desde 5 (<10) -> aún inactivo.
        assert_eq!(compiled.apply_with_rapid_trigger(12, &mut rt), 0);
        // Sube 10 desde 5 (5 + 10 = 15) -> activa al max_output (230).
        assert_eq!(compiled.apply_with_rapid_trigger(15, &mut rt), 230);
        // Continúa presionando hasta 180 -> sigue activo y actualiza pico.
        assert_eq!(compiled.apply_with_rapid_trigger(180, &mut rt), 230);
        // Suelta solo 5 (<8) -> sigue activo.
        assert_eq!(compiled.apply_with_rapid_trigger(175, &mut rt), 230);
        // Suelta 8 desde el pico 180 (172) -> libera inmediatamente en mitad del recorrido.
        assert_eq!(compiled.apply_with_rapid_trigger(172, &mut rt), 0);
        // Baja aún más a 150 -> actualiza trough_low a 150.
        assert_eq!(compiled.apply_with_rapid_trigger(150, &mut rt), 0);
        // Sube 9 desde 150 (<10) -> aún inactivo.
        assert_eq!(compiled.apply_with_rapid_trigger(159, &mut rt), 0);
        // Sube 10 desde 150 (160) -> reactiva instantáneamente sin volver a 0.
        assert_eq!(compiled.apply_with_rapid_trigger(160, &mut rt), 230);
        // Al caer dentro de la deadzone libera sin importar la sensibilidad.
        assert_eq!(compiled.apply_with_rapid_trigger(4, &mut rt), 0);

        // Integración en pipeline completo: paridad compiled vs with_runtime y reset de AxisRuntimeState.
        let mut profile = ProfileConfig::default_x360();
        profile.l2_axis = cfg;
        profile.r2_axis.rapid_trigger = false;
        profile.sync_from_axes();
        let compiled_profile = compile_profile(&profile);
        let mut rt_cmp = AxisRuntimeState::default();
        let mut rt_ref = AxisRuntimeState::default();

        for &v in &[0u8, 5, 12, 15, 180, 175, 172, 150, 159, 160, 4] {
            let raw = ControllerState {
                l2: v,
                ..ControllerState::default()
            };
            let a = map_controller_state_compiled(&raw, &compiled_profile, &profile, &mut rt_cmp, 0);
            let b = map_controller_state_with_runtime(&raw, &profile, &mut rt_ref, 0);
            assert_eq!(a.l2, b.l2);
            assert_eq!(a.l2_btn, a.l2 > 0);
        }

        // Verificar que AxisRuntimeState::reset limpia RapidTriggerState.
        let active_raw = ControllerState {
            l2: 180,
            ..ControllerState::default()
        };
        assert_eq!(
            map_controller_state_compiled(&active_raw, &compiled_profile, &profile, &mut rt_cmp, 0)
                .l2,
            230
        );
        rt_cmp.reset();
        let slight_press = ControllerState {
            l2: 9, // < press_sens 10 desde trough_low=0 tras reset
            ..ControllerState::default()
        };
        assert_eq!(
            map_controller_state_compiled(
                &slight_press,
                &compiled_profile,
                &profile,
                &mut rt_cmp,
                0
            )
            .l2,
            0
        );
    }

    #[test]
    fn per_button_debounce_override_allows_instant_triangle_while_debouncing_cross() {
        use crate::calibration::ControllerCalibration;

        let mut profile = ProfileConfig::default_x360();
        profile.button_debounce_ms = 20;
        let compiled = compile_profile(&profile);

        let mut cal = ControllerCalibration::default();
        cal.set_button_debounce_override(GamepadButton::Triangle, Some(0));
        cal.set_button_debounce_override(GamepadButton::Cross, Some(20));
        cal.set_button_debounce_override(GamepadButton::Circle, Some(40));
        let overrides = cal.to_debounce_override_array();

        let mut rt = AxisRuntimeState::default();

        let both_on = ControllerState {
            triangle: true,
            cross: true,
            circle: true,
            ..ControllerState::default()
        };
        let both_off = ControllerState::default();

        // t=100: todos se activan.
        let o0 = map_controller_state_calibrated(
            &both_on,
            Some(&cal),
            &overrides,
            &compiled,
            &profile,
            &mut rt,
            100,
        );
        assert!(o0.triangle && o0.cross && o0.circle);

        // t=105 (+5 ms): Triangle (0 ms) responde instantáneamente a false; Cross (20 ms) y Circle (40 ms) retienen true.
        let o1 = map_controller_state_calibrated(
            &both_off,
            Some(&cal),
            &overrides,
            &compiled,
            &profile,
            &mut rt,
            105,
        );
        assert!(!o1.triangle, "Triangle con override 0 ms debe ser instantáneo");
        assert!(o1.cross, "Cross con 20 ms debe filtrar rebote de 5 ms");
        assert!(o1.circle, "Circle con 40 ms debe filtrar rebote de 5 ms");

        // t=105 mismo ms: Triangle puede volver a true inmediatamente.
        let o2 = map_controller_state_calibrated(
            &ControllerState {
                triangle: true,
                ..ControllerState::default()
            },
            Some(&cal),
            &overrides,
            &compiled,
            &profile,
            &mut rt,
            105,
        );
        assert!(o2.triangle);
        assert!(o2.cross);

        // t=120 (+20 ms): Cross libera a false, Circle (40 ms) aún retiene true.
        let o3 = map_controller_state_calibrated(
            &both_off,
            Some(&cal),
            &overrides,
            &compiled,
            &profile,
            &mut rt,
            120,
        );
        assert!(!o3.triangle);
        assert!(!o3.cross);
        assert!(o3.circle);

        // t=140 (+40 ms): Circle libera finalmente a false.
        let o4 = map_controller_state_calibrated(
            &both_off,
            Some(&cal),
            &overrides,
            &compiled,
            &profile,
            &mut rt,
            140,
        );
        assert!(!o4.circle);
    }

    #[test]
    fn hardware_calibration_runs_before_deadzones_and_snapback_suggestion_suppresses_rebound() {
        use crate::calibration::{
            ControllerCalibration, SnapbackAnalyzer, StickCalibration, TriggerCalibration,
        };

        let cal = ControllerCalibration {
            ls: StickCalibration {
                enabled: true,
                center_x: 140.0,
                center_y: 118.0,
                min_x: 12,
                max_x: 244,
                min_y: 10,
                max_y: 246,
                circularity_error_pct: 1.0,
            },
            rs: StickCalibration::default(),
            l2: TriggerCalibration {
                enabled: true,
                rest_min: 14,
                full_max: 234,
            },
            r2: TriggerCalibration::default(),
            button_debounce_overrides: Default::default(),
        };

        // Con deadzone = 0.0, un stick con drift (140, 118) queda centrado en (128, 128) exacto gracias a la calibración previa.
        let mut profile = ProfileConfig::default_x360();
        profile.ls_axis.deadzone = 0.0;
        profile.l2_axis.deadzone = 0.0;
        profile.l2_axis.hair_trigger = false;
        profile.sync_from_axes();
        let compiled = compile_profile(&profile);
        let mut rt = AxisRuntimeState::default();

        let drifted_rest = ControllerState {
            lx: 140,
            ly: 118,
            l2: 14,
            ..ControllerState::default()
        };
        let cal_only = apply_hardware_calibration(&drifted_rest, &cal);
        assert_eq!((cal_only.lx, cal_only.ly, cal_only.l2), (128, 128, 0));

        let mapped_rest = map_controller_state_calibrated(
            &drifted_rest,
            Some(&cal),
            &[None; 18],
            &compiled,
            &profile,
            &mut rt,
            0,
        );
        assert_eq!((mapped_rest.lx, mapped_rest.ly, mapped_rest.l2), (128, 128, 0));

        let full_x = ControllerState {
            lx: 244,
            ly: 118,
            l2: 234,
            ..ControllerState::default()
        };
        let mapped_full_x = map_controller_state_calibrated(
            &full_x,
            Some(&cal),
            &[None; 18],
            &compiled,
            &profile,
            &mut rt,
            10,
        );
        assert_eq!((mapped_full_x.lx, mapped_full_x.ly, mapped_full_x.l2), (255, 128, 255));

        let full_y = ControllerState {
            lx: 140,
            ly: 10,
            ..ControllerState::default()
        };
        let mapped_full_y = map_controller_state_calibrated(
            &full_y,
            Some(&cal),
            &[None; 18],
            &compiled,
            &profile,
            &mut rt,
            20,
        );
        assert_eq!((mapped_full_y.lx, mapped_full_y.ly), (128, 0));

        // Integración SnapbackAnalyzer -> StickAxisConfig: la sugerencia debe suprimir el mismo rebote.
        let mut analyzer = SnapbackAnalyzer::new();
        analyzer.record(255, 128, 100);
        analyzer.record(90, 128, 122);
        let (delta, timeout_ms) = analyzer.suggested_config().expect("sugerencia anti-snapback");

        let mut sb_profile = ProfileConfig::default_x360();
        sb_profile.rs_axis.deadzone = 0.0;
        sb_profile.rs_axis.anti_snapback = true;
        sb_profile.rs_axis.anti_snapback_delta = delta;
        sb_profile.rs_axis.anti_snapback_timeout_ms = timeout_ms;
        sb_profile.sync_from_axes();
        let sb_compiled = compile_profile(&sb_profile);
        let mut sb_rt = AxisRuntimeState::default();

        let _ = map_controller_state_calibrated(
            &ControllerState {
                rx: 255,
                ry: 128,
                ..ControllerState::default()
            },
            None,
            &[None; 18],
            &sb_compiled,
            &sb_profile,
            &mut sb_rt,
            100,
        );
        let suppressed = map_controller_state_calibrated(
            &ControllerState {
                rx: 90,
                ry: 128,
                ..ControllerState::default()
            },
            None,
            &[None; 18],
            &sb_compiled,
            &sb_profile,
            &mut sb_rt,
            122,
        );
        assert_eq!((suppressed.rx, suppressed.ry), (128, 128));
    }
}
