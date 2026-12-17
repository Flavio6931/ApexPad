//! Bandeja del sistema nativa Win32 para el proceso motor sin cargar librerías GPU ni UI:
//! menú contextual completo, actualización periódica de tooltip e icono dinámico y notificaciones nativas.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use apexpad_core::ipc::{EngineSnapshot, IpcRequest};
use apexpad_core::state::ConnectionType;
use apexpad_win::pipe::send_ipc_request;
use apexpad_win::win_ext::{disconnect_bluetooth_device, windows_system_dir};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{BOOL, HWND};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, HICON, KillTimer, MSG, PostThreadMessageW, SetTimer,
    TranslateMessage, WM_QUIT, WM_TIMER,
};

use crate::engine::ApexEngine;
use crate::icon::load_tray_icon_for_choice;

const TRAY_REFRESH_INTERVAL_MS: u32 = 1500;
const FALLBACK_NOTIFICATION_UID: u32 = 0x4150_4558;
const FALLBACK_NOTIFICATION_TTL: Duration = Duration::from_secs(5);
const MAX_NOTIFICATIONS_PER_TICK: usize = 8;
const MAX_TOOLTIP_CHARS: usize = 120;

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIF_TIP: u32 = 0x0000_0004;
const NIF_INFO: u32 = 0x0000_0010;
const NIIF_INFO: u32 = 0x0000_0001;
const NIIF_WARNING: u32 = 0x0000_0002;

/// Notificación nativa de sistema despachada desde el motor hacia la bandeja de Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayNotification {
    pub title: String,
    pub body: String,
    pub is_warning: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WinGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// Layout binario exacto de `NOTIFYICONDATAW` en Windows (`976` bytes en x64/ARM64, `956` en x86).
#[cfg_attr(target_arch = "x86", repr(C, packed(1)))]
#[cfg_attr(not(target_arch = "x86"), repr(C))]
#[derive(Clone, Copy)]
struct NotifyIconDataW {
    cb_size: u32,
    hwnd: HWND,
    uid: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: HICON,
    sz_tip: [u16; 128],
    dw_state: u32,
    dw_state_mask: u32,
    sz_info: [u16; 256],
    timeout_or_version: u32,
    sz_info_title: [u16; 64],
    dw_info_flags: u32,
    guid_item: WinGuid,
    h_balloon_icon: HICON,
}

impl Default for NotifyIconDataW {
    fn default() -> Self {
        Self {
            cb_size: std::mem::size_of::<Self>() as u32,
            hwnd: std::ptr::null_mut(),
            uid: 0,
            u_flags: 0,
            u_callback_message: 0,
            h_icon: std::ptr::null_mut(),
            sz_tip: [0; 128],
            dw_state: 0,
            dw_state_mask: 0,
            sz_info: [0; 256],
            timeout_or_version: 0,
            sz_info_title: [0; 64],
            dw_info_flags: 0,
            guid_item: WinGuid {
                data1: 0,
                data2: 0,
                data3: 0,
                data4: [0; 8],
            },
            h_balloon_icon: std::ptr::null_mut(),
        }
    }
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn Shell_NotifyIconW(dw_message: u32, lp_data: *const NotifyIconDataW) -> BOOL;
}

/// Guardia RAII para el temporizador periódico de hilo Win32 (`SetTimer` / `KillTimer`).
struct ThreadTimerGuard(usize);

impl ThreadTimerGuard {
    fn start(interval_ms: u32) -> Self {
        let id = unsafe { SetTimer(std::ptr::null_mut(), 0, interval_ms, None) };
        Self(id)
    }

    #[inline]
    fn id(&self) -> usize {
        self.0
    }
}

impl Drop for ThreadTimerGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                KillTimer(std::ptr::null_mut(), self.0);
            }
        }
    }
}

/// Despachador RAII de globos/toasts nativos Win32 usando `Shell_NotifyIconW` (`NIF_INFO`).
/// Reutiliza el icono activo de `tray-icon` mediante `NIM_MODIFY` y dispone de fallback temporal auto-limpiado.
struct WinTrayNotifier {
    hwnd: HWND,
    discovered_uid: Option<u32>,
    fallback_active: bool,
    fallback_expires_at: Option<Instant>,
}

