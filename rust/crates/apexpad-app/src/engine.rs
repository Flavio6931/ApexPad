//! Motor residente de ApexPad en Rust: hot-plug multi-mando, bucle 1000 Hz, ViGEm, HidHide,
//! perfiles automáticos, servidor UDP DSU, servicio OSC, `settings.toml`, registro e IPC.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use apexpad_core::auto_profile::{
    AutoProfileStore, load_auto_profiles, match_auto_profile, save_auto_profiles,
};
use apexpad_core::calibration::{
    CalibrationStore, ControllerCalibration, MAX_BUTTON_DEBOUNCE_OVERRIDE_MS, StickCalibration,
    TriggerCalibration, button_storage_key, load_calibrations, normalize_calibration_mac,
    save_calibrations,
};
use apexpad_core::dsu_protocol::{
    DSU_CONN_BLUETOOTH, DSU_CONN_USB, DsuPadState, parse_mac_bytes,
};
use apexpad_core::ipc::{
    ControllerSnapshot, EngineSnapshot, IpcRequest, IpcResponse, LogEntry, MonitorInfo,
    OutputSlotSnapshot, RunningAppInfo, button_mask_bit, is_button_pressed_in_mask,
    pack_buttons_mask,
};
use apexpad_core::mapping::{
    AxisRuntimeState, CompiledProfile, apply_ds4_trigger_mode, compile_profile,
    compute_lightbar_color, map_controller_state_calibrated,
};
use apexpad_core::osc_protocol::OscControlCommand;
use apexpad_core::profile::{
    GyroOutputMode, GyroSteeringWheelAxis, LightbarMode, ProfileConfig, SpecialAction,
    SpecialActionKind, TouchpadInvertMode, TouchpadMode, canonical_profile_stem, delete_profile,
    ensure_and_load_profiles, is_default_profile_name, rename_profile, save_profile,
};
use apexpad_core::protocols::{
    build_output_report, parse_input_report, required_input_buffer_len,
};
use apexpad_core::remap::{
    GamepadButton, GyroFilter3D, MouseAction, RemapTarget, TouchSwipe, TouchSwipeDetector,
    evaluate_extended_remaps,
};
use apexpad_core::settings::{AppSettings, load_settings, save_settings};
use apexpad_core::state::{
    ConnectionType, ControllerKind, ControllerState, HapticFeedback, OutputTargetKind, RgbColor,
};
use apexpad_win::hid::{
    DiscoveredHidDevice, HidOutputWriter, HidReadOutcome, OpenHidDevice,
    enumerate_supported_devices,
};
use apexpad_win::hidhide::{HidHideClient, device_path_to_instance_id};
use apexpad_win::pipe::run_ipc_server;
use apexpad_win::sys::{
    GamingThreadGuard, app_data_dir, apply_process_priority, current_working_set_mb,
    local_timestamp_string,
};
use apexpad_win::vigem::VirtualController;
use apexpad_win::win_ext::{
    check_latest_github_release, disconnect_bluetooth_device, enumerate_monitors,
    get_foreground_window_info, is_run_at_startup_enabled, launch_profile_program,
    list_visible_window_apps, send_keyboard_vk, send_mouse_button, send_mouse_middle_button,
    send_mouse_move, send_mouse_move_abs, send_mouse_wheel, set_run_at_startup,
};
use parking_lot::{Condvar, Mutex, RwLock};
use vigem_client::Client as ViGEmClient;

use crate::osc_service::{OscMonitorSlot, OscServiceConfig, OscServiceHandle};
use crate::tray::TrayNotification;
use crate::udp_server::{UdpServerConfig, UdpServerHandle};

const CURRENT_RUST_VERSION: &str = "0.2.0";
const MAX_SLOTS: usize = 8;
const MAX_LOG_ENTRIES: usize = 250;
const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
const HID_READ_TIMEOUT_MS: u32 = 250;
const TOUCHPAD_MOUSE_MAX_JUMP_PX: i32 = 250;
const TOUCHPAD_RIGHT_CLICK_X: u16 = 960;
const TOUCHPAD_LOWER_RIGHT_X: u16 = 1350;
const TOUCHPAD_LOWER_RIGHT_Y: u16 = 550;
const TOUCHPAD_MAX_X: f32 = 1920.0;
const TOUCHPAD_MAX_Y: f32 = 942.0;
const TOUCHPAD_TAP_MAX_MS: u64 = 220;
const TOUCHPAD_DOUBLE_TAP_WINDOW_MS: u64 = 300;
const TOUCHPAD_TAP_CLICK_HOLD_MS: u64 = 30;
const WHEEL_REPEAT_INTERVAL_MS: u64 = 70;
const BT_DISCONNECT_COMBO_HOLD_MS: u64 = 400;
const SPECIAL_ACTION_HOLD_MS: u64 = 350;
const BATTERY_CHECK_PULSE_MS: u64 = 1500;
const SPECIAL_ACTION_RUMBLE_MS: u64 = 400;
const TEST_RUMBLE_DURATION_MS: u64 = 450;
const MAX_RUMBLE_TEST_DURATION_MS: u64 = 30_000;
const GYRO_MOUSE_DEADZONE_DPS: f32 = 1.5;
const GYRO_MOUSE_PIXELS_PER_DEG: f32 = 10.0;
const GYRO_TILT_THRESHOLD_G: f32 = 0.35;
const GYRO_CALIBRATION_SAMPLES: u8 = 32;
const STICK_CENTER_CAL_SAMPLES: u8 = 64;
const STICK_CENTER_TRIGGER_REST_MAX: u8 = 64;
const MONITORS_CACHE_TTL: Duration = Duration::from_secs(2);
const OFFLINE_UPDATE_BLOCKED_MSG: &str = "Modo Offline activo: comprobación externa desactivada.";
const OUTPUT_WRITE_ERR_THROTTLE: Duration = Duration::from_secs(5);
const DRAIN_SPIKE_THRESHOLD_MS: f32 = 8.0;
const DRAIN_MAX_PENDING_REPORTS: usize = 3;
const SONY_ACC_RES_PER_G: f32 = 8192.0;
const SONY_GYRO_RES_DPS: f32 = 16.0;
const SWITCH_ACC_RES_PER_G: f32 = 4096.0;
const SWITCH_GYRO_DPS_FACTOR: f32 = 0.070;

struct ControllerSlotControl {
    device_path: String,
    kind: ControllerKind,
    mac: String,
    profile_name: RwLock<String>,
    linked_profile: AtomicBool,
    custom_color: RwLock<Option<RgbColor>>,
    preview_color: RwLock<Option<RgbColor>>,
    feedback_dirty: AtomicBool,
    hidden_instance_id: Mutex<Option<String>>,
    test_rumble_until_ms: AtomicU64,
    test_rumble_heavy: AtomicU8,
    test_rumble_light: AtomicU8,
    osc_injected_mask: AtomicU32,
    gyro_bias: RwLock<[f32; 3]>,
    accel_bias: RwLock<[f32; 3]>,
    imu_bias_version: AtomicU64,
    calibrate_gyro_requested: AtomicBool,
    calibrate_stick_center_requested: AtomicBool,
    disconnect_bt_on_exit: AtomicBool,
    snapshot: RwLock<ControllerSnapshot>,
    dsu_state: RwLock<DsuPadState>,
    stop: Arc<AtomicBool>,
}

/// Caché por hilo worker de banderas globales para evitar bloqueos de `settings` a 1000 Hz.
#[derive(Clone, Copy, Debug, PartialEq)]
struct WorkerSettingsCache {
    flash_high_latency: bool,
    flash_high_latency_ms: f32,
    use_udp_smoothing: bool,
    swipe_touchpad_switch_profile: bool,
    quick_charge: bool,
    abs_mouse_monitor: u8,
    osc_interpreting_monitoring: bool,
    verbose_log: bool,
    offline_mode: bool,
    competitive_low_latency: bool,
}

impl WorkerSettingsCache {
    fn from_settings(s: &AppSettings) -> Self {
        Self {
            flash_high_latency: s.flash_high_latency,
            flash_high_latency_ms: s.flash_high_latency_ms as f32,
            use_udp_smoothing: s.use_udp_smoothing,
            swipe_touchpad_switch_profile: s.swipe_touchpad_switch_profile,
            quick_charge: s.quick_charge,
            abs_mouse_monitor: s.abs_mouse_monitor,
            osc_interpreting_monitoring: s.osc_interpreting_monitoring,
            verbose_log: s.verbose_log,
            offline_mode: s.offline_mode,
            competitive_low_latency: s.competitive_low_latency,
        }
    }
}

type OutputSlotPayload = (HapticFeedback, u8);
type OutputChannelState = (Mutex<Option<OutputSlotPayload>>, Condvar);

/// Canal coalescente de 1 ranura para desacoplar el envío HID (LED/vibración) del bucle de lectura 1000 Hz.
/// Cada publicación sobrescribe cualquier petición pendiente y despierta al hilo escritor dedicado.
struct CoalescingOutputChannel {
    state: Arc<OutputChannelState>,
    stop: Arc<AtomicBool>,
}

impl CoalescingOutputChannel {
    fn new() -> Self {
        Self {
            state: Arc::new((Mutex::new(None), Condvar::new())),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Publica el último `(feedback, bt_poll_rate)` sin bloquear jamás la lectura HID.
    #[inline]
    fn publish(&self, feedback: HapticFeedback, bt_poll_rate: u8) {
        let (lock, cvar) = &*self.state;
        *lock.lock() = Some((feedback, bt_poll_rate));
        cvar.notify_one();
    }

    /// Señala el cierre al hilo de salida y despierta cualquier espera en curso.
    fn close(&self) {
        let (lock, cvar) = &*self.state;
        let _guard = lock.lock();
        self.stop.store(true, Ordering::Release);
        cvar.notify_all();
    }

    /// Extrae el último valor pendiente o espera hasta recibir uno o cerrar el canal.
    /// Si al cerrar queda una última orden pendiente (p. ej. parada de vibración), se entrega antes de terminar.
    fn take_blocking(
        state: &OutputChannelState,
        stop: &AtomicBool,
    ) -> Option<OutputSlotPayload> {
        let (lock, cvar) = state;
        let mut pending = lock.lock();
        loop {
            if let Some(item) = pending.take() {
                return Some(item);
            }
            if stop.load(Ordering::Acquire) {
                return None;
            }
            cvar.wait(&mut pending);
        }
    }

    /// Ejecuta el bucle consumidor genérico hasta que el canal se cierra y drena el último valor publicado.
    fn run_consumer_loop<F>(
        state: Arc<OutputChannelState>,
        stop: Arc<AtomicBool>,
        mut on_item: F,
    ) where
        F: FnMut(HapticFeedback, u8),
    {
        while let Some((feedback, bt_poll_rate)) = Self::take_blocking(&state, &stop) {
            on_item(feedback, bt_poll_rate);
        }
    }
}

/// Controlador de salida HID asíncrono por ranura con cierre y `.join()` deterministas.
struct SlotOutputDispatcher {
    channel: CoalescingOutputChannel,
    handle: Option<thread::JoinHandle<()>>,
}

impl SlotOutputDispatcher {
    /// Lanza el hilo `apexpad-out-{slot+1}` propietario exclusivo de `HidOutputWriter`.
    fn spawn(engine: Arc<ApexEngine>, slot: usize, writer: HidOutputWriter) -> Option<Self> {
        let channel = CoalescingOutputChannel::new();
        let state = Arc::clone(&channel.state);
        let stop = Arc::clone(&channel.stop);
        let kind = writer.info().kind;
        let connection = writer.info().connection;

        let handle = thread::Builder::new()
            .name(format!("apexpad-out-{}", slot + 1))
            .spawn(move || {
                let mut last_write_err_log: Option<Instant> = None;
                CoalescingOutputChannel::run_consumer_loop(state, stop, |feedback, bt_poll_rate| {
                    let pkt = build_output_report(kind, connection, feedback, bt_poll_rate);
                    if pkt.is_empty() {
                        return;
                    }
                    if !writer.write_output_report(&pkt)
                        && last_write_err_log
                            .is_none_or(|t| t.elapsed() >= OUTPUT_WRITE_ERR_THROTTLE)
                    {
                        last_write_err_log = Some(Instant::now());
                        engine.push_log(
                            &format!(
                                "Mando #{}: fallo al enviar reporte LED/vibración al dispositivo HID ({:?}).",
                                slot + 1,
                                connection
                            ),
                            true,
                        );
                    }
                });
            })
            .ok()?;

        Some(Self {
            channel,
            handle: Some(handle),
        })
    }

    #[inline]
    fn publish(&self, feedback: HapticFeedback, bt_poll_rate: u8) {
        self.channel.publish(feedback, bt_poll_rate);
    }

    /// Publica opcionalmente un feedback neutro final, señala parada y espera `.join()` del hilo de salida.
    fn shutdown_and_join(mut self, final_feedback: Option<(HapticFeedback, u8)>) {
        if let Some((fb, bt_poll_rate)) = final_feedback {
            self.channel.publish(fb, bt_poll_rate);
        }
        self.channel.close();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SlotOutputDispatcher {
    fn drop(&mut self) {
        self.channel.close();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Guardia RAII para restablecer un `AtomicBool` al salir de un hilo auxiliar (incluso ante pánico).
struct AtomicFlagResetGuard<'a>(&'a AtomicBool);

impl Drop for AtomicFlagResetGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Comprueba si la familia de mando está habilitada en la configuración global.
fn is_controller_kind_enabled(kind: ControllerKind, settings: &AppSettings) -> bool {
    match kind {
        ControllerKind::DualShock4V1
        | ControllerKind::DualShock4V2
        | ControllerKind::DualShock4WirelessAdapter => settings.enable_ds4,
        ControllerKind::DualSense | ControllerKind::DualSenseEdge => settings.enable_dualsense,
        ControllerKind::SwitchPro => settings.enable_switch_pro,
        ControllerKind::JoyConL | ControllerKind::JoyConR => settings.enable_joycon,
    }
}

/// Normaliza una MAC para usarla como clave persistente en `settings.toml`.
fn normalize_mac_key(mac: &str) -> Option<String> {
    let trimmed = mac.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_ascii_uppercase())
    }
}

/// Determina si existe actividad física relevante en el mando para reiniciar el temporizador de inactividad BT.
fn is_controller_active(raw: &ControllerState, raw_buttons_mask: u32) -> bool {
    if raw_buttons_mask != 0
        || raw.l2 > 10
        || raw.r2 > 10
        || raw.touch0_active
        || raw.touch1_active
    {
        return true;
    }
    const STICK_ACTIVE_DELTA: i16 = 14;
    (i16::from(raw.lx) - 128).abs() > STICK_ACTIVE_DELTA
        || (i16::from(raw.ly) - 128).abs() > STICK_ACTIVE_DELTA
        || (i16::from(raw.rx) - 128).abs() > STICK_ACTIVE_DELTA
        || (i16::from(raw.ry) - 128).abs() > STICK_ACTIVE_DELTA
}

/// Mezcla (OR) los botones inyectados por OSC en el estado mapeado del mando.
fn apply_button_mask_or(state: &mut ControllerState, mask: u32) {
    if mask == 0 {
        return;
    }
    for btn in GamepadButton::ALL {
        if is_button_pressed_in_mask(mask, btn) {
            btn.set(state, true);
            if btn == GamepadButton::L2Btn && state.l2 == 0 {
                state.l2 = 255;
            }
            if btn == GamepadButton::R2Btn && state.r2 == 0 {
                state.r2 = 255;
            }
        }
    }
}

/// Calcula coordenadas normalizadas `(0.0..=1.0)` para ratón absoluto respetando `abs_mouse_max_zone_pct`.
fn compute_abs_mouse_coords(touch_x: u16, touch_y: u16, max_zone_pct: u8) -> (f32, f32) {
    let raw_x = (f32::from(touch_x) / TOUCHPAD_MAX_X).clamp(0.0, 1.0);
    let raw_y = (f32::from(touch_y) / TOUCHPAD_MAX_Y).clamp(0.0, 1.0);
    let zone = (f32::from(max_zone_pct.clamp(10, 100)) / 100.0).max(0.1);
    let norm_x = ((raw_x - 0.5) / zone + 0.5).clamp(0.0, 1.0);
    let norm_y = ((raw_y - 0.5) / zone + 0.5).clamp(0.0, 1.0);
    (norm_x, norm_y)
}

/// Aplica porcentaje global, intensidad DualSense/Edge, forzado de ambos motores e inversión de motores.
fn apply_rumble_profile_modifiers(
    mut slow: u8,
    mut fast: u8,
    kind: ControllerKind,
    profile: &ProfileConfig,
    testing_rumble: bool,
) -> (u8, u8) {
    if !testing_rumble {
        if profile.rumble_strength_pct < 100 {
            let pct = u16::from(profile.rumble_strength_pct);
            slow = ((u16::from(slow) * pct) / 100) as u8;
            fast = ((u16::from(fast) * pct) / 100) as u8;
        }
        if matches!(kind, ControllerKind::DualSense | ControllerKind::DualSenseEdge) {
            if profile.dualsense_rumble_intensity_pct < 100 {
                let ds_pct = u16::from(profile.dualsense_rumble_intensity_pct);
                slow = ((u16::from(slow) * ds_pct) / 100) as u8;
                fast = ((u16::from(fast) * ds_pct) / 100) as u8;
            }
            if profile.dualsense_force_both && (slow > 0 || fast > 0) {
                let both = slow.max(fast);
                slow = both;
                fast = both;
            }
        }
    }
    if profile.rumble_invert_motors {
        std::mem::swap(&mut slow, &mut fast);
    }
    (slow, fast)
}

/// Formatea el texto visible de comprobación de versión en GitHub y determina si difiere de la versión actual.
fn format_release_check_info(tag: &str) -> (String, bool) {
    let clean_tag = tag.trim();
    let norm = clean_tag.trim_start_matches(['v', 'V']);
    let is_newer = !norm.is_empty() && !norm.eq_ignore_ascii_case(CURRENT_RUST_VERSION);
    let info = format!("Última versión: {clean_tag} (actual: Rust v{CURRENT_RUST_VERSION})");
    (info, is_newer)
}

/// Calcula la duración en ms de un pulso de prueba de vibración según `profile.rumble_test_duration_sec`.
fn resolve_rumble_test_duration_ms(rumble_test_duration_sec: u16) -> u64 {
    if rumble_test_duration_sec > 0 {
        u64::from(rumble_test_duration_sec)
            .saturating_mul(1000)
            .min(MAX_RUMBLE_TEST_DURATION_MS)
    } else {
        TEST_RUMBLE_DURATION_MS
    }
}

/// Parámetros de ejecución del panel táctil en modo ratón derivados del perfil activo.
#[derive(Clone, Copy)]
struct TouchpadMouseConfig {
    enabled: bool,
    sensitivity: f32,
    click_enabled: bool,
    invert_x: bool,
    invert_y: bool,
    invert_mode: TouchpadInvertMode,
    slide_enabled: bool,
    slide_speed: u16,
    rotation_deg: i16,
    min_threshold: f32,
    jitter_compensation: bool,
    mouse_sensitivity: u16,
    mouse_vertical_scale_pct: u16,
    mouse_acceleration: bool,
    trackball: bool,
    trackball_friction: u16,
    scroll_enabled: bool,
    scroll_sensitivity: u16,
    tap_enabled: bool,
    tap_sensitivity: u16,
    double_tap: bool,
    lower_right_rmb: bool,
}

impl Default for TouchpadMouseConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            sensitivity: 1.0,
            click_enabled: true,
            invert_x: false,
            invert_y: false,
            invert_mode: TouchpadInvertMode::None,
            slide_enabled: true,
            slide_speed: 100,
            rotation_deg: 0,
            min_threshold: 0.0,
            jitter_compensation: false,
            mouse_sensitivity: 25,
            mouse_vertical_scale_pct: 100,
            mouse_acceleration: false,
            trackball: false,
            trackball_friction: 10,
            scroll_enabled: false,
            scroll_sensitivity: 0,
            tap_enabled: false,
            tap_sensitivity: 0,
            double_tap: false,
            lower_right_rmb: false,
        }
    }
}

impl TouchpadMouseConfig {
    fn from_profile(profile: &ProfileConfig) -> Self {
        Self {
            enabled: is_touchpad_mouse_enabled(profile),
            sensitivity: profile.touchpad_sensitivity,
            click_enabled: profile.touchpad_click_enabled,
            invert_x: profile.touchpad_invert_x,
            invert_y: profile.touchpad_invert_y,
            invert_mode: profile.touchpad_invert_mode,
            slide_enabled: profile.touchpad_slide_enabled,
            slide_speed: profile.touchpad_slide_speed,
            rotation_deg: profile.touchpad_rotation_deg,
            min_threshold: profile.touchpad_min_threshold,
            jitter_compensation: profile.touchpad_jitter_compensation,
            mouse_sensitivity: profile.mouse_sensitivity,
            mouse_vertical_scale_pct: profile.mouse_vertical_scale_pct,
            mouse_acceleration: profile.mouse_acceleration,
            trackball: profile.touchpad_trackball,
            trackball_friction: profile.touchpad_trackball_friction,
            scroll_enabled: profile.touchpad_scroll_enabled,
            scroll_sensitivity: profile.touchpad_scroll_sensitivity,
            tap_enabled: profile.touchpad_tap_enabled,
            tap_sensitivity: profile.touchpad_tap_sensitivity,
            double_tap: profile.touchpad_double_tap,
            lower_right_rmb: profile.touchpad_lower_right_rmb,
        }
    }
}

#[inline]
fn is_touchpad_mouse_enabled(profile: &ProfileConfig) -> bool {
    profile.touchpad_mode == TouchpadMode::Mouse || profile.touchpad_as_mouse
}

/// Resultado de un paso del panel táctil en modo ratón sin asignaciones en heap.
#[derive(Default)]
struct TouchpadStepOutput {
    dx: i32,
    dy: i32,
    wheel_ticks: i32,
    btn_events: [(bool, bool); 2],
    btn_count: usize,
}

impl TouchpadStepOutput {
    #[inline]
    fn push_btn(&mut self, is_left: bool, down: bool) {
        if self.btn_count < self.btn_events.len() {
            self.btn_events[self.btn_count] = (is_left, down);
            self.btn_count += 1;
        }
    }

    #[inline]
    fn buttons(&self) -> &[(bool, bool)] {
        &self.btn_events[..self.btn_count]
    }
}

/// Estado local por mando del modo Touchpad-as-Mouse (deslizamiento, rotación, aceleración,
/// trackball, scroll 2 dedos, tap/doble-tap, esquina inferior derecha RMB y liberación determinista).
#[derive(Default)]
struct TouchpadMouseTracker {
    prev_touch: Option<(u16, u16, u8)>,
    rem_x: f32,
    rem_y: f32,
    vel_x: f32,
    vel_y: f32,
    prev_two_finger_y: Option<f32>,
    scroll_acc: f32,
    /// `Some(true)` = clic físico izquierdo, `Some(false)` = clic físico derecho.
    phys_pressed: Option<bool>,
    /// Estado táctil para detección de toque breve (<220 ms) y doble toque arrastrado.
    tap_start: Option<(u64, u16, u16)>,
    tap_moved_too_far: bool,
    last_tap_release_ms: Option<u64>,
    pending_tap_release_ms: Option<u64>,
    double_tap_dragging: bool,
    tap_left_held: bool,
    /// Estado real emitido al SO para impedir botones atascados o transiciones duplicadas.
    emitted_left: bool,
    emitted_right: bool,
}

impl TouchpadMouseTracker {
    /// Sincroniza el estado real emitido al SO a partir de clic físico + toque/arrastre táctil.
    fn sync_emitted_buttons(&mut self, out: &mut TouchpadStepOutput) {
        let want_left = self.phys_pressed == Some(true) || self.tap_left_held;
        let want_right = self.phys_pressed == Some(false);
        if want_left != self.emitted_left {
            self.emitted_left = want_left;
            out.push_btn(true, want_left);
        }
        if want_right != self.emitted_right {
            self.emitted_right = want_right;
            out.push_btn(false, want_right);
        }
    }

    /// Procesa un frame completo del panel táctil (cursor relativo, trackball, scroll 2 dedos, tap/doble-tap y clics).
    fn update_full(
        &mut self,
        cfg: TouchpadMouseConfig,
        raw: &ControllerState,
        dt_sec: f32,
        now_ms: u64,
    ) -> TouchpadStepOutput {
        let mut out = TouchpadStepOutput::default();
        if !cfg.enabled {
            self.clear_motion_and_gestures();
            self.phys_pressed = None;
            self.tap_left_held = false;
            self.sync_emitted_buttons(&mut out);
            return out;
        }

        let safe_dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.clamp(0.0005, 0.25)
        } else {
            0.01
        };

        let one_finger = raw.touch0_active && !raw.touch1_active;
        let two_fingers = raw.touch0_active && raw.touch1_active;
        let inv_x =
            cfg.invert_x || matches!(cfg.invert_mode, TouchpadInvertMode::X | TouchpadInvertMode::Xy);
        let inv_y =
            cfg.invert_y || matches!(cfg.invert_mode, TouchpadInvertMode::Y | TouchpadInvertMode::Xy);

        // 1. Movimiento relativo con 1 dedo (rotación, umbral/jitter, velocidad, escala vertical, aceleración y trackball).
        if one_finger {
            if let Some((px, py, pid)) = self.prev_touch
                && pid == raw.touch0_id
            {
                if cfg.slide_enabled {
                    let raw_dx = i32::from(raw.touch0_x) - i32::from(px);
                    let raw_dy = i32::from(raw.touch0_y) - i32::from(py);
                    if raw_dx.abs() <= TOUCHPAD_MOUSE_MAX_JUMP_PX
                        && raw_dy.abs() <= TOUCHPAD_MOUSE_MAX_JUMP_PX
                    {
                        let mut fdx = raw_dx as f32;
                        let mut fdy = raw_dy as f32;
                        let raw_mag = fdx.hypot(fdy);
                        let min_th = if cfg.min_threshold.is_finite() {
                            cfg.min_threshold.clamp(0.0, 50.0)
                        } else {
                            0.0
                        };
                        let jitter_floor = if cfg.jitter_compensation {
                            min_th.max(1.5)
                        } else {
                            min_th
                        };

                        if raw_mag >= jitter_floor && raw_mag > 0.0 {
                            if cfg.rotation_deg != 0 {
                                let (sin_a, cos_a) =
                                    f32::from(cfg.rotation_deg.clamp(-180, 180))
                                        .to_radians()
                                        .sin_cos();
                                let rx = fdx * cos_a - fdy * sin_a;
                                let ry = fdx * sin_a + fdy * cos_a;
                                fdx = rx;
                                fdy = ry;
                            }

                            let sens = if cfg.sensitivity.is_finite() {
                                cfg.sensitivity.clamp(0.2, 4.0)
                            } else {
                                1.0
                            };
                            let slide_factor =
                                (f32::from(cfg.slide_speed.max(1)) / 100.0).clamp(0.1, 5.0);
                            let mouse_factor =
                                (f32::from(cfg.mouse_sensitivity.max(1)) / 25.0).clamp(0.1, 10.0);
                            let v_scale =
                                (f32::from(cfg.mouse_vertical_scale_pct.clamp(10, 500)) / 100.0)
                                    .clamp(0.1, 5.0);
                            let accel_mul = if cfg.mouse_acceleration {
                                1.0 + (raw_mag / 60.0).min(1.5)
                            } else {
                                1.0
                            };

                            let scale = sens * slide_factor * mouse_factor * accel_mul * 0.5;
                            let mut move_x = fdx * scale;
                            let mut move_y = fdy * scale * v_scale;
                            if inv_x {
                                move_x = -move_x;
                            }
                            if inv_y {
                                move_y = -move_y;
                            }

                            if cfg.trackball {
                                let inst_vx = (move_x / safe_dt).clamp(-6000.0, 6000.0);
                                let inst_vy = (move_y / safe_dt).clamp(-6000.0, 6000.0);
                                self.vel_x = self.vel_x * 0.65 + inst_vx * 0.35;
                                self.vel_y = self.vel_y * 0.65 + inst_vy * 0.35;
                            } else {
                                self.vel_x = 0.0;
                                self.vel_y = 0.0;
                            }

                            let acc_x = move_x + self.rem_x;
                            let acc_y = move_y + self.rem_y;
                            let out_x = acc_x.trunc() as i32;
                            let out_y = acc_y.trunc() as i32;
                            self.rem_x = acc_x - (out_x as f32);
                            self.rem_y = acc_y - (out_y as f32);
                            out.dx = out_x;
                            out.dy = out_y;
                        } else if cfg.trackball {
                            self.vel_x *= 0.5;
                            self.vel_y *= 0.5;
                        }
                    } else {
                        self.rem_x = 0.0;
                        self.rem_y = 0.0;
                        self.vel_x = 0.0;
                        self.vel_y = 0.0;
                    }
                }
            } else {
                // Nuevo contacto: frena el giro de trackball previo.
                self.rem_x = 0.0;
                self.rem_y = 0.0;
                self.vel_x = 0.0;
                self.vel_y = 0.0;
            }
            self.prev_touch = Some((raw.touch0_x, raw.touch0_y, raw.touch0_id));
        } else {
            self.prev_touch = None;
            if two_fingers || !cfg.trackball || !cfg.slide_enabled {
                self.rem_x = 0.0;
                self.rem_y = 0.0;
                self.vel_x = 0.0;
                self.vel_y = 0.0;
            } else {
                self.step_trackball(cfg.trackball_friction, safe_dt, &mut out);
            }
        }

        // 2. Desplazamiento de rueda con 2 dedos verticales.
        if cfg.scroll_enabled && two_fingers {
            let avg_y = (f32::from(raw.touch0_y) + f32::from(raw.touch1_y)) * 0.5;
            if let Some(prev_y) = self.prev_two_finger_y {
                let dy = avg_y - prev_y;
                if dy.abs() <= TOUCHPAD_MOUSE_MAX_JUMP_PX as f32 {
                    let scroll_sens = if cfg.scroll_sensitivity == 0 {
                        1.0
                    } else {
                        (f32::from(cfg.scroll_sensitivity) / 50.0).clamp(0.2, 5.0)
                    };
                    self.scroll_acc += (-dy) * scroll_sens / 45.0;
                    let ticks = self.scroll_acc.trunc() as i32;
                    if ticks != 0 {
                        self.scroll_acc -= ticks as f32;
                        out.wheel_ticks = ticks.clamp(-20, 20);
                    }
                }
            }
            self.prev_two_finger_y = Some(avg_y);
        } else {
            self.prev_two_finger_y = None;
            self.scroll_acc = 0.0;
        }