impl WinTrayNotifier {
    fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            discovered_uid: None,
            fallback_active: false,
            fallback_expires_at: None,
        }
    }

    fn show(&mut self, notif: &TrayNotification) -> bool {
        if self.hwnd.is_null() {
            return false;
        }
        let info_flags = if notif.is_warning {
            NIIF_WARNING
        } else {
            NIIF_INFO
        };

        // 1. Ruta principal: modificar el icono existente de `tray-icon` sin duplicar iconos en la bandeja.
        if let Some(uid) = self.discovered_uid {
            if self.modify_existing_balloon(uid, &notif.title, &notif.body, info_flags) {
                return true;
            }
            self.discovered_uid = None;
        }

        // `tray-icon 0.28` asigna `internal_id` secuencial desde 1/2 en su contador interno.
        for candidate in [2u32, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16] {
            if self.modify_existing_balloon(candidate, &notif.title, &notif.body, info_flags) {
                self.discovered_uid = Some(candidate);
                self.clear_fallback();
                return true;
            }
        }

        // 2. Fallback seguro: icono temporal en el mismo HWND que se destruye automáticamente tras 5 s y en Drop.
        let mut nid = NotifyIconDataW {
            hwnd: self.hwnd,
            uid: FALLBACK_NOTIFICATION_UID,
            u_flags: NIF_INFO | NIF_TIP,
            sz_tip: encode_utf16_fixed::<128>("ApexPad"),
            sz_info: encode_utf16_fixed::<256>(&notif.body),
            sz_info_title: encode_utf16_fixed::<64>(&notif.title),
            timeout_or_version: 5000,
            dw_info_flags: info_flags,
            ..NotifyIconDataW::default()
        };
        let msg = if self.fallback_active {
            NIM_MODIFY
        } else {
            NIM_ADD
        };
        let ok = unsafe { Shell_NotifyIconW(msg, &nid) != 0 };
        if !ok && self.fallback_active {
            nid.u_flags = NIF_INFO | NIF_TIP;
            if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 } {
                self.fallback_active = true;
                self.fallback_expires_at = Some(Instant::now() + FALLBACK_NOTIFICATION_TTL);
                return true;
            }
            return false;
        }
        if ok {
            self.fallback_active = true;
            self.fallback_expires_at = Some(Instant::now() + FALLBACK_NOTIFICATION_TTL);
        }
        ok
    }

    fn modify_existing_balloon(
        &self,
        uid: u32,
        title: &str,
        body: &str,
        info_flags: u32,
    ) -> bool {
        let nid = NotifyIconDataW {
            hwnd: self.hwnd,
            uid,
            u_flags: NIF_INFO,
            sz_info: encode_utf16_fixed::<256>(body),
            sz_info_title: encode_utf16_fixed::<64>(title),
            timeout_or_version: 5000,
            dw_info_flags: info_flags,
            ..NotifyIconDataW::default()
        };
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) != 0 }
    }

    fn poll_cleanup(&mut self) {
        if self.fallback_active
            && self
                .fallback_expires_at
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.clear_fallback();
        }
    }

    fn clear_fallback(&mut self) {
        if !self.fallback_active || self.hwnd.is_null() {
            self.fallback_active = false;
            self.fallback_expires_at = None;
            return;
        }
        let nid = NotifyIconDataW {
            hwnd: self.hwnd,
            uid: FALLBACK_NOTIFICATION_UID,
            ..NotifyIconDataW::default()
        };
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.fallback_active = false;
        self.fallback_expires_at = None;
    }
}

impl Drop for WinTrayNotifier {
    fn drop(&mut self) {
        self.clear_fallback();
    }
}

/// Codifica `text` en un buffer UTF-16 fijo terminado en `NUL`, sin partir pares sustitutos.
fn encode_utf16_fixed<const N: usize>(text: &str) -> [u16; N] {
    let mut out = [0u16; N];
    if N <= 1 {
        return out;
    }
    let max_units = N - 1;
    let mut pos = 0usize;
    let mut tmp = [0u16; 2];
    for ch in text.chars() {
        let encoded = ch.encode_utf16(&mut tmp);
        if pos + encoded.len() > max_units {
            break;
        }
        out[pos..pos + encoded.len()].copy_from_slice(encoded);
        pos += encoded.len();
    }
    out
}

/// Determina si una notificación debe mostrarse según `settings.notifications_mode` (`0`=Ninguno, `1`=Solo avisos, `2`=Todo).
pub fn should_show_notification(notifications_mode: u8, is_warning: bool) -> bool {
    match notifications_mode {
        0 => false,
        1 => is_warning,
        _ => true,
    }
}

fn is_english_setting(lang: &str) -> bool {
    let norm = lang.trim().to_ascii_lowercase();
    norm == "en" || norm == "english" || norm.starts_with("en-") || norm.starts_with("en_")
}

/// Construye el tooltip en vivo de la bandeja reflejando estado del servicio y batería de mandos conectados.
pub fn format_tray_tooltip(snap: &EngineSnapshot) -> String {
    let en = is_english_setting(&snap.settings.language);
    if !snap.service_active {
        return if en {
            "ApexPad — Service stopped".to_string()
        } else {
            "ApexPad — Servicio detenido".to_string()
        };
    }

    if snap.controllers.is_empty() {
        return if en {
            "ApexPad — No controllers connected".to_string()
        } else {
            "ApexPad — Sin mandos conectados".to_string()
        };
    }

    let mut parts = Vec::with_capacity(snap.controllers.len());
    for ctrl in &snap.controllers {
        let pct = ctrl.battery.min(100);
        let pad_word = if en { "Controller" } else { "Mando" };
        let segment = if ctrl.charging {
            let chg = if en { "charging" } else { "cargando" };
            format!(
                "{pad_word} {}: {} ({pct}%, {chg})",
                ctrl.slot + 1,
                ctrl.kind.display_name()
            )
        } else {
            format!(
                "{pad_word} {}: {} ({pct}%)",
                ctrl.slot + 1,
                ctrl.kind.display_name()
            )
        };
        parts.push(segment);
    }

    let joined = format!("ApexPad — {}", parts.join(" | "));
    if joined.chars().count() <= MAX_TOOLTIP_CHARS {
        joined
    } else {
        let mut truncated: String = joined.chars().take(MAX_TOOLTIP_CHARS - 1).collect();
        truncated.push('…');
        truncated
    }
}

/// Clave de caché para detectar cambios reales en icono de bandeja sin recrear HICON innecesariamente.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TrayIconStateKey {
    icon_choice: u8,
    battery_pct: Option<u8>,
    charging: bool,
}

impl TrayIconStateKey {
    fn from_snapshot(snap: &EngineSnapshot) -> Self {
        let choice = snap.settings.icon_choice;
        if choice == 4 {
            let (battery_pct, charging) = if snap.service_active {
                snap.controllers
                    .first()
                    .map(|c| (Some(c.battery.min(100)), c.charging))
                    .unwrap_or((None, false))
            } else {
                (None, false)
            };
            Self {
                icon_choice: choice,
                battery_pct,
                charging,
            }
        } else {
            Self {
                icon_choice: choice,
                battery_pct: None,
                charging: false,
            }
        }
    }
}

fn build_tray_icon(key: TrayIconStateKey) -> Option<Icon> {
    let decoded = load_tray_icon_for_choice(key.icon_choice, key.battery_pct, key.charging)?;
    Icon::from_rgba(decoded.rgba, decoded.width, decoded.height).ok()
}

/// Abre la carpeta de perfiles en el Explorador de Windows validando que sea absoluta y existente.
fn open_profiles_folder(profiles_dir: &str) {
    let dir = Path::new(profiles_dir);
    if dir.is_absolute() && dir.is_dir() {
        let explorer = windows_system_dir().join("explorer.exe");
        let _ = Command::new(explorer).arg(dir).spawn();
    }
}

/// Guardia RAII para restablecer un `AtomicBool` al salir de un hilo auxiliar (incluso ante pánico).
struct AtomicFlagResetGuard(Arc<AtomicBool>);

impl Drop for AtomicFlagResetGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Alterna el estado activo/detenido del servicio vía IPC en un hilo efímero para no bloquear la bandeja.
fn spawn_toggle_service(currently_active: bool, in_flight: Arc<AtomicBool>) {
    if in_flight
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let guard_flag = Arc::clone(&in_flight);
    if std::thread::Builder::new()
        .name("apexpad-tray-toggle".into())
        .spawn(move || {
            let _reset = AtomicFlagResetGuard(guard_flag);
            let _ = send_ipc_request(&IpcRequest::SetServiceActive {
                active: !currently_active,
            });
        })
        .is_err()
    {
        in_flight.store(false, Ordering::SeqCst);
    }
}