        // 3. Toque breve (<220 ms) -> clic izq. y doble toque -> arrastre mantenido.
        if cfg.tap_enabled {
            let max_tap_dist = 45.0 + f32::from(cfg.tap_sensitivity.min(100)) * 0.5;
            if one_finger {
                if let Some((_, sx, sy)) = self.tap_start {
                    let dist = (f32::from(raw.touch0_x) - f32::from(sx))
                        .hypot(f32::from(raw.touch0_y) - f32::from(sy));
                    if dist > max_tap_dist {
                        self.tap_moved_too_far = true;
                    }
                } else {
                    if cfg.double_tap
                        && self.last_tap_release_ms.is_some_and(|t| {
                            now_ms >= t
                                && now_ms.saturating_sub(t) <= TOUCHPAD_DOUBLE_TAP_WINDOW_MS
                        })
                    {
                        self.double_tap_dragging = true;
                        self.tap_left_held = true;
                        self.pending_tap_release_ms = None;
                    }
                    self.tap_start = Some((now_ms, raw.touch0_x, raw.touch0_y));
                    self.tap_moved_too_far = false;
                }
            } else if !raw.touch0_active {
                if self.double_tap_dragging {
                    self.double_tap_dragging = false;
                    self.tap_left_held = false;
                    self.last_tap_release_ms = None;
                    self.tap_start = None;
                } else if let Some((start_ms, _, _)) = self.tap_start.take()
                    && !self.tap_moved_too_far
                    && now_ms >= start_ms
                    && now_ms.saturating_sub(start_ms) < TOUCHPAD_TAP_MAX_MS
                {
                    self.tap_left_held = true;
                    self.pending_tap_release_ms =
                        Some(now_ms.saturating_add(TOUCHPAD_TAP_CLICK_HOLD_MS));
                    self.last_tap_release_ms = Some(now_ms);
                }
                self.tap_moved_too_far = false;
            } else {
                // Dos dedos cancelan un tap de un dedo.
                self.tap_start = None;
                self.tap_moved_too_far = true;
            }

            if let Some(release_at) = self.pending_tap_release_ms
                && now_ms >= release_at
                && !self.double_tap_dragging
            {
                self.pending_tap_release_ms = None;
                self.tap_left_held = false;
            }
        } else {
            self.tap_start = None;
            self.tap_moved_too_far = false;
            self.last_tap_release_ms = None;
            self.pending_tap_release_ms = None;
            self.double_tap_dragging = false;
            self.tap_left_held = false;
        }

        // 4. Clic físico del panel táctil (mitad derecha o esquina inferior derecha).
        if !cfg.click_enabled {
            self.phys_pressed = None;
        } else {
            match (raw.touch_button, self.phys_pressed) {
                (true, None) => {
                    let is_right = if cfg.lower_right_rmb {
                        raw.touch0_active
                            && raw.touch0_x >= TOUCHPAD_LOWER_RIGHT_X
                            && raw.touch0_y >= TOUCHPAD_LOWER_RIGHT_Y
                    } else {
                        raw.touch0_active && raw.touch0_x >= TOUCHPAD_RIGHT_CLICK_X
                    };
                    self.phys_pressed = Some(!is_right);
                }
                (false, Some(_)) => {
                    self.phys_pressed = None;
                }
                _ => {}
            }
        }

        self.sync_emitted_buttons(&mut out);
        out
    }

    /// Avanza la inercia del trackball y la liberación diferida del toque cuando no llegan reportes HID.
    fn tick_idle<FM, FB>(
        &mut self,
        cfg: TouchpadMouseConfig,
        dt_sec: f32,
        now_ms: u64,
        mut on_move: FM,
        mut on_button: FB,
    ) where
        FM: FnMut(i32, i32),
        FB: FnMut(bool, bool),
    {
        let mut out = TouchpadStepOutput::default();
        if cfg.enabled && cfg.trackball && cfg.slide_enabled && self.prev_touch.is_none() {
            let safe_dt = if dt_sec.is_finite() && dt_sec > 0.0 {
                dt_sec.clamp(0.0005, 0.25)
            } else {
                0.01
            };
            self.step_trackball(cfg.trackball_friction, safe_dt, &mut out);
        }
        if let Some(release_at) = self.pending_tap_release_ms
            && now_ms >= release_at
            && !self.double_tap_dragging
        {
            self.pending_tap_release_ms = None;
            self.tap_left_held = false;
        }
        self.sync_emitted_buttons(&mut out);
        if out.dx != 0 || out.dy != 0 {
            on_move(out.dx, out.dy);
        }
        for &(is_left, down) in out.buttons() {
            on_button(is_left, down);
        }
    }

    fn step_trackball(&mut self, friction: u16, dt_sec: f32, out: &mut TouchpadStepOutput) {
        let speed = self.vel_x.hypot(self.vel_y);
        if !speed.is_finite() || speed < 15.0 {
            self.vel_x = 0.0;
            self.vel_y = 0.0;
            return;
        }
        let f = f32::from(friction.clamp(1, 100));
        let decay = (-f * 0.35 * dt_sec).exp();
        let move_x = self.vel_x * dt_sec;
        let move_y = self.vel_y * dt_sec;
        self.vel_x *= decay;
        self.vel_y *= decay;

        let acc_x = move_x + self.rem_x;
        let acc_y = move_y + self.rem_y;
        let out_x = acc_x.trunc() as i32;
        let out_y = acc_y.trunc() as i32;
        self.rem_x = acc_x - (out_x as f32);
        self.rem_y = acc_y - (out_y as f32);
        out.dx = out_x;
        out.dy = out_y;
    }

    fn clear_motion_and_gestures(&mut self) {
        self.prev_touch = None;
        self.rem_x = 0.0;
        self.rem_y = 0.0;
        self.vel_x = 0.0;
        self.vel_y = 0.0;
        self.prev_two_finger_y = None;
        self.scroll_acc = 0.0;
        self.tap_start = None;
        self.tap_moved_too_far = false;
        self.last_tap_release_ms = None;
        self.pending_tap_release_ms = None;
        self.double_tap_dragging = false;
    }

    /// Aplica el reporte completo del panel táctil a movimiento, botones y rueda de ratón.
    #[allow(clippy::too_many_arguments)]
    fn process_full<FM, FB, FW>(
        &mut self,
        cfg: TouchpadMouseConfig,
        raw: &ControllerState,
        dt_sec: f32,
        now_ms: u64,
        mut on_move: FM,
        mut on_button: FB,
        mut on_wheel: FW,
    ) where
        FM: FnMut(i32, i32),
        FB: FnMut(bool, bool),
        FW: FnMut(i32),
    {
        let out = self.update_full(cfg, raw, dt_sec, now_ms);
        if out.dx != 0 || out.dy != 0 {
            on_move(out.dx, out.dy);
        }
        if out.wheel_ticks != 0 {
            on_wheel(out.wheel_ticks);
        }
        for &(is_left, down) in out.buttons() {
            on_button(is_left, down);
        }
    }

    /// Interfaz simplificada (compatibilidad con pruebas unitarias existentes).
    #[cfg(test)]
    fn process_with<FM, FB>(
        &mut self,
        cfg: TouchpadMouseConfig,
        raw: &ControllerState,
        on_move: FM,
        on_button: FB,
    ) where
        FM: FnMut(i32, i32),
        FB: FnMut(bool, bool),
    {
        self.process_full(cfg, raw, 0.01, 0, on_move, on_button, |_| {});
    }

    /// Suelta únicamente el botón físico pulsado sin reiniciar el seguimiento táctil del cursor.
    fn release_button_only_with<FB>(&mut self, mut on_button: FB)
    where
        FB: FnMut(bool, bool),
    {
        self.phys_pressed = None;
        let mut out = TouchpadStepOutput::default();
        self.sync_emitted_buttons(&mut out);
        for &(is_left, down) in out.buttons() {
            on_button(is_left, down);
        }
    }

    /// Suelta determinísticamente cualquier botón pulsado o arrastre al desactivar el modo o salir del bucle.
    fn release_with<FB>(&mut self, mut on_button: FB)
    where
        FB: FnMut(bool, bool),
    {
        self.clear_motion_and_gestures();
        self.phys_pressed = None;
        self.tap_left_held = false;
        let mut out = TouchpadStepOutput::default();
        self.sync_emitted_buttons(&mut out);
        for &(is_left, down) in out.buttons() {
            on_button(is_left, down);
        }
    }
}

/// Evaluador de activación del giroscopio según `gyro_trigger_button`, `gyro_turn_behavior` y `gyro_toggle`.
#[derive(Default)]
struct GyroActivationTracker {
    prev_trigger_pressed: bool,
    toggled_on: bool,
    last_trigger_btn: Option<GamepadButton>,
    last_toggle: bool,
}

impl GyroActivationTracker {
    /// Reinicia el estado de conmutación al cambiar de perfil.
    fn reset(&mut self) {
        self.prev_trigger_pressed = false;
        self.toggled_on = false;
        self.last_trigger_btn = None;
        self.last_toggle = false;
    }

    /// Devuelve `true` si el giroscopio debe permanecer activo en este frame.
    fn is_active(&mut self, profile: &ProfileConfig, raw: &ControllerState) -> bool {
        if profile.gyro_trigger_button != self.last_trigger_btn
            || profile.gyro_toggle != self.last_toggle
        {
            self.prev_trigger_pressed = false;
            self.toggled_on = false;
            self.last_trigger_btn = profile.gyro_trigger_button;
            self.last_toggle = profile.gyro_toggle;
        }
        let Some(trigger_btn) = profile.gyro_trigger_button else {
            return true;
        };
        let pressed = trigger_btn.get(raw);
        if profile.gyro_toggle {
            if pressed && !self.prev_trigger_pressed {
                self.toggled_on = !self.toggled_on;
            }
            self.prev_trigger_pressed = pressed;
            if profile.gyro_turn_behavior {
                self.toggled_on
            } else {
                !self.toggled_on
            }
        } else {
            self.prev_trigger_pressed = pressed;
            if profile.gyro_turn_behavior {
                pressed
            } else {
                !pressed
            }
        }
    }
}

/// Parámetros extendidos de ratón por giroscopio derivados de `ProfileConfig`.
#[derive(Clone, Copy)]
struct GyroMouseParams {
    sensitivity: f32,
    mouse_sensitivity: u16,
    mouse_vertical_scale_pct: u16,
    mouse_acceleration: bool,
    gyro_fuzz: u8,
    invert_x: bool,
    invert_y: bool,
}

impl GyroMouseParams {
    fn from_profile(profile: &ProfileConfig) -> Self {
        Self {
            sensitivity: profile.gyro_sensitivity,
            mouse_sensitivity: profile.mouse_sensitivity,
            mouse_vertical_scale_pct: profile.mouse_vertical_scale_pct,
            mouse_acceleration: profile.mouse_acceleration,
            gyro_fuzz: profile.gyro_fuzz,
            invert_x: profile.gyro_invert_x,
            invert_y: profile.gyro_invert_y,
        }
    }
}

/// Acumulador subpíxel para transformar `gyro_dps` (`[pitch, yaw, roll]`) en movimiento relativo de ratón.
#[derive(Default)]
struct GyroMouseTracker {
    rem_x: f32,
    rem_y: f32,
}

impl GyroMouseTracker {
    /// Reinicia restos subpíxel al desactivar el modo ratón o cambiar de perfil.
    fn reset(&mut self) {
        self.rem_x = 0.0;
        self.rem_y = 0.0;
    }

    /// Aplica deadzone + `gyro_fuzz`, sensibilidad combinada, escala vertical, aceleración e inversión de ejes.
    fn update_with_params(
        &mut self,
        gyro_dps: [f32; 3],
        dt_sec: f32,
        params: GyroMouseParams,
    ) -> (i32, i32) {
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return (0, 0);
        }
        let sens = if params.sensitivity.is_finite() {
            params.sensitivity.clamp(0.1, 10.0)
        } else {
            1.0
        };
        let mouse_sens = (f32::from(params.mouse_sensitivity.max(1)) / 25.0).clamp(0.1, 10.0);
        let v_scale =
            (f32::from(params.mouse_vertical_scale_pct.clamp(10, 500)) / 100.0).clamp(0.1, 5.0);
        let deadzone = GYRO_MOUSE_DEADZONE_DPS + f32::from(params.gyro_fuzz) * 0.25;

        let pitch = if gyro_dps[0].is_finite() && gyro_dps[0].abs() >= deadzone {
            (gyro_dps[0].abs() - deadzone).copysign(gyro_dps[0])
        } else {
            0.0
        };
        let yaw = if gyro_dps[1].is_finite() && gyro_dps[1].abs() >= deadzone {
            (gyro_dps[1].abs() - deadzone).copysign(gyro_dps[1])
        } else {
            0.0
        };

        let accel_mul = if params.mouse_acceleration {
            1.0 + (pitch.hypot(yaw) / 120.0).min(1.5)
        } else {
            1.0
        };
        let eff_sens = sens * mouse_sens * accel_mul;

        let mut move_x = yaw * dt_sec * GYRO_MOUSE_PIXELS_PER_DEG * eff_sens;
        let mut move_y = -pitch * dt_sec * GYRO_MOUSE_PIXELS_PER_DEG * eff_sens * v_scale;
        if params.invert_x {
            move_x = -move_x;
        }
        if params.invert_y {
            move_y = -move_y;
        }

        let acc_x = move_x + self.rem_x;
        let acc_y = move_y + self.rem_y;
        let out_x = acc_x.trunc() as i32;
        let out_y = acc_y.trunc() as i32;
        self.rem_x = acc_x - (out_x as f32);
        self.rem_y = acc_y - (out_y as f32);
        (out_x, out_y)
    }

    /// Variante directa con parámetros base (compatibilidad con tests unitarios).
    #[cfg(test)]
    fn update(
        &mut self,
        gyro_dps: [f32; 3],
        dt_sec: f32,
        sensitivity: f32,
        invert_x: bool,
        invert_y: bool,
    ) -> (i32, i32) {
        self.update_with_params(
            gyro_dps,
            dt_sec,
            GyroMouseParams {
                sensitivity,
                mouse_sensitivity: 25,
                mouse_vertical_scale_pct: 100,
                mouse_acceleration: false,
                gyro_fuzz: 0,
                invert_x,
                invert_y,
            },
        )
    }
}

/// Evalúa `gyro_tilt_up/down/left/right` en modo `GyroOutputMode::Controls` disparando botones, teclas o ratón.
fn evaluate_gyro_tilt(
    accel_g: [f32; 3],
    profile: &ProfileConfig,
    gyro_active: bool,
    mapped: &mut ControllerState,
    active_vks: &mut Vec<u16>,
    active_mouse: &mut Vec<MouseAction>,
) {
    if !gyro_active || profile.gyro_mode != GyroOutputMode::Controls {
        return;
    }
    if !accel_g[0].is_finite() || !accel_g[2].is_finite() {
        return;
    }
    let threshold = GYRO_TILT_THRESHOLD_G + f32::from(profile.gyro_fuzz) * 0.004;
    let triggers = [
        (accel_g[2] > threshold, profile.gyro_tilt_up),
        (accel_g[2] < -threshold, profile.gyro_tilt_down),
        (accel_g[0] < -threshold, profile.gyro_tilt_left),
        (accel_g[0] > threshold, profile.gyro_tilt_right),
    ];
    for (active, target_opt) in triggers {
        if !active {
            continue;
        }
        let Some(target) = target_opt else {
            continue;
        };
        match target {
            RemapTarget::Button(btn) => {
                btn.set(mapped, true);
                if btn == GamepadButton::L2Btn {
                    mapped.l2 = 255;
                }
                if btn == GamepadButton::R2Btn {
                    mapped.r2 = 255;
                }
            }
            RemapTarget::Key(vk) => {
                if vk != 0 && !active_vks.contains(&vk) {
                    active_vks.push(vk);
                }
            }
            RemapTarget::Mouse(action) => {
                if !active_mouse.contains(&action) {
                    active_mouse.push(action);
                }
            }
            RemapTarget::Unbound => {}
        }
    }
}

/// Aplica el modo volante (`360 Steering Wheel`) mapeando el ángulo de alabeo hacia `LeftStickX`, `RightStickX` o `L2R2`.
fn apply_gyro_steering_wheel(
    mapped: &mut ControllerState,
    accel_g: [f32; 3],
    profile: &ProfileConfig,
    gyro_active: bool,
) {
    if !gyro_active
        || profile.gyro_mode != GyroOutputMode::Controls
        || profile.gyro_steering_wheel_axis == GyroSteeringWheelAxis::None
    {
        return;
    }
    if !accel_g[0].is_finite() || !accel_g[1].is_finite() {
        return;
    }
    let mag = accel_g[0].hypot(accel_g[1]);
    let roll_deg = if mag < 0.05 {
        0.0
    } else {
        accel_g[0].atan2(-accel_g[1]).to_degrees().clamp(-180.0, 180.0)
    };
    let half_range = (f32::from(profile.gyro_steering_wheel_range.clamp(30, 360)) * 0.5).max(15.0);
    let mut norm = (roll_deg / half_range).clamp(-1.0, 1.0);
    if profile.gyro_invert_x {
        norm = -norm;
    }
    let dz = f32::from(profile.gyro_fuzz) * 0.005;
    if norm.abs() < dz {
        norm = 0.0;
    }

    match profile.gyro_steering_wheel_axis {
        GyroSteeringWheelAxis::None => {}
        GyroSteeringWheelAxis::LeftStickX => {
            mapped.lx = (norm * 127.0 + 128.0).round().clamp(0.0, 255.0) as u8;
        }
        GyroSteeringWheelAxis::RightStickX => {
            mapped.rx = (norm * 127.0 + 128.0).round().clamp(0.0, 255.0) as u8;
        }
        GyroSteeringWheelAxis::L2R2 => {
            if norm < 0.0 {
                mapped.l2 = (-norm * 255.0).round().clamp(0.0, 255.0) as u8;
                mapped.l2_btn = mapped.l2 > 0;
                mapped.r2 = 0;
                mapped.r2_btn = false;
            } else {
                mapped.r2 = (norm * 255.0).round().clamp(0.0, 255.0) as u8;
                mapped.r2_btn = mapped.r2 > 0;
                mapped.l2 = 0;
                mapped.l2_btn = false;
            }
        }
    }
}

/// Rastreador de teclas virtuales (`VK_*`) y botones/rueda de ratón emitidos por remapeo extendido
/// e inclinación de giroscopio, con liberación determinista al cambiar de perfil o cerrar el worker.
#[derive(Default)]
struct ExtendedRemapOutputTracker {
    held_vks: HashSet<u16>,
    /// `[left, right, middle]`
    held_mouse: [bool; 3],
    last_wheel_up_ms: Option<u64>,
    last_wheel_down_ms: Option<u64>,
}

impl ExtendedRemapOutputTracker {
    /// Emite únicamente las transiciones de teclas y ratón entre frames, con enfriamiento de rueda (~70 ms).
    #[allow(clippy::too_many_arguments)]
    fn apply<FK, FM, FMM, FW>(
        &mut self,
        active_vks: &[u16],
        active_mouse: &[MouseAction],
        now_ms: u64,
        mut on_key: FK,
        mut on_mouse_lr: FM,
        mut on_mouse_mid: FMM,
        mut on_wheel: FW,
    ) where
        FK: FnMut(u16, bool),
        FM: FnMut(bool, bool),
        FMM: FnMut(bool),
        FW: FnMut(i32),
    {
        // 1. Soltar teclas que ya no están activas antes de pulsar las nuevas (sin asignaciones).
        self.held_vks.retain(|&vk| {
            if active_vks.contains(&vk) {
                true
            } else {
                on_key(vk, false);
                false
            }
        });
        for &vk in active_vks {
            if vk != 0 && self.held_vks.insert(vk) {
                on_key(vk, true);
            }
        }

        // 2. Botones de ratón izquierdo, derecho y central.
        let want_left = active_mouse.contains(&MouseAction::LeftClick);
        let want_right = active_mouse.contains(&MouseAction::RightClick);
        let want_mid = active_mouse.contains(&MouseAction::MiddleClick);

        if want_left != self.held_mouse[0] {
            self.held_mouse[0] = want_left;
            on_mouse_lr(true, want_left);
        }
        if want_right != self.held_mouse[1] {
            self.held_mouse[1] = want_right;
            on_mouse_lr(false, want_right);
        }
        if want_mid != self.held_mouse[2] {
            self.held_mouse[2] = want_mid;
            on_mouse_mid(want_mid);
        }

        // 3. Rueda de ratón con cooldown ~70 ms.
        if active_mouse.contains(&MouseAction::WheelUp) {
            if self
                .last_wheel_up_ms
                .is_none_or(|t| now_ms.saturating_sub(t) >= WHEEL_REPEAT_INTERVAL_MS)
            {
                on_wheel(1);
                self.last_wheel_up_ms = Some(now_ms);
            }
        } else {
            self.last_wheel_up_ms = None;
        }

        if active_mouse.contains(&MouseAction::WheelDown) {
            if self
                .last_wheel_down_ms
                .is_none_or(|t| now_ms.saturating_sub(t) >= WHEEL_REPEAT_INTERVAL_MS)
            {
                on_wheel(-1);
                self.last_wheel_down_ms = Some(now_ms);
            }
        } else {
            self.last_wheel_down_ms = None;
        }
    }

    /// Libera determinísticamente todas las teclas y botones de ratón mantenidos.
    fn release_all<FK, FM, FMM>(&mut self, mut on_key: FK, mut on_mouse_lr: FM, mut on_mouse_mid: FMM)
    where
        FK: FnMut(u16, bool),
        FM: FnMut(bool, bool),
        FMM: FnMut(bool),
    {
        for vk in self.held_vks.drain() {
            on_key(vk, false);
        }
        if self.held_mouse[0] {
            self.held_mouse[0] = false;
            on_mouse_lr(true, false);
        }
        if self.held_mouse[1] {
            self.held_mouse[1] = false;
            on_mouse_lr(false, false);
        }
        if self.held_mouse[2] {
            self.held_mouse[2] = false;
            on_mouse_mid(false);
        }
        self.last_wheel_up_ms = None;
        self.last_wheel_down_ms = None;
    }
}

#[derive(Default, Clone, Copy)]
struct SpecialActionHoldState {
    pressed_since_ms: Option<u64>,
    fired_this_hold: bool,
}

/// Evaluador por flanco único de `SpecialActions` con tiempo mínimo de mantenimiento (`350 ms`).
#[derive(Default)]
struct SpecialActionEvaluator {
    states: Vec<SpecialActionHoldState>,
}

impl SpecialActionEvaluator {
    /// Limpia el historial de pulsaciones al cambiar de perfil.
    fn reset(&mut self) {
        self.states.clear();
    }

    /// Evalúa las acciones del perfil contra la máscara de botones crudos y devuelve las disparadas en este ciclo.
    fn evaluate(
        &mut self,
        actions: &[SpecialAction],
        raw_buttons_mask: u32,
        now_ms: u64,
    ) -> Vec<(String, SpecialActionKind)> {
        if self.states.len() != actions.len() {
            self.states.resize(actions.len(), SpecialActionHoldState::default());
        }
        let mut fired = Vec::new();
        for (idx, action) in actions.iter().enumerate() {
            let st = &mut self.states[idx];
            if !action.enabled || action.triggers.is_empty() {
                *st = SpecialActionHoldState::default();
                continue;
            }
            let all_pressed = action
                .triggers
                .iter()
                .all(|&btn| is_button_pressed_in_mask(raw_buttons_mask, btn));
            if all_pressed {
                if !st.fired_this_hold {
                    let started = *st.pressed_since_ms.get_or_insert(now_ms);
                    if now_ms.saturating_sub(started) >= SPECIAL_ACTION_HOLD_MS {
                        st.fired_this_hold = true;
                        fired.push((action.name.clone(), action.kind.clone()));
                    }
                }
            } else {
                st.pressed_since_ms = None;
                st.fired_this_hold = false;
            }
        }
        fired
    }
}

/// Resultado promediado tras capturar `STICK_CENTER_CAL_SAMPLES` reportes crudos en reposo.
#[derive(Debug, Clone, Copy, PartialEq)]
struct StickCenterMeasurement {
    ls_center_x: f32,
    ls_center_y: f32,
    rs_center_x: f32,
    rs_center_y: f32,
    l2_rest_min: u8,
    r2_rest_min: u8,
}

/// Acumulador sin asignaciones de 64 reportes HID crudos en reposo para calibrar el centro de sticks y piso de gatillos.
#[derive(Debug, Default, Clone, Copy)]
struct StickCenterCalibrator {
    samples_left: u8,
    ls_x_sum: f32,
    ls_y_sum: f32,
    rs_x_sum: f32,
    rs_y_sum: f32,
    l2_max: u8,
    r2_max: u8,
}

impl StickCenterCalibrator {
    /// Inicia una captura limpia de `STICK_CENTER_CAL_SAMPLES` (64) reportes crudos en reposo.
    fn start(&mut self) {
        self.samples_left = STICK_CENTER_CAL_SAMPLES;
        self.ls_x_sum = 0.0;
        self.ls_y_sum = 0.0;
        self.rs_x_sum = 0.0;
        self.rs_y_sum = 0.0;
        self.l2_max = 0;
        self.r2_max = 0;
    }

    /// Acumula un reporte crudo mientras la captura esté activa; devuelve `Some` al completar la muestra 64.
    fn push(&mut self, raw: &ControllerState) -> Option<StickCenterMeasurement> {
        if self.samples_left == 0 {
            return None;
        }
        self.ls_x_sum += f32::from(raw.lx);
        self.ls_y_sum += f32::from(raw.ly);
        self.rs_x_sum += f32::from(raw.rx);
        self.rs_y_sum += f32::from(raw.ry);
        self.l2_max = self.l2_max.max(raw.l2);
        self.r2_max = self.r2_max.max(raw.r2);
        self.samples_left -= 1;

        if self.samples_left == 0 {
            let inv = 1.0 / f32::from(STICK_CENTER_CAL_SAMPLES);
            let l2_rest_min = if self.l2_max > 0 {
                self.l2_max
                    .saturating_add(1)
                    .min(STICK_CENTER_TRIGGER_REST_MAX)
            } else {
                0
            };
            let r2_rest_min = if self.r2_max > 0 {
                self.r2_max
                    .saturating_add(1)
                    .min(STICK_CENTER_TRIGGER_REST_MAX)
            } else {
                0
            };
            Some(StickCenterMeasurement {
                ls_center_x: (self.ls_x_sum * inv).clamp(32.0, 224.0),
                ls_center_y: (self.ls_y_sum * inv).clamp(32.0, 224.0),
                rs_center_x: (self.rs_x_sum * inv).clamp(32.0, 224.0),
                rs_center_y: (self.rs_y_sum * inv).clamp(32.0, 224.0),
                l2_rest_min,
                r2_rest_min,
            })
        } else {
            None
        }
    }
}

/// Aplica los centros de sticks y pisos de gatillos medidos sobre `cal`, preservando los límites
/// `min/max`/`full_max`, el error de circularidad y los overrides de debounce existentes.
fn apply_center_measurement(cal: &mut ControllerCalibration, m: StickCenterMeasurement) {
    cal.ls.center_x = m.ls_center_x;
    cal.ls.center_y = m.ls_center_y;
    cal.ls.enabled = true;
    cal.rs.center_x = m.rs_center_x;
    cal.rs.center_y = m.rs_center_y;
    cal.rs.enabled = true;
    cal.l2.rest_min = m.l2_rest_min;
    if cal.l2.full_max <= cal.l2.rest_min {
        cal.l2.full_max = 255;
    }
    cal.l2.enabled = true;
    cal.r2.rest_min = m.r2_rest_min;
    if cal.r2.full_max <= cal.r2.rest_min {
        cal.r2.full_max = 255;
    }
    cal.r2.enabled = true;
}

/// Sanea campos flotantes (`center_x/y`, `circularity_error_pct`), límites de ejes/gatillos
/// y overrides de debounce por botón antes de persistir en `calibrations.toml`.
fn sanitize_controller_calibration(cal: &mut ControllerCalibration) {
    fn sanitize_stick(stick: &mut StickCalibration) {
        stick.center_x = if stick.center_x.is_finite() {
            stick.center_x.clamp(32.0, 224.0)
        } else {
            128.0
        };
        stick.center_y = if stick.center_y.is_finite() {
            stick.center_y.clamp(32.0, 224.0)
        } else {
            128.0
        };
        stick.circularity_error_pct = if stick.circularity_error_pct.is_finite() {
            stick.circularity_error_pct.clamp(0.0, 100.0)
        } else {
            0.0
        };
        if stick.min_x > stick.max_x {
            std::mem::swap(&mut stick.min_x, &mut stick.max_x);
        }
        if stick.min_y > stick.max_y {
            std::mem::swap(&mut stick.min_y, &mut stick.max_y);
        }
    }

    fn sanitize_trigger(trig: &mut TriggerCalibration) {
        if trig.rest_min > trig.full_max {
            std::mem::swap(&mut trig.rest_min, &mut trig.full_max);
        }
    }

    sanitize_stick(&mut cal.ls);
    sanitize_stick(&mut cal.rs);
    sanitize_trigger(&mut cal.l2);
    sanitize_trigger(&mut cal.r2);

    let overrides = cal.to_debounce_override_array();
    cal.button_debounce_overrides.clear();
    for btn in GamepadButton::ALL {
        if let Some(ms) = overrides[btn.index()] {
            cal.button_debounce_overrides.insert(
                button_storage_key(btn).to_string(),
                ms.min(MAX_BUTTON_DEBOUNCE_OVERRIDE_MS),
            );
        }
    }
}

/// Estado compartido del motor residente.
pub struct ApexEngine {
    stop_all: Arc<AtomicBool>,
    shutdown_done: AtomicBool,
    service_active: AtomicBool,
    profiles_dir: PathBuf,
    settings_path: PathBuf,
    auto_profiles_path: PathBuf,
    calibrations_path: PathBuf,
    log_path: PathBuf,
    settings: RwLock<AppSettings>,
    settings_save_lock: Mutex<()>,
    settings_version: AtomicU64,
    profiles: RwLock<Vec<ProfileConfig>>,
    profile_version: AtomicU64,
    auto_profiles: RwLock<AutoProfileStore>,
    auto_profiles_version: AtomicU64,
    calibrations: RwLock<CalibrationStore>,
    calibrations_save_lock: Mutex<()>,
    calibration_version: AtomicU64,
    active_foreground_app: RwLock<String>,
    vigem: RwLock<Option<Arc<ViGEmClient>>>,
    hidhide_available: AtomicBool,
    slots: RwLock<HashMap<usize, Arc<ControllerSlotControl>>>,
    permanent_vpads: [Mutex<Option<VirtualController>>; MAX_SLOTS],
    slot_paused: [AtomicBool; MAX_SLOTS],
    auto_slot_paused: [AtomicBool; MAX_SLOTS],
    slot_target_override: [Mutex<Option<OutputTargetKind>>; MAX_SLOTS],
    monitors_cache: Mutex<Option<(Instant, Vec<MonitorInfo>)>>,
    latest_release_info: RwLock<Option<String>>,
    update_check_in_flight: AtomicBool,
    notif_tx: Option<Mutex<mpsc::Sender<TrayNotification>>>,
    active_paths: Mutex<HashSet<String>>,
    worker_handles: Mutex<Vec<thread::JoinHandle<()>>>,
    udp_server: Mutex<Option<UdpServerHandle>>,
    udp_active_flag: AtomicBool,
    osc_service: Mutex<Option<OscServiceHandle>>,
    logs: RwLock<VecDeque<LogEntry>>,
    log_file_lock: Mutex<()>,
    last_status: RwLock<String>,
    started_at: Instant,
}

impl ApexEngine {
    /// Inicializa el motor sin canal de notificaciones de bandeja (compatibilidad).
    #[allow(dead_code)]
    pub fn new(stop_all: Arc<AtomicBool>) -> Arc<Self> {
        Self::new_with_notifications(stop_all, None)
    }

    /// Inicializa el motor, carga `settings.toml`, perfiles y `auto_profiles.toml`, conecta ViGEmBus
    /// y enlaza opcionalmente el canal de notificaciones nativas de bandeja.
    pub fn new_with_notifications(
        stop_all: Arc<AtomicBool>,
        notif_tx: Option<mpsc::Sender<TrayNotification>>,
    ) -> Arc<Self> {
        let base_dir = app_data_dir();
        let profiles_dir = base_dir.join("profiles");
        let settings_path = base_dir.join("settings.toml");
        let auto_profiles_path = base_dir.join("auto_profiles.toml");
        let calibrations_path = base_dir.join("calibrations.toml");
        let log_path = base_dir.join("apexpad_rust.log");
        let mut settings = load_settings(&settings_path);
        // Sincronizar con la realidad del Registro HKCU\...\Run para no mostrar estado desfasado.
        let reg_startup = is_run_at_startup_enabled();
        if settings.run_at_startup != reg_startup {
            settings.run_at_startup = reg_startup;
        }
        apply_process_priority(settings.process_priority);
        let profiles = ensure_and_load_profiles(&profiles_dir);
        let auto_profiles = load_auto_profiles(&auto_profiles_path);
        let calibrations = load_calibrations(&calibrations_path);

        let vigem = VirtualController::connect_bus().ok();
        let hidhide_ok = if let Some(hh) = HidHideClient::open() {
            hh.ensure_current_exe_whitelisted();
            true
        } else {
            false
        };

        let engine = Arc::new(Self {
            stop_all,
            shutdown_done: AtomicBool::new(false),
            service_active: AtomicBool::new(true),
            profiles_dir,
            settings_path,
            auto_profiles_path,
            calibrations_path,
            log_path,
            settings: RwLock::new(settings),
            settings_save_lock: Mutex::new(()),
            settings_version: AtomicU64::new(1),
            profiles: RwLock::new(profiles),
            profile_version: AtomicU64::new(1),
            auto_profiles: RwLock::new(auto_profiles),
            auto_profiles_version: AtomicU64::new(1),
            calibrations: RwLock::new(calibrations),
            calibrations_save_lock: Mutex::new(()),
            calibration_version: AtomicU64::new(1),
            active_foreground_app: RwLock::new(String::new()),
            vigem: RwLock::new(vigem),
            hidhide_available: AtomicBool::new(hidhide_ok),
            slots: RwLock::new(HashMap::new()),
            permanent_vpads: std::array::from_fn(|_| Mutex::new(None)),
            slot_paused: std::array::from_fn(|_| AtomicBool::new(false)),
            auto_slot_paused: std::array::from_fn(|_| AtomicBool::new(false)),
            slot_target_override: std::array::from_fn(|_| Mutex::new(None)),
            monitors_cache: Mutex::new(None),
            latest_release_info: RwLock::new(None),
            update_check_in_flight: AtomicBool::new(false),
            notif_tx: notif_tx.map(Mutex::new),
            active_paths: Mutex::new(HashSet::new()),
            worker_handles: Mutex::new(Vec::new()),
            udp_server: Mutex::new(None),
            udp_active_flag: AtomicBool::new(false),
            osc_service: Mutex::new(None),
            logs: RwLock::new(VecDeque::with_capacity(MAX_LOG_ENTRIES)),
            log_file_lock: Mutex::new(()),
            last_status: RwLock::new(String::new()),
            started_at: Instant::now(),
        });

        // Secuencia de registro fiel al arranque original de ApexPad.
        engine.push_log("ApexPad Rust version 0.2.0 (Paridad Total Multi-Mando + UDP/OSC)", false);
        engine.push_log("ApexPad Assembly Architecture: x64 (Native Rust)", false);
        engine.push_log("Iniciando...", false);
        if engine.vigem.read().is_some() {
            engine.push_log("Connection to ViGEmBus established", false);
        } else {
            engine.push_log("ViGEmBus no detectado — instala ViGEmBus para emular mandos", true);
        }
        engine.push_log("Buscando mandos...", false);
        if hidhide_ok {
            engine.set_status("HidHide activo", false);
        } else {
            engine.set_status("Usando modo compartido", false);
        }
        engine
    }

    /// Envía una notificación nativa a la bandeja de Windows si el canal está conectado.
    fn notify(&self, title: &str, body: &str, is_warning: bool) {
        if let Some(ref tx_mtx) = self.notif_tx {
            let _ = tx_mtx.lock().send(TrayNotification {
                title: title.to_string(),
                body: body.to_string(),
                is_warning,
            });
        }
    }

    /// Aplica una mutación atómica a `settings.toml` serializando escrituras concurrentes sin retener `settings` en E/S.
    fn persist_settings_mutation<F>(&self, mutate: F) -> Result<bool, String>
    where
        F: FnOnce(&mut AppSettings) -> bool,
    {
        let _save_guard = self.settings_save_lock.lock();
        let mut next = self.settings.read().clone();
        if !mutate(&mut next) {
            return Ok(false);
        }
        save_settings(&self.settings_path, &next)?;
        *self.settings.write() = next;
        self.settings_version.fetch_add(1, Ordering::Release);
        Ok(true)
    }

    /// Normaliza la MAC, sanea la calibración y persiste atómicamente `calibrations.toml` bajo `calibrations_save_lock`.
    fn save_controller_calibration(
        &self,
        mac: &str,
        mut calibration: ControllerCalibration,
    ) -> Result<String, String> {
        let mac_key = normalize_calibration_mac(mac)
            .ok_or_else(|| format!("Dirección MAC inválida para calibración: '{mac}'"))?;
        sanitize_controller_calibration(&mut calibration);
        let _save_guard = self.calibrations_save_lock.lock();
        let mut next = self.calibrations.read().clone();
        next.controllers.insert(mac_key.clone(), calibration);
        save_calibrations(&self.calibrations_path, &next)?;
        *self.calibrations.write() = next;
        self.calibration_version.fetch_add(1, Ordering::Release);
        Ok(mac_key)
    }

    /// Normaliza la MAC, elimina la calibración almacenada si existe y persiste atómicamente `calibrations.toml`.
    fn reset_controller_calibration(&self, mac: &str) -> Result<(String, bool), String> {
        let mac_key = normalize_calibration_mac(mac)
            .ok_or_else(|| format!("Dirección MAC inválida para calibración: '{mac}'"))?;
        let _save_guard = self.calibrations_save_lock.lock();
        let mut next = self.calibrations.read().clone();
        let removed = next.controllers.remove(&mac_key).is_some();
        save_calibrations(&self.calibrations_path, &next)?;
        *self.calibrations.write() = next;
        self.calibration_version.fetch_add(1, Ordering::Release);
        Ok((mac_key, removed))
    }

    /// Aplica una medición de centro de 64 muestras sobre la entrada de `mac_key` preservando límites previos,
    /// persiste en `calibrations.toml` y devuelve la calibración actualizada junto a la nueva `calibration_version`.
    fn commit_stick_center_calibration(
        &self,
        mac_key: &str,
        measurement: StickCenterMeasurement,
    ) -> Result<(ControllerCalibration, u64), String> {
        let _save_guard = self.calibrations_save_lock.lock();
        let mut next = self.calibrations.read().clone();
        let entry = next.controllers.entry(mac_key.to_string()).or_default();
        apply_center_measurement(entry, measurement);
        sanitize_controller_calibration(entry);
        let updated = entry.clone();
        save_calibrations(&self.calibrations_path, &next)?;
        *self.calibrations.write() = next;
        let new_ver = self.calibration_version.fetch_add(1, Ordering::Release) + 1;
        Ok((updated, new_ver))
    }

    /// Devuelve la lista de monitores reales (índice 0 = escritorio virtual) con caché corta de 2 s.
    fn get_monitors_cached(&self) -> Vec<MonitorInfo> {
        {
            let guard = self.monitors_cache.lock();
            if let Some((fetched_at, ref list)) = *guard
                && fetched_at.elapsed() < MONITORS_CACHE_TTL
                && !list.is_empty()
            {
                return list.clone();
            }
        }
        let fresh: Vec<MonitorInfo> = enumerate_monitors()
            .into_iter()
            .map(|m| MonitorInfo {
                index: m.index,
                label: m.label,
                left: m.left,
                top: m.top,
                width: m.width,
                height: m.height,
            })
            .collect();
        *self.monitors_cache.lock() = Some((Instant::now(), fresh.clone()));
        fresh
    }

    #[inline]
    fn is_slot_virtual_paused(&self, slot: usize) -> bool {
        slot < MAX_SLOTS
            && (self.slot_paused[slot].load(Ordering::Acquire)
                || self.auto_slot_paused[slot].load(Ordering::Acquire))
    }

    fn desired_target_for_slot(&self, slot: usize, profile_target: OutputTargetKind) -> OutputTargetKind {
        if slot >= MAX_SLOTS {
            return profile_target;
        }
        if let Some(perm) = self.settings.read().permanent_slots[slot] {
            return perm;
        }
        if let Some(ov) = *self.slot_target_override[slot].lock() {
            return ov;
        }
        profile_target
    }

    /// Libera de forma segura el mando virtual de `slot` fuera del mutex para evitar bloqueos en `unplug`/`join`.
    fn drop_slot_vpad(&self, slot: usize) {
        if slot >= MAX_SLOTS {
            return;
        }
        let old = self.permanent_vpads[slot].lock().take();
        drop(old);
    }

    /// Garantiza que `permanent_vpads[slot]` contenga un mando virtual activo del tipo `target` (sin duplicados).
    fn ensure_slot_vpad(&self, slot: usize, target: OutputTargetKind) -> Result<(), String> {
        if slot >= MAX_SLOTS {
            return Err(format!("Ranura inválida: {}", slot + 1));
        }
        {
            let guard = self.permanent_vpads[slot].lock();
            if guard.as_ref().is_some_and(|v| v.kind() == target) {
                return Ok(());
            }
        }

        let bus = match self.vigem.read().clone() {
            Some(b) => b,
            None => {
                let b = VirtualController::connect_bus()?;
                *self.vigem.write() = Some(Arc::clone(&b));
                self.set_status("Connection to ViGEmBus established", false);
                b
            }
        };

        // Desconectar target previo fuera del mutex antes de enchufar el nuevo en ViGEmBus.
        self.drop_slot_vpad(slot);
        let created = VirtualController::create(bus, target)?;

        // Revalidar antes de publicar por si llegó `SlotDisconnect` o parada concurrente.
        if self.stop_all.load(Ordering::Acquire)
            || !self.service_active.load(Ordering::Acquire)
            || self.is_slot_virtual_paused(slot)
        {
            drop(created);
            return Ok(());
        }

        let replaced = {
            let mut guard = self.permanent_vpads[slot].lock();
            guard.replace(created)
        };
        drop(replaced);
        Ok(())
    }

    /// Garantiza la creación de todas las ranuras virtuales permanentes configuradas en `settings.toml`.
    fn sync_permanent_slots(&self) {
        if !self.service_active.load(Ordering::Acquire) || self.stop_all.load(Ordering::Acquire) {
            return;
        }
        let perm_slots = self.settings.read().permanent_slots;
        for (slot, target_opt) in perm_slots.into_iter().enumerate() {
            if let Some(target) = target_opt
                && !self.is_slot_virtual_paused(slot)
                && let Err(err) = self.ensure_slot_vpad(slot, target)
            {
                self.push_verbose_log(&format!(
                    "Ranura permanente #{}: no se pudo crear mando virtual ({err})",
                    slot + 1
                ));
            }
        }
    }

    /// Desenchufa determinísticamente todas las ranuras virtuales activas en ViGEmBus.
    fn release_all_slot_vpads(&self) {
        for slot in 0..MAX_SLOTS {
            self.drop_slot_vpad(slot);
        }
    }

    /// Restaura las ranuras pausadas temporalmente por una regla `turn_off_controller` de perfiles automáticos.
    fn restore_auto_paused_slots(&self) {
        for slot in 0..MAX_SLOTS {
            if self.auto_slot_paused[slot].swap(false, Ordering::SeqCst) {
                self.push_log(
                    &format!(
                        "Perfil automático: emulación virtual restaurada en mando #{}.",
                        slot + 1
                    ),
                    false,
                );
            }
        }
        self.sync_permanent_slots();
    }

    /// Lanza en un hilo corto no bloqueante la comprobación HTTPS de la última release en GitHub.
    /// Si `settings.offline_mode` está activo, no realiza ninguna petición de red y deja constancia en estado.
    fn spawn_update_check(self: &Arc<Self>, user_initiated: bool) {
        if self.settings.read().offline_mode {
            *self.latest_release_info.write() = Some(OFFLINE_UPDATE_BLOCKED_MSG.to_string());
            if user_initiated || self.settings.read().verbose_log {
                self.push_log(OFFLINE_UPDATE_BLOCKED_MSG, false);
            }
            return;
        }
        if self
            .update_check_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let engine = Arc::clone(self);
        if thread::Builder::new()
            .name("apexpad-update-check".into())
            .spawn(move || {
                let _reset = AtomicFlagResetGuard(&engine.update_check_in_flight);
                match check_latest_github_release("Flavio6931", "ApexPad") {
                    Ok(rel) => {
                        let (info, is_newer) = format_release_check_info(&rel.tag);
                        *engine.latest_release_info.write() = Some(info.clone());
                        engine.push_log(&info, false);
                        if is_newer {
                            engine.notify("ApexPad — Actualización disponible", &info, false);
                        }
                    }
                    Err(err) => {
                        let info = format!("Error comprobando actualizaciones: {err}");
                        *engine.latest_release_info.write() = Some(info.clone());
                        if user_initiated || engine.settings.read().verbose_log {
                            engine.push_log(&info, true);
                        }
                    }
                }
            })
            .is_err()
        {
            self.update_check_in_flight.store(false, Ordering::SeqCst);
        }
    }

    /// Ejecuta el programa asociado al perfil cuando `launch_program_enabled` está activo (sin shell/`cmd`).
    fn maybe_launch_profile_program(&self, profile: &ProfileConfig) {
        if !profile.launch_program_enabled {
            return;
        }
        let raw_path = profile.launch_program_path.trim();
        if raw_path.is_empty() {
            return;
        }
        match launch_profile_program(Path::new(raw_path)) {
            Ok(()) => {
                self.push_log(
                    &format!(
                        "Perfil \"{}\": programa lanzado ({raw_path}).",
                        profile.name
                    ),
                    false,
                );
            }
            Err(err) => {
                self.push_log(
                    &format!(
                        "Perfil \"{}\": no se pudo lanzar el programa ({err}).",
                        profile.name
                    ),
                    true,
                );
            }
        }
    }

    /// Emite una entrada en el registro únicamente cuando `settings.verbose_log` está activo.
    fn push_verbose_log(&self, msg: &str) {
        if self.settings.read().verbose_log {
            self.push_log(msg, false);
        }
    }

    /// Indica si las opciones persistidas piden arrancar minimizado en bandeja.
    pub fn start_minimized(&self) -> bool {
        self.settings.read().start_minimized
    }

    /// Inicia hot-plug, monitor de perfiles automáticos, servidor IPC, ranuras permanentes y servicios UDP/OSC.
    pub fn start_background_threads(self: &Arc<Self>, on_request_exit: Arc<dyn Fn() + Send + Sync>) {
        let initial_settings = self.settings.read().clone();
        self.sync_udp_server(&initial_settings);
        self.sync_osc_service(&initial_settings);
        self.sync_permanent_slots();
        if initial_settings.offline_mode {
            *self.latest_release_info.write() = Some(OFFLINE_UPDATE_BLOCKED_MSG.to_string());
        } else if initial_settings.check_updates_startup {
            self.spawn_update_check(false);
        }

        let scanner_engine = Arc::clone(self);
        let _ = thread::Builder::new()
            .name("apexpad-hotplug".into())
            .spawn(move || scanner_engine.hotplug_loop());

        let auto_engine = Arc::clone(self);
        let _ = thread::Builder::new()
            .name("apexpad-autoprofile".into())
            .spawn(move || auto_engine.auto_profile_monitor_loop());

        let ipc_engine = Arc::clone(self);
        let stop_ipc = Arc::clone(&self.stop_all);
        let _ = thread::Builder::new()
            .name("apexpad-ipc".into())
            .spawn(move || {
                run_ipc_server(stop_ipc, move |req| {
                    ipc_engine.handle_ipc_request(req, &on_request_exit)
                });
            });
    }

    /// Solicita parada determinista (idempotente) de mandos, ranuras virtuales, Bluetooth, UDP DSU y OSC antes de salir.
    pub fn shutdown(&self) {
        if self.shutdown_done.swap(true, Ordering::SeqCst) {
            return;
        }
        let bt_macs = self.collect_active_bt_macs_if_disconnect_on_stop();
        self.service_active.store(false, Ordering::SeqCst);
        self.stop_all.store(true, Ordering::SeqCst);
        self.stop_all_controllers();
        self.join_all_workers();
        self.release_all_slot_vpads();
        for mac in bt_macs {
            if disconnect_bluetooth_device(&mac) {
                self.push_log(
                    &format!("Bluetooth desconectado al cerrar ApexPad: [{mac}]."),
                    false,
                );
            }
        }
        let udp = self.udp_server.lock().take();
        self.udp_active_flag.store(false, Ordering::Release);
        if let Some(mut handle) = udp {
            handle.stop();
        }
        let osc = self.osc_service.lock().take();
        if let Some(mut handle) = osc {
            handle.stop();
        }
        self.push_log("Motor ApexPad detenido limpiamente.", false);
    }

    fn collect_active_bt_macs_if_disconnect_on_stop(&self) -> Vec<String> {
        if !self.settings.read().disconnect_bt_on_stop {
            return Vec::new();
        }
        self.slots
            .read()
            .values()
            .filter_map(|c| {
                let snap = c.snapshot.read();
                (snap.connection == ConnectionType::Bluetooth).then(|| snap.mac.clone())
            })
            .collect()
    }

    fn stop_all_controllers(&self) {
        for ctrl in self.slots.read().values() {
            ctrl.stop.store(true, Ordering::SeqCst);
        }
    }

    fn reap_finished_workers(&self) {
        let finished: Vec<thread::JoinHandle<()>> = {
            let mut handles = self.worker_handles.lock();
            let mut done = Vec::new();
            let mut idx = 0;
            while idx < handles.len() {
                if handles[idx].is_finished() {
                    done.push(handles.swap_remove(idx));
                } else {
                    idx += 1;
                }
            }
            done
        };
        for handle in finished {
            let _ = handle.join();
        }
    }

    fn join_all_workers(&self) {
        let handles: Vec<thread::JoinHandle<()>> = {
            let mut guard = self.worker_handles.lock();
            std::mem::take(&mut *guard)
        };
        let current_id = thread::current().id();
        for handle in handles {
            if handle.thread().id() != current_id {
                let _ = handle.join();
            }
        }
    }

    fn unhide_all_active_slots(&self) {
        let ctrls: Vec<Arc<ControllerSlotControl>> =
            self.slots.read().values().cloned().collect();
        let mut to_unhide: Vec<(Arc<ControllerSlotControl>, String)> = Vec::new();
        for ctrl in ctrls {
            let inst_opt = ctrl.hidden_instance_id.lock().take();
            if let Some(inst_id) = inst_opt {
                to_unhide.push((ctrl, inst_id));
            }
        }
        if to_unhide.is_empty() {
            return;
        }
        if let Some(hh) = HidHideClient::open() {
            let mut count = 0usize;
            for (ctrl, inst_id) in to_unhide {
                if hh.unhide_instance(&inst_id) {
                    count += 1;
                }
                ctrl.snapshot.write().hidhide_hidden = false;
            }
            if count > 0 {
                self.push_log(
                    &format!("HidHide: {count} mando(s) des-ocultado(s) al desactivar la opción."),
                    false,
                );
            }
        }
    }

    fn hide_all_active_slots(&self) {
        let ctrls: Vec<Arc<ControllerSlotControl>> =
            self.slots.read().values().cloned().collect();
        if ctrls.is_empty() {
            return;
        }
        let Some(hh) = HidHideClient::open() else {
            return;
        };
        self.hidhide_available.store(true, Ordering::Relaxed);
        hh.ensure_current_exe_whitelisted();
        for ctrl in ctrls {
            let already_hidden = ctrl.hidden_instance_id.lock().is_some();
            if already_hidden {
                continue;
            }
            if let Some(inst_id) = device_path_to_instance_id(&ctrl.device_path)
                && hh.hide_instance(&inst_id)
            {
                *ctrl.hidden_instance_id.lock() = Some(inst_id);
                ctrl.snapshot.write().hidhide_hidden = true;
            }
        }
    }

    /// Dispara un pulso de prueba de vibración de 450 ms en el slot indicado (ambos motores a 180).
    pub fn trigger_test_rumble(&self, slot: usize) -> Result<String, String> {
        self.trigger_test_rumble_motor(slot, 180, 180)
    }

    /// Dispara un pulso de prueba de vibración respetando `rumble_test_duration_sec` del perfil activo.
    pub fn trigger_test_rumble_motor(
        &self,
        slot: usize,
        heavy: u8,
        light: u8,
    ) -> Result<String, String> {
        let profile_name = {
            let slots = self.slots.read();
            let ctrl = slots
                .get(&slot)
                .ok_or_else(|| format!("No hay mando conectado en la ranura {}", slot + 1))?;
            ctrl.profile_name.read().clone()
        };
        let duration_ms = resolve_rumble_test_duration_ms(
            self.get_profile(&profile_name).rumble_test_duration_sec,
        );
        {
            let slots = self.slots.read();
            let ctrl = slots
                .get(&slot)
                .ok_or_else(|| format!("No hay mando conectado en la ranura {}", slot + 1))?;
            let now_ms = self.started_at.elapsed().as_millis() as u64;
            ctrl.test_rumble_heavy.store(heavy, Ordering::Relaxed);
            ctrl.test_rumble_light.store(light, Ordering::Relaxed);
            ctrl.test_rumble_until_ms
                .store(now_ms.saturating_add(duration_ms), Ordering::Release);
            ctrl.feedback_dirty.store(true, Ordering::Release);
        }
        let msg = format!(
            "Pulso de vibración (fuerte={heavy}, suave={light}, {duration_ms} ms) enviado al mando #{}",
            slot + 1
        );
        self.set_status(&msg, false);
        Ok(msg)
    }

    /// Construye una instantánea completa del estado actual del motor para la UI `--ui`.
    pub fn snapshot(&self) -> EngineSnapshot {
        let mut controllers: Vec<ControllerSnapshot> = self
            .slots
            .read()
            .values()
            .map(|c| c.snapshot.read().clone())
            .collect();
        controllers.sort_by_key(|c| c.slot);

        let settings = self.settings.read().clone();
        let mut output_slots = Vec::with_capacity(MAX_SLOTS);
        let mut next_xinput: u8 = 1;
        for slot in 0..MAX_SLOTS {
            let input_label = controllers
                .iter()
                .find(|c| c.slot == slot)
                .map(|c| {
                    let short_mac: String = c.mac.chars().take(11).collect();
                    format!("{} ({} [{}])", slot + 1, c.kind.display_name(), short_mac)
                })
                .unwrap_or_default();
            let current_target = self.permanent_vpads[slot]
                .lock()
                .as_ref()
                .map(VirtualController::kind);
            let active = current_target.is_some();
            let xinput_index = if current_target == Some(OutputTargetKind::Xbox360)
                && next_xinput <= 4
            {
                let idx = next_xinput;
                next_xinput += 1;
                Some(idx)
            } else {
                None
            };
            output_slots.push(OutputSlotSnapshot {
                slot,
                input_label,
                current_target,
                permanent: settings.permanent_slots[slot].is_some(),
                xinput_index,
                active,
            });
        }

        let monitors = self.get_monitors_cached();
        let latest_release_info = self.latest_release_info.read().clone();

        EngineSnapshot {
            service_active: self.service_active.load(Ordering::Relaxed),
            vigem_connected: self.vigem.read().is_some(),
            hidhide_available: self.hidhide_available.load(Ordering::Relaxed),
            settings,
            engine_pid: std::process::id(),
            engine_ram_mb: current_working_set_mb(),
            profiles_dir: self.profiles_dir.to_string_lossy().to_string(),
            log_path: self.log_path.to_string_lossy().to_string(),
            controllers,
            profiles: self.profiles.read().clone(),
            logs: self.logs.read().iter().cloned().collect(),
            last_status: self.last_status.read().clone(),
            auto_profiles: self.auto_profiles.read().clone(),
            udp_active: self
                .udp_server
                .lock()
                .as_ref()
                .is_some_and(UdpServerHandle::is_running),
            osc_active: self
                .osc_service
                .lock()
                .as_ref()
                .is_some_and(OscServiceHandle::is_running),
            active_foreground_app: self.active_foreground_app.read().clone(),
            output_slots,
            monitors,
            latest_release_info,
            calibrations: self.calibrations.read().controllers.clone(),
        }
    }

    fn set_service_active(&self, active: bool) -> String {
        if active {
            self.service_active.store(true, Ordering::SeqCst);
            self.sync_permanent_slots();
            self.push_log("Iniciando...", false);
            let msg = "Buscando mandos...".to_string();
            self.set_status(&msg, false);
            msg
        } else {
            let bt_macs = self.collect_active_bt_macs_if_disconnect_on_stop();
            self.service_active.store(false, Ordering::SeqCst);
            self.stop_all_controllers();
            // Esperar a que todos los workers detengan la vibración y cierren handles HID antes de cortar BT.
            self.join_all_workers();
            self.release_all_slot_vpads();

            for mac in bt_macs {
                if disconnect_bluetooth_device(&mac) {
                    self.push_log(
                        &format!("Bluetooth desconectado al detener el servicio: [{mac}]."),
                        false,
                    );
                }
            }

            let msg = "Detenido".to_string();
            self.set_status(&msg, false);
            msg
        }
    }