/// Desconecta los mandos Bluetooth conectados en un hilo auxiliar para mantener fluida la cola Win32.
fn spawn_disconnect_bluetooth_controllers(macs: Vec<String>, in_flight: Arc<AtomicBool>) {
    if macs.is_empty() {
        return;
    }
    if in_flight
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let guard_flag = Arc::clone(&in_flight);
    if std::thread::Builder::new()
        .name("apexpad-tray-bt-disc".into())
        .spawn(move || {
            let _reset = AtomicFlagResetGuard(guard_flag);
            for mac in macs {
                let _ = disconnect_bluetooth_device(&mac);
            }
        })
        .is_err()
    {
        in_flight.store(false, Ordering::SeqCst);
    }
}

struct TrayMenuItems {
    open: MenuItem,
    toggle_service: MenuItem,
    rumble: MenuItem,
    disconnect_bt: MenuItem,
    open_profiles: MenuItem,
    exit: MenuItem,
}

impl TrayMenuItems {
    fn sync_labels(&self, service_active: bool, en: bool) {
        if en {
            self.open.set_text("Open ApexPad");
            self.toggle_service.set_text(if service_active {
                "Stop Service"
            } else {
                "Start Service"
            });
            self.rumble.set_text("Test Rumble (Controller #1)");
            self.disconnect_bt.set_text("Disconnect BT (Controllers)");
            self.open_profiles.set_text("Open Profiles Folder");
            self.exit.set_text("Exit");
        } else {
            self.open.set_text("Abrir ApexPad");
            self.toggle_service.set_text(if service_active {
                "Detener servicio"
            } else {
                "Iniciar servicio"
            });
            self.rumble.set_text("Probar vibración (Mando #1)");
            self.disconnect_bt.set_text("Desconectar BT (Mandos)");
            self.open_profiles.set_text("Abrir carpeta de perfiles");
            self.exit.set_text("Salir");
        }
    }
}

fn drain_notifications(
    notif_rx: &Receiver<TrayNotification>,
    notifications_mode: u8,
    notifier: &mut WinTrayNotifier,
) {
    for _ in 0..MAX_NOTIFICATIONS_PER_TICK {
        let Ok(notif) = notif_rx.try_recv() else {
            break;
        };
        if should_show_notification(notifications_mode, notif.is_warning) {
            let _ = notifier.show(&notif);
        }
    }
}

fn refresh_tray_visuals(
    tray: &TrayIcon,
    menu_items: &TrayMenuItems,
    snap: &EngineSnapshot,
    last_tooltip: &mut String,
    last_icon_key: &mut TrayIconStateKey,
    last_menu_state: &mut (bool, bool),
) {
    let tooltip = format_tray_tooltip(snap);
    if tooltip != *last_tooltip {
        let _ = tray.set_tooltip(Some(&tooltip));
        *last_tooltip = tooltip;
    }

    let icon_key = TrayIconStateKey::from_snapshot(snap);
    if icon_key != *last_icon_key {
        if let Some(icon) = build_tray_icon(icon_key) {
            let _ = tray.set_icon(Some(icon));
        }
        *last_icon_key = icon_key;
    }

    let en = is_english_setting(&snap.settings.language);
    let menu_state = (snap.service_active, en);
    if menu_state != *last_menu_state {
        menu_items.sync_labels(snap.service_active, en);
        *last_menu_state = menu_state;
    }
}

/// Lanza el proceso hijo de interfaz gráfica (`apexpad.exe --ui`) bajo demanda.
pub fn spawn_ui_process() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe).arg("--ui").spawn();
    }
}

/// Ejecuta el bucle de mensajes de la bandeja del sistema hasta recibir orden de salida.
#[allow(dead_code)]
pub fn run_tray_loop(engine: Arc<ApexEngine>, stop_all: Arc<AtomicBool>, main_thread_id: u32) {
    let (_tx, rx) = mpsc::channel();
    run_tray_loop_with_notifications(engine, stop_all, main_thread_id, rx);
}

/// Ejecuta el bucle de mensajes de la bandeja con menú contextual completo, actualización periódica
/// cada ~1,5 s (tooltip + icono dinámico) y canal de notificaciones nativas Win32.
pub fn run_tray_loop_with_notifications(
    engine: Arc<ApexEngine>,
    stop_all: Arc<AtomicBool>,
    main_thread_id: u32,
    notif_rx: Receiver<TrayNotification>,
) {
    let initial_snap = engine.snapshot();
    let initial_en = is_english_setting(&initial_snap.settings.language);

    let menu = Menu::new();
    let item_open = MenuItem::new("Abrir ApexPad", true, None);
    let item_toggle_service = MenuItem::new("Iniciar / Detener servicio", true, None);
    let item_rumble = MenuItem::new("Probar vibración (Mando #1)", true, None);
    let item_disconnect_bt = MenuItem::new("Desconectar BT (Mandos)", true, None);
    let item_open_profiles = MenuItem::new("Abrir carpeta de perfiles", true, None);
    let item_exit = MenuItem::new("Salir", true, None);

    let _ = menu.append(&item_open);
    let _ = menu.append(&item_toggle_service);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_rumble);
    let _ = menu.append(&item_disconnect_bt);
    let _ = menu.append(&item_open_profiles);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_exit);

    let open_id = item_open.id().clone();
    let toggle_id = item_toggle_service.id().clone();
    let rumble_id = item_rumble.id().clone();
    let disconnect_bt_id = item_disconnect_bt.id().clone();
    let open_profiles_id = item_open_profiles.id().clone();
    let exit_id = item_exit.id().clone();

    let menu_items = TrayMenuItems {
        open: item_open,
        toggle_service: item_toggle_service,
        rumble: item_rumble,
        disconnect_bt: item_disconnect_bt,
        open_profiles: item_open_profiles,
        exit: item_exit,
    };
    menu_items.sync_labels(initial_snap.service_active, initial_en);

    let mut last_tooltip = format_tray_tooltip(&initial_snap);
    let mut last_icon_key = TrayIconStateKey::from_snapshot(&initial_snap);
    let mut last_menu_state = (initial_snap.service_active, initial_en);

    let mut builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(&last_tooltip);

    if let Some(icon) = build_tray_icon(last_icon_key) {
        builder = builder.with_icon(icon);
    }

    let tray = match builder.build() {
        Ok(t) => t,
        Err(_) => {
            // Fallback seguro si no hubiera bandeja disponible (ej. sesión sin Explorer).
            while !stop_all.load(Ordering::Relaxed) {
                while notif_rx.try_recv().is_ok() {}
                std::thread::sleep(Duration::from_millis(200));
            }
            return;
        }
    };

    let tray_hwnd: HWND = tray.window_handle();
    let mut notifier = WinTrayNotifier::new(tray_hwnd);
    let refresh_timer = ThreadTimerGuard::start(TRAY_REFRESH_INTERVAL_MS);
    let toggle_in_flight = Arc::new(AtomicBool::new(false));
    let bt_disc_in_flight = Arc::new(AtomicBool::new(false));

    let tray_rx = TrayIconEvent::receiver();
    let menu_rx = MenuEvent::receiver();

    let mut cached_notifications_mode = initial_snap.settings.notifications_mode;
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    loop {
        while let Ok(ev) = tray_rx.try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                spawn_ui_process();
            }
        }

        while let Ok(ev) = menu_rx.try_recv() {
            if ev.id == open_id {
                spawn_ui_process();
            } else if ev.id == toggle_id {
                let active = engine.snapshot().service_active;
                spawn_toggle_service(active, Arc::clone(&toggle_in_flight));
            } else if ev.id == rumble_id {
                let _ = engine.trigger_test_rumble(0);
            } else if ev.id == disconnect_bt_id {
                let macs: Vec<String> = engine
                    .snapshot()
                    .controllers
                    .into_iter()
                    .filter(|c| c.connection == ConnectionType::Bluetooth && !c.mac.is_empty())
                    .map(|c| c.mac)
                    .collect();
                spawn_disconnect_bluetooth_controllers(macs, Arc::clone(&bt_disc_in_flight));
            } else if ev.id == open_profiles_id {
                let dir = engine.snapshot().profiles_dir;
                open_profiles_folder(&dir);
            } else if ev.id == exit_id {
                engine.shutdown();
                unsafe {
                    PostThreadMessageW(main_thread_id, WM_QUIT, 0, 0);
                }
            }
        }

        drain_notifications(&notif_rx, cached_notifications_mode, &mut notifier);

        if stop_all.load(Ordering::Relaxed) {
            break;
        }

        let res = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if res <= 0 {
            break;
        }

        if msg.message == WM_TIMER
            && msg.hwnd.is_null()
            && refresh_timer.id() != 0
            && msg.wParam == refresh_timer.id()
        {
            let snap = engine.snapshot();
            cached_notifications_mode = snap.settings.notifications_mode;
            refresh_tray_visuals(
                &tray,
                &menu_items,
                &snap,
                &mut last_tooltip,
                &mut last_icon_key,
                &mut last_menu_state,
            );
            drain_notifications(&notif_rx, cached_notifications_mode, &mut notifier);
            notifier.poll_cleanup();
            continue;
        }

        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apexpad_core::ipc::ControllerSnapshot;
    use apexpad_core::state::ControllerKind;

    fn sample_snapshot(service_active: bool, controllers: Vec<ControllerSnapshot>) -> EngineSnapshot {
        let val = serde_json::json!({
            "service_active": service_active,
            "vigem_connected": true,
            "hidhide_available": false,
            "settings": serde_json::json!({}),
            "engine_pid": 1234,
            "engine_ram_mb": 3.5,
            "profiles_dir": "",
            "log_path": "",
            "controllers": controllers,
            "profiles": [],
            "logs": [],
            "last_status": ""
        });
        serde_json::from_value(val).expect("deserialize EngineSnapshot for tray test")
    }

    fn sample_controller(
        slot: usize,
        kind: ControllerKind,
        battery: u8,
        charging: bool,
    ) -> ControllerSnapshot {
        let val = serde_json::json!({
            "slot": slot,
            "kind": kind,
            "mac": "AA:BB:CC:DD:EE:FF",
            "connection": "Bluetooth",
            "output_target": "Xbox360",
            "battery": battery,
            "charging": charging,
            "latency_ms": 1.2,
            "poll_hz": 1000,
            "hidhide_hidden": false,
            "linked_profile": false,
            "profile_name": "Default",
            "lightbar": { "r": 0, "g": 0, "b": 255 },
            "lx": 128,
            "ly": 128,
            "rx": 128,
            "ry": 128,
            "l2": 0,
            "r2": 0
        });
        serde_json::from_value(val).expect("deserialize ControllerSnapshot for tray test")
    }

    #[test]
    fn notify_icon_data_w_matches_win32_abi_size() {
        #[cfg(target_arch = "x86")]
        assert_eq!(std::mem::size_of::<NotifyIconDataW>(), 956);
        #[cfg(not(target_arch = "x86"))]
        assert_eq!(std::mem::size_of::<NotifyIconDataW>(), 976);
    }

    #[test]
    fn notification_mode_filters_info_and_warnings() {
        assert!(!should_show_notification(0, false));
        assert!(!should_show_notification(0, true));

        assert!(!should_show_notification(1, false));
        assert!(should_show_notification(1, true));

        assert!(should_show_notification(2, false));
        assert!(should_show_notification(2, true));
    }

    #[test]
    fn encode_utf16_fixed_truncates_safely_with_nul_terminator() {
        let buf = encode_utf16_fixed::<6>("Hola mundo");
        assert_eq!(buf[5], 0);
        let decoded = String::from_utf16_lossy(&buf[..5]);
        assert_eq!(decoded, "Hola ");

        // Par sustituto UTF-16 (emoji de 2 unidades) no debe partirse en el límite.
        let emoji_buf = encode_utf16_fixed::<3>("A🎮");
        assert_eq!(emoji_buf[0], b'A' as u16);
        assert_eq!(emoji_buf[1], 0);
        assert_eq!(emoji_buf[2], 0);
    }

    #[test]
    fn tray_tooltip_reflects_service_and_controller_battery_state() {
        let stopped = sample_snapshot(false, Vec::new());
        assert_eq!(format_tray_tooltip(&stopped), "ApexPad — Servicio detenido");

        let empty = sample_snapshot(true, Vec::new());
        assert_eq!(format_tray_tooltip(&empty), "ApexPad — Sin mandos conectados");

        let one = sample_snapshot(
            true,
            vec![sample_controller(0, ControllerKind::DualShock4V2, 100, false)],
        );
        assert_eq!(
            format_tray_tooltip(&one),
            "ApexPad — Mando 1: DS4 v.2 (100%)"
        );

        let mut en_snap = sample_snapshot(
            true,
            vec![sample_controller(0, ControllerKind::DualSense, 65, true)],
        );
        en_snap.settings.language = "english".to_string();
        assert_eq!(
            format_tray_tooltip(&en_snap),
            "ApexPad — Controller 1: DualSense (65%, charging)"
        );
    }
}