    fn select_profile_for_slot(&self, slot: usize, profile_name: &str) -> Result<String, String> {
        let wanted = canonical_profile_stem(profile_name)
            .ok_or_else(|| format!("Nombre de perfil inválido: '{profile_name}'"))?;
        let resolved_name = self
            .profiles
            .read()
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&wanted))
            .map(|p| p.name.clone())
            .ok_or_else(|| format!("Perfil '{wanted}' no encontrado"))?;

        let ctrl_opt = self.slots.read().get(&slot).cloned();
        if let Some(ctrl) = ctrl_opt {
            *ctrl.profile_name.write() = resolved_name.clone();
            *ctrl.custom_color.write() = None;
            *ctrl.preview_color.write() = None;
            ctrl.feedback_dirty.store(true, Ordering::Release);
            self.profile_version.fetch_add(1, Ordering::Release);
            ctrl.snapshot.write().profile_name = resolved_name.clone();
            if slot < MAX_SLOTS {
                *self.slot_target_override[slot].lock() = None;
            }

            if ctrl.linked_profile.load(Ordering::Relaxed)
                && let Some(mac_key) = normalize_mac_key(&ctrl.mac)
                && let Err(err) = self.persist_settings_mutation(|s| {
                    let changed = s.linked_profiles.get(&mac_key).map(String::as_str)
                        != Some(resolved_name.as_str());
                    if changed {
                        s.linked_profiles.insert(mac_key.clone(), resolved_name.clone());
                    }
                    changed
                })
            {
                self.push_log(
                    &format!("No se pudo guardar perfil vinculado en settings.toml: {err}"),
                    true,
                );
            }

            let msg = format!(
                "El mando {} está usando el perfil \"{}\".",
                slot + 1,
                resolved_name
            );
            self.set_status(&msg, false);
            if self.settings.read().profile_switch_notification {
                self.notify("ApexPad", &msg, false);
            }
            Ok(msg)
        } else {
            Err(format!("Ranura #{} sin mando activo", slot + 1))
        }
    }

    fn sync_udp_server(self: &Arc<Self>, settings: &AppSettings) -> Option<String> {
        let old = self.udp_server.lock().take();
        self.udp_active_flag.store(false, Ordering::Release);
        if let Some(mut handle) = old {
            handle.stop();
        }
        if !settings.use_udp_server {
            return None;
        }
        let cfg = UdpServerConfig {
            bind_ip: settings.udp_ip.clone(),
            port: settings.udp_port,
            smoothing: settings.use_udp_smoothing,
        };
        let weak = Arc::downgrade(self);
        let pad_provider: Arc<dyn Fn() -> Vec<DsuPadState> + Send + Sync> = Arc::new(move || {
            weak.upgrade()
                .map(|engine| engine.collect_dsu_pads())
                .unwrap_or_default()
        });
        match UdpServerHandle::start(cfg, pad_provider) {
            Ok(handle) => {
                let addr = handle.local_addr();
                *self.udp_server.lock() = Some(handle);
                self.udp_active_flag.store(true, Ordering::Release);
                self.push_log(&format!("Servidor UDP DSU activo en {addr}."), false);
                None
            }
            Err(err) => {
                self.udp_active_flag.store(false, Ordering::Release);
                self.push_log(&err, true);
                Some(err)
            }
        }
    }

    fn sync_osc_service(self: &Arc<Self>, settings: &AppSettings) -> Option<String> {
        let old = self.osc_service.lock().take();
        if let Some(mut handle) = old {
            handle.stop();
        }
        if !settings.use_osc_server && !settings.use_osc_sender {
            self.clear_all_osc_injected_buttons();
            return None;
        }
        if !settings.osc_interpreting_monitoring {
            self.clear_all_osc_injected_buttons();
        }
        let cfg = OscServiceConfig {
            enable_server: settings.use_osc_server,
            server_port: settings.osc_port,
            enable_sender: settings.use_osc_sender,
            sender_ip: settings.osc_sender_ip.clone(),
            sender_port: settings.osc_sender_port,
            interpreting_monitoring: settings.osc_interpreting_monitoring,
        };
        let weak_cmd = Arc::downgrade(self);
        let on_command: Arc<dyn Fn(OscControlCommand) + Send + Sync> = Arc::new(move |cmd| {
            if let Some(engine) = weak_cmd.upgrade() {
                engine.handle_osc_command(cmd);
            }
        });
        let weak_mon = Arc::downgrade(self);
        let monitor_provider: Arc<dyn Fn() -> Vec<OscMonitorSlot> + Send + Sync> =
            Arc::new(move || {
                weak_mon
                    .upgrade()
                    .map(|engine| engine.collect_osc_slots())
                    .unwrap_or_default()
            });
        match OscServiceHandle::start(cfg, on_command, monitor_provider) {
            Ok(handle) => {
                let detail = match (handle.server_local_addr(), settings.use_osc_sender) {
                    (Some(addr), true) => format!(
                        "receptor {addr}, emisor {}:{}",
                        settings.osc_sender_ip, settings.osc_sender_port
                    ),
                    (Some(addr), false) => format!("receptor {addr}"),
                    (None, true) => {
                        format!("emisor {}:{}", settings.osc_sender_ip, settings.osc_sender_port)
                    }
                    (None, false) => "inactivo".to_string(),
                };
                *self.osc_service.lock() = Some(handle);
                self.push_log(&format!("Servicio OSC activo ({detail})."), false);
                None
            }
            Err(err) => {
                self.push_log(&err, true);
                Some(err)
            }
        }
    }

    fn collect_dsu_pads(&self) -> Vec<DsuPadState> {
        let mut pads: Vec<DsuPadState> = self
            .slots
            .read()
            .values()
            .map(|c| c.dsu_state.read().clone())
            .collect();
        pads.sort_by_key(|p| p.slot);
        pads
    }

    fn collect_osc_slots(&self) -> Vec<OscMonitorSlot> {
        let mut items: Vec<OscMonitorSlot> = self
            .slots
            .read()
            .values()
            .map(|c| {
                let snap = c.snapshot.read();
                OscMonitorSlot {
                    slot: snap.slot,
                    battery: snap.battery,
                    charging: snap.charging,
                    latency_ms: snap.latency_ms,
                    profile_name: snap.profile_name.clone(),
                }
            })
            .collect();
        items.sort_by_key(|s| s.slot);
        items
    }

    fn clear_all_osc_injected_buttons(&self) {
        for ctrl in self.slots.read().values() {
            ctrl.osc_injected_mask.store(0, Ordering::Release);
        }
    }

    fn handle_osc_command(&self, cmd: OscControlCommand) {
        match cmd {
            OscControlCommand::SelectProfile { slot, profile_name } => {
                if let Err(err) = self.select_profile_for_slot(slot, &profile_name) {
                    self.push_log(&format!("OSC: {err}"), true);
                }
            }
            OscControlCommand::TestRumble { slot } => {
                if let Err(err) = self.trigger_test_rumble(slot) {
                    self.push_log(&format!("OSC: {err}"), true);
                }
            }
            OscControlCommand::PulseRumble { slot, heavy, light } => {
                if let Err(err) = self.trigger_test_rumble_motor(slot, heavy, light) {
                    self.push_log(&format!("OSC: {err}"), true);
                }
            }
            OscControlCommand::InjectButton {
                slot,
                button,
                pressed,
            } => {
                if !self.settings.read().osc_interpreting_monitoring {
                    return;
                }
                if let Some(ctrl) = self.slots.read().get(&slot) {
                    let bit = button_mask_bit(button);
                    if pressed {
                        ctrl.osc_injected_mask.fetch_or(bit, Ordering::Release);
                    } else {
                        ctrl.osc_injected_mask.fetch_and(!bit, Ordering::Release);
                    }
                }
            }
            OscControlCommand::SetServiceActive { active } => {
                let _ = self.set_service_active(active);
            }
        }
    }

    fn handle_ipc_request(
        self: &Arc<Self>,
        req: IpcRequest,
        on_request_exit: &Arc<dyn Fn() + Send + Sync>,
    ) -> IpcResponse {
        match req {
            IpcRequest::GetSnapshot => IpcResponse::Snapshot(Box::new(self.snapshot())),
            IpcRequest::SetServiceActive { active } => IpcResponse::Ok {
                message: self.set_service_active(active),
            },
            IpcRequest::UpdateSettings { mut settings } => {
                let prev = self.settings.read().clone();
                if let Err(err) = validate_network_settings(&prev, &settings) {
                    self.push_log(&err, true);
                    return IpcResponse::Error { message: err };
                }

                // Fase 1 (transaccional): aplicar Registro, UDP y OSC ANTES de persistir `settings.toml`.
                let current_reg_startup = is_run_at_startup_enabled();
                let startup_changed = settings.run_at_startup != prev.run_at_startup
                    || settings.run_at_startup != current_reg_startup;
                let mut startup_applied = false;
                if startup_changed {
                    match std::env::current_exe()
                        .map_err(|e| format!("No se pudo consultar ruta del ejecutable: {e}"))
                        .and_then(|exe| set_run_at_startup(settings.run_at_startup, &exe))
                    {
                        Ok(()) => {
                            startup_applied = true;
                        }
                        Err(err) => {
                            self.push_log(&format!("Inicio con Windows: {err}"), true);
                            return IpcResponse::Error { message: err };
                        }
                    }
                }

                let udp_changed = settings.use_udp_server != prev.use_udp_server
                    || settings.udp_ip != prev.udp_ip
                    || settings.udp_port != prev.udp_port
                    || settings.use_udp_smoothing != prev.use_udp_smoothing;
                let mut udp_restarted = false;
                if udp_changed {
                    if let Some(err) = self.sync_udp_server(&settings) {
                        let _ = self.sync_udp_server(&prev);
                        if startup_applied && let Ok(exe) = std::env::current_exe() {
                            let _ = set_run_at_startup(current_reg_startup, &exe);
                        }
                        return IpcResponse::Error { message: err };
                    }
                    udp_restarted = true;
                }

                let osc_changed = settings.use_osc_server != prev.use_osc_server
                    || settings.osc_port != prev.osc_port
                    || settings.osc_interpreting_monitoring != prev.osc_interpreting_monitoring
                    || settings.use_osc_sender != prev.use_osc_sender
                    || settings.osc_sender_ip != prev.osc_sender_ip
                    || settings.osc_sender_port != prev.osc_sender_port;
                let mut osc_restarted = false;
                if osc_changed {
                    if let Some(err) = self.sync_osc_service(&settings) {
                        let _ = self.sync_osc_service(&prev);
                        if udp_restarted {
                            let _ = self.sync_udp_server(&prev);
                        }
                        if startup_applied && let Ok(exe) = std::env::current_exe() {
                            let _ = set_run_at_startup(current_reg_startup, &exe);
                        }
                        return IpcResponse::Error { message: err };
                    }
                    osc_restarted = true;
                }

                // Fase 2: preservar estado gestionado por IPC dedicados (`linked_profiles`,
                // `custom_slot_colors`, `permanent_slots`) para evitar sobrescrituras desde snapshots UI desfasados,
                // y persistir atómicamente a disco.
                {
                    let _save_guard = self.settings_save_lock.lock();
                    {
                        let current = self.settings.read();
                        settings.linked_profiles = current.linked_profiles.clone();
                        settings.custom_slot_colors = current.custom_slot_colors.clone();
                        settings.permanent_slots = current.permanent_slots;
                    }
                    if let Err(err) = save_settings(&self.settings_path, &settings) {
                        drop(_save_guard);
                        if osc_restarted {
                            let _ = self.sync_osc_service(&prev);
                        }
                        if udp_restarted {
                            let _ = self.sync_udp_server(&prev);
                        }
                        if startup_applied && let Ok(exe) = std::env::current_exe() {
                            let _ = set_run_at_startup(current_reg_startup, &exe);
                        }
                        return IpcResponse::Error { message: err };
                    }
                    // Fase 3: confirmar en memoria dentro del mismo guard de persistencia.
                    *self.settings.write() = settings.clone();
                    self.settings_version.fetch_add(1, Ordering::Release);
                }

                apply_process_priority(settings.process_priority);

                if !settings.osc_interpreting_monitoring {
                    self.clear_all_osc_injected_buttons();
                }

                if startup_applied {
                    self.push_log(
                        if settings.run_at_startup {
                            "Inicio automático con Windows activado."
                        } else {
                            "Inicio automático con Windows desactivado."
                        },
                        false,
                    );
                }

                if prev.hide_ds4_controller && !settings.hide_ds4_controller {
                    self.unhide_all_active_slots();
                } else if !prev.hide_ds4_controller && settings.hide_ds4_controller {
                    self.hide_all_active_slots();
                }

                // Desconectar limpiamente los mandos cuya familia haya sido deshabilitada.
                let disabled_slots: Vec<(usize, Arc<ControllerSlotControl>)> = self
                    .slots
                    .read()
                    .iter()
                    .filter(|(_, ctrl)| !is_controller_kind_enabled(ctrl.kind, &settings))
                    .map(|(&s, c)| (s, Arc::clone(c)))
                    .collect();
                for (slot, ctrl) in disabled_slots {
                    ctrl.stop.store(true, Ordering::SeqCst);
                    self.push_log(
                        &format!(
                            "Mando #{} ({}) desconectado al deshabilitar su familia de dispositivos.",
                            slot + 1,
                            ctrl.kind.display_name()
                        ),
                        false,
                    );
                }

                self.sync_permanent_slots();

                IpcResponse::Ok {
                    message: "Opciones guardadas.".to_string(),
                }
            }
            IpcRequest::SelectProfile { slot, profile_name } => {
                match self.select_profile_for_slot(slot, &profile_name) {
                    Ok(message) => IpcResponse::Ok { message },
                    Err(message) => IpcResponse::Error { message },
                }
            }
            IpcRequest::SetLinkedProfile { slot, linked } => {
                let ctrl_opt = self.slots.read().get(&slot).cloned();
                if let Some(ctrl) = ctrl_opt {
                    let current_profile = ctrl.profile_name.read().clone();
                    ctrl.linked_profile.store(linked, Ordering::Relaxed);
                    ctrl.snapshot.write().linked_profile = linked;
                    if let Some(mac_key) = normalize_mac_key(&ctrl.mac)
                        && let Err(err) = self.persist_settings_mutation(|s| {
                            if linked {
                                let changed = s.linked_profiles.get(&mac_key).map(String::as_str)
                                    != Some(current_profile.as_str());
                                if changed {
                                    s.linked_profiles
                                        .insert(mac_key.clone(), current_profile.clone());
                                }
                                changed
                            } else {
                                let r1 = s.linked_profiles.remove(&mac_key).is_some();
                                let r2 = s.linked_profiles.remove(&ctrl.mac).is_some();
                                r1 || r2
                            }
                        })
                    {
                        self.push_log(
                            &format!("No se pudo guardar linked_profiles en settings.toml: {err}"),
                            true,
                        );
                    }
                    IpcResponse::Ok {
                        message: format!(
                            "Vínculo de perfil {} para mando #{}.",
                            if linked { "activado" } else { "desactivado" },
                            slot + 1
                        ),
                    }
                } else {
                    IpcResponse::Error {
                        message: format!("Ranura #{} sin mando activo", slot + 1),
                    }
                }
            }
            IpcRequest::SetSlotLightbarColor { slot, color } => {
                let ctrl_opt = self.slots.read().get(&slot).cloned();
                if let Some(ctrl) = ctrl_opt {
                    *ctrl.preview_color.write() = None;
                    *ctrl.custom_color.write() = Some(color);
                    ctrl.feedback_dirty.store(true, Ordering::Release);
                    ctrl.snapshot.write().lightbar = color;
                    if let Some(mac_key) = normalize_mac_key(&ctrl.mac)
                        && let Err(err) = self.persist_settings_mutation(|s| {
                            let changed = s.custom_slot_colors.get(&mac_key) != Some(&color);
                            if changed {
                                s.custom_slot_colors.insert(mac_key.clone(), color);
                            }
                            changed
                        })
                    {
                        self.push_log(
                            &format!(
                                "No se pudo guardar custom_slot_colors en settings.toml: {err}"
                            ),
                            true,
                        );
                    }
                    IpcResponse::Ok {
                        message: format!(
                            "Color LED actualizado (#{:02X}{:02X}{:02X}) en mando #{}.",
                            color.r, color.g, color.b, slot + 1
                        ),
                    }
                } else {
                    IpcResponse::Error {
                        message: format!("Ranura #{} sin mando activo", slot + 1),
                    }
                }
            }
            IpcRequest::PreviewSlotLightbar { slot, color } => {
                let ctrl_opt = self.slots.read().get(&slot).cloned();
                if let Some(ctrl) = ctrl_opt {
                    *ctrl.preview_color.write() = color;
                    ctrl.feedback_dirty.store(true, Ordering::Release);
                    if let Some(c) = color {
                        ctrl.snapshot.write().lightbar = c;
                    }
                    IpcResponse::Ok {
                        message: String::new(),
                    }
                } else {
                    IpcResponse::Ok {
                        message: String::new(),
                    }
                }
            }
            IpcRequest::ClearSlotLightbarColor { slot } => {
                let ctrl_opt = self.slots.read().get(&slot).cloned();
                if let Some(ctrl) = ctrl_opt {
                    *ctrl.preview_color.write() = None;
                    *ctrl.custom_color.write() = None;
                    ctrl.feedback_dirty.store(true, Ordering::Release);
                    if let Some(mac_key) = normalize_mac_key(&ctrl.mac) {
                        let _ = self.persist_settings_mutation(|s| {
                            let r1 = s.custom_slot_colors.remove(&mac_key).is_some();
                            let r2 = s.custom_slot_colors.remove(&ctrl.mac).is_some();
                            r1 || r2
                        });
                    }
                    IpcResponse::Ok {
                        message: format!(
                            "Color LED del mando #{} restablecido al perfil activo.",
                            slot + 1
                        ),
                    }
                } else {
                    IpcResponse::Error {
                        message: format!("Ranura #{} sin mando activo", slot + 1),
                    }
                }
            }
            IpcRequest::UpdateProfile { mut profile } => {
                let Some(stem) = canonical_profile_stem(&profile.name) else {
                    return IpcResponse::Error {
                        message: "Nombre de perfil inválido".to_string(),
                    };
                };
                // Permitir editar el perfil real "Default", pero bloquear alias como "default" o "Default.toml".
                if is_default_profile_name(&stem) && profile.name != "Default" {
                    return IpcResponse::Error {
                        message: "No se puede sobrescribir ni duplicar el perfil protegido 'Default'."
                            .to_string(),
                    };
                }
                if !profile.touchpad_sensitivity.is_finite() {
                    profile.touchpad_sensitivity = 1.0;
                }
                profile.touchpad_sensitivity = profile.touchpad_sensitivity.clamp(0.2, 4.0);
                profile.upgrade_legacy_if_needed();
                profile.sync_from_axes();

                // Resolver nombre canónico existente (case-insensitive) para evitar colisiones NTFS / duplicados en RAM.
                let canonical_name = self
                    .profiles
                    .read()
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(&stem))
                    .map(|p| p.name.clone())
                    .unwrap_or(stem);
                profile.name = canonical_name;

                match save_profile(&self.profiles_dir, &profile) {
                    Ok(_) => {
                        {
                            let mut profiles = self.profiles.write();
                            if let Some(existing) = profiles
                                .iter_mut()
                                .find(|p| p.name.eq_ignore_ascii_case(&profile.name))
                            {
                                *existing = profile.clone();
                            } else {
                                profiles.push(profile.clone());
                                profiles.sort_by(|a, b| a.name.cmp(&b.name));
                            }
                        }
                        // Limpiar vista previa y override manual previo en los mandos que usen este perfil
                        // para que los ajustes guardados en `Barra de luz` se apliquen de inmediato.
                        let mut affected_macs: Vec<(String, Option<String>)> = Vec::new();
                        {
                            let slots = self.slots.read();
                            for ctrl in slots.values() {
                                if ctrl.profile_name.read().eq_ignore_ascii_case(&profile.name) {
                                    *ctrl.preview_color.write() = None;
                                    let had_custom = ctrl.custom_color.write().take().is_some();
                                    ctrl.feedback_dirty.store(true, Ordering::Release);
                                    if had_custom {
                                        affected_macs.push((
                                            ctrl.mac.clone(),
                                            normalize_mac_key(&ctrl.mac),
                                        ));
                                    }
                                }
                            }
                        }
                        if !affected_macs.is_empty() {
                            let _ = self.persist_settings_mutation(|s| {
                                let mut changed = false;
                                for (raw_mac, norm_mac) in &affected_macs {
                                    if let Some(key) = norm_mac {
                                        changed |= s.custom_slot_colors.remove(key).is_some();
                                    }
                                    changed |= s.custom_slot_colors.remove(raw_mac).is_some();
                                }
                                changed
                            });
                        }
                        self.profile_version.fetch_add(1, Ordering::Release);
                        let msg = format!("Perfil \"{}\" guardado y aplicado.", profile.name);
                        self.set_status(&msg, false);
                        IpcResponse::Ok { message: msg }
                    }
                    Err(err) => IpcResponse::Error { message: err },
                }
            }
            IpcRequest::DuplicateProfile {
                source_name,
                new_name,
            } => {
                let Some(target_stem) = canonical_profile_stem(&new_name) else {
                    return IpcResponse::Error {
                        message: "Nombre de perfil nuevo inválido".to_string(),
                    };
                };
                if is_default_profile_name(&target_stem) {
                    return IpcResponse::Error {
                        message: "No se puede sobrescribir ni duplicar sobre el perfil protegido 'Default'."
                            .to_string(),
                    };
                }
                if self
                    .profiles
                    .read()
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(&target_stem))
                {
                    return IpcResponse::Error {
                        message: format!("Ya existe un perfil llamado '{target_stem}'"),
                    };
                }
                let Some(source_stem) = canonical_profile_stem(&source_name) else {
                    return IpcResponse::Error {
                        message: "Nombre de perfil origen inválido".to_string(),
                    };
                };
                let Some(mut cloned) = self
                    .profiles
                    .read()
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(&source_stem))
                    .cloned()
                else {
                    return IpcResponse::Error {
                        message: format!("Perfil origen '{source_stem}' no encontrado"),
                    };
                };
                cloned.name = target_stem;
                match save_profile(&self.profiles_dir, &cloned) {
                    Ok(_) => {
                        {
                            let mut profiles = self.profiles.write();
                            profiles.retain(|p| !p.name.eq_ignore_ascii_case(&cloned.name));
                            profiles.push(cloned.clone());
                            profiles.sort_by(|a, b| a.name.cmp(&b.name));
                        }
                        let msg = format!("Perfil duplicado como \"{}\".", cloned.name);
                        self.set_status(&msg, false);
                        IpcResponse::Ok { message: msg }
                    }
                    Err(err) => IpcResponse::Error { message: err },
                }
            }
            IpcRequest::RenameProfile { old_name, new_name } => {
                let Some(old_stem) = canonical_profile_stem(&old_name) else {
                    return IpcResponse::Error {
                        message: "Nombre de perfil original inválido".to_string(),
                    };
                };
                let Some(new_stem) = canonical_profile_stem(&new_name) else {
                    return IpcResponse::Error {
                        message: "Nombre de perfil nuevo inválido".to_string(),
                    };
                };
                if is_default_profile_name(&old_stem) {
                    return IpcResponse::Error {
                        message: "No se puede renombrar el perfil Default".to_string(),
                    };
                }
                if is_default_profile_name(&new_stem) {
                    return IpcResponse::Error {
                        message: "No se puede renombrar un perfil al nombre protegido 'Default'"
                            .to_string(),
                    };
                }
                if self
                    .profiles
                    .read()
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(&new_stem))
                {
                    return IpcResponse::Error {
                        message: format!("Ya existe un perfil llamado '{new_stem}'"),
                    };
                }

                match rename_profile(&self.profiles_dir, &old_stem, &new_stem) {
                    Ok(renamed) => {
                        {
                            let mut profiles = self.profiles.write();
                            profiles.retain(|p| {
                                !p.name.eq_ignore_ascii_case(&old_stem)
                                    && !p.name.eq_ignore_ascii_case(&renamed.name)
                            });
                            profiles.push(renamed.clone());
                            profiles.sort_by(|a, b| a.name.cmp(&b.name));
                        }
                        let ctrls: Vec<Arc<ControllerSlotControl>> =
                            self.slots.read().values().cloned().collect();
                        let mut affected_any_slot = false;
                        for ctrl in ctrls {
                            let matches = ctrl.profile_name.read().eq_ignore_ascii_case(&old_stem);
                            if matches {
                                *ctrl.profile_name.write() = renamed.name.clone();
                                ctrl.snapshot.write().profile_name = renamed.name.clone();
                                ctrl.feedback_dirty.store(true, Ordering::Release);
                                affected_any_slot = true;
                            }
                        }
                        if affected_any_slot {
                            self.profile_version.fetch_add(1, Ordering::Release);
                        }

                        // Actualizar reglas de perfiles automáticos para no dejar referencias huérfanas.
                        let mut updated_auto = self.auto_profiles.read().clone();
                        let updated_rules = reconcile_auto_profiles_on_rename(
                            &mut updated_auto,
                            &old_stem,
                            &renamed.name,
                        );
                        if updated_rules > 0 {
                            if let Err(err) =
                                save_auto_profiles(&self.auto_profiles_path, &updated_auto)
                            {
                                self.push_log(
                                    &format!(
                                        "No se pudo guardar auto_profiles.toml tras renombrar perfil: {err}"
                                    ),
                                    true,
                                );
                            } else {
                                *self.auto_profiles.write() = updated_auto;
                                self.auto_profiles_version.fetch_add(1, Ordering::Release);
                            }
                        }

                        // Actualizar vínculos por MAC en settings.toml si apuntaban al perfil renombrado.
                        let _ = self.persist_settings_mutation(|s| {
                            let mut changed = false;
                            for val in s.linked_profiles.values_mut() {
                                if val.eq_ignore_ascii_case(&old_stem) {
                                    *val = renamed.name.clone();
                                    changed = true;
                                }
                            }
                            changed
                        });

                        let msg = format!("Perfil renombrado a \"{}\".", renamed.name);
                        self.set_status(&msg, false);
                        IpcResponse::Ok { message: msg }
                    }
                    Err(err) => IpcResponse::Error { message: err },
                }
            }
            IpcRequest::DeleteProfile { name } => {
                let Some(stem) = canonical_profile_stem(&name) else {
                    return IpcResponse::Error {
                        message: "Nombre de perfil inválido".to_string(),
                    };
                };
                if is_default_profile_name(&stem) {
                    return IpcResponse::Error {
                        message: "No se puede eliminar el perfil Default".to_string(),
                    };
                }
                match delete_profile(&self.profiles_dir, &stem) {
                    Ok(_) => {
                        self.profiles
                            .write()
                            .retain(|p| !p.name.eq_ignore_ascii_case(&stem));
                        let ctrls: Vec<Arc<ControllerSlotControl>> =
                            self.slots.read().values().cloned().collect();
                        let mut affected_any_slot = false;
                        for ctrl in ctrls {
                            let matches = ctrl.profile_name.read().eq_ignore_ascii_case(&stem);
                            if matches {
                                *ctrl.profile_name.write() = "Default".to_string();
                                ctrl.snapshot.write().profile_name = "Default".to_string();
                                ctrl.feedback_dirty.store(true, Ordering::Release);
                                affected_any_slot = true;
                            }
                        }
                        if affected_any_slot {
                            self.profile_version.fetch_add(1, Ordering::Release);
                        }

                        // Revertir a "Default" y deshabilitar reglas huérfanas en auto_profiles.toml.
                        let mut updated_auto = self.auto_profiles.read().clone();
                        let affected_rules =
                            reconcile_auto_profiles_on_delete(&mut updated_auto, &stem);
                        if affected_rules > 0 {
                            if let Err(err) =
                                save_auto_profiles(&self.auto_profiles_path, &updated_auto)
                            {
                                self.push_log(
                                    &format!(
                                        "No se pudo guardar auto_profiles.toml tras eliminar perfil: {err}"
                                    ),
                                    true,
                                );
                            } else {
                                *self.auto_profiles.write() = updated_auto;
                                self.auto_profiles_version.fetch_add(1, Ordering::Release);
                            }
                        }

                        // Limpiar vínculos por MAC que apuntaban al perfil eliminado.
                        let _ = self.persist_settings_mutation(|s| {
                            let before = s.linked_profiles.len();
                            s.linked_profiles
                                .retain(|_, v| !v.eq_ignore_ascii_case(&stem));
                            s.linked_profiles.len() != before
                        });

                        let msg = format!("Perfil \"{stem}\" eliminado.");
                        self.set_status(&msg, false);
                        IpcResponse::Ok { message: msg }
                    }
                    Err(err) => IpcResponse::Error { message: err },
                }
            }
            IpcRequest::SaveAutoProfiles { store } => {
                match save_auto_profiles(&self.auto_profiles_path, &store) {
                    Ok(()) => {
                        *self.auto_profiles.write() = store;
                        self.auto_profiles_version.fetch_add(1, Ordering::Release);
                        let msg = "Perfiles automáticos guardados.".to_string();
                        self.set_status(&msg, false);
                        IpcResponse::Ok { message: msg }
                    }
                    Err(err) => IpcResponse::Error { message: err },
                }
            }
            IpcRequest::ListRunningApps => {
                let apps = list_visible_window_apps()
                    .into_iter()
                    .map(|info| RunningAppInfo {
                        exe_path: info.exe_path,
                        exe_name: info.exe_name,
                        window_title: info.window_title,
                    })
                    .collect();
                IpcResponse::RunningApps { apps }
            }
            IpcRequest::TestRumble { slot } => match self.trigger_test_rumble(slot) {
                Ok(message) => IpcResponse::Ok { message },
                Err(message) => IpcResponse::Error { message },
            },
            IpcRequest::TestRumbleMotor { slot, heavy, light } => {
                match self.trigger_test_rumble_motor(slot, heavy, light) {
                    Ok(message) => IpcResponse::Ok { message },
                    Err(message) => IpcResponse::Error { message },
                }
            }
            IpcRequest::DisconnectSlot { slot } => {
                if slot >= MAX_SLOTS {
                    return IpcResponse::Error {
                        message: format!("Ranura inválida: {}", slot + 1),
                    };
                }
                let ctrl_opt = self.slots.read().get(&slot).cloned();
                if let Some(ctrl) = ctrl_opt {
                    ctrl.disconnect_bt_on_exit.store(true, Ordering::SeqCst);
                    ctrl.stop.store(true, Ordering::SeqCst);
                    let msg = format!("Desconectando mando #{}...", slot + 1);
                    self.set_status(&msg, false);
                    IpcResponse::Ok { message: msg }
                } else {
                    IpcResponse::Error {
                        message: format!("No hay mando conectado en la ranura {}", slot + 1),
                    }
                }
            }
            IpcRequest::SlotConnect {
                slot,
                target,
                permanent,
            } => {
                if slot >= MAX_SLOTS {
                    return IpcResponse::Error {
                        message: format!("Ranura inválida: {}", slot + 1),
                    };
                }
                self.slot_paused[slot].store(false, Ordering::SeqCst);
                self.auto_slot_paused[slot].store(false, Ordering::SeqCst);
                *self.slot_target_override[slot].lock() = Some(target);
                if let Err(err) = self.ensure_slot_vpad(slot, target) {
                    return IpcResponse::Error { message: err };
                }
                if let Err(err) = self.persist_settings_mutation(|s| {
                    let wanted = if permanent { Some(target) } else { None };
                    let changed = s.permanent_slots[slot] != wanted;
                    s.permanent_slots[slot] = wanted;
                    changed
                }) {
                    self.push_log(
                        &format!("No se pudo guardar permanent_slots en settings.toml: {err}"),
                        true,
                    );
                }
                if let Some(ctrl) = self.slots.read().get(&slot) {
                    ctrl.snapshot.write().output_target = target;
                }
                let target_txt = match target {
                    OutputTargetKind::Xbox360 => "Xbox 360",
                    OutputTargetKind::DualShock4 => "DualShock 4",
                };
                let mode_txt = if permanent { "permanente" } else { "dinámica" };
                let msg = format!(
                    "Ranura virtual #{} conectada ({target_txt}, {mode_txt}).",
                    slot + 1
                );
                self.set_status(&msg, false);
                IpcResponse::Ok { message: msg }
            }
            IpcRequest::SlotDisconnect { slot } => {
                if slot >= MAX_SLOTS {
                    return IpcResponse::Error {
                        message: format!("Ranura inválida: {}", slot + 1),
                    };
                }
                self.slot_paused[slot].store(true, Ordering::SeqCst);
                *self.slot_target_override[slot].lock() = None;
                self.drop_slot_vpad(slot);
                if let Err(err) = self.persist_settings_mutation(|s| {
                    let had_perm = s.permanent_slots[slot].is_some();
                    s.permanent_slots[slot] = None;
                    had_perm
                }) {
                    self.push_log(
                        &format!("No se pudo actualizar permanent_slots en settings.toml: {err}"),
                        true,
                    );
                }
                let msg = format!("Ranura virtual #{} desconectada.", slot + 1);
                self.set_status(&msg, false);
                IpcResponse::Ok { message: msg }
            }
            IpcRequest::CalibrateGyro { slot } => {
                if slot >= MAX_SLOTS {
                    return IpcResponse::Error {
                        message: format!("Ranura inválida: {}", slot + 1),
                    };
                }
                let ctrl_opt = self.slots.read().get(&slot).cloned();
                if let Some(ctrl) = ctrl_opt {
                    let (kind, raw_gyro, raw_accel) = {
                        let snap = ctrl.snapshot.read();
                        (snap.kind, snap.gyro, snap.accel)
                    };
                    let tmp_state = ControllerState {
                        gyro: raw_gyro,
                        accel: raw_accel,
                        ..ControllerState::default()
                    };
                    let (accel_g, gyro_dps) = convert_imu_to_dsu(kind, &tmp_state);
                    *ctrl.gyro_bias.write() = gyro_dps;
                    *ctrl.accel_bias.write() = [accel_g[0], 0.0, accel_g[2]];
                    ctrl.imu_bias_version.fetch_add(1, Ordering::Release);
                    ctrl.calibrate_gyro_requested.store(true, Ordering::SeqCst);

                    let msg = format!("Giroscopio calibrado en mando #{}", slot + 1);
                    self.set_status(&msg, false);
                    IpcResponse::Ok { message: msg }
                } else {
                    IpcResponse::Error {
                        message: format!("Ranura #{} sin mando activo", slot + 1),
                    }
                }
            }
            IpcRequest::CalibrateStickCenter { slot } => {
                if slot >= MAX_SLOTS {
                    return IpcResponse::Error {
                        message: format!("Ranura inválida: {}", slot + 1),
                    };
                }
                let ctrl_opt = self.slots.read().get(&slot).cloned();
                if let Some(ctrl) = ctrl_opt {
                    ctrl.calibrate_stick_center_requested
                        .store(true, Ordering::Release);
                    let msg = format!(
                        "Calibrando centro en mando #{}: capturando {} muestras en reposo (mantén los sticks y gatillos sueltos)...",
                        slot + 1,
                        STICK_CENTER_CAL_SAMPLES
                    );
                    self.set_status(&msg, false);
                    IpcResponse::Ok { message: msg }
                } else {
                    IpcResponse::Error {
                        message: format!("Ranura #{} sin mando activo", slot + 1),
                    }
                }
            }
            IpcRequest::SaveControllerCalibration { mac, calibration } => {
                match self.save_controller_calibration(&mac, calibration) {
                    Ok(mac_key) => {
                        let msg = format!("Calibración de hardware guardada para [{mac_key}].");
                        self.set_status(&msg, false);
                        IpcResponse::Ok { message: msg }
                    }
                    Err(err) => {
                        self.push_log(&err, true);
                        IpcResponse::Error { message: err }
                    }
                }
            }
            IpcRequest::ResetControllerCalibration { mac } => {
                match self.reset_controller_calibration(&mac) {
                    Ok((mac_key, removed)) => {
                        let msg = if removed {
                            format!("Calibración de hardware restablecida para [{mac_key}].")
                        } else {
                            format!(
                                "Mando [{mac_key}] sin calibración previa; valores de fábrica activos."
                            )
                        };
                        self.set_status(&msg, false);
                        IpcResponse::Ok { message: msg }
                    }
                    Err(err) => {
                        self.push_log(&err, true);
                        IpcResponse::Error { message: err }
                    }
                }
            }
            IpcRequest::CheckUpdates => {
                if self.settings.read().offline_mode {
                    *self.latest_release_info.write() = Some(OFFLINE_UPDATE_BLOCKED_MSG.to_string());
                    self.push_log(OFFLINE_UPDATE_BLOCKED_MSG, false);
                    IpcResponse::Ok {
                        message: OFFLINE_UPDATE_BLOCKED_MSG.to_string(),
                    }
                } else {
                    self.spawn_update_check(true);
                    IpcResponse::Ok {
                        message: "Comprobando actualizaciones en GitHub...".to_string(),
                    }
                }
            }
            IpcRequest::ClearLogs => {
                self.logs.write().clear();
                {
                    let _guard = self.log_file_lock.lock();
                    truncate_log_file(&self.log_path);
                }
                IpcResponse::Ok {
                    message: "Registro vaciado.".to_string(),
                }
            }
            IpcRequest::StopEngine => {
                self.shutdown();
                on_request_exit();
                IpcResponse::Ok {
                    message: "Deteniendo motor...".to_string(),
                }
            }
        }
    }

    fn auto_profile_monitor_loop(self: Arc<Self>) {
        let mut last_rule_key: Option<(String, String, [Option<String>; 8], bool)> = None;
        let mut applied_slots: HashMap<usize, String> = HashMap::new();
        let mut had_auto_match = false;
        let mut seen_version = self.auto_profiles_version.load(Ordering::Acquire);

        while !self.stop_all.load(Ordering::Relaxed) {
            let cur_version = self.auto_profiles_version.load(Ordering::Acquire);
            if cur_version != seen_version {
                seen_version = cur_version;
                last_rule_key = None;
                applied_slots.clear();
            }

            let mut auto_enabled_active = false;
            if self.service_active.load(Ordering::Relaxed) {
                let store = self.auto_profiles.read().clone();
                if store.enabled {
                    auto_enabled_active = true;
                    if let Some(info) = get_foreground_window_info() {
                        let fg_label = if info.window_title.trim().is_empty() {
                            info.exe_name.clone()
                        } else {
                            format!("{} — {}", info.exe_name, info.window_title)
                        };
                        *self.active_foreground_app.write() = fg_label;

                        if let Some(rule) =
                            match_auto_profile(&store, &info.exe_path, &info.window_title)
                        {
                            let rule_key = (
                                rule.id.clone(),
                                rule.profile_name.clone(),
                                rule.slot_profiles.clone(),
                                rule.turn_off_controller,
                            );
                            if last_rule_key.as_ref() != Some(&rule_key) {
                                last_rule_key = Some(rule_key);
                                applied_slots.clear();
                            }

                            if rule.turn_off_controller {
                                // Pausa temporalmente la emulación virtual de las ranuras afectadas sin destruir la conexión USB.
                                let affected_slots: Vec<usize> = self
                                    .slots
                                    .read()
                                    .iter()
                                    .filter_map(|(&slot, ctrl)| {
                                        (!ctrl.linked_profile.load(Ordering::Relaxed))
                                            .then_some(slot)
                                    })
                                    .collect();
                                for slot in affected_slots {
                                    if slot < MAX_SLOTS
                                        && !self.auto_slot_paused[slot].swap(true, Ordering::SeqCst)
                                    {
                                        self.drop_slot_vpad(slot);
                                        self.set_status(
                                            &format!(
                                                "Perfil automático ({}): emulación virtual pausada temporalmente en mando #{}.",
                                                info.exe_name,
                                                slot + 1
                                            ),
                                            false,
                                        );
                                    }
                                }
                            } else {
                                self.restore_auto_paused_slots();

                                let slot_entries: Vec<(usize, Arc<ControllerSlotControl>)> = self
                                    .slots
                                    .read()
                                    .iter()
                                    .map(|(&s, c)| (s, Arc::clone(c)))
                                    .collect();
                                let notify_switch = self.settings.read().profile_switch_notification;

                                for (slot, ctrl) in slot_entries {
                                    if ctrl.linked_profile.load(Ordering::Relaxed)
                                        || applied_slots.get(&slot) == Some(&ctrl.device_path)
                                    {
                                        continue;
                                    }
                                    let Some(wanted_name) = rule.profile_for_slot(slot) else {
                                        continue;
                                    };
                                    let Some(resolved_profile) = self
                                        .profiles
                                        .read()
                                        .iter()
                                        .find(|p| p.name.eq_ignore_ascii_case(wanted_name))
                                        .map(|p| p.name.clone())
                                    else {
                                        continue;
                                    };
                                    applied_slots.insert(slot, ctrl.device_path.clone());
                                    let differs = !ctrl
                                        .profile_name
                                        .read()
                                        .eq_ignore_ascii_case(&resolved_profile);
                                    if differs {
                                        *ctrl.profile_name.write() = resolved_profile.clone();
                                        *ctrl.custom_color.write() = None;
                                        ctrl.feedback_dirty.store(true, Ordering::Release);
                                        ctrl.snapshot.write().profile_name =
                                            resolved_profile.clone();
                                        if slot < MAX_SLOTS {
                                            *self.slot_target_override[slot].lock() = None;
                                        }
                                        self.profile_version.fetch_add(1, Ordering::Release);
                                        let msg = format!(
                                            "Perfil automático ({}): mando #{} -> \"{}\".",
                                            info.exe_name,
                                            slot + 1,
                                            resolved_profile
                                        );
                                        self.set_status(&msg, false);
                                        if notify_switch {
                                            self.notify("ApexPad", &msg, false);
                                        }
                                    }
                                }
                            }

                            had_auto_match = true;
                        } else {
                            self.restore_auto_paused_slots();
                            if had_auto_match && store.revert_to_default {
                                let slot_entries: Vec<(usize, Arc<ControllerSlotControl>)> = self
                                    .slots
                                    .read()
                                    .iter()
                                    .map(|(&s, c)| (s, Arc::clone(c)))
                                    .collect();
                                let notify_switch = self.settings.read().profile_switch_notification;
                                for (slot, ctrl) in slot_entries {
                                    if ctrl.linked_profile.load(Ordering::Relaxed) {
                                        continue;
                                    }
                                    let differs = !ctrl
                                        .profile_name
                                        .read()
                                        .eq_ignore_ascii_case("Default");
                                    if differs {
                                        *ctrl.profile_name.write() = "Default".to_string();
                                        *ctrl.custom_color.write() = None;
                                        ctrl.feedback_dirty.store(true, Ordering::Release);
                                        ctrl.snapshot.write().profile_name = "Default".to_string();
                                        if slot < MAX_SLOTS {
                                            *self.slot_target_override[slot].lock() = None;
                                        }
                                        self.profile_version.fetch_add(1, Ordering::Release);
                                        let msg = format!(
                                            "Perfil automático: mando #{} restaurado a \"Default\".",
                                            slot + 1
                                        );
                                        self.set_status(&msg, false);
                                        if notify_switch {
                                            self.notify("ApexPad", &msg, false);
                                        }
                                    }
                                }
                            }
                            had_auto_match = false;
                            last_rule_key = None;
                            applied_slots.clear();
                        }
                    }
                } else {
                    self.restore_auto_paused_slots();
                    had_auto_match = false;
                    last_rule_key = None;
                    applied_slots.clear();
                    if !self.active_foreground_app.read().is_empty() {
                        self.active_foreground_app.write().clear();
                    }
                }
            } else {
                self.restore_auto_paused_slots();
            }

            // 350 ms activo o 500 ms en reposo cuando perfiles automáticos está desactivado,
            // en pasos de 50 ms para respuesta inmediata a stop_all.
            let sleep_steps = if auto_enabled_active { 7 } else { 10 };
            for _ in 0..sleep_steps {
                if self.stop_all.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    }

    fn hotplug_loop(self: Arc<Self>) {
        while !self.stop_all.load(Ordering::Relaxed) {
            if self.service_active.load(Ordering::Relaxed) {
                if self.vigem.read().is_none()
                    && let Ok(bus) = VirtualController::connect_bus()
                {
                    *self.vigem.write() = Some(bus);
                    self.set_status("Connection to ViGEmBus established", false);
                }

                self.sync_permanent_slots();

                let settings_snap = self.settings.read().clone();
                let discovered = enumerate_supported_devices();
                for dev in discovered {
                    if self.stop_all.load(Ordering::Relaxed)
                        || !self.service_active.load(Ordering::Relaxed)
                    {
                        break;
                    }
                    if !is_controller_kind_enabled(dev.kind, &settings_snap) {
                        continue;
                    }
                    let already_open = self.active_paths.lock().contains(&dev.device_path);
                    if already_open {
                        continue;
                    }
                    self.try_attach_controller(dev);
                }
            }

            for _ in 0..10 {
                if self.stop_all.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    fn try_attach_controller(self: &Arc<Self>, discovered: DiscoveredHidDevice) {
        let free_slot = {
            let slots = self.slots.read();
            (0..MAX_SLOTS).find(|s| !slots.contains_key(s))
        };
        let Some(slot) = free_slot else {
            return;
        };

        let Some(open_hid) = OpenHidDevice::open(discovered.clone()) else {
            return;
        };

        let settings_snap = self.settings.read().clone();
        if open_hid.info.connection == ConnectionType::Usb && settings_snap.quick_charge {
            let mac = open_hid.mac.clone();
            if disconnect_bluetooth_device(&mac) {
                self.push_log(
                    &format!("Quick Charge: enlace Bluetooth desconectado para [{mac}] al conectar USB."),
                    false,
                );
            }
        }

        // Consultar perfil vinculado y color LED personalizado persistidos por dirección MAC.
        let mac_key = normalize_mac_key(&open_hid.mac);
        let linked_name_opt = mac_key
            .as_deref()
            .and_then(|k| settings_snap.linked_profiles.get(k))
            .or_else(|| settings_snap.linked_profiles.get(&open_hid.mac))
            .cloned();
        let (initial_profile, is_linked) = if let Some(ref linked_name) = linked_name_opt {
            let found = self
                .profiles
                .read()
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(linked_name))
                .cloned();
            if let Some(prof) = found {
                (prof, true)
            } else {
                (self.get_profile("Default"), false)
            }
        } else {
            (self.get_profile("Default"), false)
        };

        let saved_custom_color = mac_key
            .as_deref()
            .and_then(|k| settings_snap.custom_slot_colors.get(k))
            .or_else(|| settings_snap.custom_slot_colors.get(&open_hid.mac))
            .copied();

        // Respetar estrictamente la opción global `hide_ds4_controller` sin que `Default.auto_hidhide` la anule.
        let hide_enabled = settings_snap.hide_ds4_controller;
        let mut hidden_instance_id: Option<String> = None;
        if hide_enabled && let Some(hh) = HidHideClient::open() {
            self.hidhide_available.store(true, Ordering::Relaxed);
            hh.ensure_current_exe_whitelisted();
            if let Some(inst_id) = device_path_to_instance_id(&discovered.device_path)
                && hh.hide_instance(&inst_id)
            {
                hidden_instance_id = Some(inst_id);
            }
        }
        let hidden_by_hidhide = hidden_instance_id.is_some();

        // Si el motor se detuvo mientras abríamos HID/HidHide, abortar limpiamente sin fugar recursos.
        if self.stop_all.load(Ordering::Acquire) || !self.service_active.load(Ordering::Acquire) {
            if let Some(inst_id) = hidden_instance_id
                && let Some(hh) = HidHideClient::open()
            {
                let _ = hh.unhide_instance(&inst_id);
            }
            return;
        }

        let initial_target = self.desired_target_for_slot(slot, initial_profile.output_target);
        let initial_snapshot = ControllerSnapshot {
            slot,
            kind: open_hid.info.kind,
            mac: open_hid.mac.clone(),
            connection: open_hid.info.connection,
            output_target: initial_target,
            battery: 0,
            charging: false,
            latency_ms: 0.0,
            poll_hz: 0,
            hidhide_hidden: hidden_by_hidhide,
            linked_profile: is_linked,
            profile_name: initial_profile.name.clone(),
            lightbar: saved_custom_color.unwrap_or(initial_profile.lightbar_color),
            lx: 128,
            ly: 128,
            rx: 128,
            ry: 128,
            l2: 0,
            r2: 0,
            raw_lx: 128,
            raw_ly: 128,
            raw_rx: 128,
            raw_ry: 128,
            raw_l2: 0,
            raw_r2: 0,
            gyro: [0, 0, 0],
            accel: [0, 0, 0],
            touch0_active: false,
            touch0_x: 0,
            touch0_y: 0,
            touch1_active: false,
            touch1_x: 0,
            touch1_y: 0,
            buttons_mask: 0,
        };

        let initial_dsu = DsuPadState {
            slot: slot as u8,
            connected: true,
            connection_type: match open_hid.info.connection {
                ConnectionType::Bluetooth => DSU_CONN_BLUETOOTH,
                ConnectionType::Usb | ConnectionType::SonyAdapter => DSU_CONN_USB,
            },
            mac: parse_mac_bytes(&open_hid.mac),
            ..DsuPadState::default()
        };

        let ctrl = Arc::new(ControllerSlotControl {
            device_path: discovered.device_path.clone(),
            kind: open_hid.info.kind,
            mac: open_hid.mac.clone(),
            profile_name: RwLock::new(initial_profile.name.clone()),
            linked_profile: AtomicBool::new(is_linked),
            custom_color: RwLock::new(saved_custom_color),
            preview_color: RwLock::new(None),
            feedback_dirty: AtomicBool::new(false),
            hidden_instance_id: Mutex::new(hidden_instance_id),
            test_rumble_until_ms: AtomicU64::new(0),
            test_rumble_heavy: AtomicU8::new(0),
            test_rumble_light: AtomicU8::new(0),
            osc_injected_mask: AtomicU32::new(0),
            gyro_bias: RwLock::new([0.0; 3]),
            accel_bias: RwLock::new([0.0; 3]),
            imu_bias_version: AtomicU64::new(0),
            calibrate_gyro_requested: AtomicBool::new(false),
            calibrate_stick_center_requested: AtomicBool::new(false),
            disconnect_bt_on_exit: AtomicBool::new(false),
            snapshot: RwLock::new(initial_snapshot),
            dsu_state: RwLock::new(initial_dsu),
            stop: Arc::new(AtomicBool::new(false)),
        });

        self.active_paths.lock().insert(discovered.device_path);
        self.slots.write().insert(slot, Arc::clone(&ctrl));

        let msg = format!(
            "Mando encontrado: {} ({}) ({}).",
            open_hid.mac,
            open_hid.info.connection.label(),
            open_hid.info.kind.display_name(),
        );
        self.set_status(&msg, false);
        if is_linked {
            self.push_log(
                &format!(
                    "Mando #{}: cargado perfil vinculado \"{}\".",
                    slot + 1,
                    initial_profile.name
                ),
                false,
            );
        }

        let notif_body = format!(
            "Mando #{} conectado: {} ({})",
            slot + 1,
            open_hid.info.kind.display_name(),
            open_hid.info.connection.label()
        );

        let engine = Arc::clone(self);
        let ctrl_for_worker = Arc::clone(&ctrl);
        match thread::Builder::new()
            .name(format!("apexpad-ctrl-{}", slot + 1))
            .spawn(move || {
                engine.controller_worker(slot, open_hid, ctrl_for_worker);
            }) {
            Ok(handle) => {
                self.reap_finished_workers();
                self.worker_handles.lock().push(handle);
                self.notify("ApexPad", &notif_body, false);
            }
            Err(err) => {
                self.slots.write().remove(&slot);
                self.active_paths.lock().remove(&ctrl.device_path);
                if let Some(inst_id) = ctrl.hidden_instance_id.lock().take()
                    && let Some(hh) = HidHideClient::open()
                {
                    let _ = hh.unhide_instance(&inst_id);
                }
                self.push_log(
                    &format!(
                        "Error iniciando hilo de trabajo para mando #{}: {err}",
                        slot + 1
                    ),
                    true,
                );
            }
        }
    }

    fn cycle_slot_profile(&self, slot: usize, ctrl: &ControllerSlotControl, dir: TouchSwipe) {
        let current = ctrl.profile_name.read().clone();
        let next_name = {
            let profiles = self.profiles.read();
            if profiles.len() < 2 {
                return;
            }
            let cur_idx = profiles
                .iter()
                .position(|p| p.name.eq_ignore_ascii_case(&current))
                .unwrap_or(0);
            let next_idx = match dir {
                TouchSwipe::Right => (cur_idx + 1) % profiles.len(),
                TouchSwipe::Left => (cur_idx + profiles.len() - 1) % profiles.len(),
            };
            profiles[next_idx].name.clone()
        };

        *ctrl.profile_name.write() = next_name.clone();
        *ctrl.custom_color.write() = None;
        ctrl.feedback_dirty.store(true, Ordering::Release);
        ctrl.snapshot.write().profile_name = next_name.clone();
        if slot < MAX_SLOTS {
            *self.slot_target_override[slot].lock() = None;
        }
        self.profile_version.fetch_add(1, Ordering::Release);
        if ctrl.linked_profile.load(Ordering::Relaxed)
            && let Some(mac_key) = normalize_mac_key(&ctrl.mac)
        {
            let _ = self.persist_settings_mutation(|s| {
                s.linked_profiles.insert(mac_key.clone(), next_name.clone());
                true
            });
        }
        let dir_txt = match dir {
            TouchSwipe::Left => "izquierda",
            TouchSwipe::Right => "derecha",
        };
        let msg = format!(
            "Panel táctil ({dir_txt}): mando #{} cambió al perfil \"{next_name}\".",
            slot + 1
        );
        self.set_status(&msg, false);
        if self.settings.read().profile_switch_notification {
            self.notify("ApexPad", &msg, false);
        }
    }

    fn controller_worker(
        self: Arc<Self>,
        slot: usize,
        mut hid: OpenHidDevice,
        ctrl: Arc<ControllerSlotControl>,
    ) {
        let mut cached_settings_ver = self.settings_version.load(Ordering::Acquire);
        let mut cached_flags = WorkerSettingsCache::from_settings(&self.settings.read());
        let mut _gaming_guard = GamingThreadGuard::enter(cached_flags.competitive_low_latency);

        if !hid.init_controller_session() {
            self.push_log(
                &format!(
                    "Mando #{} ({}): inicialización de sesión parcial, operando en modo compatible.",
                    slot + 1,
                    hid.info.kind.display_name()
                ),
                true,
            );
        }

        // Desacoplar el handle de escritura HID hacia un hilo dedicado `apexpad-out-{slot+1}`
        // para que el envío de LED/vibración nunca bloquee el bucle de lectura a 1000 Hz.
        let output_dispatcher = hid
            .take_output_writer()
            .and_then(|writer| SlotOutputDispatcher::spawn(Arc::clone(&self), slot, writer));

        let initial_profile_name = ctrl.profile_name.read().clone();
        let mut active_profile = self.get_profile(&initial_profile_name);
        let mut compiled_profile = compile_profile(&active_profile);
        self.maybe_launch_profile_program(&active_profile);

        let mut vpad_create_failed = false;
        let mut last_attempted_target: Option<OutputTargetKind> = None;
        let sync_slot_vpad = |profile: &ProfileConfig,
                              vpad_create_failed: &mut bool,
                              last_attempted_target: &mut Option<OutputTargetKind>| {
            if profile.disable_virtual_controller || self.is_slot_virtual_paused(slot) {
                self.drop_slot_vpad(slot);
                *vpad_create_failed = false;
                *last_attempted_target = None;
                return;
            }
            let desired = self.desired_target_for_slot(slot, profile.output_target);
            if *last_attempted_target != Some(desired) {
                *vpad_create_failed = false;
            }
            let already_ok = self.permanent_vpads[slot]
                .lock()
                .as_ref()
                .is_some_and(|v| v.kind() == desired);
            if already_ok {
                *vpad_create_failed = false;
                *last_attempted_target = Some(desired);
                return;
            }
            if !*vpad_create_failed {
                *last_attempted_target = Some(desired);
                if let Err(e) = self.ensure_slot_vpad(slot, desired) {
                    *vpad_create_failed = true;
                    self.push_log(&format!("Mando #{}: {e}", slot + 1), true);
                }
            }
        };

        sync_slot_vpad(
            &active_profile,
            &mut vpad_create_failed,
            &mut last_attempted_target,
        );

        let read_len = hid
            .info
            .input_report_len
            .max(required_input_buffer_len(hid.info.kind, hid.info.connection));
        let mut read_buf = vec![0u8; read_len];

        let mut last_feedback = HapticFeedback {
            lightbar: active_profile.lightbar_color,
            ..HapticFeedback::default()
        };
        let mut ever_sent_output = false;
        if active_profile.enable_output_data_to_ds4 {
            if let Some(ref dispatcher) = output_dispatcher {
                dispatcher.publish(last_feedback, active_profile.bt_poll_rate);
            } else {
                send_controller_feedback(&hid, last_feedback, active_profile.bt_poll_rate);
            }
            ever_sent_output = true;
        }

        let worker_started_at = Instant::now();
        let mut last_activity = worker_started_at;
        let mut last_output_sent = worker_started_at;
        let mut last_packet_at = worker_started_at;
        let mut ema_latency_ms = 1.0f32;
        let mut last_ui_sync = worker_started_at;
        let mut last_monitor_sync = worker_started_at;
        let mut last_write_err_log: Option<Instant> = None;
        let mut cached_profile_ver = self.profile_version.load(Ordering::Acquire);
        let mut crc_errors = 0u32;
        let mut dsu_packet_counter = 0u32;
        let mut axis_runtime = AxisRuntimeState::default();
        let mut gyro_filter_params = (active_profile.gyro_min_cutoff, active_profile.gyro_beta);
        let mut gyro_filter =
            GyroFilter3D::new(active_profile.gyro_min_cutoff, active_profile.gyro_beta, 1.0);
        let mut gyro_filter_was_active = false;
        let mut gyro_activation = GyroActivationTracker::default();
        let mut gyro_mouse = GyroMouseTracker::default();
        let mut swipe_detector = TouchSwipeDetector::new();
        let mut touch_mouse = TouchpadMouseTracker::default();
        let mut ext_output = ExtendedRemapOutputTracker::default();
        let mut special_actions_eval = SpecialActionEvaluator::default();
        let mut touchpad_runtime_enabled = !active_profile.touchpad_start_off;
        let mut prev_tp_toggle_combo = false;
        let mut battery_check_until_ms = 0u64;
        let mut bt_combo_since_ms: Option<u64> = None;
        let mut prev_charging: Option<bool> = None;
        let mut low_battery_notified = false;
        let mut disconnect_bt_after_close = false;

        let mut local_gyro_bias = *ctrl.gyro_bias.read();
        let mut local_accel_bias = *ctrl.accel_bias.read();
        let mut seen_imu_bias_ver = ctrl.imu_bias_version.load(Ordering::Acquire);
        let mut cal_samples_left: u8 = 0;
        let mut cal_gyro_sum = [0.0f32; 3];
        let mut cal_accel_sum = [0.0f32; 3];

        let cal_mac_key = normalize_calibration_mac(&hid.mac);
        let mut cached_cal_ver = self.calibration_version.load(Ordering::Acquire);
        let mut cached_calibration: Option<ControllerCalibration> = cal_mac_key
            .as_deref()
            .and_then(|key| self.calibrations.read().controllers.get(key).cloned());
        let mut cached_debounce_overrides: [Option<u16>; 18] = cached_calibration
            .as_ref()
            .map_or([None; 18], ControllerCalibration::to_debounce_override_array);
        let mut stick_center_cal = StickCenterCalibrator::default();

        let mut cached_monitors = if active_profile.abs_mouse_enabled {
            self.get_monitors_cached()
        } else {
            Vec::new()
        };
        let is_switch_family = matches!(
            hid.info.kind,
            ControllerKind::SwitchPro | ControllerKind::JoyConL | ControllerKind::JoyConR
        );

        let sync_profile_transition = |latest: ProfileConfig,
                                       active_profile: &mut ProfileConfig,
                                       compiled_profile: &mut CompiledProfile,
                                       cached_monitors: &mut Vec<MonitorInfo>,
                                       last_monitor_sync: &mut Instant,
                                       vpad_create_failed: &mut bool,
                                       last_attempted_target: &mut Option<OutputTargetKind>,
                                       axis_runtime: &mut AxisRuntimeState,
                                       gyro_filter: &mut GyroFilter3D,
                                       gyro_filter_params: &mut (f32, f32),
                                       gyro_activation: &mut GyroActivationTracker,
                                       gyro_mouse: &mut GyroMouseTracker,
                                       touch_mouse: &mut TouchpadMouseTracker,
                                       ext_output: &mut ExtendedRemapOutputTracker,
                                       special_actions_eval: &mut SpecialActionEvaluator,
                                       touchpad_runtime_enabled: &mut bool,
                                       prev_tp_toggle_combo: &mut bool| {
            let profile_switched = !latest.name.eq_ignore_ascii_case(&active_profile.name);
            let axes_changed = latest.ls_axis != active_profile.ls_axis
                || latest.rs_axis != active_profile.rs_axis
                || latest.l2_axis != active_profile.l2_axis
                || latest.r2_axis != active_profile.r2_axis;
            if profile_switched || axes_changed {
                axis_runtime.reset();
            }
            if profile_switched {
                special_actions_eval.reset();
                gyro_activation.reset();
                ext_output.release_all(send_keyboard_vk, send_mouse_button, send_mouse_middle_button);
                *touchpad_runtime_enabled = !latest.touchpad_start_off;
                *prev_tp_toggle_combo = false;
                self.maybe_launch_profile_program(&latest);
            }

            if profile_switched || latest.output_target != active_profile.output_target {
                if slot < MAX_SLOTS && self.settings.read().permanent_slots[slot].is_none() {
                    *self.slot_target_override[slot].lock() = None;
                }
                *vpad_create_failed = false;
            }
            if active_profile.disable_virtual_controller && !latest.disable_virtual_controller {
                *vpad_create_failed = false;
            }

            sync_slot_vpad(&latest, vpad_create_failed, last_attempted_target);

            if !*touchpad_runtime_enabled || (!is_touchpad_mouse_enabled(&latest) && !latest.abs_mouse_enabled) {
                touch_mouse.release_with(send_mouse_button);
            } else if !latest.touchpad_click_enabled {
                touch_mouse.release_button_only_with(send_mouse_button);
            }
            if latest.gyro_mode != GyroOutputMode::Mouse {
                gyro_mouse.reset();
            }
            if (latest.gyro_min_cutoff - gyro_filter_params.0).abs() > 1e-6
                || (latest.gyro_beta - gyro_filter_params.1).abs() > 1e-6
            {
                *gyro_filter = GyroFilter3D::new(latest.gyro_min_cutoff, latest.gyro_beta, 1.0);
                *gyro_filter_params = (latest.gyro_min_cutoff, latest.gyro_beta);
            }

            if latest.abs_mouse_enabled && cached_monitors.is_empty() {
                *cached_monitors = self.get_monitors_cached();
                *last_monitor_sync = Instant::now();
            }

            *compiled_profile = compile_profile(&latest);
            *active_profile = latest;
        };

        while !self.stop_all.load(Ordering::Relaxed)
            && self.service_active.load(Ordering::Relaxed)
            && !ctrl.stop.load(Ordering::Relaxed)
        {
            let cur_settings_ver = self.settings_version.load(Ordering::Acquire);
            if cur_settings_ver != cached_settings_ver {
                cached_settings_ver = cur_settings_ver;
                let prev_swipe = cached_flags.swipe_touchpad_switch_profile;
                let prev_competitive = cached_flags.competitive_low_latency;
                cached_flags = WorkerSettingsCache::from_settings(&self.settings.read());
                if prev_swipe && !cached_flags.swipe_touchpad_switch_profile {
                    swipe_detector.reset();
                }
                if prev_competitive != cached_flags.competitive_low_latency {
                    // Revertir el guardia anterior antes de entrar con la nueva prioridad en el mismo hilo.
                    drop(_gaming_guard);
                    _gaming_guard = GamingThreadGuard::enter(cached_flags.competitive_low_latency);
                }
            }

            if active_profile.abs_mouse_enabled
                && last_monitor_sync.elapsed() >= MONITORS_CACHE_TTL
            {
                last_monitor_sync = Instant::now();
                cached_monitors = self.get_monitors_cached();
            }

            let cur_profile_ver = self.profile_version.load(Ordering::Acquire);
            if cur_profile_ver != cached_profile_ver {
                cached_profile_ver = cur_profile_ver;
                let wanted_name = ctrl.profile_name.read().clone();
                let latest = self.get_profile(&wanted_name);
                sync_profile_transition(
                    latest,
                    &mut active_profile,
                    &mut compiled_profile,
                    &mut cached_monitors,
                    &mut last_monitor_sync,
                    &mut vpad_create_failed,
                    &mut last_attempted_target,
                    &mut axis_runtime,
                    &mut gyro_filter,
                    &mut gyro_filter_params,
                    &mut gyro_activation,
                    &mut gyro_mouse,
                    &mut touch_mouse,
                    &mut ext_output,
                    &mut special_actions_eval,
                    &mut touchpad_runtime_enabled,
                    &mut prev_tp_toggle_combo,
                );
            }

            let cur_cal_ver = self.calibration_version.load(Ordering::Acquire);
            if cur_cal_ver != cached_cal_ver {
                cached_cal_ver = cur_cal_ver;
                cached_calibration = cal_mac_key
                    .as_deref()
                    .and_then(|key| self.calibrations.read().controllers.get(key).cloned());
                cached_debounce_overrides = cached_calibration
                    .as_ref()
                    .map_or([None; 18], ControllerCalibration::to_debounce_override_array);
                axis_runtime.reset();
            }

            match hid.read_report(&mut read_buf, HID_READ_TIMEOUT_MS) {
                HidReadOutcome::Ok(mut n) if n > 0 => {
                    // En mandos Switch/Joy-Con los reportes 0x21 (ACK subcomando) y 0x81 (handshake USB) no son errores.
                    if is_switch_family && matches!(read_buf[0], 0x21 | 0x81) {
                        continue;
                    }

                    let now = Instant::now();
                    let dt_ms = (now - last_packet_at).as_secs_f32() * 1000.0;
                    last_packet_at = now;

                    // Ante un pico de CPU (> 8 ms), drenar hasta 3 reportes atrasados para procesar la trama más reciente.
                    if dt_ms > DRAIN_SPIKE_THRESHOLD_MS
                        && let Some(newer_n) =
                            hid.drain_pending_report(&mut read_buf, DRAIN_MAX_PENDING_REPORTS)
                        && newer_n > 0
                    {
                        n = newer_n;
                        if is_switch_family && matches!(read_buf[0], 0x21 | 0x81) {
                            continue;
                        }
                    }

                    if dt_ms > 0.05 && dt_ms < 200.0 {
                        ema_latency_ms = ema_latency_ms * 0.90 + dt_ms * 0.10;
                    }
                    let dt_sec = (dt_ms / 1000.0).clamp(0.0005, 0.1);

                    let Some(raw_state) =
                        parse_input_report(hid.info.kind, &read_buf[..n], hid.info.connection, true)
                    else {
                        crc_errors += 1;
                        if crc_errors >= 16 {
                            self.push_log(
                                &format!(
                                    "Mando #{} desconectado tras 16 reportes corruptos.",
                                    slot + 1
                                ),
                                true,
                            );
                            break;
                        }
                        continue;
                    };
                    crc_errors = 0;

                    let elapsed = self.started_at.elapsed();
                    let elapsed_ms = elapsed.as_millis() as u64;
                    let elapsed_us = elapsed.as_micros() as u64;

                    let raw_buttons_mask = pack_buttons_mask(&raw_state);
                    if is_controller_active(&raw_state, raw_buttons_mask) {
                        last_activity = now;
                    }

                    // Notificación única de batería baja (<= 20 %) por ciclo de descarga.
                    if !raw_state.charging
                        && raw_state.battery <= 20
                        && (raw_state.battery > 0
                            || worker_started_at.elapsed() >= Duration::from_secs(2))
                    {
                        if !low_battery_notified {
                            low_battery_notified = true;
                            let msg = format!(
                                "Batería baja en mando #{}: {}%",
                                slot + 1,
                                raw_state.battery
                            );
                            self.push_log(&msg, true);
                            self.notify("ApexPad — Batería baja", &msg, true);
                        }
                    } else if raw_state.charging || raw_state.battery > 25 {
                        low_battery_notified = false;
                    }

                    // Evaluar SpecialActions configuradas en el perfil (>= 350 ms con flanco único).
                    let fired_actions = special_actions_eval.evaluate(
                        &active_profile.special_actions,
                        raw_buttons_mask,
                        elapsed_ms,
                    );
                    let mut should_break_bt = false;
                    let mut load_profile_target: Option<String> = None;
                    for (action_name, kind) in fired_actions {
                        match kind {
                            SpecialActionKind::DisconnectBt => {
                                if hid.info.connection == ConnectionType::Bluetooth {
                                    self.push_log(
                                        &format!(
                                            "Acción especial ({action_name}): desconectando mando #{} [{}] de Bluetooth.",
                                            slot + 1,
                                            hid.mac
                                        ),
                                        false,
                                    );
                                    disconnect_bt_after_close = true;
                                    should_break_bt = true;
                                    break;
                                }
                            }
                            SpecialActionKind::LoadProfile { profile_name } => {
                                load_profile_target = Some(profile_name);
                            }
                            SpecialActionKind::BatteryCheck => {
                                self.set_status(
                                    &format!(
                                        "Batería mando #{}: {}%",
                                        slot + 1,
                                        raw_state.battery
                                    ),
                                    false,
                                );
                                battery_check_until_ms =
                                    elapsed_ms.saturating_add(BATTERY_CHECK_PULSE_MS);
                            }
                            SpecialActionKind::PulseRumble { heavy, light } => {
                                ctrl.test_rumble_heavy.store(heavy, Ordering::Relaxed);
                                ctrl.test_rumble_light.store(light, Ordering::Relaxed);
                                ctrl.test_rumble_until_ms.store(
                                    elapsed_ms.saturating_add(SPECIAL_ACTION_RUMBLE_MS),
                                    Ordering::Release,
                                );
                            }
                        }
                    }
                    if should_break_bt {
                        break;
                    }
                    if let Some(target_prof) = load_profile_target
                        && self.select_profile_for_slot(slot, &target_prof).is_ok()
                    {
                        cached_profile_ver = self.profile_version.load(Ordering::Acquire);
                        let wanted_name = ctrl.profile_name.read().clone();
                        let latest = self.get_profile(&wanted_name);
                        sync_profile_transition(
                            latest,
                            &mut active_profile,
                            &mut compiled_profile,
                            &mut cached_monitors,
                            &mut last_monitor_sync,
                            &mut vpad_create_failed,
                            &mut last_attempted_target,
                            &mut axis_runtime,
                            &mut gyro_filter,
                            &mut gyro_filter_params,
                            &mut gyro_activation,
                            &mut gyro_mouse,
                            &mut touch_mouse,
                            &mut ext_output,
                            &mut special_actions_eval,
                            &mut touchpad_runtime_enabled,
                            &mut prev_tp_toggle_combo,
                        );
                    }

                    // Compatibilidad legada con `disconnect_bt_combo` solo si no hay acción DisconnectBt activa.
                    let has_active_disconnect_action = active_profile.special_actions.iter().any(
                        |a| {
                            a.enabled
                                && !a.triggers.is_empty()
                                && matches!(a.kind, SpecialActionKind::DisconnectBt)
                        },
                    );
                    if !has_active_disconnect_action
                        && active_profile.disconnect_bt_combo
                        && hid.info.connection == ConnectionType::Bluetooth
                        && raw_state.ps
                        && raw_state.options
                    {
                        let started = *bt_combo_since_ms.get_or_insert(elapsed_ms);
                        if elapsed_ms.saturating_sub(started) >= BT_DISCONNECT_COMBO_HOLD_MS {
                            self.push_log(
                                &format!(
                                    "Atajo PS + Options: desconectando mando #{} [{}] de Bluetooth.",
                                    slot + 1,
                                    hid.mac
                                ),
                                false,
                            );
                            disconnect_bt_after_close = true;
                            break;
                        }
                    } else {
                        bt_combo_since_ms = None;
                    }

                    // Quick Charge: desconectar BT al detectar transición de descarga -> carga en mando BT.
                    if hid.info.connection == ConnectionType::Bluetooth
                        && cached_flags.quick_charge
                        && prev_charging == Some(false)
                        && raw_state.charging
                    {
                        self.push_log(
                            &format!(
                                "Quick Charge: mando #{} [{}] inició carga; desconectando enlace Bluetooth.",
                                slot + 1,
                                hid.mac
                            ),
                            false,
                        );
                        disconnect_bt_after_close = true;
                        break;
                    }
                    prev_charging = Some(raw_state.charging);

                    // Alternar panel táctil en vivo mediante PS + Touch (flanco ascendente).
                    if active_profile.touchpad_toggle_enabled {
                        let combo = raw_state.ps && raw_state.touch_button;
                        if combo && !prev_tp_toggle_combo {
                            touchpad_runtime_enabled = !touchpad_runtime_enabled;
                            if !touchpad_runtime_enabled {
                                touch_mouse.release_with(send_mouse_button);
                            }
                            self.set_status(
                                &format!(
                                    "Panel táctil {} en mando #{}.",
                                    if touchpad_runtime_enabled {
                                        "activado"
                                    } else {
                                        "desactivado"
                                    },
                                    slot + 1
                                ),
                                false,
                            );
                        }
                        prev_tp_toggle_combo = combo;
                    } else {
                        prev_tp_toggle_combo = false;
                    }

                    // Panel táctil completo: modo absoluto por monitor o modo ratón relativo (trackball, scroll, tap, doble-tap, RMB).
                    if !touchpad_runtime_enabled {
                        touch_mouse.release_with(send_mouse_button);
                    } else if active_profile.abs_mouse_enabled {
                        if raw_state.touch0_active {
                            let (norm_x, norm_y) = compute_abs_mouse_coords(
                                raw_state.touch0_x,
                                raw_state.touch0_y,
                                active_profile.abs_mouse_max_zone_pct,
                            );
                            let monitor_rect = if cached_flags.abs_mouse_monitor == 0 {
                                None
                            } else {
                                cached_monitors
                                    .iter()
                                    .find(|m| m.index == cached_flags.abs_mouse_monitor)
                                    .map(|m| (m.left, m.top, m.width, m.height))
                            };
                            send_mouse_move_abs(norm_x, norm_y, monitor_rect);
                        }
                        let mut abs_click_cfg = TouchpadMouseConfig::from_profile(&active_profile);
                        abs_click_cfg.enabled = true;
                        abs_click_cfg.slide_enabled = false;
                        abs_click_cfg.trackball = false;
                        touch_mouse.process_full(
                            abs_click_cfg,
                            &raw_state,
                            dt_sec,
                            elapsed_ms,
                            |_, _| {},
                            send_mouse_button,
                            send_mouse_wheel,
                        );
                    } else {
                        touch_mouse.process_full(
                            TouchpadMouseConfig::from_profile(&active_profile),
                            &raw_state,
                            dt_sec,
                            elapsed_ms,
                            send_mouse_move,
                            send_mouse_button,
                            send_mouse_wheel,
                        );
                    }

                    // Deslizamiento con 2 dedos para rotar de perfil sin interferir con el ratón de 1 dedo.
                    if cached_flags.swipe_touchpad_switch_profile
                        && let Some(dir) = swipe_detector.update_two_finger(
                            raw_state.touch0_active,
                            raw_state.touch0_x,
                            raw_state.touch0_y,
                            raw_state.touch1_active,
                            raw_state.touch1_x,
                            raw_state.touch1_y,
                            elapsed_ms,
                        )
                    {
                        self.cycle_slot_profile(slot, &ctrl, dir);
                        cached_profile_ver = self.profile_version.load(Ordering::Acquire);
                        let wanted_name = ctrl.profile_name.read().clone();
                        let latest = self.get_profile(&wanted_name);
                        sync_profile_transition(
                            latest,
                            &mut active_profile,
                            &mut compiled_profile,
                            &mut cached_monitors,
                            &mut last_monitor_sync,
                            &mut vpad_create_failed,
                            &mut last_attempted_target,
                            &mut axis_runtime,
                            &mut gyro_filter,
                            &mut gyro_filter_params,
                            &mut gyro_activation,
                            &mut gyro_mouse,
                            &mut touch_mouse,
                            &mut ext_output,
                            &mut special_actions_eval,
                            &mut touchpad_runtime_enabled,
                            &mut prev_tp_toggle_combo,
                        );
                    }

                    // Captura de centro de sticks y piso de gatillos (64 muestras crudas en reposo).
                    if ctrl.calibrate_stick_center_requested.load(Ordering::Acquire)
                        && ctrl
                            .calibrate_stick_center_requested
                            .swap(false, Ordering::AcqRel)
                    {
                        stick_center_cal.start();
                    }
                    if let Some(m) = stick_center_cal.push(&raw_state) {
                        if let Some(ref mac_key) = cal_mac_key {
                            match self.commit_stick_center_calibration(mac_key, m) {
                                Ok((updated_cal, new_ver)) => {
                                    cached_cal_ver = new_ver;
                                    cached_debounce_overrides =
                                        updated_cal.to_debounce_override_array();
                                    cached_calibration = Some(updated_cal);
                                    axis_runtime.reset();
                                    let msg = format!(
                                        "Mando #{} [{mac_key}]: centro calibrado LS=({:.1},{:.1}) RS=({:.1},{:.1}) L2_min={} R2_min={}.",
                                        slot + 1,
                                        m.ls_center_x,
                                        m.ls_center_y,
                                        m.rs_center_x,
                                        m.rs_center_y,
                                        m.l2_rest_min,
                                        m.r2_rest_min,
                                    );
                                    self.set_status(&msg, false);
                                }
                                Err(err) => {
                                    self.push_log(
                                        &format!(
                                            "Mando #{} [{mac_key}]: error guardando calibración de centro ({err}).",
                                            slot + 1
                                        ),
                                        true,
                                    );
                                }
                            }
                        } else {
                            let mut local_cal = cached_calibration.take().unwrap_or_default();
                            apply_center_measurement(&mut local_cal, m);
                            sanitize_controller_calibration(&mut local_cal);
                            cached_debounce_overrides = local_cal.to_debounce_override_array();
                            cached_calibration = Some(local_cal);
                            axis_runtime.reset();
                            self.push_log(
                                &format!(
                                    "Mando #{}: MAC inválida ('{}'); centro LS=({:.1},{:.1}) RS=({:.1},{:.1}) L2_min={} R2_min={} aplicado solo en memoria.",
                                    slot + 1,
                                    hid.mac,
                                    m.ls_center_x,
                                    m.ls_center_y,
                                    m.rs_center_x,
                                    m.rs_center_y,
                                    m.l2_rest_min,
                                    m.r2_rest_min,
                                ),
                                true,
                            );
                        }
                    }

                    // Mapeo zero-alloc con calibración física, overrides de debounce, Rapid Trigger y remapeo extendido.
                    let mapped_base = map_controller_state_calibrated(
                        &raw_state,
                        cached_calibration.as_ref(),
                        &cached_debounce_overrides,
                        &compiled_profile,
                        &active_profile,
                        &mut axis_runtime,
                        elapsed_ms,
                    );
                    let (mut mapped, mut active_vks, mut active_mouse) =
                        evaluate_extended_remaps(&mapped_base, &active_profile.extended_remaps);

                    // Inyección de botones OSC cuando `osc_interpreting_monitoring` está habilitado.
                    if cached_flags.osc_interpreting_monitoring {
                        let osc_mask = ctrl.osc_injected_mask.load(Ordering::Acquire);
                        if osc_mask != 0 {
                            apply_button_mask_or(&mut mapped, osc_mask);
                        }
                    }

                    // IMU, calibración de bias (promedio de 32 muestras en reposo) y filtro 1€.
                    let (raw_accel_g, raw_gyro_dps) = convert_imu_to_dsu(hid.info.kind, &raw_state);
                    if ctrl.calibrate_gyro_requested.swap(false, Ordering::AcqRel) {
                        cal_samples_left = GYRO_CALIBRATION_SAMPLES;
                        cal_gyro_sum = [0.0; 3];
                        cal_accel_sum = [0.0; 3];
                    }
                    let cur_bias_ver = ctrl.imu_bias_version.load(Ordering::Acquire);
                    if cur_bias_ver != seen_imu_bias_ver {
                        seen_imu_bias_ver = cur_bias_ver;
                        local_gyro_bias = *ctrl.gyro_bias.read();
                        local_accel_bias = *ctrl.accel_bias.read();
                    }
                    if cal_samples_left > 0 {
                        for i in 0..3 {
                            if raw_gyro_dps[i].is_finite() {
                                cal_gyro_sum[i] += raw_gyro_dps[i];
                            }
                            if raw_accel_g[i].is_finite() {
                                cal_accel_sum[i] += raw_accel_g[i];
                            }
                        }
                        cal_samples_left -= 1;
                        if cal_samples_left == 0 {
                            let inv = 1.0 / f32::from(GYRO_CALIBRATION_SAMPLES);
                            local_gyro_bias = [
                                cal_gyro_sum[0] * inv,
                                cal_gyro_sum[1] * inv,
                                cal_gyro_sum[2] * inv,
                            ];
                            local_accel_bias = [cal_accel_sum[0] * inv, 0.0, cal_accel_sum[2] * inv];
                            *ctrl.gyro_bias.write() = local_gyro_bias;
                            *ctrl.accel_bias.write() = local_accel_bias;
                            seen_imu_bias_ver =
                                ctrl.imu_bias_version.fetch_add(1, Ordering::Release) + 1;
                            if cached_flags.verbose_log {
                                self.push_log(
                                    &format!(
                                        "Mando #{}: bias IMU refinado gyro=({:.2}, {:.2}, {:.2}) dps.",
                                        slot + 1,
                                        local_gyro_bias[0],
                                        local_gyro_bias[1],
                                        local_gyro_bias[2]
                                    ),
                                    false,
                                );
                            }
                        }
                    }

                    let accel_g = [
                        raw_accel_g[0] - local_accel_bias[0],
                        raw_accel_g[1] - local_accel_bias[1],
                        raw_accel_g[2] - local_accel_bias[2],
                    ];
                    let gyro_cal_dps = [
                        raw_gyro_dps[0] - local_gyro_bias[0],
                        raw_gyro_dps[1] - local_gyro_bias[1],
                        raw_gyro_dps[2] - local_gyro_bias[2],
                    ];

                    let use_gyro_filter =
                        cached_flags.use_udp_smoothing || active_profile.gyro_one_euro;
                    let gyro_dps = if use_gyro_filter {
                        gyro_filter_was_active = true;
                        gyro_filter.filter(gyro_cal_dps, dt_sec)
                    } else {
                        if gyro_filter_was_active {
                            gyro_filter.reset();
                            gyro_filter_was_active = false;
                        }
                        gyro_cal_dps
                    };

                    // Giroscopio completo: disparador/toggle, Mouse extendido, Controls Tilt y 360 Steering Wheel.
                    let gyro_active = gyro_activation.is_active(&active_profile, &raw_state);
                    match active_profile.gyro_mode {
                        GyroOutputMode::Mouse => {
                            if gyro_active {
                                let (dx, dy) = gyro_mouse.update_with_params(
                                    gyro_dps,
                                    dt_sec,
                                    GyroMouseParams::from_profile(&active_profile),
                                );
                                if dx != 0 || dy != 0 {
                                    send_mouse_move(dx, dy);
                                }
                            } else {
                                gyro_mouse.reset();
                            }
                        }
                        GyroOutputMode::Controls => {
                            gyro_mouse.reset();
                            evaluate_gyro_tilt(
                                accel_g,
                                &active_profile,
                                gyro_active,
                                &mut mapped,
                                &mut active_vks,
                                &mut active_mouse,
                            );
                            apply_gyro_steering_wheel(
                                &mut mapped,
                                accel_g,
                                &active_profile,
                                gyro_active,
                            );
                        }
                        GyroOutputMode::DsuOnly => {
                            gyro_mouse.reset();
                        }
                    }

                    apply_ds4_trigger_mode(&mut mapped, active_profile.ds4_trigger_output_mode);

                    // Emitir teclas VK y acciones de ratón resultantes del remapeo extendido e inclinación de giroscopio.
                    ext_output.apply(
                        &active_vks,
                        &active_mouse,
                        elapsed_ms,
                        send_keyboard_vk,
                        send_mouse_button,
                        send_mouse_middle_button,
                        send_mouse_wheel,
                    );

                    // Actualizar mando virtual de la ranura y leer feedback háptico/LED del juego.
                    let (vpad_rumble, ds4_game_led, active_output_target) =
                        if active_profile.disable_virtual_controller
                            || self.is_slot_virtual_paused(slot)
                        {
                            ((0u8, 0u8), None, active_profile.output_target)
                        } else {
                            let mut guard = self.permanent_vpads[slot].lock();
                            if let Some(ref mut virt) = *guard {
                                let _ = virt.update(&mapped);
                                (
                                    virt.rumble_state(),
                                    virt.ds4_lightbar_state(),
                                    virt.kind(),
                                )
                            } else {
                                ((0u8, 0u8), None, active_profile.output_target)
                            }
                        };

                    if self.udp_active_flag.load(Ordering::Relaxed) {
                        dsu_packet_counter = dsu_packet_counter.wrapping_add(1);
                        if dsu_packet_counter == 0 {
                            dsu_packet_counter = 1;
                        }
                        update_dsu_pad_state(
                            &mut ctrl.dsu_state.write(),
                            &mapped,
                            dsu_packet_counter,
                            elapsed_us,
                            accel_g,
                            gyro_dps,
                        );
                    }

                    let testing_rumble =
                        elapsed_ms < ctrl.test_rumble_until_ms.load(Ordering::Acquire);
                    let (raw_slow, raw_fast) = if testing_rumble {
                        (
                            ctrl.test_rumble_heavy.load(Ordering::Relaxed),
                            ctrl.test_rumble_light.load(Ordering::Relaxed),
                        )
                    } else {
                        vpad_rumble
                    };
                    let (slow, fast) = apply_rumble_profile_modifiers(
                        raw_slow,
                        raw_fast,
                        hid.info.kind,
                        &active_profile,
                        testing_rumble,
                    );

                    let high_latency_alert = cached_flags.flash_high_latency
                        && ema_latency_ms >= cached_flags.flash_high_latency_ms;
                    let preview_col = *ctrl.preview_color.read();
                    let custom_col = *ctrl.custom_color.read();
                    let led = resolve_lightbar_color(
                        &active_profile,
                        mapped.battery,
                        mapped.charging,
                        elapsed_ms,
                        high_latency_alert,
                        elapsed_ms < battery_check_until_ms,
                        preview_col,
                        custom_col,
                        ds4_game_led,
                    );

                    let feedback = HapticFeedback {
                        rumble_right_fast: fast,
                        rumble_left_slow: slow,
                        lightbar: led,
                        flash_on: 0,
                        flash_off: 0,
                    };

                    if active_profile.enable_output_data_to_ds4 {
                        let forced_dirty = ctrl.feedback_dirty.swap(false, Ordering::AcqRel);
                        let need_send = forced_dirty
                            || feedback != last_feedback
                            || last_output_sent.elapsed() >= Duration::from_secs(4);
                        if need_send
                            && (forced_dirty || last_output_sent.elapsed() >= Duration::from_millis(8))
                        {
                            if let Some(ref dispatcher) = output_dispatcher {
                                dispatcher.publish(feedback, active_profile.bt_poll_rate);
                                last_feedback = feedback;
                                last_output_sent = now;
                                ever_sent_output = true;
                            } else if send_controller_feedback(
                                &hid,
                                feedback,
                                active_profile.bt_poll_rate,
                            ) {
                                last_feedback = feedback;
                                last_output_sent = now;
                                ever_sent_output = true;
                            } else if last_write_err_log
                                .is_none_or(|t| t.elapsed() >= OUTPUT_WRITE_ERR_THROTTLE)
                            {
                                last_write_err_log = Some(now);
                                self.push_log(
                                    &format!(
                                        "Mando #{}: fallo al enviar reporte LED/vibración al dispositivo HID ({:?}).",
                                        slot + 1,
                                        hid.info.connection
                                    ),
                                    true,
                                );
                            }
                        }
                    }

                    if last_ui_sync.elapsed() >= Duration::from_millis(33) {
                        last_ui_sync = now;
                        let mut snap = ctrl.snapshot.write();
                        snap.output_target = active_output_target;
                        snap.profile_name = active_profile.name.clone();
                        snap.battery = mapped.battery;
                        snap.charging = mapped.charging;
                        snap.latency_ms = (ema_latency_ms * 10.0).round() / 10.0;
                        snap.poll_hz = if ema_latency_ms > 0.1 {
                            (1000.0 / ema_latency_ms).round() as u32
                        } else {
                            0
                        };
                        snap.lightbar = led;
                        snap.lx = mapped.lx;
                        snap.ly = mapped.ly;
                        snap.rx = mapped.rx;
                        snap.ry = mapped.ry;
                        snap.l2 = mapped.l2;
                        snap.r2 = mapped.r2;
                        snap.raw_lx = raw_state.lx;
                        snap.raw_ly = raw_state.ly;
                        snap.raw_rx = raw_state.rx;
                        snap.raw_ry = raw_state.ry;
                        snap.raw_l2 = raw_state.l2;
                        snap.raw_r2 = raw_state.r2;
                        snap.gyro = raw_state.gyro;
                        snap.accel = raw_state.accel;
                        snap.touch0_active = raw_state.touch0_active;
                        snap.touch0_x = raw_state.touch0_x;
                        snap.touch0_y = raw_state.touch0_y;
                        snap.touch1_active = raw_state.touch1_active;
                        snap.touch1_x = raw_state.touch1_x;
                        snap.touch1_y = raw_state.touch1_y;
                        snap.buttons_mask = pack_buttons_mask(&mapped);
                    }
                }
                HidReadOutcome::Ok(_) | HidReadOutcome::Timeout => {
                    let now_ms = self.started_at.elapsed().as_millis() as u64;
                    let mut idle_cfg = TouchpadMouseConfig::from_profile(&active_profile);
                    idle_cfg.enabled = touchpad_runtime_enabled
                        && (idle_cfg.enabled || active_profile.abs_mouse_enabled);
                    if active_profile.abs_mouse_enabled {
                        idle_cfg.trackball = false;
                    }
                    touch_mouse.tick_idle(
                        idle_cfg,
                        HID_READ_TIMEOUT_MS as f32 / 1000.0,
                        now_ms,
                        send_mouse_move,
                        send_mouse_button,
                    );
                }
                HidReadOutcome::Disconnected(code) => {
                    self.push_log(
                        &format!(
                            "Mando #{} [{}] desconectado (Win32={code}).",
                            slot + 1,
                            hid.mac
                        ),
                        false,
                    );
                    break;
                }
            }

            // Desconexión automática por inactividad en Bluetooth (`idle_disconnect_enabled`).
            if hid.info.connection == ConnectionType::Bluetooth
                && active_profile.idle_disconnect_enabled
            {
                let idle_mins = u64::from(active_profile.idle_disconnect_mins.max(1));
                if last_activity.elapsed() >= Duration::from_secs(idle_mins * 60) {
                    let msg = format!(
                        "Inactividad ({idle_mins} min): desconectando mando #{} [{}] de Bluetooth.",
                        slot + 1,
                        hid.mac
                    );
                    self.push_log(&msg, true);
                    self.notify("ApexPad", &msg, true);
                    disconnect_bt_after_close = true;
                    break;
                }
            }
        }

        // Liberar determinísticamente teclas VK, botones de ratón, vibración y handles antes de cortar BT.
        ext_output.release_all(send_keyboard_vk, send_mouse_button, send_mouse_middle_button);
        touch_mouse.release_with(send_mouse_button);
        let final_stop_feedback = (ever_sent_output && active_profile.enable_output_data_to_ds4)
            .then_some((
                HapticFeedback {
                    rumble_right_fast: 0,
                    rumble_left_slow: 0,
                    lightbar: last_feedback.lightbar,
                    flash_on: 0,
                    flash_off: 0,
                },
                active_profile.bt_poll_rate,
            ));
        if let Some(dispatcher) = output_dispatcher {
            dispatcher.shutdown_and_join(final_stop_feedback);
        } else if let Some((stop_fb, bt_poll_rate)) = final_stop_feedback {
            send_controller_feedback(&hid, stop_fb, bt_poll_rate);
        }
        ctrl.dsu_state.write().connected = false;

        // Mantener conectada la ranura virtual solo si es permanente y el servicio sigue activo.
        let keep_permanent = self.service_active.load(Ordering::Acquire)
            && !self.stop_all.load(Ordering::Acquire)
            && !self.is_slot_virtual_paused(slot)
            && self.settings.read().permanent_slots[slot].is_some();
        if keep_permanent {
            if let Some(ref mut virt) = *self.permanent_vpads[slot].lock() {
                let _ = virt.update(&ControllerState::default());
            }
        } else {
            self.drop_slot_vpad(slot);
        }

        let bt_mac = (hid.info.connection == ConnectionType::Bluetooth).then(|| hid.mac.clone());
        drop(hid);

        if let Some(inst_id) = ctrl.hidden_instance_id.lock().take()
            && let Some(hh) = HidHideClient::open()
        {
            let _ = hh.unhide_instance(&inst_id);
        }

        let should_disconnect_bt =
            disconnect_bt_after_close || ctrl.disconnect_bt_on_exit.load(Ordering::Acquire);
        if should_disconnect_bt && let Some(ref mac) = bt_mac {
            if disconnect_bluetooth_device(mac) {
                self.push_log(&format!("Enlace Bluetooth cerrado para [{mac}]."), false);
            } else {
                self.push_log(
                    &format!("No se pudo desconectar el enlace Bluetooth de [{mac}]."),
                    true,
                );
            }
        }

        self.slots.write().remove(&slot);
        self.active_paths.lock().remove(&ctrl.device_path);
        let disc_msg = format!("Mando #{} desconectado.", slot + 1);
        self.set_status(&disc_msg, false);
        self.notify("ApexPad", &disc_msg, false);
    }

    fn get_profile(&self, name: &str) -> ProfileConfig {
        let wanted = canonical_profile_stem(name).unwrap_or_else(|| name.trim().to_string());
        let profiles = self.profiles.read();
        profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&wanted))
            .cloned()
            .or_else(|| profiles.first().cloned())
            .unwrap_or_else(ProfileConfig::default_x360)
    }

    fn set_status(&self, msg: &str, warning: bool) {
        let clean = sanitize_log_message(msg);
        *self.last_status.write() = clean.clone();
        self.push_log(&clean, warning);
    }

    fn push_log(&self, msg: &str, warning: bool) {
        let ts = local_timestamp_string();
        let clean = sanitize_log_message(msg);
        {
            let mut logs = self.logs.write();
            if logs.len() >= MAX_LOG_ENTRIES {
                logs.pop_front();
            }
            logs.push_back(LogEntry {
                timestamp: ts.clone(),
                message: clean.clone(),
                warning,
            });
        }

        let skip_disk_io = {
            let s = self.settings.read();
            s.competitive_low_latency && !s.verbose_log && !warning
        } && !self.slots.read().is_empty();
        if skip_disk_io {
            return;
        }

        let level = if warning { "WARN" } else { "INFO" };
        let line = format!("{ts}|{level}|{clean}\n");
        let _file_guard = self.log_file_lock.lock();
        append_log_line_with_rotation(&self.log_path, &line, MAX_LOG_FILE_BYTES);
    }
}

/// Sanea saltos de línea para impedir forjado de entradas (log forging) en `apexpad_rust.log`.
fn sanitize_log_message(msg: &str) -> String {
    msg.chars()
        .map(|c| if matches!(c, '\r' | '\n') { ' ' } else { c })
        .collect()
}

/// Construye la ruta de rotación `<log_path>.1` (ej. `apexpad_rust.log.1`).
fn rotated_log_path(log_path: &Path) -> PathBuf {
    let mut os = log_path.as_os_str().to_os_string();
    os.push(".1");
    PathBuf::from(os)
}

/// Añade una línea al registro en disco, rotando a `.1` cuando el archivo supera `max_bytes`.
fn append_log_line_with_rotation(log_path: &Path, line: &str, max_bytes: u64) {
    if let Some(parent) = log_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(meta) = std::fs::metadata(log_path)
        && meta.len().saturating_add(line.len() as u64) > max_bytes
    {
        let rotated = rotated_log_path(log_path);
        let _ = std::fs::remove_file(&rotated);
        let _ = std::fs::rename(log_path, &rotated);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Trunca el archivo de registro en disco a 0 bytes sin eliminar el archivo.
fn truncate_log_file(log_path: &Path) {
    if log_path.exists() {
        let _ = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(log_path);
    }
}

/// Valida direcciones y puertos UDP/OSC modificados o activos antes de aplicar/persistir `UpdateSettings`.
fn validate_network_settings(prev: &AppSettings, next: &AppSettings) -> Result<(), String> {
    let check_udp = next.use_udp_server
        || next.udp_ip != prev.udp_ip
        || next.udp_port != prev.udp_port;
    if check_udp {
        if next.udp_port == 0 {
            return Err("Puerto UDP inválido (0)".to_string());
        }
        validate_loopback_ip(&next.udp_ip, "UDP DSU")?;
    }

    let check_osc_server = next.use_osc_server || next.osc_port != prev.osc_port;
    if check_osc_server && next.osc_port == 0 {
        return Err("Puerto servidor OSC inválido (0)".to_string());
    }

    let check_osc_sender = next.use_osc_sender
        || next.osc_sender_ip != prev.osc_sender_ip
        || next.osc_sender_port != prev.osc_sender_port;
    if check_osc_sender {
        if next.osc_sender_port == 0 {
            return Err("Puerto emisor OSC inválido (0)".to_string());
        }
        validate_loopback_ip(&next.osc_sender_ip, "OSC")?;
    }

    Ok(())
}

fn validate_loopback_ip(raw_ip: &str, service_label: &str) -> Result<(), String> {
    let trimmed = raw_ip.trim();
    let ip: IpAddr = if trimmed.is_empty() {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        trimmed.parse::<IpAddr>().map_err(|_| {
            format!("Dirección IP {service_label} inválida (se requiere IP literal sin DNS): {trimmed}")
        })?
    };
    if !ip.is_loopback() {
        return Err(format!(
            "Por seguridad, {service_label} solo admite direcciones locales loopback (127.0.0.1 / ::1)."
        ));
    }
    Ok(())
}

/// Actualiza las referencias de reglas automáticas (`profile_name` y `slot_profiles[0..8]`) tras renombrar un perfil.
fn reconcile_auto_profiles_on_rename(
    store: &mut AutoProfileStore,
    old_name: &str,
    new_name: &str,
) -> usize {
    let mut updated = 0usize;
    for rule in &mut store.rules {
        let mut rule_changed = false;
        if rule.profile_name.eq_ignore_ascii_case(old_name) {
            rule.profile_name = new_name.to_string();
            rule_changed = true;
        }
        for slot_prof in &mut rule.slot_profiles {
            if slot_prof
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(old_name))
            {
                *slot_prof = Some(new_name.to_string());
                rule_changed = true;
            }
        }
        if rule_changed {
            updated += 1;
        }
    }
    updated
}

/// Deshabilita y revierte a `"Default"` las reglas automáticas cuyo perfil principal o por ranura fue eliminado.
fn reconcile_auto_profiles_on_delete(store: &mut AutoProfileStore, deleted_name: &str) -> usize {
    let mut affected = 0usize;
    for rule in &mut store.rules {
        if rule.turn_off_controller {
            continue;
        }
        let mut rule_changed = false;
        if rule.profile_name.eq_ignore_ascii_case(deleted_name) {
            rule.profile_name = "Default".to_string();
            rule.enabled = false;
            rule_changed = true;
        }
        for (idx, slot_prof) in rule.slot_profiles.iter_mut().enumerate() {
            if slot_prof
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(deleted_name))
            {
                if idx == 0 {
                    *slot_prof = Some("Default".to_string());
                    rule.profile_name = "Default".to_string();
                    rule.enabled = false;
                } else {
                    *slot_prof = None;
                }
                rule_changed = true;
            }
        }
        if rule_changed {
            affected += 1;
        }
    }
    affected
}

/// Resuelve el color final de la barra de luz respetando prioridades:
/// alerta de latencia alta > pulso de batería > vista previa en vivo > color manual > Passthru/DS4 > perfil.
#[allow(clippy::too_many_arguments)]
fn resolve_lightbar_color(
    profile: &ProfileConfig,
    battery: u8,
    charging: bool,
    elapsed_ms: u64,
    high_latency_alert: bool,
    battery_check_active: bool,
    preview_color: Option<RgbColor>,
    custom_color: Option<RgbColor>,
    ds4_game_led: Option<RgbColor>,
) -> RgbColor {
    if high_latency_alert {
        return if (elapsed_ms / 250).is_multiple_of(2) {
            RgbColor::RED
        } else {
            RgbColor::OFF
        };
    }
    if battery_check_active {
        let base = if battery <= 20 {
            RgbColor::new(239, 68, 68)
        } else if battery <= 50 {
            RgbColor::new(245, 158, 11)
        } else {
            RgbColor::new(34, 197, 94)
        };
        let phase = ((elapsed_ms % 500) as f32) / 250.0;
        let k = 0.45 + 0.55 * if phase <= 1.0 { phase } else { 2.0 - phase };
        return RgbColor::new(
            (base.r as f32 * k).round().clamp(0.0, 255.0) as u8,
            (base.g as f32 * k).round().clamp(0.0, 255.0) as u8,
            (base.b as f32 * k).round().clamp(0.0, 255.0) as u8,
        );
    }
    if let Some(preview_col) = preview_color {
        return preview_col;
    }
    if let Some(override_col) = custom_color {
        return override_col;
    }
    if profile.lightbar_mode == LightbarMode::Passthru
        && let Some(game_led) = ds4_game_led
    {
        return game_led;
    }
    compute_lightbar_color(profile, battery, charging, elapsed_ms)
}

/// Envía el reporte de salida háptico/LED adecuado a la familia y transporte del mando.
fn send_controller_feedback(
    hid: &OpenHidDevice,
    feedback: HapticFeedback,
    bt_poll_rate: u8,
) -> bool {
    let pkt = build_output_report(hid.info.kind, hid.info.connection, feedback, bt_poll_rate);
    if pkt.is_empty() {
        return true;
    }
    hid.write_output_report(&pkt)
}

/// Convierte cuentas IMU crudas (`ControllerState.accel`/`gyro`) a unidades Cemuhook DSU (G y deg/s).
#[inline]
fn convert_imu_to_dsu(kind: ControllerKind, state: &ControllerState) -> ([f32; 3], [f32; 3]) {
    match kind {
        ControllerKind::SwitchPro | ControllerKind::JoyConL | ControllerKind::JoyConR => {
            let accel_g = [
                f32::from(state.accel[0]) / SWITCH_ACC_RES_PER_G,
                -f32::from(state.accel[2]) / SWITCH_ACC_RES_PER_G,
                -f32::from(state.accel[1]) / SWITCH_ACC_RES_PER_G,
            ];
            let gyro_dps = [
                -f32::from(state.gyro[0]) * SWITCH_GYRO_DPS_FACTOR,
                -f32::from(state.gyro[1]) * SWITCH_GYRO_DPS_FACTOR,
                f32::from(state.gyro[2]) * SWITCH_GYRO_DPS_FACTOR,
            ];
            (accel_g, gyro_dps)
        }
        _ => {
            let accel_g = [
                -f32::from(state.accel[0]) / SONY_ACC_RES_PER_G,
                -f32::from(state.accel[1]) / SONY_ACC_RES_PER_G,
                f32::from(state.accel[2]) / SONY_ACC_RES_PER_G,
            ];
            let gyro_dps = [
                f32::from(state.gyro[0]) / SONY_GYRO_RES_DPS,
                -f32::from(state.gyro[1]) / SONY_GYRO_RES_DPS,
                -f32::from(state.gyro[2]) / SONY_GYRO_RES_DPS,
            ];
            (accel_g, gyro_dps)
        }
    }
}

/// Actualiza en vivo la estructura `DsuPadState` del slot sin asignaciones en heap.
#[inline]
fn update_dsu_pad_state(
    dst: &mut DsuPadState,
    state: &ControllerState,
    packet_counter: u32,
    timestamp_us: u64,
    accel_g: [f32; 3],
    gyro_dps: [f32; 3],
) {
    dst.connected = true;
    dst.battery_pct = state.battery;
    dst.charging = state.charging;
    dst.packet_counter = packet_counter;
    dst.timestamp_us = timestamp_us;
    dst.lx = state.lx;
    dst.ly = state.ly;
    dst.rx = state.rx;
    dst.ry = state.ry;
    dst.l2 = state.l2;
    dst.r2 = state.r2;
    dst.dpad_up = state.dpad_up;
    dst.dpad_down = state.dpad_down;
    dst.dpad_left = state.dpad_left;
    dst.dpad_right = state.dpad_right;
    dst.square = state.square;
    dst.cross = state.cross;
    dst.circle = state.circle;
    dst.triangle = state.triangle;
    dst.l1 = state.l1;
    dst.r1 = state.r1;
    dst.l2_btn = state.l2_btn;
    dst.r2_btn = state.r2_btn;
    dst.share = state.share;
    dst.options = state.options;
    dst.l3 = state.l3;
    dst.r3 = state.r3;
    dst.ps = state.ps;
    dst.touch_button = state.touch_button;
    dst.touch0_active = state.touch0_active;
    dst.touch0_id = state.touch0_id;
    dst.touch0_x = state.touch0_x;
    dst.touch0_y = state.touch0_y;
    dst.touch1_active = state.touch1_active;
    dst.touch1_id = state.touch1_id;
    dst.touch1_x = state.touch1_x;
    dst.touch1_y = state.touch1_y;
    dst.accel_g = accel_g;
    dst.gyro_dps = gyro_dps;
}

#[cfg(test)]
mod tests {
    use super::*;
    use apexpad_core::auto_profile::AutoProfileRule;

    #[test]
    fn sanitize_log_and_rotation_and_truncation_work_cleanly() {
        assert_eq!(sanitize_log_message("hola\r\nmundo\nfin"), "hola  mundo fin");

        let dir = std::env::temp_dir().join(format!("apexpad_log_rot_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log_path = dir.join("apexpad_rust.log");
        let rot_path = rotated_log_path(&log_path);
        assert_eq!(rot_path, dir.join("apexpad_rust.log.1"));

        append_log_line_with_rotation(&log_path, "linea-1-0123456789\n", 32);
        assert!(log_path.exists());
        assert!(!rot_path.exists());

        // Al superar el tope de 32 B debe rotar a apexpad_rust.log.1 y crear el nuevo log.
        append_log_line_with_rotation(&log_path, "linea-2-0123456789\n", 32);
        assert!(rot_path.exists());
        assert_eq!(
            std::fs::read_to_string(&rot_path).unwrap(),
            "linea-1-0123456789\n"
        );
        assert_eq!(
            std::fs::read_to_string(&log_path).unwrap(),
            "linea-2-0123456789\n"
        );

        // Segunda rotación debe reemplazar .1 sin fallar en Windows.
        append_log_line_with_rotation(&log_path, "linea-3-0123456789\n", 32);
        assert_eq!(
            std::fs::read_to_string(&rot_path).unwrap(),
            "linea-2-0123456789\n"
        );
        assert_eq!(
            std::fs::read_to_string(&log_path).unwrap(),
            "linea-3-0123456789\n"
        );

        truncate_log_file(&log_path);
        assert_eq!(std::fs::metadata(&log_path).unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn touchpad_mouse_tracker_scales_discards_jumps_and_releases_buttons_deterministically() {
        let mut tracker = TouchpadMouseTracker::default();
        let mut moves = Vec::new();
        let mut btns = Vec::new();
        let cfg = |enabled, sensitivity, click_enabled, invert_x, invert_y| TouchpadMouseConfig {
            enabled,
            sensitivity,
            click_enabled,
            invert_x,
            invert_y,
            ..TouchpadMouseConfig::default()
        };

        // Primer contacto: fija ancla sin mover.
        let s1 = ControllerState {
            touch0_active: true,
            touch0_id: 1,
            touch0_x: 400,
            touch0_y: 300,
            ..Default::default()
        };
        tracker.process_with(
            cfg(true, 1.0, true, false, false),
            &s1,
            |dx, dy| moves.push((dx, dy)),
            |l, d| btns.push((l, d)),
        );
        assert!(moves.is_empty());

        // Movimiento de (+20, -10) con sensibilidad 1.0 -> escala 0.5 -> (+10, -5).
        let s2 = ControllerState {
            touch0_active: true,
            touch0_id: 1,
            touch0_x: 420,
            touch0_y: 290,
            ..Default::default()
        };
        tracker.process_with(
            cfg(true, 1.0, true, false, false),
            &s2,
            |dx, dy| moves.push((dx, dy)),
            |l, d| btns.push((l, d)),
        );
        assert_eq!(moves, vec![(10, -5)]);

        // Inversión X e Y: (+10, +20) * 0.5 invertido -> (-5, -10).
        let s2_inv = ControllerState {
            touch0_active: true,
            touch0_id: 1,
            touch0_x: 430,
            touch0_y: 310,
            ..Default::default()
        };
        tracker.process_with(
            cfg(true, 1.0, true, true, true),
            &s2_inv,
            |dx, dy| moves.push((dx, dy)),
            |l, d| btns.push((l, d)),
        );
        assert_eq!(moves, vec![(10, -5), (-5, -10)]);

        // Salto > 250 px se descarta.
        let s_jump = ControllerState {
            touch0_active: true,
            touch0_id: 1,
            touch0_x: 1100,
            touch0_y: 310,
            ..Default::default()
        };
        tracker.process_with(
            cfg(true, 1.0, true, false, false),
            &s_jump,
            |dx, dy| moves.push((dx, dy)),
            |l, d| btns.push((l, d)),
        );
        assert_eq!(moves.len(), 2);

        // Con 2 dedos no mueve el puntero.
        let s_two = ControllerState {
            touch0_active: true,
            touch0_id: 1,
            touch0_x: 1140,
            touch0_y: 310,
            touch1_active: true,
            touch1_x: 1200,
            touch1_y: 310,
            ..Default::default()
        };
        tracker.process_with(
            cfg(true, 1.0, true, false, false),
            &s_two,
            |dx, dy| moves.push((dx, dy)),
            |l, d| btns.push((l, d)),
        );
        assert_eq!(moves.len(), 2);

        // Pulsación en mitad derecha (x >= 960) -> botón derecho down (false, true).
        let s_rclick = ControllerState {
            touch0_active: true,
            touch0_id: 2,
            touch0_x: 1200,
            touch0_y: 400,
            touch_button: true,
            ..Default::default()
        };
        tracker.process_with(
            cfg(true, f32::NAN, true, false, false),
            &s_rclick,
            |dx, dy| moves.push((dx, dy)),
            |l, d| btns.push((l, d)),
        );
        assert_eq!(btns, vec![(false, true)]);

        // Desactivar clic táctil suelta determinísticamente el botón derecho.
        tracker.process_with(
            cfg(true, 1.0, false, false, false),
            &s_rclick,
            |dx, dy| moves.push((dx, dy)),
            |l, d| btns.push((l, d)),
        );
        assert_eq!(btns, vec![(false, true), (false, false)]);

        // Pulsación en mitad izquierda y salida de worker -> suelta izquierdo.
        let s_lclick = ControllerState {
            touch0_active: true,
            touch0_id: 3,
            touch0_x: 300,
            touch0_y: 400,
            touch_button: true,
            ..Default::default()
        };
        tracker.process_with(
            cfg(true, 2.0, true, false, false),
            &s_lclick,
            |dx, dy| moves.push((dx, dy)),
            |l, d| btns.push((l, d)),
        );
        tracker.release_with(|l, d| btns.push((l, d)));
        assert_eq!(
            btns,
            vec![(false, true), (false, false), (true, true), (true, false)]
        );
    }

    #[test]
    fn gyro_mouse_applies_deadzone_sensitivity_and_axis_inversion() {
        let mut gm = GyroMouseTracker::default();
        // Dentro de la zona muerta de 1.5 deg/s -> cero movimiento.
        assert_eq!(gm.update([1.2, -1.4, 0.0], 0.01, 1.0, false, false), (0, 0));

        // Por encima de la zona muerta: yaw=11.5 (exceso 10) * 0.1 * 10 = +10 px; pitch=21.5 (exceso 20) -> -20 px.
        assert_eq!(gm.update([21.5, 11.5, 0.0], 0.1, 1.0, false, false), (10, -20));

        // Inversión X/Y y sensibilidad 2.0.
        gm.reset();
        assert_eq!(gm.update([21.5, 11.5, 0.0], 0.1, 2.0, true, true), (-20, 40));

        // Entradas no finitas nunca producen valores corruptos.
        assert_eq!(gm.update([f32::NAN, f32::INFINITY, 0.0], 0.01, f32::NAN, false, false), (0, 0));
    }

    #[test]
    fn special_action_evaluator_fires_once_after_350ms_and_rearms_on_release() {
        use apexpad_core::remap::GamepadButton;

        let actions = vec![
            SpecialAction {
                name: "Batería".to_string(),
                enabled: true,
                triggers: vec![GamepadButton::Ps, GamepadButton::Share],
                kind: SpecialActionKind::BatteryCheck,
            },
            SpecialAction {
                name: "Deshabilitada".to_string(),
                enabled: false,
                triggers: vec![GamepadButton::Ps],
                kind: SpecialActionKind::DisconnectBt,
            },
        ];

        let mut eval = SpecialActionEvaluator::default();
        let held = pack_buttons_mask(&ControllerState {
            ps: true,
            share: true,
            ..Default::default()
        });

        assert!(eval.evaluate(&actions, held, 1000).is_empty());
        assert!(eval.evaluate(&actions, held, 1349).is_empty());
        let fired = eval.evaluate(&actions, held, 1350);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].1, SpecialActionKind::BatteryCheck);

        // No debe repetirse mientras siga pulsado.
        assert!(eval.evaluate(&actions, held, 2000).is_empty());

        // Al soltar y volver a mantener 350 ms, dispara de nuevo.
        assert!(eval.evaluate(&actions, 0, 2100).is_empty());
        assert!(eval.evaluate(&actions, held, 2200).is_empty());
        assert_eq!(eval.evaluate(&actions, held, 2550).len(), 1);
    }

    #[test]
    fn resolve_lightbar_color_enforces_priority_and_passthru() {
        let mut prof = ProfileConfig::default_x360();
        prof.lightbar_mode = LightbarMode::Passthru;
        let game = RgbColor::new(10, 200, 50);
        let manual = RgbColor::new(250, 100, 0);
        let preview = RgbColor::new(180, 0, 255);

        // 1) Alerta de latencia alta prevalece sobre todo.
        assert_eq!(
            resolve_lightbar_color(
                &prof,
                80,
                false,
                0,
                true,
                true,
                Some(preview),
                Some(manual),
                Some(game)
            ),
            RgbColor::RED
        );
        // 2) Pulso de batería prevalece sobre vista previa, color manual y Passthru.
        let bat_col = resolve_lightbar_color(
            &prof,
            90,
            false,
            100,
            false,
            true,
            Some(preview),
            Some(manual),
            Some(game),
        );
        assert!(bat_col.g > bat_col.r && bat_col.g > bat_col.b);
        // 3) Vista previa en vivo del editor prevalece sobre color manual y Passthru.
        assert_eq!(
            resolve_lightbar_color(
                &prof,
                80,
                false,
                100,
                false,
                false,
                Some(preview),
                Some(manual),
                Some(game)
            ),
            preview
        );
        // 4) Color manual prevalece sobre Passthru/DS4.
        assert_eq!(
            resolve_lightbar_color(
                &prof,
                80,
                false,
                100,
                false,
                false,
                None,
                Some(manual),
                Some(game)
            ),
            manual
        );
        // 5) Passthru aplica el LED del juego DS4.
        assert_eq!(
            resolve_lightbar_color(
                &prof,
                80,
                false,
                100,
                false,
                false,
                None,
                None,
                Some(game)
            ),
            game
        );
        // 6) En modo Normal, `ds4_game_led` (p. ej. notificación inicial negra de ViGEmBus)
        //    debe ignorarse y aplicarse el color configurado del perfil.
        prof.lightbar_mode = LightbarMode::Normal;
        prof.led_as_battery = false;
        assert_eq!(
            resolve_lightbar_color(
                &prof,
                80,
                false,
                100,
                false,
                false,
                None,
                None,
                Some(RgbColor::OFF)
            ),
            prof.lightbar_color
        );
        assert_eq!(
            resolve_lightbar_color(
                &prof,
                80,
                false,
                100,
                false,
                false,
                None,
                None,
                Some(game)
            ),
            prof.lightbar_color
        );
    }

    #[test]
    fn network_settings_validation_blocks_non_loopback_and_zero_ports() {
        let base = AppSettings::default();
        assert!(validate_network_settings(&base, &base).is_ok());

        let mut bad_udp_ip = base.clone();
        bad_udp_ip.udp_ip = "0.0.0.0".to_string();
        assert!(validate_network_settings(&base, &bad_udp_ip).is_err());

        let mut bad_udp_port = base.clone();
        bad_udp_port.udp_port = 0;
        assert!(validate_network_settings(&base, &bad_udp_port).is_err());

        let mut bad_osc_ip = base.clone();
        bad_osc_ip.osc_sender_ip = "8.8.8.8".to_string();
        assert!(validate_network_settings(&base, &bad_osc_ip).is_err());

        let mut ok_ipv6 = base.clone();
        ok_ipv6.use_udp_server = true;
        ok_ipv6.udp_ip = "::1".to_string();
        assert!(validate_network_settings(&base, &ok_ipv6).is_ok());
    }

    #[test]
    fn auto_profile_reconciliation_updates_on_rename_and_disables_on_delete() {
        let mut slot_profs_r1: [Option<String>; 8] = Default::default();
        slot_profs_r1[0] = Some("FPS".to_string());
        slot_profs_r1[2] = Some("FPS".to_string());
        let mut store = AutoProfileStore {
            enabled: true,
            revert_to_default: true,
            rules: vec![
                AutoProfileRule {
                    id: "r1".to_string(),
                    program_path: "game.exe".to_string(),
                    window_title: String::new(),
                    profile_name: "FPS".to_string(),
                    enabled: true,
                    turn_off_controller: false,
                    slot_profiles: slot_profs_r1,
                },
                AutoProfileRule {
                    id: "r2".to_string(),
                    program_path: "off.exe".to_string(),
                    window_title: String::new(),
                    profile_name: "fps".to_string(),
                    enabled: true,
                    turn_off_controller: true,
                    slot_profiles: Default::default(),
                },
            ],
        };

        assert_eq!(reconcile_auto_profiles_on_rename(&mut store, "fps", "Competitivo"), 2);
        assert_eq!(store.rules[0].profile_name, "Competitivo");
        assert_eq!(store.rules[0].slot_profiles[0].as_deref(), Some("Competitivo"));
        assert_eq!(store.rules[0].slot_profiles[2].as_deref(), Some("Competitivo"));
        assert_eq!(store.rules[1].profile_name, "Competitivo");

        assert_eq!(reconcile_auto_profiles_on_delete(&mut store, "competitivo"), 1);
        assert_eq!(store.rules[0].profile_name, "Default");
        assert_eq!(store.rules[0].slot_profiles[0].as_deref(), Some("Default"));
        assert_eq!(store.rules[0].slot_profiles[2], None);
        assert!(!store.rules[0].enabled);
        // Regla turn_off_controller permanece intacta.
        assert!(store.rules[1].enabled);
    }

    #[test]
    fn extended_remap_output_tracker_emits_diffs_wheel_cooldown_and_releases_all() {
        let mut tracker = ExtendedRemapOutputTracker::default();
        let mut keys = Vec::new();
        let mut mouse_lr = Vec::new();
        let mut mouse_mid = Vec::new();
        let mut wheel = Vec::new();

        // Pulsar Space (0x20), LeftClick, MiddleClick y WheelUp en t=100 ms.
        tracker.apply(
            &[0x20],
            &[MouseAction::LeftClick, MouseAction::MiddleClick, MouseAction::WheelUp],
            100,
            |vk, d| keys.push((vk, d)),
            |l, d| mouse_lr.push((l, d)),
            |d| mouse_mid.push(d),
            |w| wheel.push(w),
        );
        assert_eq!(keys, vec![(0x20, true)]);
        assert_eq!(mouse_lr, vec![(true, true)]);
        assert_eq!(mouse_mid, vec![true]);
        assert_eq!(wheel, vec![1]);

        // Mismo estado en t=130 ms (< 70 ms cooldown) no duplica pulsaciones ni rueda.
        tracker.apply(
            &[0x20],
            &[MouseAction::LeftClick, MouseAction::MiddleClick, MouseAction::WheelUp],
            130,
            |vk, d| keys.push((vk, d)),
            |l, d| mouse_lr.push((l, d)),
            |d| mouse_mid.push(d),
            |w| wheel.push(w),
        );
        assert_eq!(keys.len(), 1);
        assert_eq!(mouse_lr.len(), 1);
        assert_eq!(mouse_mid.len(), 1);
        assert_eq!(wheel.len(), 1);

        // En t=175 ms (>= 70 ms) repite la rueda; añadir RightClick.
        tracker.apply(
            &[0x20],
            &[
                MouseAction::LeftClick,
                MouseAction::RightClick,
                MouseAction::MiddleClick,
                MouseAction::WheelUp,
            ],
            175,
            |vk, d| keys.push((vk, d)),
            |l, d| mouse_lr.push((l, d)),
            |d| mouse_mid.push(d),
            |w| wheel.push(w),
        );
        assert_eq!(wheel, vec![1, 1]);
        assert_eq!(mouse_lr, vec![(true, true), (false, true)]);

        // release_all libera determinísticamente todas las teclas y botones.
        tracker.release_all(
            |vk, d| keys.push((vk, d)),
            |l, d| mouse_lr.push((l, d)),
            |d| mouse_mid.push(d),
        );
        assert_eq!(keys, vec![(0x20, true), (0x20, false)]);
        assert_eq!(
            mouse_lr,
            vec![(true, true), (false, true), (true, false), (false, false)]
        );
        assert_eq!(mouse_mid, vec![true, false]);
    }

    #[test]
    fn gyro_activation_tilt_steering_and_mouse_extras_behave_deterministically() {
        let mut prof = ProfileConfig::default_x360();
        let mut act = GyroActivationTracker::default();

        // None -> Always On.
        assert!(act.is_active(&prof, &ControllerState::default()));

        // Trigger mantenido (L2Btn) + turn_behavior=true.
        prof.gyro_trigger_button = Some(GamepadButton::L2Btn);
        prof.gyro_turn_behavior = true;
        prof.gyro_toggle = false;
        assert!(!act.is_active(&prof, &ControllerState::default()));
        assert!(act.is_active(
            &prof,
            &ControllerState {
                l2_btn: true,
                ..Default::default()
            }
        ));

        // Modo toggle con detección de flanco.
        prof.gyro_toggle = true;
        assert!(!act.is_active(&prof, &ControllerState::default()));
        let l2_on = ControllerState {
            l2_btn: true,
            ..Default::default()
        };
        assert!(act.is_active(&prof, &l2_on)); // flanco 1 -> ON
        assert!(act.is_active(&prof, &l2_on)); // mantenido -> sigue ON
        assert!(act.is_active(&prof, &ControllerState::default())); // soltado -> sigue ON
        assert!(!act.is_active(&prof, &l2_on)); // flanco 2 -> OFF

        // Gyro Controls: tilt + 360 steering wheel.
        prof.gyro_mode = GyroOutputMode::Controls;
        prof.gyro_tilt_up = Some(RemapTarget::Key(0x57)); // W
        prof.gyro_tilt_right = Some(RemapTarget::Button(GamepadButton::R1));
        prof.gyro_tilt_left = Some(RemapTarget::Mouse(MouseAction::LeftClick));
        prof.gyro_steering_wheel_axis = GyroSteeringWheelAxis::LeftStickX;
        prof.gyro_steering_wheel_range = 180; // +/-90° = tope completo

        let mut mapped = ControllerState::default();
        let mut vks = Vec::new();
        let mut mouse = Vec::new();
        // Inclinación 45° derecha (accel_g = [0.707, -0.707, 0.5]) -> tilt_up (W), tilt_right (R1) y lx ~ 192.
        let accel = [0.707, -0.707, 0.5];
        evaluate_gyro_tilt(accel, &prof, true, &mut mapped, &mut vks, &mut mouse);
        apply_gyro_steering_wheel(&mut mapped, accel, &prof, true);
        assert!(mapped.r1);
        assert_eq!(vks, vec![0x57]);
        assert!(mouse.is_empty());
        assert!(
            (188..=196).contains(&mapped.lx),
            "45° en rango 180° debe dar ~192, obtenido {}",
            mapped.lx
        );

        // Gyro Mouse extendido: sensibilidad, escala vertical, aceleración y fuzz.
        let mut gm = GyroMouseTracker::default();
        let (dx_base, dy_base) = gm.update_with_params(
            [21.5, 11.5, 0.0],
            0.1,
            GyroMouseParams {
                sensitivity: 1.0,
                mouse_sensitivity: 50,        // 2x
                mouse_vertical_scale_pct: 50, // 0.5x en Y
                mouse_acceleration: false,
                gyro_fuzz: 0,
                invert_x: false,
                invert_y: false,
            },
        );
        assert_eq!((dx_base, dy_base), (20, -20));

        // Fuzz alto suprime lectura pequeña.
        gm.reset();
        assert_eq!(
            gm.update_with_params(
                [3.0, 3.0, 0.0],
                0.1,
                GyroMouseParams {
                    sensitivity: 1.0,
                    mouse_sensitivity: 25,
                    mouse_vertical_scale_pct: 100,
                    mouse_acceleration: true,
                    gyro_fuzz: 10, // deadzone = 1.5 + 2.5 = 4.0 dps
                    invert_x: false,
                    invert_y: false,
                }
            ),
            (0, 0)
        );
    }

    #[test]
    fn touchpad_advanced_features_scroll_tap_double_tap_trackball_and_lower_right_rmb() {
        let mut tp = TouchpadMouseTracker::default();
        let mut moves = Vec::new();
        let mut btns = Vec::new();
        let mut wheels = Vec::new();

        // 1. Scroll vertical con 2 dedos.
        let scroll_cfg = TouchpadMouseConfig {
            enabled: true,
            scroll_enabled: true,
            scroll_sensitivity: 50,
            ..TouchpadMouseConfig::default()
        };
        let two_1 = ControllerState {
            touch0_active: true,
            touch0_y: 500,
            touch1_active: true,
            touch1_y: 500,
            ..Default::default()
        };
        let two_2 = ControllerState {
            touch0_active: true,
            touch0_y: 400, // sube 100 u -> rueda arriba (+2 ticks)
            touch1_active: true,
            touch1_y: 400,
            ..Default::default()
        };
        tp.process_full(scroll_cfg, &two_1, 0.01, 10, |x, y| moves.push((x, y)), |l, d| btns.push((l, d)), |w| wheels.push(w));
        tp.process_full(scroll_cfg, &two_2, 0.01, 20, |x, y| moves.push((x, y)), |l, d| btns.push((l, d)), |w| wheels.push(w));
        assert_eq!(wheels, vec![2]);

        // 2. Tap breve (<220 ms) -> clic izq. down + auto release, y doble tap -> arrastre mantenido hasta soltar.
        let tap_cfg = TouchpadMouseConfig {
            enabled: true,
            tap_enabled: true,
            double_tap: true,
            slide_enabled: false,
            click_enabled: false,
            ..TouchpadMouseConfig::default()
        };
        let down = ControllerState {
            touch0_active: true,
            touch0_id: 7,
            touch0_x: 300,
            touch0_y: 300,
            ..Default::default()
        };
        let up = ControllerState::default();
        tp.process_full(tap_cfg, &down, 0.01, 100, |_, _| {}, |l, d| btns.push((l, d)), |_| {});
        tp.process_full(tap_cfg, &up, 0.01, 180, |_, _| {}, |l, d| btns.push((l, d)), |_| {});
        assert_eq!(btns, vec![(true, true)]);
        // A los 220 ms se suelta el tap automáticamente.
        tp.process_full(tap_cfg, &up, 0.01, 220, |_, _| {}, |l, d| btns.push((l, d)), |_| {});
        assert_eq!(btns, vec![(true, true), (true, false)]);
        // Segundo toque dentro de 300 ms -> arrastre mantenido hasta levantar el dedo.
        tp.process_full(tap_cfg, &down, 0.01, 280, |_, _| {}, |l, d| btns.push((l, d)), |_| {});
        tp.process_full(tap_cfg, &down, 0.01, 500, |_, _| {}, |l, d| btns.push((l, d)), |_| {});
        assert_eq!(btns, vec![(true, true), (true, false), (true, true)]);
        tp.process_full(tap_cfg, &up, 0.01, 550, |_, _| {}, |l, d| btns.push((l, d)), |_| {});
        assert_eq!(
            btns,
            vec![(true, true), (true, false), (true, true), (true, false)]
        );

        // 3. Esquina inferior derecha RMB (x >= 1350 && y >= 550).
        btns.clear();
        let lrmb_cfg = TouchpadMouseConfig {
            enabled: true,
            click_enabled: true,
            lower_right_rmb: true,
            ..TouchpadMouseConfig::default()
        };
        let upper_right = ControllerState {
            touch0_active: true,
            touch0_x: 1500,
            touch0_y: 200,
            touch_button: true,
            ..Default::default()
        };
        tp.process_full(lrmb_cfg, &upper_right, 0.01, 600, |_, _| {}, |l, d| btns.push((l, d)), |_| {});
        tp.process_full(lrmb_cfg, &up, 0.01, 610, |_, _| {}, |l, d| btns.push((l, d)), |_| {});
        let lower_right = ControllerState {
            touch0_active: true,
            touch0_x: 1500,
            touch0_y: 650,
            touch_button: true,
            ..Default::default()
        };
        tp.process_full(lrmb_cfg, &lower_right, 0.01, 620, |_, _| {}, |l, d| btns.push((l, d)), |_| {});
        tp.release_with(|l, d| btns.push((l, d)));
        assert_eq!(
            btns,
            vec![(true, true), (true, false), (false, true), (false, false)]
        );

        // 4. Trackball sigue deslizando por inercia al levantar el dedo y frena por fricción.
        moves.clear();
        let tb_cfg = TouchpadMouseConfig {
            enabled: true,
            trackball: true,
            trackball_friction: 5,
            ..TouchpadMouseConfig::default()
        };
        for step in 0..4 {
            let s = ControllerState {
                touch0_active: true,
                touch0_id: 9,
                touch0_x: 200 + step * 40,
                touch0_y: 300,
                ..Default::default()
            };
            tp.process_full(tb_cfg, &s, 0.01, 700 + u64::from(step) * 10, |x, y| moves.push((x, y)), |_, _| {}, |_| {});
        }
        let before_coast = moves.len();
        tp.process_full(tb_cfg, &up, 0.01, 750, |x, y| moves.push((x, y)), |_, _| {}, |_| {});
        assert!(
            moves.len() > before_coast && moves.last().is_some_and(|&(dx, _)| dx > 0),
            "trackball debe continuar deslizando al levantar el dedo"
        );
    }

    #[test]
    fn family_filter_rumble_modifiers_abs_mouse_and_activity_helpers_work() {
        let s = AppSettings {
            enable_dualsense: false,
            enable_joycon: false,
            ..AppSettings::default()
        };
        assert!(is_controller_kind_enabled(ControllerKind::DualShock4V2, &s));
        assert!(!is_controller_kind_enabled(ControllerKind::DualSense, &s));
        assert!(!is_controller_kind_enabled(ControllerKind::DualSenseEdge, &s));
        assert!(is_controller_kind_enabled(ControllerKind::SwitchPro, &s));
        assert!(!is_controller_kind_enabled(ControllerKind::JoyConL, &s));

        // Modificadores de vibración (inversión + escala DualSense + duración de prueba).
        let mut prof = ProfileConfig::default_x360();
        prof.rumble_strength_pct = 80;
        prof.dualsense_rumble_intensity_pct = 50;
        prof.rumble_invert_motors = true;
        let (slow, fast) =
            apply_rumble_profile_modifiers(200, 100, ControllerKind::DualSense, &prof, false);
        // slow_scaled = 200*0.8*0.5 = 80, fast_scaled = 100*0.8*0.5 = 40 -> invertidos: (40, 80).
        assert_eq!((slow, fast), (40, 80));
        assert_eq!(resolve_rumble_test_duration_ms(0), TEST_RUMBLE_DURATION_MS);
        assert_eq!(resolve_rumble_test_duration_ms(3), 3000);

        // Coordenadas de ratón absoluto y zona máxima.
        assert_eq!(compute_abs_mouse_coords(960, 471, 100), (0.5, 0.5));
        let (nx, ny) = compute_abs_mouse_coords(1440, 706, 50);
        assert!((nx - 1.0).abs() < 1e-4 && (ny - 1.0).abs() < 0.01);

        // Detección de actividad física e inyección OSC OR.
        let idle = ControllerState::default();
        assert!(!is_controller_active(&idle, 0));
        let moved = ControllerState {
            lx: 150,
            ..Default::default()
        };
        assert!(is_controller_active(&moved, 0));

        let mut st = ControllerState::default();
        apply_button_mask_or(
            &mut st,
            button_mask_bit(GamepadButton::Cross) | button_mask_bit(GamepadButton::L2Btn),
        );
        assert!(st.cross && st.l2_btn && st.l2 == 255);

        let (info, newer) = format_release_check_info("v1.0.2");
        assert!(newer && info.contains("v1.0.2") && info.contains(CURRENT_RUST_VERSION));
        let (_, same_newer) = format_release_check_info("v0.2.0");
        assert!(!same_newer);
    }

    #[test]
    fn coalescing_output_channel_keeps_latest_value_and_closes_cleanly() {
        let ch = CoalescingOutputChannel::new();

        // Varias publicaciones antes de que consuma el escritor deben coalescer al último valor.
        let fb1 = HapticFeedback {
            rumble_right_fast: 10,
            rumble_left_slow: 20,
            lightbar: RgbColor::new(1, 2, 3),
            flash_on: 0,
            flash_off: 0,
        };
        let fb2 = HapticFeedback {
            rumble_right_fast: 120,
            rumble_left_slow: 240,
            lightbar: RgbColor::new(255, 128, 0),
            flash_on: 0,
            flash_off: 0,
        };
        ch.publish(fb1, 4);
        ch.publish(fb2, 0);

        let delivered = Arc::new(Mutex::new(Vec::<(HapticFeedback, u8)>::new()));
        let delivered_bg = Arc::clone(&delivered);
        let state = Arc::clone(&ch.state);
        let stop = Arc::clone(&ch.stop);

        let worker = thread::spawn(move || {
            CoalescingOutputChannel::run_consumer_loop(state, stop, |fb, poll| {
                delivered_bg.lock().push((fb, poll));
            });
        });

        // Esperar hasta que el hilo consumidor recoja el valor coalescido.
        let deadline = Instant::now() + Duration::from_secs(2);
        while delivered.lock().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*delivered.lock(), vec![(fb2, 0)]);

        // Publicar feedback neutro final y cerrar: debe entregarse antes de salir limpiamente.
        let stop_fb = HapticFeedback {
            rumble_right_fast: 0,
            rumble_left_slow: 0,
            lightbar: fb2.lightbar,
            flash_on: 0,
            flash_off: 0,
        };
        ch.publish(stop_fb, 0);
        ch.close();
        worker.join().expect("el hilo consumidor debe terminar limpiamente al cerrar");

        assert_eq!(*delivered.lock(), vec![(fb2, 0), (stop_fb, 0)]);
    }

    fn build_test_engine(dir: &Path, settings: AppSettings) -> Arc<ApexEngine> {
        Arc::new(ApexEngine {
            stop_all: Arc::new(AtomicBool::new(false)),
            shutdown_done: AtomicBool::new(false),
            service_active: AtomicBool::new(true),
            profiles_dir: dir.join("profiles"),
            settings_path: dir.join("settings.toml"),
            auto_profiles_path: dir.join("auto_profiles.toml"),
            calibrations_path: dir.join("calibrations.toml"),
            log_path: dir.join("apexpad_rust.log"),
            settings: RwLock::new(settings),
            settings_save_lock: Mutex::new(()),
            settings_version: AtomicU64::new(1),
            profiles: RwLock::new(vec![ProfileConfig::default_x360()]),
            profile_version: AtomicU64::new(1),
            auto_profiles: RwLock::new(AutoProfileStore::default()),
            auto_profiles_version: AtomicU64::new(1),
            calibrations: RwLock::new(CalibrationStore::default()),
            calibrations_save_lock: Mutex::new(()),
            calibration_version: AtomicU64::new(1),
            active_foreground_app: RwLock::new(String::new()),
            vigem: RwLock::new(None),
            hidhide_available: AtomicBool::new(false),
            slots: RwLock::new(HashMap::new()),
            permanent_vpads: std::array::from_fn(|_| Mutex::new(None)),
            slot_paused: std::array::from_fn(|_| AtomicBool::new(false)),
            auto_slot_paused: std::array::from_fn(|_| AtomicBool::new(false)),
            slot_target_override: std::array::from_fn(|_| Mutex::new(None)),
            monitors_cache: Mutex::new(None),
            latest_release_info: RwLock::new(None),
            update_check_in_flight: AtomicBool::new(false),
            notif_tx: None,
            active_paths: Mutex::new(HashSet::new()),
            worker_handles: Mutex::new(Vec::new()),
            udp_server: Mutex::new(None),
            udp_active_flag: AtomicBool::new(false),
            osc_service: Mutex::new(None),
            logs: RwLock::new(VecDeque::with_capacity(MAX_LOG_ENTRIES)),
            log_file_lock: Mutex::new(()),
            last_status: RwLock::new(String::new()),
            started_at: Instant::now(),
        })
    }

    #[test]
    fn offline_mode_blocks_network_update_check_and_reports_status() {
        let dir = std::env::temp_dir().join(format!(
            "apexpad_offline_check_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut settings = AppSettings::default();
        assert!(settings.offline_mode);
        settings.offline_mode = true;

        let engine = build_test_engine(&dir, settings);

        // 1. Llamada directa a spawn_update_check no debe lanzar petición en vuelo ni red.
        engine.spawn_update_check(true);
        assert!(
            !engine.update_check_in_flight.load(Ordering::Acquire),
            "offline_mode no debe marcar update_check_in_flight"
        );
        assert_eq!(
            engine.latest_release_info.read().as_deref(),
            Some(OFFLINE_UPDATE_BLOCKED_MSG)
        );
        assert!(
            engine
                .logs
                .read()
                .iter()
                .any(|entry| entry.message == OFFLINE_UPDATE_BLOCKED_MSG && !entry.warning)
        );

        // 2. Solicitud IPC CheckUpdates debe responder inmediatamente con el estado offline sin red.
        let noop_exit: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let resp = engine.handle_ipc_request(IpcRequest::CheckUpdates, &noop_exit);
        match resp {
            IpcResponse::Ok { message } => assert_eq!(message, OFFLINE_UPDATE_BLOCKED_MSG),
            other => panic!("respuesta inesperada en CheckUpdates offline: {other:?}"),
        }
        assert!(!engine.update_check_in_flight.load(Ordering::Acquire));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_settings_cache_mirrors_offline_and_competitive_flags() {
        let defaults = AppSettings::default();
        let cached_default = WorkerSettingsCache::from_settings(&defaults);
        assert!(cached_default.offline_mode);
        assert!(cached_default.competitive_low_latency);
        assert_eq!(cached_default.flash_high_latency, defaults.flash_high_latency);
        assert_eq!(
            cached_default.flash_high_latency_ms,
            defaults.flash_high_latency_ms as f32
        );
        assert_eq!(cached_default.use_udp_smoothing, defaults.use_udp_smoothing);
        assert_eq!(
            cached_default.swipe_touchpad_switch_profile,
            defaults.swipe_touchpad_switch_profile
        );
        assert_eq!(cached_default.quick_charge, defaults.quick_charge);
        assert_eq!(cached_default.abs_mouse_monitor, defaults.abs_mouse_monitor);
        assert_eq!(
            cached_default.osc_interpreting_monitoring,
            defaults.osc_interpreting_monitoring
        );
        assert_eq!(cached_default.verbose_log, defaults.verbose_log);

        let custom = AppSettings {
            offline_mode: false,
            competitive_low_latency: false,
            verbose_log: true,
            quick_charge: true,
            abs_mouse_monitor: 2,
            ..AppSettings::default()
        };
        let cached_custom = WorkerSettingsCache::from_settings(&custom);
        assert!(!cached_custom.offline_mode);
        assert!(!cached_custom.competitive_low_latency);
        assert!(cached_custom.verbose_log);
        assert!(cached_custom.quick_charge);
        assert_eq!(cached_custom.abs_mouse_monitor, 2);
    }

    #[test]
    fn stick_center_calibrator_averages_64_samples_and_preserves_existing_bounds() {
        let mut calibrator = StickCenterCalibrator::default();
        let rest_sample = ControllerState {
            lx: 133,
            ly: 124,
            rx: 122,
            ry: 135,
            l2: 4,
            r2: 0,
            ..ControllerState::default()
        };

        // Sin iniciar captura, no debe emitir resultado.
        assert_eq!(calibrator.push(&rest_sample), None);

        calibrator.start();
        for _ in 0..(STICK_CENTER_CAL_SAMPLES - 1) {
            assert_eq!(calibrator.push(&rest_sample), None);
        }
        let measured = calibrator
            .push(&rest_sample)
            .expect("la muestra 64 debe completar la calibración de centro");
        assert!((measured.ls_center_x - 133.0).abs() < 1e-6);
        assert!((measured.ls_center_y - 124.0).abs() < 1e-6);
        assert!((measured.rs_center_x - 122.0).abs() < 1e-6);
        assert!((measured.rs_center_y - 135.0).abs() < 1e-6);
        // L2_rest=4 (>0) suma +1 de margen -> 5; R2_rest=0 se mantiene en 0.
        assert_eq!(measured.l2_rest_min, 5);
        assert_eq!(measured.r2_rest_min, 0);
        // Muestras posteriores tras completar ya no disparan.
        assert_eq!(calibrator.push(&rest_sample), None);

        // El margen de reposo de gatillos debe acotarse siempre a <= 64.
        calibrator.start();
        let high_rest = ControllerState {
            lx: 128,
            ly: 128,
            rx: 128,
            ry: 128,
            l2: 95,
            r2: 64,
            ..ControllerState::default()
        };
        let mut capped = None;
        for _ in 0..STICK_CENTER_CAL_SAMPLES {
            capped = calibrator.push(&high_rest);
        }
        let capped = capped.expect("debe completar segunda captura");
        assert_eq!(capped.l2_rest_min, STICK_CENTER_TRIGGER_REST_MAX);
        assert_eq!(capped.r2_rest_min, STICK_CENTER_TRIGGER_REST_MAX);

        // Aplicar centros medidos sobre una calibración previa con barrido 360° preserva min/max y overrides.
        let mut existing = ControllerCalibration {
            ls: StickCalibration {
                enabled: false,
                center_x: 128.0,
                center_y: 128.0,
                min_x: 11,
                max_x: 245,
                min_y: 9,
                max_y: 247,
                circularity_error_pct: 1.8,
            },
            rs: StickCalibration {
                enabled: false,
                center_x: 128.0,
                center_y: 128.0,
                min_x: 7,
                max_x: 249,
                min_y: 5,
                max_y: 251,
                circularity_error_pct: 2.2,
            },
            l2: TriggerCalibration {
                enabled: false,
                rest_min: 0,
                full_max: 238,
            },
            r2: TriggerCalibration {
                enabled: false,
                rest_min: 0,
                full_max: 242,
            },
            ..ControllerCalibration::default()
        };
        existing.set_button_debounce_override(GamepadButton::Triangle, Some(18));

        apply_center_measurement(&mut existing, measured);

        assert!(existing.ls.enabled && existing.rs.enabled);
        assert!(existing.l2.enabled && existing.r2.enabled);
        assert!((existing.ls.center_x - 133.0).abs() < 1e-6);
        assert!((existing.ls.center_y - 124.0).abs() < 1e-6);
        assert!((existing.rs.center_x - 122.0).abs() < 1e-6);
        assert!((existing.rs.center_y - 135.0).abs() < 1e-6);
        assert_eq!(
            (existing.ls.min_x, existing.ls.max_x, existing.ls.min_y, existing.ls.max_y),
            (11, 245, 9, 247)
        );
        assert_eq!(
            (existing.rs.min_x, existing.rs.max_x, existing.rs.min_y, existing.rs.max_y),
            (7, 249, 5, 251)
        );
        assert!((existing.ls.circularity_error_pct - 1.8).abs() < 1e-6);
        assert!((existing.rs.circularity_error_pct - 2.2).abs() < 1e-6);
        assert_eq!((existing.l2.rest_min, existing.l2.full_max), (5, 238));
        assert_eq!((existing.r2.rest_min, existing.r2.full_max), (0, 242));
        assert_eq!(existing.button_debounce_override(GamepadButton::Triangle), Some(18));
        assert_eq!(existing.ls.apply(133, 124), (128, 128));
        assert_eq!(existing.rs.apply(122, 135), (128, 128));
        assert_eq!(existing.l2.apply(4), 0);
        assert_eq!(existing.r2.apply(0), 0);
    }

    #[test]
    fn calibration_ipc_validates_mac_sanitizes_floats_persists_and_resets() {
        let dir = std::env::temp_dir().join(format!(
            "apexpad_cal_ipc_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let engine = build_test_engine(&dir, AppSettings::default());
        let noop_exit: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});

        // 1. CalibrateStickCenter en ranura vacía o fuera de rango responde Error.
        assert!(matches!(
            engine.handle_ipc_request(IpcRequest::CalibrateStickCenter { slot: 0 }, &noop_exit),
            IpcResponse::Error { .. }
        ));
        assert!(matches!(
            engine.handle_ipc_request(
                IpcRequest::CalibrateStickCenter { slot: MAX_SLOTS },
                &noop_exit
            ),
            IpcResponse::Error { .. }
        ));

        // Con mando activo en ranura 0, marca calibrate_stick_center_requested y responde Ok.
        let slot_ctrl = Arc::new(ControllerSlotControl {
            device_path: "mock://slot0".to_string(),
            kind: ControllerKind::DualShock4V2,
            mac: "AA:BB:CC:DD:EE:FF".to_string(),
            profile_name: RwLock::new("Default".to_string()),
            linked_profile: AtomicBool::new(false),
            custom_color: RwLock::new(None),
            preview_color: RwLock::new(None),
            feedback_dirty: AtomicBool::new(false),
            hidden_instance_id: Mutex::new(None),
            test_rumble_until_ms: AtomicU64::new(0),
            test_rumble_heavy: AtomicU8::new(0),
            test_rumble_light: AtomicU8::new(0),
            osc_injected_mask: AtomicU32::new(0),
            gyro_bias: RwLock::new([0.0; 3]),
            accel_bias: RwLock::new([0.0; 3]),
            imu_bias_version: AtomicU64::new(0),
            calibrate_gyro_requested: AtomicBool::new(false),
            calibrate_stick_center_requested: AtomicBool::new(false),
            disconnect_bt_on_exit: AtomicBool::new(false),
            snapshot: RwLock::new(ControllerSnapshot {
                slot: 0,
                kind: ControllerKind::DualShock4V2,
                mac: "AA:BB:CC:DD:EE:FF".to_string(),
                connection: ConnectionType::Usb,
                output_target: OutputTargetKind::Xbox360,
                battery: 100,
                charging: false,
                latency_ms: 1.0,
                poll_hz: 1000,
                hidhide_hidden: false,
                linked_profile: false,
                profile_name: "Default".to_string(),
                lightbar: RgbColor::new(8, 145, 178),
                lx: 128,
                ly: 128,
                rx: 128,
                ry: 128,
                l2: 0,
                r2: 0,
                raw_lx: 128,
                raw_ly: 128,
                raw_rx: 128,
                raw_ry: 128,
                raw_l2: 0,
                raw_r2: 0,
                gyro: [0, 0, 0],
                accel: [0, 0, 0],
                touch0_active: false,
                touch0_x: 0,
                touch0_y: 0,
                touch1_active: false,
                touch1_x: 0,
                touch1_y: 0,
                buttons_mask: 0,
            }),
            dsu_state: RwLock::new(DsuPadState::default()),
            stop: Arc::new(AtomicBool::new(false)),
        });
        engine.slots.write().insert(0, Arc::clone(&slot_ctrl));

        match engine.handle_ipc_request(IpcRequest::CalibrateStickCenter { slot: 0 }, &noop_exit) {
            IpcResponse::Ok { message } => {
                assert!(message.contains("64"), "mensaje esperado con 64 muestras: {message}");
            }
            other => panic!("respuesta inesperada en CalibrateStickCenter: {other:?}"),
        }
        assert!(slot_ctrl.calibrate_stick_center_requested.load(Ordering::Acquire));

        // 2. MACs inválidas se rechazan en guardado y reseteo sin alterar versión ni disco.
        for bad_mac in ["", "not-a-mac", "AA:BB:CC", "ZZ:11:22:33:44:55"] {
            assert!(matches!(
                engine.handle_ipc_request(
                    IpcRequest::SaveControllerCalibration {
                        mac: bad_mac.to_string(),
                        calibration: ControllerCalibration::default(),
                    },
                    &noop_exit,
                ),
                IpcResponse::Error { .. }
            ));
            assert!(matches!(
                engine.handle_ipc_request(
                    IpcRequest::ResetControllerCalibration {
                        mac: bad_mac.to_string(),
                    },
                    &noop_exit,
                ),
                IpcResponse::Error { .. }
            ));
        }
        assert_eq!(engine.calibration_version.load(Ordering::Acquire), 1);
        assert!(engine.snapshot().calibrations.is_empty());

        // 3. Guardado con MAC sin normalizar y flotantes hostiles sanea, persiste e incrementa versión.
        let mut hostile_cal = ControllerCalibration {
            ls: StickCalibration {
                enabled: true,
                center_x: f32::NAN,
                center_y: f32::INFINITY,
                min_x: 240,
                max_x: 20,
                min_y: 8,
                max_y: 248,
                circularity_error_pct: f32::NEG_INFINITY,
            },
            rs: StickCalibration {
                enabled: true,
                center_x: 126.5,
                center_y: 130.5,
                min_x: 10,
                max_x: 246,
                min_y: 12,
                max_y: 244,
                circularity_error_pct: 1.5,
            },
            l2: TriggerCalibration {
                enabled: true,
                rest_min: 240,
                full_max: 10,
            },
            r2: TriggerCalibration {
                enabled: true,
                rest_min: 2,
                full_max: 250,
            },
            ..ControllerCalibration::default()
        };
        hostile_cal.button_debounce_overrides.insert("a".to_string(), 250);
        hostile_cal.set_button_debounce_override(GamepadButton::Triangle, Some(0));

        assert!(matches!(
            engine.handle_ipc_request(
                IpcRequest::SaveControllerCalibration {
                    mac: "  aa-bb-cc-dd-ee-ff  ".to_string(),
                    calibration: hostile_cal,
                },
                &noop_exit,
            ),
            IpcResponse::Ok { .. }
        ));
        assert_eq!(engine.calibration_version.load(Ordering::Acquire), 2);

        let snap = engine.snapshot();
        let saved = snap
            .calibrations
            .get("AA:BB:CC:DD:EE:FF")
            .expect("la calibración debe publicarse en EngineSnapshot con MAC normalizada");
        assert!((saved.ls.center_x - 128.0).abs() < 1e-6);
        assert!((saved.ls.center_y - 128.0).abs() < 1e-6);
        assert!(saved.ls.circularity_error_pct.abs() < 1e-6);
        assert_eq!((saved.ls.min_x, saved.ls.max_x), (20, 240));
        assert_eq!((saved.l2.rest_min, saved.l2.full_max), (10, 240));
        assert_eq!(saved.button_debounce_override(GamepadButton::Cross), Some(200));
        assert_eq!(saved.button_debounce_override(GamepadButton::Triangle), Some(0));

        let loaded = load_calibrations(&engine.calibrations_path);
        assert_eq!(loaded.controllers.get("AA:BB:CC:DD:EE:FF"), Some(saved));

        // 4. commit_stick_center_calibration actualiza centros preservando límites y overrides previos.
        let (committed, new_ver) = engine
            .commit_stick_center_calibration(
                "AA:BB:CC:DD:EE:FF",
                StickCenterMeasurement {
                    ls_center_x: 133.0,
                    ls_center_y: 124.0,
                    rs_center_x: 122.0,
                    rs_center_y: 135.0,
                    l2_rest_min: 5,
                    r2_rest_min: 0,
                },
            )
            .expect("commit_stick_center_calibration debe persistir");
        assert_eq!(new_ver, 3);
        assert_eq!(engine.calibration_version.load(Ordering::Acquire), 3);
        assert!((committed.ls.center_x - 133.0).abs() < 1e-6);
        assert_eq!((committed.ls.min_x, committed.ls.max_x), (20, 240));
        assert_eq!((committed.l2.rest_min, committed.l2.full_max), (5, 240));
        assert_eq!(committed.button_debounce_override(GamepadButton::Cross), Some(200));

        // 5. ResetControllerCalibration con otro formato de MAC elimina entrada en RAM y disco.
        assert!(matches!(
            engine.handle_ipc_request(
                IpcRequest::ResetControllerCalibration {
                    mac: "aabbccddeeff".to_string(),
                },
                &noop_exit,
            ),
            IpcResponse::Ok { .. }
        ));
        assert_eq!(engine.calibration_version.load(Ordering::Acquire), 4);
        assert!(engine.snapshot().calibrations.is_empty());
        assert!(load_calibrations(&engine.calibrations_path).controllers.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
