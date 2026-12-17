//! Interfaz clásica 1:1 de ApexPad en Rust (`apexpad.exe --ui`) replicando `MainWindow.xaml` y `DarkTheme.xaml`.
//! Al cerrarse o minimizarse a bandeja el proceso finaliza devolviendo el 100% de RAM/VRAM a Windows.

use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use apexpad_core::calibration::normalize_calibration_mac;
use apexpad_core::ipc::{ControllerSnapshot, EngineSnapshot, IpcRequest, IpcResponse, OutputSlotSnapshot};
use apexpad_core::profile::{ProfileConfig, canonical_profile_stem, is_default_profile_name};
use apexpad_core::state::{ConnectionType, OutputTargetKind, RgbColor};
use apexpad_core::xml_import::import_ds4windows_xml_file;
use apexpad_win::pipe::send_ipc_request;
use apexpad_win::sys::SingleInstanceGuard;
use apexpad_win::win_ext::{is_windows_light_theme, windows_system_dir};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke, TextStyle, Vec2};
use windows_sys::Win32::Foundation::{
    BOOL, CloseHandle, ERROR_INSUFFICIENT_BUFFER, FALSE, GetLastError, HANDLE, HWND, LPARAM, TRUE,
};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    SW_RESTORE, SetForegroundWindow, ShowWindow,
};

use crate::i18n::{UiLang, tr};
use crate::icon::{UiIconAtlas, load_embedded_icon};
use crate::ui_auto_profiles::{
    AutoProfilesAction, AutoProfilesUiState, render_auto_profiles_modals,
    render_auto_profiles_tab_1to1,
};
use crate::ui_profile_editor::{EditorAction, ProfileEditorState, render_profile_editor_1to1};
use crate::ui_settings::{SettingsAction, SettingsDraft, render_settings_tab_1to1};
use crate::ui_widgets::{
    ACCENT_CYAN, BAT_GREEN, BAT_RED, BG_DARK, BORDER_DARK, INPUT_BG, SCROLL_TRACK_BG,
    SECONDARY_BLUE, UiPalette, cyan_link_button, draw_battery_meter, draw_fixed_cell,
    draw_png_icon, draw_wpf_button, draw_wpf_split_button, flat_toolbar_button,
    install_windows_segoe_ui_font, pick_open_profile_dialog, pick_save_log_dialog,
    pick_save_toml_dialog,
};

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const MAX_PROFILE_IMPORT_BYTES: u64 = 1024 * 1024;
const MAX_WIN_TITLE_UTF16: usize = 256;
const MAX_EXE_PATH_UTF16: usize = 32768;
const MAIN_WINDOW_SIZE: [f32; 2] = [782.0, 550.0];
const MIN_WINDOW_SIZE: [f32; 2] = [720.0, 480.0];
const EDITOR_WINDOW_SIZE: [f32; 2] = [1000.0, 650.0];

/// Arranca la ventana clásica de ApexPad (o enfoca la existente si ya está abierta).
pub fn run_ui_window() {
    let Some(guard) = SingleInstanceGuard::acquire("Local\\ApexPad_Rust_UI_7c49e8a1") else {
        return;
    };
    if guard.already_running() {
        focus_existing_ui_window();
        return;
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("ApexPad")
        .with_inner_size(MAIN_WINDOW_SIZE)
        .with_min_inner_size(MIN_WINDOW_SIZE);

    if let Some(decoded) = load_embedded_icon(32) {
        viewport = viewport.with_icon(egui::IconData {
            rgba: decoded.rgba,
            width: decoded.width,
            height: decoded.height,
        });
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let _ = eframe::run_native(
        "ApexPad",
        options,
        Box::new(|cc| {
            install_windows_segoe_ui_font(&cc.egui_ctx);
            apply_apexpad_theme(&cc.egui_ctx, false);
            let icons = UiIconAtlas::load(&cc.egui_ctx);
            Ok(Box::new(ApexClassicUi::new(icons)))
        }),
    );
}

/// Guardia RAII para handles de proceso Win32 abiertos temporalmente al inspeccionar ventanas.
struct OwnedProcessHandle(HANDLE);

impl Drop for OwnedProcessHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

fn query_hwnd_title(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let cap = (len as usize).min(MAX_WIN_TITLE_UTF16);
    let mut buf = vec![0u16; cap + 1];
    let copied = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if copied <= 0 {
        return String::new();
    }
    let count = (copied as usize).min(cap);
    String::from_utf16_lossy(&buf[..count])
}

fn query_process_exe_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    if raw.is_null() {
        return None;
    }
    let handle = OwnedProcessHandle(raw);

    let mut buf_len = 512usize;
    loop {
        let mut buf = vec![0u16; buf_len];
        let mut out_len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                handle.0,
                PROCESS_NAME_WIN32,
                buf.as_mut_ptr(),
                &mut out_len,
            ) != 0
        };
        if ok {
            let actual = (out_len as usize).min(buf.len());
            if actual == 0 {
                return None;
            }
            return Some(String::from_utf16_lossy(&buf[..actual]));
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_INSUFFICIENT_BUFFER && buf_len < MAX_EXE_PATH_UTF16 {
            buf_len = (buf_len * 2).min(MAX_EXE_PATH_UTF16);
            continue;
        }
        return None;
    }
}

fn normalize_exe_path(path: &str) -> String {
    let stripped = path
        .trim()
        .strip_prefix(r"\\?\")
        .or_else(|| path.trim().strip_prefix(r"\??\"))
        .unwrap_or(path.trim());
    stripped.replace('/', "\\")
}

/// Comprueba si la ruta del proceso propietario corresponde a la UI Rust (`ApexPad-Rust` / mismo ejecutable)
/// y nunca a la versión C# WPF (`ApexPad.exe`) u otra ventana ajena con el mismo título.
fn is_matching_rust_ui_executable(candidate_path: &str, current_exe: Option<&str>) -> bool {
    let norm_cand = normalize_exe_path(candidate_path);
    if norm_cand.is_empty() {
        return false;
    }
    let cand_stem = Path::new(&norm_cand)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    if let Some(cur) = current_exe {
        let norm_cur = normalize_exe_path(cur);
        if !norm_cur.is_empty() && norm_cand.eq_ignore_ascii_case(&norm_cur) {
            return true;
        }
        return cand_stem.eq_ignore_ascii_case("ApexPad-Rust");
    }

    cand_stem.eq_ignore_ascii_case("ApexPad-Rust") || cand_stem.eq_ignore_ascii_case("apexpad")
}

/// Localiza el `HWND` principal de este mismo proceso filtrando estrictamente por `GetCurrentProcessId()`.
fn find_own_main_hwnd() -> HWND {
    struct SearchState {
        target_pid: u32,
        visible_match: HWND,
        fallback_match: HWND,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if hwnd.is_null() || lparam == 0 {
            return TRUE;
        }
        let mut keep_going = TRUE;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let state = unsafe { &mut *(lparam as *mut SearchState) };
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
            }
            if pid != state.target_pid {
                return;
            }
            if query_hwnd_title(hwnd) != "ApexPad" {
                return;
            }
            if unsafe { IsWindowVisible(hwnd) } != 0 {
                state.visible_match = hwnd;
                keep_going = FALSE;
            } else if state.fallback_match.is_null() {
                state.fallback_match = hwnd;
            }
        }));
        keep_going
    }

    let mut state = SearchState {
        target_pid: unsafe { GetCurrentProcessId() },
        visible_match: std::ptr::null_mut(),
        fallback_match: std::ptr::null_mut(),
    };
    unsafe {
        EnumWindows(Some(enum_proc), (&mut state as *mut SearchState) as LPARAM);
    }
    if !state.visible_match.is_null() {
        state.visible_match
    } else {
        state.fallback_match
    }
}

/// Enfoca únicamente una ventana existente de ApexPad Rust (verificando ejecutable del PID propietario).
fn focus_existing_ui_window() {
    struct FocusSearch {
        self_pid: u32,
        current_exe: Option<String>,
        found: HWND,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if hwnd.is_null() || lparam == 0 {
            return TRUE;
        }
        let mut keep_going = TRUE;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let state = unsafe { &mut *(lparam as *mut FocusSearch) };
            if unsafe { IsWindowVisible(hwnd) } == 0 {
                return;
            }
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
            }
            if pid == 0 || pid == state.self_pid {
                return;
            }
            if query_hwnd_title(hwnd) != "ApexPad" {
                return;
            }
            let Some(exe_path) = query_process_exe_path(pid) else {
                return;
            };
            if is_matching_rust_ui_executable(&exe_path, state.current_exe.as_deref()) {
                state.found = hwnd;
                keep_going = FALSE;
            }
        }));
        keep_going
    }

    let mut state = FocusSearch {
        self_pid: unsafe { GetCurrentProcessId() },
        current_exe: std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().to_string()),
        found: std::ptr::null_mut(),
    };
    unsafe {
        EnumWindows(Some(enum_proc), (&mut state as *mut FocusSearch) as LPARAM);
        if !state.found.is_null() {
            ShowWindow(state.found, SW_RESTORE);
            SetForegroundWindow(state.found);
        }
    }
}

fn apply_window_title_bar_theme(hwnd: HWND, dark_mode: bool) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let enabled: i32 = if dark_mode { 1 } else { 0 };
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&enabled as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// Resuelve `settings.app_theme` (`0=Predeterminado`, `1=Claro`, `2=Oscuro`) a `light_mode: bool`.
fn resolve_light_mode(app_theme: u8) -> bool {
    match app_theme {
        0 => is_windows_light_theme(),
        1 => true,
        _ => false,
    }
}

/// Formatea la columna ID de un mando truncando por caracteres UTF-8 y cerrando el paréntesis.
fn format_controller_id_label(display_name: &str, mac: &str) -> String {
    let short_mac: String = mac.chars().take(11).collect();
    format!("{display_name} ({short_mac})")
}

/// Valida tamaño (<= 1 MiB) e importa un archivo `.xml` (`<DS4Windows>`) o `.toml` como `ProfileConfig`.
fn import_profile_from_path(path: &Path) -> Result<ProfileConfig, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("Error consultando archivo de perfil: {e}"))?;
    if meta.len() > MAX_PROFILE_IMPORT_BYTES {
        return Err(format!(
            "El archivo supera el límite máximo permitido de {MAX_PROFILE_IMPORT_BYTES} bytes."
        ));
    }

    let is_xml = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"));

    if is_xml {
        let mut prof = import_ds4windows_xml_file(path)?;
        if is_default_profile_name(&prof.name) {
            prof.name = "Default (Importado)".to_string();
        }
        Ok(prof)
    } else {
        let file = std::fs::File::open(path)
            .map_err(|e| format!("Error abriendo archivo de perfil: {e}"))?;
        let mut raw_bytes = Vec::new();
        file.take(MAX_PROFILE_IMPORT_BYTES + 1)
            .read_to_end(&mut raw_bytes)
            .map_err(|e| format!("Error leyendo archivo de perfil: {e}"))?;
        if (raw_bytes.len() as u64) > MAX_PROFILE_IMPORT_BYTES {
            return Err(format!(
                "El archivo supera el límite máximo permitido de {MAX_PROFILE_IMPORT_BYTES} bytes."
            ));
        }
        let txt = String::from_utf8(raw_bytes)
            .map_err(|_| "El archivo TOML no contiene codificación UTF-8 válida.".to_string())?;
        let mut prof =
            toml::from_str::<ProfileConfig>(&txt).map_err(|e| format!("TOML inválido: {e}"))?;
        let stem = canonical_profile_stem(&prof.name)
            .ok_or_else(|| "El nombre del perfil en el archivo TOML es inválido.".to_string())?;
        if is_default_profile_name(&stem) {
            return Err(
                "No se puede sobrescribir el perfil protegido 'Default' al importar TOML."
                    .to_string(),
            );
        }
        prof.name = stem;
        Ok(prof)
    }
}

/// Aplica el tema visual de ApexPad (`light_mode = false` mantiene bit a bit los colores de `DarkTheme.xaml`).
fn apply_apexpad_theme(ctx: &egui::Context, light_mode: bool) {
    let mut style = (*ctx.global_style()).clone();
    style
        .text_styles
        .insert(TextStyle::Body, egui::FontId::proportional(12.0));
    style
        .text_styles
        .insert(TextStyle::Button, egui::FontId::proportional(12.0));
    style
        .text_styles
        .insert(TextStyle::Small, egui::FontId::proportional(11.0));
    style
        .text_styles
        .insert(TextStyle::Heading, egui::FontId::proportional(15.0));

    style.spacing.scroll = egui::style::ScrollStyle::solid();
    style.spacing.scroll.bar_width = 12.0;
    style.spacing.scroll.bar_inner_margin = 2.0;
    style.spacing.scroll.bar_outer_margin = 0.0;
    style.spacing.scroll.handle_min_length = 24.0;
    style.spacing.button_padding = Vec2::new(6.0, 2.0);

    let pal = UiPalette::from_light_mode(light_mode);
    let mut visuals = if light_mode {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };

    if light_mode {
        visuals.window_fill = pal.bg;
        visuals.window_stroke = Stroke::new(1.0, pal.border);
        visuals.panel_fill = pal.bg;
        visuals.extreme_bg_color = pal.scroll_track_bg;
        visuals.text_edit_bg_color = Some(pal.input_bg);
        visuals.faint_bg_color = Color32::from_rgb(0xEC, 0xF0, 0xF6);
        visuals.selection.bg_fill = ACCENT_CYAN;
        visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);

        visuals.widgets.noninteractive.bg_fill = pal.bg;
        visuals.widgets.noninteractive.weak_bg_fill = pal.bg;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, pal.text);
        visuals.widgets.noninteractive.corner_radius = CornerRadius::ZERO;
        visuals.widgets.noninteractive.expansion = 0.0;

        visuals.widgets.inactive.bg_fill = pal.input_bg;
        visuals.widgets.inactive.weak_bg_fill = pal.input_bg;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, pal.text);
        visuals.widgets.inactive.corner_radius = CornerRadius::ZERO;
        visuals.widgets.inactive.expansion = 0.0;

        visuals.widgets.hovered.bg_fill = pal.secondary_hover;
        visuals.widgets.hovered.weak_bg_fill = pal.secondary_hover;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.border);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, pal.text);
        visuals.widgets.hovered.corner_radius = CornerRadius::ZERO;
        visuals.widgets.hovered.expansion = 0.0;

        visuals.widgets.active.bg_fill = ACCENT_CYAN;
        visuals.widgets.active.weak_bg_fill = ACCENT_CYAN;
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_CYAN);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.widgets.active.corner_radius = CornerRadius::ZERO;
        visuals.widgets.active.expansion = 0.0;

        visuals.widgets.open.bg_fill = pal.input_bg;
        visuals.widgets.open.weak_bg_fill = pal.input_bg;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0, ACCENT_CYAN);
        visuals.widgets.open.fg_stroke = Stroke::new(1.0, pal.text);
        visuals.widgets.open.corner_radius = CornerRadius::ZERO;
        visuals.widgets.open.expansion = 0.0;
    } else {
        visuals.window_fill = BG_DARK;
        visuals.window_stroke = Stroke::new(1.0, BORDER_DARK);
        visuals.panel_fill = BG_DARK;
        visuals.extreme_bg_color = SCROLL_TRACK_BG;
        visuals.text_edit_bg_color = Some(INPUT_BG);
        visuals.faint_bg_color = Color32::from_rgb(0x12, 0x1A, 0x2C);
        visuals.selection.bg_fill = ACCENT_CYAN;
        visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);

        visuals.widgets.noninteractive.bg_fill = BG_DARK;
        visuals.widgets.noninteractive.weak_bg_fill = BG_DARK;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_DARK);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.widgets.noninteractive.corner_radius = CornerRadius::ZERO;
        visuals.widgets.noninteractive.expansion = 0.0;

        visuals.widgets.inactive.bg_fill = INPUT_BG;
        visuals.widgets.inactive.weak_bg_fill = INPUT_BG;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_DARK);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.widgets.inactive.corner_radius = CornerRadius::ZERO;
        visuals.widgets.inactive.expansion = 0.0;

        visuals.widgets.hovered.bg_fill = SECONDARY_BLUE;
        visuals.widgets.hovered.weak_bg_fill = SECONDARY_BLUE;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_DARK);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.widgets.hovered.corner_radius = CornerRadius::ZERO;
        visuals.widgets.hovered.expansion = 0.0;

        visuals.widgets.active.bg_fill = ACCENT_CYAN;
        visuals.widgets.active.weak_bg_fill = ACCENT_CYAN;
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_CYAN);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.widgets.active.corner_radius = CornerRadius::ZERO;
        visuals.widgets.active.expansion = 0.0;

        visuals.widgets.open.bg_fill = INPUT_BG;
        visuals.widgets.open.weak_bg_fill = INPUT_BG;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0, ACCENT_CYAN);
        visuals.widgets.open.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.widgets.open.corner_radius = CornerRadius::ZERO;
        visuals.widgets.open.expansion = 0.0;
    }

    style.visuals = visuals;
    ctx.set_global_style(style);
}

#[cfg(test)]
fn apply_apexpad_dark_theme(ctx: &egui::Context) {
    apply_apexpad_theme(ctx, false);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MainTab {
    Controllers,
    Profiles,
    AutoProfiles,
    OutputSlots,
    Settings,
    Log,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileNameAction {
    New,
    Duplicate,
    Rename,
}

struct ApexClassicUi {
    icons: UiIconAtlas,
    snapshot: Option<EngineSnapshot>,
    last_poll: Instant,
    active_tab: MainTab,
    selected_controller_slot: usize,
    edit_split_menu_slot: Option<(usize, Pos2)>,
    selected_output_slot: Option<usize>,
    slot_connect_permanent: bool,
    slot_connect_target: OutputTargetKind,
    selected_profile_name: Option<String>,
    profile_editor: Option<ProfileEditorState>,
    editing_controller_slot: Option<usize>,
    kept_window_size: Option<[f32; 2]>,
    auto_profiles_ui: AutoProfilesUiState,
    settings_draft: SettingsDraft,
    name_prompt: Option<(ProfileNameAction, String)>,
    color_picker_slot: Option<(usize, [u8; 3])>,
    active_preview_slot: Option<usize>,
    last_picker_preview_at: Option<Instant>,
    show_about_modal: bool,
    show_device_options_modal: bool,
    show_changelog_modal: bool,
    show_updates_modal: bool,
    own_hwnd: HWND,
    applied_light_mode: Option<bool>,
    applied_dwm_dark: Option<bool>,
    minimize_only_close: bool,
    engine_stop_sent: bool,
    status_override: String,
    status_override_until: Option<Instant>,
}

impl ApexClassicUi {
    fn new(icons: UiIconAtlas) -> Self {
        let mut ui = Self {
            icons,
            snapshot: None,
            last_poll: Instant::now() - Duration::from_secs(1),
            active_tab: MainTab::Controllers,
            selected_controller_slot: 0,
            edit_split_menu_slot: None,
            selected_output_slot: None,
            slot_connect_permanent: false,
            slot_connect_target: OutputTargetKind::Xbox360,
            selected_profile_name: None,
            profile_editor: None,
            editing_controller_slot: None,
            kept_window_size: None,
            auto_profiles_ui: AutoProfilesUiState::default(),
            settings_draft: SettingsDraft::default(),
            name_prompt: None,
            color_picker_slot: None,
            active_preview_slot: None,
            last_picker_preview_at: None,
            show_about_modal: false,
            show_device_options_modal: false,
            show_changelog_modal: false,
            show_updates_modal: false,
            own_hwnd: std::ptr::null_mut(),
            applied_light_mode: None,
            applied_dwm_dark: None,
            minimize_only_close: false,
            engine_stop_sent: false,
            status_override: String::new(),
            status_override_until: None,
        };
        ui.poll_engine();
        ui
    }

    fn current_lang(&self) -> UiLang {
        self.snapshot
            .as_ref()
            .map(|s| UiLang::from_setting(&s.settings.language))
            .unwrap_or(UiLang::Es)
    }

    fn sync_theme(&mut self, ctx: &egui::Context) {
        let app_theme = self
            .snapshot
            .as_ref()
            .map(|s| s.settings.app_theme)
            .unwrap_or(2);
        let light_mode = resolve_light_mode(app_theme);
        if self.applied_light_mode != Some(light_mode) {
            apply_apexpad_theme(ctx, light_mode);
            self.applied_light_mode = Some(light_mode);
        }
        let dwm_dark = !light_mode;
        if !self.own_hwnd.is_null() && self.applied_dwm_dark != Some(dwm_dark) {
            apply_window_title_bar_theme(self.own_hwnd, dwm_dark);
            self.applied_dwm_dark = Some(dwm_dark);
        }
    }

    fn open_profile_editor(
        &mut self,
        ctx: &egui::Context,
        profile: ProfileConfig,
        controller_slot: Option<usize>,
    ) {
        self.selected_profile_name = Some(profile.name.clone());
        self.editing_controller_slot = controller_slot;
        self.profile_editor = Some(ProfileEditorState::new(profile));
        self.active_tab = MainTab::Profiles;
        self.edit_split_menu_slot = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::from(
            EDITOR_WINDOW_SIZE,
        )));
    }

    fn clear_active_lightbar_preview(&mut self) {
        if let Some(slot) = self.active_preview_slot.take() {
            let _ = send_ipc_request(&IpcRequest::PreviewSlotLightbar { slot, color: None });
        }
    }

    fn send_lightbar_preview(&mut self, slot: usize, color: Option<RgbColor>) {
        let _ = send_ipc_request(&IpcRequest::PreviewSlotLightbar { slot, color });
        self.active_preview_slot = if color.is_some() { Some(slot) } else { None };
        if let Some(col) = color
            && let Some(ref mut snap) = self.snapshot
            && let Some(ctrl) = snap.controllers.iter_mut().find(|c| c.slot == slot)
        {
            ctrl.lightbar = col;
        }
    }

    fn close_profile_editor(&mut self, ctx: &egui::Context) {
        self.clear_active_lightbar_preview();
        let opened_from_controller = self.editing_controller_slot.take().is_some();
        self.profile_editor = None;
        if opened_from_controller {
            self.active_tab = MainTab::Controllers;
        }
        let target = self.kept_window_size.unwrap_or(MAIN_WINDOW_SIZE);
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::from(target)));
    }

    fn set_temp_status(&mut self, msg: String) {
        self.status_override = msg;
        self.status_override_until = Some(Instant::now() + Duration::from_secs(4));
    }

    fn poll_engine(&mut self) {
        self.last_poll = Instant::now();
        match send_ipc_request(&IpcRequest::GetSnapshot) {
            Ok(IpcResponse::Snapshot(snap)) => {
                if let Some(ref sel) = self.selected_profile_name
                    && !snap.profiles.iter().any(|p| &p.name == sel)
                {
                    self.selected_profile_name = None;
                }
                self.snapshot = Some(*snap);
            }
            Ok(IpcResponse::Error { message }) => self.set_temp_status(message),
            Err(err) => self.set_temp_status(err),
            _ => {}
        }
    }

    fn send_cmd(&mut self, req: IpcRequest) {
        match send_ipc_request(&req) {
            Ok(IpcResponse::Ok { message }) | Ok(IpcResponse::Error { message }) => {
                self.set_temp_status(message);
                self.poll_engine();
            }
            Err(err) => self.set_temp_status(err),
            _ => {}
        }
    }

    fn refresh_running_apps(&mut self) {
        match send_ipc_request(&IpcRequest::ListRunningApps) {
            Ok(IpcResponse::RunningApps { apps }) => {
                self.auto_profiles_ui.running_apps = apps;
            }
            Ok(IpcResponse::Error { message }) => self.set_temp_status(message),
            Err(err) => self.set_temp_status(err),
            _ => {}
        }
    }

    fn handle_auto_profiles_action(&mut self, action: AutoProfilesAction) {
        match action {
            AutoProfilesAction::None => {}
            AutoProfilesAction::SaveStore(store) => {
                self.send_cmd(IpcRequest::SaveAutoProfiles { store });
            }
            AutoProfilesAction::RequestRunningApps => {
                self.refresh_running_apps();
            }
        }
    }
}

impl eframe::App for ApexClassicUi {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.own_hwnd.is_null() {
            self.own_hwnd = find_own_main_hwnd();
        }
        self.sync_theme(ui.ctx());

        // `minimize_to_taskbar == false`: al minimizar enviamos a bandeja cerrando `--ui` sin parar el motor.
        if !self.minimize_only_close
            && ui.ctx().input(|i| i.viewport().minimized == Some(true))
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| !s.settings.minimize_to_taskbar)
        {
            self.clear_active_lightbar_preview();
            self.minimize_only_close = true;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        if ui.ctx().input(|i| i.viewport().close_requested()) {
            self.clear_active_lightbar_preview();
            if !self.minimize_only_close
                && !self.engine_stop_sent
                && self
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| !s.settings.close_minimizes)
            {
                self.engine_stop_sent = true;
                let _ = send_ipc_request(&IpcRequest::StopEngine);
            }
        }
        let poll_interval = if self.profile_editor.is_some()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| !s.controllers.is_empty())
        {
            Duration::from_millis(33)
        } else {
            Duration::from_millis(80)
        };
        if self.last_poll.elapsed() >= poll_interval {
            self.poll_engine();
            self.sync_theme(ui.ctx());
        }
        ui.ctx().request_repaint_after(poll_interval);

        let pal = UiPalette::from_ui(ui);

        // 1. Barra inferior fija de 30 px (idéntica a MainWindow.xaml líneas 34-45).
        egui::Panel::bottom("classic_footer")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(pal.bg).inner_margin(egui::Margin {
                left: 6,
                right: 6,
                top: 4,
                bottom: 5,
            }))
            .show(ui, |ui| {
                self.render_bottom_bar(ui);
            });

        // 2. Barra superior exacta de DarkTheme.xaml: fondo #0E1422, pestaña activa #0891B2 + línea cyan de 2 px pegada.
        egui::Panel::top("classic_tabs")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(pal.bg).inner_margin(egui::Margin {
                left: 0,
                right: 0,
                top: 0,
                bottom: 0,
            }))
            .show(ui, |ui| {
                self.render_tab_strip(ui);
            });

        // 3. Panel central con borde inferior `#26324A` (DarkTheme.xaml línea 464).
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal.bg).inner_margin(egui::Margin {
                left: 0,
                right: 0,
                top: 0,
                bottom: 0,
            }))
            .show(ui, |ui| {
                match self.active_tab {
                    MainTab::Controllers => self.render_controllers_tab(ui),
                    MainTab::Profiles => self.render_profiles_tab(ui),
                    MainTab::AutoProfiles => self.render_auto_profiles_tab(ui),
                    MainTab::OutputSlots => self.render_output_slots_tab(ui),
                    MainTab::Settings => self.render_settings_tab(ui),
                    MainTab::Log => self.render_log_tab(ui),
                }
                let bottom_line = Rect::from_min_size(
                    Pos2::new(ui.max_rect().left(), ui.max_rect().bottom() - 1.0),
                    Vec2::new(ui.max_rect().width(), 1.0),
                );
                ui.painter().rect_filled(bottom_line, 0.0, pal.border);
            });

        self.render_modals(ui.ctx());
    }
}

impl ApexClassicUi {
    fn render_tab_strip(&mut self, ui: &mut egui::Ui) {
        let lang = self.current_lang();
        let pal = UiPalette::from_ui(ui);
        let tabs = [
            (MainTab::Controllers, tr(lang, "Mandos")),
            (MainTab::Profiles, tr(lang, "Perfiles")),
            (MainTab::AutoProfiles, tr(lang, "Perfiles automáticos")),
            (MainTab::OutputSlots, tr(lang, "Ranuras de salida")),
            (MainTab::Settings, tr(lang, "Opciones")),
            (MainTab::Log, tr(lang, "Registro")),
        ];
        let editing = self.profile_editor.is_some();

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (tab, label) in tabs {
                    let enabled = !editing || matches!(tab, MainTab::Profiles | MainTab::Log);
                    let selected = self.active_tab == tab;
                    let text_col = if selected {
                        Color32::WHITE
                    } else if enabled {
                        pal.text
                    } else {
                        pal.tab_disabled_text
                    };
                    let galley = ui.painter().layout_no_wrap(
                        label.to_string(),
                        egui::FontId::proportional(12.0),
                        text_col,
                    );
                    let size = Vec2::new((galley.size().x + 18.0).max(48.0), 20.0);
                    let sense = if enabled {
                        egui::Sense::click()
                    } else {
                        egui::Sense::hover()
                    };
                    let (rect, resp) = ui.allocate_exact_size(size, sense);

                    if selected {
                        ui.painter().rect_filled(rect, CornerRadius::ZERO, ACCENT_CYAN);
                    } else if enabled && resp.hovered() {
                        ui.painter()
                            .rect_filled(rect, CornerRadius::ZERO, pal.secondary_hover);
                    }

                    let text_pos = Pos2::new(
                        rect.center().x - galley.size().x * 0.5,
                        rect.center().y - galley.size().y * 0.5,
                    );
                    ui.painter().galley(text_pos, galley, text_col);

                    if enabled && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        self.active_tab = tab;
                        self.edit_split_menu_slot = None;
                    }
                }
            });

            // Línea horizontal cyan de 2 px pegada sin hueco al borde inferior de la pestaña activa.
            let (bar_rect, _) = ui.allocate_exact_size(
                Vec2::new(ui.available_width().max(1.0), 2.0),
                egui::Sense::hover(),
            );
            ui.painter().rect_filled(bar_rect, 0.0, ACCENT_CYAN);
        });
    }

    fn render_bottom_bar(&mut self, ui: &mut egui::Ui) {
        let lang = self.current_lang();
        let pal = UiPalette::from_ui(ui);
        let show_override = !self.status_override.is_empty()
            && self
                .status_override_until
                .is_some_and(|until| Instant::now() < until);
        let (service_active, ram_mb, status_text) = match &self.snapshot {
            Some(s) => {
                let text = if self.active_tab == MainTab::Settings {
                    String::new()
                } else if show_override {
                    self.status_override.clone()
                } else if let Some(first) = s.controllers.first() {
                    if lang == UiLang::En {
                        format!(
                            "Controller {} is using profile \"{}\". Battery at {}%",
                            first.slot + 1,
                            first.profile_name,
                            first.battery.min(100)
                        )
                    } else {
                        format!(
                            "El mando {} está usando el perfil \"{}\". Batería al {}%",
                            first.slot + 1,
                            first.profile_name,
                            first.battery.min(100)
                        )
                    }
                } else {
                    s.last_status.clone()
                };
                (s.service_active, s.engine_ram_mb, text)
            }
            None => (
                false,
                0.0,
                if self.active_tab == MainTab::Settings {
                    String::new()
                } else {
                    tr(lang, "Conectando con motor ApexPad...").to_string()
                },
            ),
        };

        ui.horizontal(|ui| {
            if !status_text.is_empty() {
                ui.label(
                    egui::RichText::new(&status_text)
                        .size(12.0)
                        .color(pal.text),
                )
                .on_hover_text(format!(
                    "{status_text}\nMotor Rust RAM privada: {ram_mb:.2} MB"
                ));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let btn_label = if service_active {
                    tr(lang, "Detener")
                } else {
                    tr(lang, "Iniciar")
                };
                if draw_wpf_button(ui, btn_label, Vec2::new(60.0, 20.0), true).clicked() {
                    self.send_cmd(IpcRequest::SetServiceActive {
                        active: !service_active,
                    });
                }
                ui.add_space(10.0);
                if cyan_link_button(ui, tr(lang, "Atajos/Acerca de")).clicked() {
                    self.show_about_modal = true;
                }
            });
        });
    }

    fn render_controllers_tab(&mut self, ui: &mut egui::Ui) {
        let lang = self.current_lang();
        let pal = UiPalette::from_ui(ui);
        let Some(snap) = self.snapshot.clone() else {
            ui.centered_and_justified(|ui| {
                ui.label(tr(lang, "Esperando motor residente..."));
            });
            return;
        };

        // 1:1 con MainWindow.xaml: cuando no hay mandos conectados no se muestran cabeceras de columna.
        if snap.controllers.is_empty() {
            self.edit_split_menu_slot = None;
            ui.centered_and_justified(|ui| {
                let text = if snap.service_active {
                    tr(lang, "No hay mandos conectados (Máx. 8)")
                } else {
                    tr(lang, "Servicio detenido")
                };
                ui.label(egui::RichText::new(text).color(pal.text).size(12.0));
            });
            return;
        }

        if !snap
            .controllers
            .iter()
            .any(|c| c.slot == self.selected_controller_slot)
        {
            self.selected_controller_slot = snap.controllers[0].slot;
        }

        let cols: [(&str, f32); 10] = [
            ("#", 30.0),
            ("ID", 130.0),
            (tr(lang, "Estado"), 44.0),
            ("Ex", 44.0),
            (tr(lang, "Batería"), 96.0),
            (tr(lang, "Vincular perfil/ID"), 104.0),
            (tr(lang, "Perfil seleccionado"), 130.0),
            ("", 84.0),
            ("", 130.0),
            (tr(lang, "Vibración"), 82.0),
        ];
        let table_w: f32 =
            cols.iter().map(|(_, w)| *w).sum::<f32>() + (cols.len().saturating_sub(1) as f32);

        let avail_w = ui.available_width().max(320.0);
        let avail_h = (ui.available_height() - 1.0).max(160.0);
        let row_w = table_w.max(avail_w);

        egui::Frame::new()
            .fill(pal.bg)
            .stroke(Stroke::new(1.0, pal.border))
            .inner_margin(egui::Margin::ZERO)
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(avail_w, avail_h));
                ui.set_max_size(Vec2::new(avail_w, avail_h));

                egui::ScrollArea::both()
                    .id_salt("controllers_table_both_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(row_w);
                        ui.spacing_mut().item_spacing.y = 0.0;

                        // Cabecera con anchos fijos idénticos a las filas y separadores `#26324A`.
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            for (idx, (title, width)) in cols.iter().enumerate() {
                                draw_fixed_cell(
                                    ui,
                                    Vec2::new(*width, 22.0),
                                    egui::Layout::centered_and_justified(
                                        egui::Direction::LeftToRight,
                                    ),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(*title)
                                                .size(12.0)
                                                .color(pal.text),
                                        );
                                    },
                                );
                                if idx + 1 < cols.len() {
                                    let (sep, _) = ui.allocate_exact_size(
                                        Vec2::new(1.0, 22.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().rect_filled(sep, 0.0, pal.border);
                                }
                            }
                        });

                        let header_line = Rect::from_min_size(
                            Pos2::new(ui.min_rect().left(), ui.cursor().top()),
                            Vec2::new(row_w, 1.0),
                        );
                        ui.painter().rect_filled(header_line, 0.0, pal.border);
                        ui.add_space(1.0);

                        for c in &snap.controllers {
                            self.render_controller_row(ui, c, &snap.profiles, &cols, row_w, lang);
                        }
                    });
            });

        // Menú desplegable flotante del SplitButton `[ Editar | ▼ ]`.
        if let Some((menu_slot, anchor_pos)) = self.edit_split_menu_slot {
            let mut close_menu = false;
            let mut open_edit = false;
            let mut open_new = false;
            let esc = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
            if esc {
                close_menu = true;
            }

            let menu_id = ui.make_persistent_id("controllers_edit_split_menu");
            let area_resp = egui::Area::new(menu_id)
                .order(egui::Order::Foreground)
                .fixed_pos(anchor_pos)
                .show(ui.ctx(), |ui| {
                    egui::Frame::new()
                        .fill(pal.input_bg)
                        .stroke(Stroke::new(1.0, pal.border))
                        .inner_margin(egui::Margin::same(2))
                        .show(ui, |ui| {
                            ui.set_min_width(120.0);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            if draw_wpf_button(
                                ui,
                                tr(lang, "Editar perfil"),
                                Vec2::new(116.0, 22.0),
                                true,
                            )
                            .clicked()
                            {
                                open_edit = true;
                                close_menu = true;
                            }
                            if draw_wpf_button(
                                ui,
                                tr(lang, "Nuevo perfil"),
                                Vec2::new(116.0, 22.0),
                                true,
                            )
                            .clicked()
                            {
                                open_new = true;
                                close_menu = true;
                            }
                        });
                });

            if !close_menu
                && ui.ctx().input(|i| i.pointer.any_click())
                && !area_resp.response.contains_pointer()
            {
                let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos());
                let clicked_near_anchor = pointer_pos.is_some_and(|p| {
                    p.y >= anchor_pos.y - 22.0
                        && p.y <= anchor_pos.y
                        && p.x >= anchor_pos.x
                        && p.x <= anchor_pos.x + 84.0
                });
                if !clicked_near_anchor {
                    close_menu = true;
                }
            }

            if open_edit
                && let Some(ctrl) = snap.controllers.iter().find(|c| c.slot == menu_slot)
                && let Some(p) = snap.profiles.iter().find(|p| p.name == ctrl.profile_name)
            {
                self.open_profile_editor(ui.ctx(), p.clone(), Some(ctrl.slot));
            } else if open_new {
                self.edit_split_menu_slot = None;
                self.active_tab = MainTab::Profiles;
                self.name_prompt = Some((ProfileNameAction::New, "NuevoPerfil".to_string()));
            }
            if close_menu {
                self.edit_split_menu_slot = None;
            }
        }
    }

    fn render_controller_row(
        &mut self,
        ui: &mut egui::Ui,
        c: &ControllerSnapshot,
        profiles: &[ProfileConfig],
        cols: &[(&str, f32); 10],
        row_w: f32,
        lang: UiLang,
    ) {
        let pal = UiPalette::from_ui(ui);
        let selected = self.selected_controller_slot == c.slot;
        let (row_rect, row_resp) =
            ui.allocate_exact_size(Vec2::new(row_w, 24.0), egui::Sense::click());

        let row_bg = if selected {
            ACCENT_CYAN
        } else if row_resp.hovered() {
            pal.row_hover
        } else {
            pal.bg
        };
        let row_fg = if selected { Color32::WHITE } else { pal.text };
        ui.painter().rect_filled(row_rect, CornerRadius::ZERO, row_bg);

        if row_resp.clicked() {
            self.selected_controller_slot = c.slot;
        }

        let mut row_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(row_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        row_ui.spacing_mut().item_spacing.x = 0.0;

        // Col 0: #
        draw_fixed_cell(
            &mut row_ui,
            Vec2::new(cols[0].1, 24.0),
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
            |ui| {
                ui.label(
                    egui::RichText::new(format!("{}", c.slot + 1))
                        .size(12.0)
                        .color(row_fg),
                );
            },
        );
        row_ui.add_space(1.0);

        // Col 1: ID
        let id_txt = format_controller_id_label(c.kind.display_name(), &c.mac);
        let id_tip = format!(
            "{} — MAC: {}\nLatencia: {:.1} ms ({} Hz) · Salida: {:?}",
            c.kind.display_name(),
            c.mac,
            c.latency_ms,
            c.poll_hz,
            c.output_target
        );
        draw_fixed_cell(
            &mut row_ui,
            Vec2::new(cols[1].1, 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add_space(4.0);
                ui.label(egui::RichText::new(id_txt).size(12.0).color(row_fg))
                    .on_hover_text(id_tip);
            },
        );
        row_ui.add_space(1.0);

        // Col 2: Estado (USB/BT) con menú contextual clic derecho para desconectar BT.
        let mut disconnect_slot_requested = false;
        draw_fixed_cell(
            &mut row_ui,
            Vec2::new(cols[2].1, 24.0),
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
            |ui| {
                let tex = if c.connection == ConnectionType::Bluetooth {
                    &self.icons.bt
                } else {
                    &self.icons.usb
                };
                let tip = if c.connection == ConnectionType::Bluetooth {
                    "Bluetooth (clic derecho para desconectar)"
                } else {
                    c.connection.label()
                };
                let icon_resp = draw_png_icon(ui, tex, 18.0, tip);
                icon_resp.context_menu(|ui| {
                    if ui
                        .button(tr(lang, "Desconectar mando Bluetooth"))
                        .clicked()
                    {
                        disconnect_slot_requested = true;
                        ui.close();
                    }
                });
            },
        );
        if disconnect_slot_requested {
            self.selected_controller_slot = c.slot;
            self.send_cmd(IpcRequest::DisconnectSlot { slot: c.slot });
        }
        row_ui.add_space(1.0);

        // Col 3: Ex (HidHide)
        draw_fixed_cell(
            &mut row_ui,
            Vec2::new(cols[3].1, 24.0),
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
            |ui| {
                let (tex, tip) = if c.hidhide_hidden {
                    (&self.icons.key, "Oculto por HidHide")
                } else {
                    (&self.icons.cancel, "Modo compartido")
                };
                let _ = draw_png_icon(ui, tex, 18.0, tip);
            },
        );
        row_ui.add_space(1.0);

        // Col 4: Batería (ancho fijo estricto `96 px` centrado, cero desplazamiento sin rayo de carga).
        draw_fixed_cell(
            &mut row_ui,
            Vec2::new(cols[4].1, 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                let est_w = 29.0 + 3.0 + if c.charging { 11.0 } else { 0.0 } + 30.0;
                let pad = ((cols[4].1 - est_w) * 0.5).max(4.0);
                ui.add_space(pad);
                draw_battery_meter(ui, c);
            },
        );
        row_ui.add_space(1.0);

        // Col 5: Vincular perfil/ID
        draw_fixed_cell(
            &mut row_ui,
            Vec2::new(cols[5].1, 24.0),
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
            |ui| {
                let mut linked = c.linked_profile;
                if ui.checkbox(&mut linked, "").changed() {
                    self.selected_controller_slot = c.slot;
                    self.send_cmd(IpcRequest::SetLinkedProfile {
                        slot: c.slot,
                        linked,
                    });
                }
            },
        );
        row_ui.add_space(1.0);

        // Col 6: Perfil seleccionado
        draw_fixed_cell(
            &mut row_ui,
            Vec2::new(cols[6].1, 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add_space(4.0);
                let mut current = c.profile_name.clone();
                egui::ComboBox::from_id_salt(format!("slot_prof_{}", c.slot))
                    .width(cols[6].1 - 8.0)
                    .selected_text(&current)
                    .show_ui(ui, |ui| {
                        for p in profiles {
                            if ui
                                .selectable_value(&mut current, p.name.clone(), &p.name)
                                .clicked()
                            {
                                self.selected_controller_slot = c.slot;
                                self.send_cmd(IpcRequest::SelectProfile {
                                    slot: c.slot,
                                    profile_name: p.name.clone(),
                                });
                            }
                        }
                    });
            },
        );
        row_ui.add_space(1.0);

        // Col 7: SplitButton `[ Editar | ▼ ]`
        draw_fixed_cell(
            &mut row_ui,
            Vec2::new(cols[7].1, 24.0),
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
            |ui| {
                let is_open = self
                    .edit_split_menu_slot
                    .is_some_and(|(s, _)| s == c.slot);
                let out = draw_wpf_split_button(
                    ui,
                    ("ctrl_edit_split", c.slot),
                    tr(lang, "Editar"),
                    Vec2::new(66.0, 20.0),
                    is_open,
                );
                if out.primary_clicked {
                    self.selected_controller_slot = c.slot;
                    if let Some(p) = profiles.iter().find(|p| p.name == c.profile_name) {
                        self.open_profile_editor(ui.ctx(), p.clone(), Some(c.slot));
                    }
                } else if out.dropdown_clicked {
                    self.selected_controller_slot = c.slot;
                    if is_open {
                        self.edit_split_menu_slot = None;
                    } else {
                        self.edit_split_menu_slot = Some((c.slot, out.rect.left_bottom()));
                    }
                }
            },
        );
        row_ui.add_space(1.0);

        // Col 8: Barra de luz
        draw_fixed_cell(
            &mut row_ui,
            Vec2::new(cols[8].1, 24.0),
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
            |ui| {
                let fill = Color32::from_rgb(c.lightbar.r, c.lightbar.g, c.lightbar.b);
                let (rect, resp) =
                    ui.allocate_exact_size(Vec2::new(120.0, 20.0), egui::Sense::click());
                ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::ZERO,
                    Stroke::new(1.0, pal.border),
                    egui::StrokeKind::Inside,
                );
                if resp
                    .on_hover_text("Clic para cambiar color de barra de luz")
                    .clicked()
                {
                    self.selected_controller_slot = c.slot;
                    self.color_picker_slot =
                        Some((c.slot, [c.lightbar.r, c.lightbar.g, c.lightbar.b]));
                }
            },
        );
        row_ui.add_space(1.0);

        // Col 9: Vibración (`Probar`)
        draw_fixed_cell(
            &mut row_ui,
            Vec2::new(cols[9].1, 24.0),
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
            |ui| {
                if draw_wpf_button(ui, tr(lang, "Probar"), Vec2::new(62.0, 20.0), true).clicked() {
                    self.selected_controller_slot = c.slot;
                    self.send_cmd(IpcRequest::TestRumble { slot: c.slot });
                }
            },
        );
    }

    fn render_profiles_tab(&mut self, ui: &mut egui::Ui) {
        let lang = self.current_lang();
        let pal = UiPalette::from_ui(ui);
        let profiles = self
            .snapshot
            .as_ref()
            .map(|s| s.profiles.clone())
            .unwrap_or_default();

        if self.profile_editor.is_some() {
            self.render_profile_editor_panel(ui);
            return;
        }

        // Toolbar plana 1:1 con MainWindow.xaml (grip + 7 iconos PNG blancos sin bordes).
        let sel_name = self.selected_profile_name.clone();
        let has_sel = sel_name
            .as_ref()
            .is_some_and(|n| profiles.iter().any(|p| &p.name == n));
        let can_del_ren = sel_name
            .as_ref()
            .is_some_and(|n| has_sel && !is_default_profile_name(n));

        egui::Frame::new()
            .fill(pal.bg)
            .inner_margin(egui::Margin::symmetric(4, 2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    // Grip vertical punteado idéntico al ToolBarThumb de WPF.
                    let (grip, _) = ui.allocate_exact_size(Vec2::new(6.0, 20.0), egui::Sense::hover());
                    for i in 0..4 {
                        let y = grip.min.y + 4.0 + i as f32 * 4.0;
                        ui.painter().rect_filled(
                            Rect::from_min_size(Pos2::new(grip.min.x + 2.0, y), Vec2::splat(2.0)),
                            0.0,
                            Color32::from_gray(130),
                        );
                    }

                    if flat_toolbar_button(ui, &self.icons.new_profile, tr(lang, "Nuevo"), true)
                        .clicked()
                    {
                        self.name_prompt = Some((ProfileNameAction::New, "NuevoPerfil".to_string()));
                    }
                    if flat_toolbar_button(ui, &self.icons.edit, tr(lang, "Editar"), has_sel)
                        .clicked()
                        && let Some(ref sel) = sel_name
                        && let Some(p) = profiles.iter().find(|p| &p.name == sel)
                    {
                        self.open_profile_editor(ui.ctx(), p.clone(), None);
                    }
                    if flat_toolbar_button(
                        ui,
                        &self.icons.delete,
                        tr(lang, "Eliminar"),
                        can_del_ren,
                    )
                    .clicked()
                        && let Some(ref sel) = sel_name
                    {
                        self.send_cmd(IpcRequest::DeleteProfile { name: sel.clone() });
                    }
                    if flat_toolbar_button(
                        ui,
                        &self.icons.edit,
                        tr(lang, "Renombrar"),
                        can_del_ren,
                    )
                    .clicked()
                        && let Some(ref sel) = sel_name
                    {
                        self.name_prompt = Some((ProfileNameAction::Rename, sel.clone()));
                    }
                    if flat_toolbar_button(ui, &self.icons.copy, tr(lang, "Duplicar"), has_sel)
                        .clicked()
                        && let Some(ref sel) = sel_name
                    {
                        self.name_prompt = Some((ProfileNameAction::Duplicate, format!("{sel} Copia")));
                    }
                    if flat_toolbar_button(ui, &self.icons.import, tr(lang, "Importar"), true)
                        .clicked()
                        && let Some(path) = pick_open_profile_dialog(self.own_hwnd)
                    {
                        match import_profile_from_path(&path) {
                            Ok(prof) => self.send_cmd(IpcRequest::UpdateProfile { profile: prof }),
                            Err(e) => self.set_temp_status(e),
                        }
                    }
                    if flat_toolbar_button(ui, &self.icons.export, tr(lang, "Exportar"), has_sel)
                        .clicked()
                        && let Some(ref sel) = sel_name
                        && let Some(p) = profiles.iter().find(|p| &p.name == sel)
                        && let Some(dest) = pick_save_toml_dialog(self.own_hwnd, &p.name)
                    {
                        match toml::to_string_pretty(p)
                            .map_err(|e| format!("Error serializando: {e}"))
                            .and_then(|s| {
                                std::fs::write(&dest, s)
                                    .map_err(|e| format!("Error exportando: {e}"))
                            }) {
                            Ok(()) => {
                                self.set_temp_status(format!(
                                    "Perfil \"{}\" exportado correctamente.",
                                    p.name
                                ));
                            }
                            Err(e) => self.set_temp_status(e),
                        }
                    }
                });
            });

        // Barra inline tipo DupBox para Nuevo / Renombrar / Duplicar.
        if let Some((action, mut input)) = self.name_prompt.clone() {
            let mut close = false;
            egui::Frame::new()
                .fill(pal.bg)
                .stroke(Stroke::new(1.0, ACCENT_CYAN))
                .inner_margin(6.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let lbl = match action {
                            ProfileNameAction::New => "Nombre del perfil nuevo:",
                            ProfileNameAction::Duplicate => "Nombre del duplicado:",
                            ProfileNameAction::Rename => "Nuevo nombre:",
                        };
                        ui.label(lbl);
                        ui.text_edit_singleline(&mut input);
                        if ui.button(tr(lang, "Guardar")).clicked() && !input.trim().is_empty() {
                            match action {
                                ProfileNameAction::New => {
                                    match canonical_profile_stem(&input) {
                                        None => {
                                            self.set_temp_status(
                                                "Nombre de perfil inválido.".to_string(),
                                            );
                                        }
                                        Some(stem) if is_default_profile_name(&stem) => {
                                            self.set_temp_status(
                                                "No se puede crear un perfil con el nombre protegido 'Default'."
                                                    .to_string(),
                                            );
                                        }
                                        Some(stem)
                                            if profiles
                                                .iter()
                                                .any(|p| p.name.eq_ignore_ascii_case(&stem)) =>
                                        {
                                            self.set_temp_status(format!(
                                                "Ya existe un perfil llamado '{stem}'."
                                            ));
                                        }
                                        Some(stem) => {
                                            let mut p = ProfileConfig::default_x360();
                                            p.name = stem.clone();
                                            self.send_cmd(IpcRequest::UpdateProfile { profile: p });
                                            self.selected_profile_name = Some(stem);
                                            close = true;
                                        }
                                    }
                                }
                                ProfileNameAction::Duplicate => {
                                    if let Some(ref src) = sel_name {
                                        let target = input.trim().to_string();
                                        self.send_cmd(IpcRequest::DuplicateProfile {
                                            source_name: src.clone(),
                                            new_name: target.clone(),
                                        });
                                        if let Some(stem) = canonical_profile_stem(&target) {
                                            self.selected_profile_name = Some(stem);
                                        }
                                    }
                                    close = true;
                                }
                                ProfileNameAction::Rename => {
                                    if let Some(ref old) = sel_name {
                                        let target = input.trim().to_string();
                                        self.send_cmd(IpcRequest::RenameProfile {
                                            old_name: old.clone(),
                                            new_name: target.clone(),
                                        });
                                        if let Some(stem) = canonical_profile_stem(&target) {
                                            self.selected_profile_name = Some(stem);
                                        }
                                    }
                                    close = true;
                                }
                            }
                        }
                        if ui.button(tr(lang, "Cancelar")).clicked() {
                            close = true;
                        }
                    });
                });
            self.name_prompt = if close { None } else { Some((action, input)) };
        }

        // Separador horizontal fino `#26324A` bajo la toolbar, sin borde exterior redundante en la lista.
        let sep_rect = Rect::from_min_size(
            Pos2::new(ui.min_rect().left(), ui.cursor().top()),
            Vec2::new(ui.available_width().max(1.0), 1.0),
        );
        ui.painter().rect_filled(sep_rect, 0.0, pal.border);
        ui.add_space(1.0);

        // ListBox limpio 1:1 con WPF (selección en cian sólido `#0891B2`).
        egui::Frame::new()
            .fill(pal.bg)
            .inner_margin(egui::Margin::symmetric(0, 2))
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(
                    ui.available_width(),
                    (ui.available_height() - 2.0).max(80.0),
                ));
                egui::ScrollArea::vertical()
                    .id_salt("profiles_list_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for p in &profiles {
                            let selected =
                                self.selected_profile_name.as_deref() == Some(p.name.as_str());
                            let (rect, resp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 20.0),
                                egui::Sense::click(),
                            );
                            if selected {
                                ui.painter().rect_filled(rect, CornerRadius::ZERO, ACCENT_CYAN);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    CornerRadius::ZERO,
                                    pal.row_hover,
                                );
                            }
                            let fg = if selected { Color32::WHITE } else { pal.text };
                            let galley = ui.painter().layout_no_wrap(
                                p.name.clone(),
                                egui::FontId::proportional(12.0),
                                fg,
                            );
                            ui.painter().galley(
                                Pos2::new(rect.min.x + 6.0, rect.center().y - galley.size().y * 0.5),
                                galley,
                                fg,
                            );

                            if resp.clicked() {
                                self.selected_profile_name = Some(p.name.clone());
                            }
                            if resp.double_clicked() {
                                self.open_profile_editor(ui.ctx(), p.clone(), None);
                            }
                        }
                    });
            });
    }

    fn save_editor_profile(
        &mut self,
        mut prof: ProfileConfig,
        original_name: &str,
    ) -> Result<String, String> {
        prof.sync_from_axes();
        if is_default_profile_name(original_name) {
            prof.name = "Default".to_string();
        } else {
            let Some(stem) = canonical_profile_stem(&prof.name) else {
                return Err("Nombre de perfil inválido.".to_string());
            };
            if is_default_profile_name(&stem) {
                return Err(
                    "No se puede renombrar un perfil al nombre protegido 'Default'.".to_string(),
                );
            }
            if !stem.eq_ignore_ascii_case(original_name) {
                match send_ipc_request(&IpcRequest::RenameProfile {
                    old_name: original_name.to_string(),
                    new_name: stem.clone(),
                }) {
                    Ok(IpcResponse::Ok { .. }) => {}
                    Ok(IpcResponse::Error { message }) => return Err(message),
                    Err(err) => return Err(err),
                    _ => {}
                }
            }
            prof.name = stem;
        }

        let saved_name = prof.name.clone();
        match send_ipc_request(&IpcRequest::UpdateProfile { profile: prof }) {
            Ok(IpcResponse::Ok { message }) => {
                self.set_temp_status(message);
                self.poll_engine();
                Ok(saved_name)
            }
            Ok(IpcResponse::Error { message }) => Err(message),
            Err(err) => Err(err),
            _ => Ok(saved_name),
        }
    }

    fn render_profile_editor_panel(&mut self, ui: &mut egui::Ui) {
        let available_profiles = self
            .snapshot
            .as_ref()
            .map(|s| s.profiles.clone())
            .unwrap_or_default();

        let original_name = self
            .profile_editor
            .as_ref()
            .map(|e| e.original_name.clone())
            .unwrap_or_default();

        let controller_snap = self.snapshot.as_ref().and_then(|snap| {
            if let Some(slot) = self.editing_controller_slot
                && let Some(found) = snap.controllers.iter().find(|c| c.slot == slot)
            {
                return Some(found.clone());
            }
            snap.controllers
                .iter()
                .find(|c| c.profile_name.eq_ignore_ascii_case(&original_name))
                .or_else(|| snap.controllers.first())
                .cloned()
        });
        let controller_calibration = self.snapshot.as_ref().and_then(|s| {
            let c = controller_snap.as_ref()?;
            normalize_calibration_mac(&c.mac)
                .and_then(|mac| s.calibrations.get(&mac))
                .or_else(|| s.calibrations.get(&c.mac))
                .cloned()
        });
        let lang = self.current_lang();
        let target_slot = controller_snap.as_ref().map(|c| c.slot).unwrap_or(0);

        let action = if let Some(ref mut editor) = self.profile_editor {
            render_profile_editor_1to1(
                ui,
                editor,
                &available_profiles,
                controller_snap.as_ref(),
                controller_calibration.as_ref(),
                self.own_hwnd,
                lang,
            )
        } else {
            EditorAction::None
        };

        match action {
            EditorAction::None => {}
            EditorAction::SaveAndClose(prof) => {
                match self.save_editor_profile(prof, &original_name) {
                    Ok(saved_name) => {
                        self.selected_profile_name = Some(saved_name);
                        self.close_profile_editor(ui.ctx());
                    }
                    Err(err) => self.set_temp_status(err),
                }
            }
            EditorAction::Apply(prof) => {
                self.clear_active_lightbar_preview();
                match self.save_editor_profile(prof, &original_name) {
                    Ok(saved_name) => {
                        self.selected_profile_name = Some(saved_name.clone());
                        if let Some(ref mut editor) = self.profile_editor {
                            editor.original_name = saved_name.clone();
                            editor.profile.name = saved_name;
                            editor.reset_lightbar_preview();
                        }
                    }
                    Err(err) => self.set_temp_status(err),
                }
            }
            EditorAction::Cancel => {
                self.close_profile_editor(ui.ctx());
            }
            EditorAction::TestRumbleMotor { heavy, light } => {
                self.send_cmd(IpcRequest::TestRumbleMotor {
                    slot: target_slot,
                    heavy,
                    light,
                });
            }
            EditorAction::PreviewLightbar(color) => {
                self.send_lightbar_preview(target_slot, color);
            }
            EditorAction::CalibrateGyro => {
                self.send_cmd(IpcRequest::CalibrateGyro { slot: target_slot });
            }
            EditorAction::CalibrateStickCenter => {
                self.send_cmd(IpcRequest::CalibrateStickCenter { slot: target_slot });
            }
            EditorAction::SaveCalibration { mac, calibration } => {
                self.send_cmd(IpcRequest::SaveControllerCalibration { mac, calibration });
            }
            EditorAction::ResetCalibration { mac } => {
                self.send_cmd(IpcRequest::ResetControllerCalibration { mac });
            }
            EditorAction::KeepWindowSize(size) => {
                self.kept_window_size = Some(size);
                self.set_temp_status(format!(
                    "Tamaño de ventana fijado al cerrar ({:.0}×{:.0} px).",
                    size[0], size[1]
                ));
            }
            EditorAction::Status(msg) => {
                self.set_temp_status(msg);
            }
        }
    }

    fn render_auto_profiles_tab(&mut self, ui: &mut egui::Ui) {
        let lang = self.current_lang();
        let Some(snap) = self.snapshot.clone() else {
            ui.centered_and_justified(|ui| {
                ui.label(tr(lang, "Esperando motor residente..."));
            });
            return;
        };

        let action = render_auto_profiles_tab_1to1(ui, &mut self.auto_profiles_ui, &snap, lang);
        self.handle_auto_profiles_action(action);
    }

    fn render_output_slots_tab(&mut self, ui: &mut egui::Ui) {
        let lang = self.current_lang();
        let pal = UiPalette::from_ui(ui);
        let (service_active, controllers, raw_slots) = match &self.snapshot {
            Some(s) => (
                s.service_active,
                s.controllers.clone(),
                s.output_slots.clone(),
            ),
            None => (false, Vec::new(), Vec::new()),
        };

        // Usa `snap.output_slots` reales; si viene vacío hace fallback a `snap.controllers`.
        let slots: Vec<OutputSlotSnapshot> = if !raw_slots.is_empty() {
            raw_slots
        } else {
            (0..8usize)
                .map(|slot| {
                    let ctrl = controllers.iter().find(|c| c.slot == slot);
                    let active = service_active && ctrl.is_some();
                    let input_label = match (active, ctrl) {
                        (true, Some(c)) => {
                            let short_mac: String = c.mac.chars().take(11).collect();
                            format!("{} ({} [{}])", slot + 1, c.kind.display_name(), short_mac)
                        }
                        _ => String::new(),
                    };
                    let current_target = if active {
                        ctrl.map(|c| c.output_target)
                    } else {
                        None
                    };
                    let xinput_index = match (active, ctrl) {
                        (true, Some(c))
                            if c.output_target == OutputTargetKind::Xbox360 && slot < 4 =>
                        {
                            Some((slot + 1) as u8)
                        }
                        _ => None,
                    };
                    OutputSlotSnapshot {
                        slot,
                        input_label,
                        current_target,
                        permanent: false,
                        xinput_index,
                        active,
                    }
                })
                .collect()
        };

        let selected_slot_info = self
            .selected_output_slot
            .and_then(|slot| slots.iter().find(|s| s.slot == slot));
        let selected_active = selected_slot_info.is_some_and(|s| s.active);
        let can_connect = match self.selected_output_slot {
            Some(_) => !selected_active,
            None => !service_active,
        };
        let can_disconnect = selected_active;

        // Fila inferior izquierda 1:1 con `OutputSlotManagerControl.xaml`: [ Conectar ]   [ Desconectar ] + opción Permanente
        egui::Panel::bottom("output_slots_buttons")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(pal.bg).inner_margin(egui::Margin {
                left: 6,
                right: 6,
                top: 12,
                bottom: 8,
            }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 28.0;
                    let connect_resp = draw_wpf_button(
                        ui,
                        tr(lang, "Conectar"),
                        Vec2::new(62.0, 24.0),
                        can_connect,
                    );
                    let mut connect_permanent_override: Option<(OutputTargetKind, bool)> = None;
                    if let Some(slot) = self.selected_output_slot {
                        connect_resp.context_menu(|ui| {
                            if ui.button("Conectar Xbox 360 (Dinámica)").clicked() {
                                connect_permanent_override = Some((OutputTargetKind::Xbox360, false));
                                ui.close();
                            }
                            if ui.button("Conectar Xbox 360 (Permanente)").clicked() {
                                connect_permanent_override = Some((OutputTargetKind::Xbox360, true));
                                ui.close();
                            }
                            if ui.button("Conectar DualShock 4 (Dinámica)").clicked() {
                                connect_permanent_override =
                                    Some((OutputTargetKind::DualShock4, false));
                                ui.close();
                            }
                            if ui.button("Conectar DualShock 4 (Permanente)").clicked() {
                                connect_permanent_override =
                                    Some((OutputTargetKind::DualShock4, true));
                                ui.close();
                            }
                        });
                        if let Some((target, permanent)) = connect_permanent_override {
                            self.slot_connect_target = target;
                            self.slot_connect_permanent = permanent;
                            self.send_cmd(IpcRequest::SlotConnect {
                                slot,
                                target,
                                permanent,
                            });
                        }
                    }
                    if connect_resp.clicked() {
                        if !service_active {
                            self.send_cmd(IpcRequest::SetServiceActive { active: true });
                        } else if let Some(slot) = self.selected_output_slot {
                            let target = selected_slot_info
                                .and_then(|s| s.current_target)
                                .unwrap_or(self.slot_connect_target);
                            self.send_cmd(IpcRequest::SlotConnect {
                                slot,
                                target,
                                permanent: self.slot_connect_permanent,
                            });
                        }
                    }
                    if draw_wpf_button(
                        ui,
                        tr(lang, "Desconectar"),
                        Vec2::new(78.0, 24.0),
                        can_disconnect,
                    )
                    .clicked()
                        && let Some(slot) = self.selected_output_slot
                    {
                        self.send_cmd(IpcRequest::SlotDisconnect { slot });
                    }
                    ui.checkbox(&mut self.slot_connect_permanent, tr(lang, "Permanente"))
                        .on_hover_text(
                            "Al conectar una ranura, la mantiene conectada de forma permanente en settings.toml (clic derecho en Conectar para elegir X360/DS4)",
                        );
                });
            });

        // Tabla directa sin GroupBox exterior, 5 columnas exactas: Entrada # | Actual | Solicitado | XInput # | Activo.
        let cols: [(&str, f32); 5] = [
            (tr(lang, "Entrada #"), 100.0),
            (tr(lang, "Actual"), 200.0),
            (tr(lang, "Solicitado"), 200.0),
            ("XInput #", 62.0),
            (tr(lang, "Activo"), 60.0),
        ];
        let cols_w: f32 = cols.iter().map(|(_, w)| *w).sum::<f32>() + (cols.len() as f32);

        egui::Frame::new()
            .fill(pal.bg)
            .inner_margin(egui::Margin {
                left: 4,
                right: 4,
                top: 8,
                bottom: 0,
            })
            .show(ui, |ui| {
                let box_w = ui.available_width().max(420.0);
                let box_h = ui.available_height().max(180.0);
                let row_w = box_w.max(cols_w);

                egui::Frame::new()
                    .fill(pal.bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .inner_margin(egui::Margin::ZERO)
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(box_w, box_h));
                        ui.set_max_size(Vec2::new(box_w, box_h));

                        egui::ScrollArea::both()
                            .id_salt("output_slots_table_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(row_w);
                                ui.spacing_mut().item_spacing.y = 0.0;

                                // Cabecera de 5 columnas con divisores verticales `#26324A`.
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    for (title, width) in cols {
                                        draw_fixed_cell(
                                            ui,
                                            Vec2::new(width, 22.0),
                                            egui::Layout::centered_and_justified(
                                                egui::Direction::LeftToRight,
                                            ),
                                            |ui| {
                                                ui.label(
                                                    egui::RichText::new(title)
                                                        .size(12.0)
                                                        .color(pal.text),
                                                );
                                            },
                                        );
                                        let (sep, _) = ui.allocate_exact_size(
                                            Vec2::new(1.0, 22.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().rect_filled(sep, 0.0, pal.border);
                                    }
                                });

                                let header_line = Rect::from_min_size(
                                    Pos2::new(ui.min_rect().left(), ui.cursor().top()),
                                    Vec2::new(row_w, 1.0),
                                );
                                ui.painter().rect_filled(header_line, 0.0, pal.border);
                                ui.add_space(1.0);

                                // 8 ranuras fijas (1..8) respaldadas por `snap.output_slots`.
                                for slot in 0..8usize {
                                    let info = slots.iter().find(|s| s.slot == slot);
                                    let is_active = info.is_some_and(|s| s.active);
                                    let selected = self.selected_output_slot == Some(slot);

                                    let (row_rect, row_resp) = ui.allocate_exact_size(
                                        Vec2::new(row_w, 20.0),
                                        egui::Sense::click(),
                                    );
                                    if selected {
                                        ui.painter().rect_filled(
                                            row_rect,
                                            CornerRadius::ZERO,
                                            ACCENT_CYAN,
                                        );
                                    } else if row_resp.hovered() {
                                        ui.painter().rect_filled(
                                            row_rect,
                                            CornerRadius::ZERO,
                                            pal.row_hover,
                                        );
                                    }
                                    if row_resp.clicked() {
                                        self.selected_output_slot = Some(slot);
                                        if let Some(s) = info {
                                            self.slot_connect_permanent = s.permanent;
                                            if let Some(t) = s.current_target {
                                                self.slot_connect_target = t;
                                            }
                                        }
                                    }

                                    let mut row_ui = ui.new_child(
                                        egui::UiBuilder::new()
                                            .max_rect(row_rect)
                                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                    );
                                    row_ui.spacing_mut().item_spacing.x = 0.0;

                                    let row_fg = if selected { Color32::WHITE } else { pal.text };
                                    let input_label = info
                                        .map(|s| s.input_label.as_str())
                                        .unwrap_or("");
                                    let actual_label = match info.and_then(|s| s.current_target) {
                                        Some(OutputTargetKind::DualShock4) => "DS4",
                                        Some(OutputTargetKind::Xbox360) => "X360",
                                        None => "Empty",
                                    };
                                    let requested_label = if info.is_some_and(|s| s.permanent) {
                                        "Permanent"
                                    } else {
                                        "Dynamic"
                                    };
                                    let xinput_label = info
                                        .and_then(|s| s.xinput_index)
                                        .filter(|&idx| (1..=4).contains(&idx))
                                        .map(|idx| idx.to_string())
                                        .unwrap_or_default();

                                    // Col 0: Entrada #
                                    draw_fixed_cell(
                                        &mut row_ui,
                                        Vec2::new(cols[0].1, 20.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add_space(6.0);
                                            ui.label(
                                                egui::RichText::new(input_label)
                                                    .size(12.0)
                                                    .color(row_fg),
                                            );
                                        },
                                    );
                                    row_ui.add_space(1.0);

                                    // Col 1: Actual
                                    draw_fixed_cell(
                                        &mut row_ui,
                                        Vec2::new(cols[1].1, 20.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add_space(6.0);
                                            ui.label(
                                                egui::RichText::new(actual_label)
                                                    .size(12.0)
                                                    .color(row_fg),
                                            );
                                        },
                                    );
                                    row_ui.add_space(1.0);

                                    // Col 2: Solicitado
                                    draw_fixed_cell(
                                        &mut row_ui,
                                        Vec2::new(cols[2].1, 20.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add_space(6.0);
                                            ui.label(
                                                egui::RichText::new(requested_label)
                                                    .size(12.0)
                                                    .color(row_fg),
                                            );
                                        },
                                    );
                                    row_ui.add_space(1.0);

                                    // Col 3: XInput #
                                    draw_fixed_cell(
                                        &mut row_ui,
                                        Vec2::new(cols[3].1, 20.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add_space(6.0);
                                            ui.label(
                                                egui::RichText::new(&xinput_label)
                                                    .size(12.0)
                                                    .color(row_fg),
                                            );
                                        },
                                    );
                                    row_ui.add_space(1.0);

                                    // Col 4: Activo (checkbox clicable sobre la ranura individual)
                                    let mut chk = is_active;
                                    let mut toggled_to: Option<bool> = None;
                                    draw_fixed_cell(
                                        &mut row_ui,
                                        Vec2::new(cols[4].1, 20.0),
                                        egui::Layout::centered_and_justified(
                                            egui::Direction::LeftToRight,
                                        ),
                                        |ui| {
                                            if ui.checkbox(&mut chk, "").changed() {
                                                toggled_to = Some(chk);
                                            }
                                        },
                                    );
                                    if let Some(target_active) = toggled_to {
                                        self.selected_output_slot = Some(slot);
                                        if target_active {
                                            if !service_active {
                                                self.send_cmd(IpcRequest::SetServiceActive {
                                                    active: true,
                                                });
                                            } else {
                                                let target = info
                                                    .and_then(|s| s.current_target)
                                                    .unwrap_or(self.slot_connect_target);
                                                let permanent =
                                                    info.is_some_and(|s| s.permanent)
                                                        || self.slot_connect_permanent;
                                                self.send_cmd(IpcRequest::SlotConnect {
                                                    slot,
                                                    target,
                                                    permanent,
                                                });
                                            }
                                        } else if is_active {
                                            self.send_cmd(IpcRequest::SlotDisconnect { slot });
                                        }
                                    }
                                }
                            });
                    });
            });
    }

    fn render_settings_tab(&mut self, ui: &mut egui::Ui) {
        let lang = self.current_lang();
        let Some(snap) = self.snapshot.clone() else {
            return;
        };

        match render_settings_tab_1to1(ui, &snap, &mut self.settings_draft, self.own_hwnd, lang) {
            SettingsAction::None => {}
            SettingsAction::SaveSettings(settings) => {
                self.send_cmd(IpcRequest::UpdateSettings { settings });
                self.sync_theme(ui.ctx());
            }
            SettingsAction::TestRumble => {
                self.send_cmd(IpcRequest::TestRumble { slot: 0 });
            }
            SettingsAction::CheckUpdates => {
                self.show_updates_modal = true;
                self.send_cmd(IpcRequest::CheckUpdates);
            }
            SettingsAction::OpenChangelog => {
                self.show_changelog_modal = true;
            }
            SettingsAction::OpenDeviceOptions => {
                self.show_device_options_modal = true;
            }
            SettingsAction::ShowStatus(msg) => {
                self.set_temp_status(msg);
            }
        }
    }

    fn render_log_tab(&mut self, ui: &mut egui::Ui) {
        let lang = self.current_lang();
        let pal = UiPalette::from_ui(ui);
        let logs = self
            .snapshot
            .as_ref()
            .map(|s| s.logs.clone())
            .unwrap_or_default();

        // Barra inferior de Registro 1:1 con MainWindow.xaml: sin borde extra envolviendo Exportar y Vaciar.
        egui::Panel::bottom("log_buttons")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(pal.bg).inner_margin(egui::Margin {
                left: 8,
                right: 8,
                top: 8,
                bottom: 8,
            }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if draw_wpf_button(ui, tr(lang, "Exportar"), Vec2::new(84.0, 22.0), true)
                        .clicked()
                        && let Some(dest) = pick_save_log_dialog(self.own_hwnd)
                    {
                        let content: String = logs
                            .iter()
                            .map(|e| format!("{}\t{}\r\n", e.timestamp, e.message))
                            .collect();
                        match std::fs::write(&dest, content) {
                            Ok(()) => {
                                self.set_temp_status("Registro exportado correctamente.".to_string());
                            }
                            Err(e) => {
                                self.set_temp_status(format!("Error exportando registro: {e}"));
                            }
                        }
                    }

                    ui.add_space(92.0);

                    let clear_w = ui.available_width().max(80.0);
                    if draw_wpf_button(ui, tr(lang, "Vaciar"), Vec2::new(clear_w, 22.0), true)
                        .clicked()
                    {
                        self.send_cmd(IpcRequest::ClearLogs);
                    }
                });
            });

        // Contenedor principal estilo ListView de WPF con borde `#26324A`, cabecera compacta 22 px y columna Fecha/Hora 168 px.
        let time_col_w = 168.0;
        egui::Frame::new()
            .fill(pal.bg)
            .inner_margin(egui::Margin {
                left: 2,
                right: 2,
                top: 4,
                bottom: 0,
            })
            .show(ui, |ui| {
                let box_w = ui.available_width().max(320.0);
                let box_h = ui.available_height().max(120.0);
                egui::Frame::new()
                    .fill(pal.bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .inner_margin(egui::Margin::ZERO)
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(box_w, box_h));
                        ui.set_max_size(Vec2::new(box_w, box_h));
                        ui.spacing_mut().item_spacing.y = 0.0;

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            draw_fixed_cell(
                                ui,
                                Vec2::new(time_col_w, 22.0),
                                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(tr(lang, "Fecha / Hora"))
                                            .size(12.0)
                                            .color(pal.text),
                                    );
                                },
                            );
                            let (sep, _) =
                                ui.allocate_exact_size(Vec2::new(1.0, 22.0), egui::Sense::hover());
                            ui.painter().rect_filled(sep, 0.0, pal.border);

                            let msg_w = (box_w - time_col_w - 1.0).max(120.0);
                            draw_fixed_cell(
                                ui,
                                Vec2::new(msg_w, 22.0),
                                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(tr(lang, "Mensaje"))
                                            .size(12.0)
                                            .color(pal.text),
                                    );
                                },
                            );
                        });

                        let header_line = Rect::from_min_size(
                            Pos2::new(ui.min_rect().left(), ui.cursor().top()),
                            Vec2::new(box_w, 1.0),
                        );
                        ui.painter().rect_filled(header_line, 0.0, pal.border);
                        ui.add_space(1.0);

                        egui::ScrollArea::both()
                            .id_salt("log_scroll_1to1")
                            .stick_to_bottom(true)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.add_space(2.0);
                                for entry in &logs {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        draw_fixed_cell(
                                            ui,
                                            Vec2::new(time_col_w, 18.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add_space(6.0);
                                                ui.label(
                                                    egui::RichText::new(&entry.timestamp)
                                                        .size(12.0)
                                                        .color(pal.text),
                                                );
                                            },
                                        );
                                        // 1 px del divisor vertical + 8 px de padding izquierdo para `Mensaje`.
                                        ui.add_space(9.0);
                                        let col = if entry.warning {
                                            BAT_RED
                                        } else {
                                            pal.text
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&entry.message)
                                                    .size(12.0)
                                                    .color(col),
                                            )
                                            .extend(),
                                        );
                                    });
                                }
                            });
                    });
            });
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        let lang = self.current_lang();

        if let Some(snap) = self.snapshot.clone() {
            let auto_action = render_auto_profiles_modals(
                ctx,
                &mut self.auto_profiles_ui,
                &snap,
                self.own_hwnd,
                lang,
            );
            self.handle_auto_profiles_action(auto_action);
        }

        if let Some((slot, mut rgb)) = self.color_picker_slot {
            let mut open = true;
            let mut live_changed = false;
            let mut apply_and_close = false;
            let mut reset_to_profile = false;
            let mut cancel_clicked = false;
            egui::Window::new(format!("Color barra de luz · Mando #{}", slot + 1))
                .collapsible(false)
                .resizable(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    let pal = UiPalette::from_ui(ui);
                    let mut c32 = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                    if egui::color_picker::color_picker_color32(
                        ui,
                        &mut c32,
                        egui::color_picker::Alpha::Opaque,
                    ) {
                        rgb = [c32.r(), c32.g(), c32.b()];
                        live_changed = true;
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        const QUICK_PRESETS: [(&str, [u8; 3]); 8] = [
                            ("Cian Apex", [8, 145, 178]),
                            ("Azul PS", [0, 0, 255]),
                            ("Rojo", [255, 0, 0]),
                            ("Verde", [0, 220, 60]),
                            ("Morado", [168, 85, 247]),
                            ("Amarillo", [250, 204, 21]),
                            ("Blanco", [255, 255, 255]),
                            ("Apagado", [0, 0, 0]),
                        ];
                        for (name, preset) in QUICK_PRESETS {
                            let (r, resp) =
                                ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::click());
                            ui.painter().rect_filled(
                                r,
                                CornerRadius::ZERO,
                                Color32::from_rgb(preset[0], preset[1], preset[2]),
                            );
                            ui.painter().rect_stroke(
                                r,
                                CornerRadius::ZERO,
                                Stroke::new(1.0, pal.border),
                                egui::StrokeKind::Inside,
                            );
                            if resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(name)
                                .clicked()
                            {
                                rgb = preset;
                                live_changed = true;
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if draw_wpf_button(ui, tr(lang, "Aplicar"), Vec2::new(72.0, 24.0), true)
                            .clicked()
                        {
                            apply_and_close = true;
                        }
                        if draw_wpf_button(
                            ui,
                            if lang == UiLang::En {
                                "Use profile color"
                            } else {
                                "Color del perfil"
                            },
                            Vec2::new(108.0, 24.0),
                            true,
                        )
                        .clicked()
                        {
                            reset_to_profile = true;
                        }
                        if draw_wpf_button(ui, tr(lang, "Cancelar"), Vec2::new(72.0, 24.0), true)
                            .clicked()
                        {
                            cancel_clicked = true;
                        }
                    });
                });

            if reset_to_profile {
                self.active_preview_slot = None;
                self.send_cmd(IpcRequest::ClearSlotLightbarColor { slot });
                self.color_picker_slot = None;
            } else if apply_and_close {
                self.active_preview_slot = None;
                self.send_cmd(IpcRequest::SetSlotLightbarColor {
                    slot,
                    color: RgbColor::new(rgb[0], rgb[1], rgb[2]),
                });
                self.color_picker_slot = None;
            } else if !open || cancel_clicked {
                self.clear_active_lightbar_preview();
                self.color_picker_slot = None;
            } else {
                if live_changed
                    && self
                        .last_picker_preview_at
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(28))
                {
                    self.last_picker_preview_at = Some(Instant::now());
                    self.send_lightbar_preview(slot, Some(RgbColor::new(rgb[0], rgb[1], rgb[2])));
                }
                self.color_picker_slot = Some((slot, rgb));
            }
        }

        if self.show_device_options_modal {
            let mut open = true;
            let mut minimize_to_tray = false;
            let mut stop_engine = false;
            let mut updated_settings = None;
            let snap_opt = self.snapshot.clone();
            egui::Window::new(format!(
                "{} — Motor ApexPad Rust",
                tr(lang, "Opciones de dispositivo")
            ))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                if let Some(ref s) = snap_opt {
                    let vigem_txt = if s.vigem_connected {
                        tr(lang, "ViGEmBus: Conectado")
                    } else {
                        tr(lang, "ViGEmBus: No detectado")
                    };
                    ui.label(
                        egui::RichText::new(vigem_txt)
                            .color(if s.vigem_connected { BAT_GREEN } else { BAT_RED })
                            .strong(),
                    );
                    ui.label(format!(
                        "HidHide: {}",
                        if s.hidhide_available {
                            tr(lang, "Disponible")
                        } else {
                            tr(lang, "No instalado (modo compartido)")
                        }
                    ));
                    ui.label(format!(
                        "Motor residente: PID {} · RAM privada: {:.2} MB",
                        s.engine_pid, s.engine_ram_mb
                    ));
                    ui.add_space(6.0);

                    // Checkboxes interactivos reales por familia de mando + registro detallado.
                    let mut cfg = s.settings.clone();
                    let mut cfg_dirty = false;
                    ui.strong("Familias de dispositivos habilitadas:");
                    cfg_dirty |= ui
                        .checkbox(&mut cfg.enable_ds4, "DualShock 4 (v1 / v2 / Dongle)")
                        .changed();
                    cfg_dirty |= ui
                        .checkbox(&mut cfg.enable_dualsense, "DualSense / DualSense Edge")
                        .changed();
                    cfg_dirty |= ui
                        .checkbox(&mut cfg.enable_switch_pro, "Nintendo Switch Pro Controller")
                        .changed();
                    cfg_dirty |= ui
                        .checkbox(&mut cfg.enable_joycon, "Nintendo Joy-Con (L / R)")
                        .changed();
                    ui.add_space(4.0);
                    cfg_dirty |= ui
                        .checkbox(&mut cfg.verbose_log, tr(lang, "Registro detallado (Verbose)"))
                        .changed();
                    if cfg_dirty {
                        updated_settings = Some(cfg);
                    }

                    ui.add_space(4.0);
                    let udp_status = if s.udp_active {
                        format!("Activo ({}:{})", s.settings.udp_ip, s.settings.udp_port)
                    } else {
                        tr(lang, "Inactivo").to_string()
                    };
                    ui.label(
                        egui::RichText::new(format!("Servidor UDP DSU (Cemuhook): {udp_status}"))
                            .color(if s.udp_active { BAT_GREEN } else { Color32::GRAY }),
                    );
                    let osc_status = if s.osc_active {
                        match (s.settings.use_osc_server, s.settings.use_osc_sender) {
                            (true, true) => format!(
                                "Activo (receptor :{}, emisor {}:{})",
                                s.settings.osc_port,
                                s.settings.osc_sender_ip,
                                s.settings.osc_sender_port
                            ),
                            (true, false) => format!("Activo (receptor :{})", s.settings.osc_port),
                            (false, true) => format!(
                                "Activo (emisor {}:{})",
                                s.settings.osc_sender_ip, s.settings.osc_sender_port
                            ),
                            (false, false) => "Activo".to_string(),
                        }
                    } else {
                        tr(lang, "Inactivo").to_string()
                    };
                    ui.label(
                        egui::RichText::new(format!("Servicio OSC 1.0: {osc_status}"))
                            .color(if s.osc_active { BAT_GREEN } else { Color32::GRAY }),
                    );
                    let auto_status = if s.auto_profiles.enabled {
                        if s.active_foreground_app.is_empty() {
                            format!("Activo ({} reglas)", s.auto_profiles.rules.len())
                        } else {
                            format!(
                                "Activo ({} reglas · {})",
                                s.auto_profiles.rules.len(),
                                s.active_foreground_app
                            )
                        }
                    } else {
                        format!(
                            "{} ({} reglas)",
                            tr(lang, "Desactivado"),
                            s.auto_profiles.rules.len()
                        )
                    };
                    ui.label(
                        egui::RichText::new(format!("Perfiles automáticos: {auto_status}"))
                            .color(if s.auto_profiles.enabled {
                                BAT_GREEN
                            } else {
                                Color32::GRAY
                            }),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr(lang, "Minimizar a bandeja")).clicked() {
                            minimize_to_tray = true;
                        }
                        if ui.button(tr(lang, "Cerrar motor completo")).clicked() {
                            stop_engine = true;
                        }
                    });
                } else {
                    ui.label(tr(lang, "Esperando respuesta del motor residente..."));
                }
            });
            if let Some(settings) = updated_settings {
                self.send_cmd(IpcRequest::UpdateSettings { settings });
            }
            if stop_engine {
                if !self.engine_stop_sent {
                    self.engine_stop_sent = true;
                    let _ = send_ipc_request(&IpcRequest::StopEngine);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else if minimize_to_tray {
                self.minimize_only_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            self.show_device_options_modal = open;
        }

        if self.show_updates_modal {
            let mut open = true;
            let mut close_clicked = false;
            let mut recheck = false;
            let release_info = self
                .snapshot
                .as_ref()
                .and_then(|s| s.latest_release_info.clone());
            egui::Window::new(tr(lang, "Actualizaciones"))
                .collapsible(false)
                .resizable(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.set_min_width(360.0);
                    ui.strong("ApexPad Rust — GitHub Releases");
                    ui.add_space(6.0);
                    match release_info {
                        Some(ref info) if !info.trim().is_empty() => {
                            ui.label(info);
                        }
                        _ => {
                            ui.label(if lang == UiLang::En {
                                "Checking latest version on GitHub..."
                            } else {
                                "Consultando la última versión en GitHub..."
                            });
                        }
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if draw_wpf_button(
                            ui,
                            if lang == UiLang::En {
                                "Open Releases"
                            } else {
                                "Abrir Releases"
                            },
                            Vec2::new(112.0, 22.0),
                            true,
                        )
                        .clicked()
                        {
                            let explorer = windows_system_dir().join("explorer.exe");
                            let _ = Command::new(explorer)
                                .arg("https://github.com/Flavio6931/ApexPad/releases")
                                .spawn();
                        }
                        if draw_wpf_button(ui, tr(lang, "Actualizar"), Vec2::new(92.0, 22.0), true)
                            .clicked()
                        {
                            recheck = true;
                        }
                        if draw_wpf_button(ui, tr(lang, "Cerrar"), Vec2::new(72.0, 22.0), true)
                            .clicked()
                        {
                            close_clicked = true;
                        }
                    });
                });
            if recheck {
                self.send_cmd(IpcRequest::CheckUpdates);
            }
            self.show_updates_modal = open && !close_clicked;
        }

        if self.show_changelog_modal {
            let mut open = true;
            egui::Window::new(format!("{} — ApexPad", tr(lang, "Registro de cambios")))
                .collapsible(false)
                .resizable(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.strong("v0.2.0 (Fase 2 — Multi-Mando, UDP DSU, OSC y Auto-Perfiles)");
                    ui.label("• Protocolos nativos DualShock 4, DualSense/Edge, Switch Pro y Joy-Con (L/R).");
                    ui.label("• Servidor UDP Cemuhook DSU (1001) con IMU/touchpad y filtro 1€ para giroscopio.");
                    ui.label("• Servicio OSC 1.0 (control y telemetría), perfiles automáticos por ventana y remapeo extendido.");
                    ui.label("• Curvas Bézier personalizadas, ranuras permanentes, temas Claro/Oscuro e idioma ES/EN.");
                    ui.add_space(6.0);
                    ui.strong("v0.1.0 (Edición Rust Nativa)");
                    ui.label("• Motor residente nativo en Rust (~2 MB RAM privada, 1000 Hz DS4 USB/BT).");
                    ui.label("• Interfaz clásica 1:1 bajo demanda (--ui) que libera 100% de RAM al cerrar.");
                    ui.label("• Persistencia completa en %APPDATA%\\ApexPadRust\\settings.toml y perfiles TOML.");
                });
            self.show_changelog_modal = open;
        }

        if self.show_about_modal {
            let mut open = true;
            egui::Window::new("Acerca de ApexPad (Rust Edition)")
                .collapsible(false)
                .resizable(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.strong("ApexPad Rust v0.2.0 (GPLv3)");
                    ui.label("Autor: Flavio Morales (Flavio6931)");
                    ui.add_space(6.0);
                    ui.label("• Clic izquierdo en bandeja: abrir ventana");
                    ui.label("• Cerrar ventana: minimiza a bandeja y libera 100% de RAM/VRAM de la UI");
                    ui.label("• Detener/Iniciar: pausa o reanuda el mapeo sin cerrar la bandeja");
                });
            self.show_about_modal = open;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apexpad_core::state::OutputTargetKind;

    #[test]
    fn format_controller_id_label_closes_paren_and_is_utf8_safe() {
        assert_eq!(
            format_controller_id_label("DS4 v.2", "AA:BB:CC:DD:EE:FF"),
            "DS4 v.2 (AA:BB:CC:DD)"
        );
        assert_eq!(
            format_controller_id_label("DualSense", "11:22"),
            "DualSense (11:22)"
        );
        // UTF-8 multibyte nunca debe provocar panic al truncar a 11 caracteres.
        assert_eq!(
            format_controller_id_label("DS4", "áéíóúñÁÉÍÓÚÑ123"),
            "DS4 (áéíóúñÁÉÍÓÚ)"
        );
    }

    #[test]
    fn rust_ui_executable_matching_never_targets_csharp_apexpad() {
        let rust_desktop = r"C:\Users\Player\Desktop\ApexPad-Rust.exe";
        let rust_cargo = r"C:\Repo\ApexPad\rust\target\release\apexpad.exe";
        let csharp_wpf = r"C:\Repo\ApexPad\ApexPad\bin\Release\ApexPad.exe";

        assert!(is_matching_rust_ui_executable(rust_desktop, Some(rust_desktop)));
        assert!(is_matching_rust_ui_executable(
            r"\\?\C:\Users\Player\Desktop\ApexPad-Rust.exe",
            Some(rust_desktop)
        ));
        assert!(!is_matching_rust_ui_executable(csharp_wpf, Some(rust_desktop)));

        assert!(is_matching_rust_ui_executable(rust_cargo, Some(rust_cargo)));
        assert!(!is_matching_rust_ui_executable(csharp_wpf, Some(rust_cargo)));
        assert!(is_matching_rust_ui_executable(rust_desktop, Some(rust_cargo)));
    }

    #[test]
    fn import_profile_from_path_supports_toml_and_xml_and_enforces_size_and_default_guards() {
        let dir = std::env::temp_dir().join(format!("apexpad_ui_imp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        // 1) XML válido llamado Default.xml se importa renombrado para proteger Default.
        let xml_path = dir.join("Default.xml");
        std::fs::write(
            &xml_path,
            "<DS4Windows><OutputContDevice>DS4</OutputContDevice><LSDeadZone>12</LSDeadZone></DS4Windows>",
        )
        .expect("write xml");
        let xml_prof = import_profile_from_path(&xml_path).expect("import xml");
        assert_eq!(xml_prof.name, "Default (Importado)");
        assert_eq!(xml_prof.output_target, OutputTargetKind::DualShock4);

        // 2) TOML válido se importa con nombre canónico.
        let mut custom = ProfileConfig::default_x360();
        custom.name = "Competitivo.toml".to_string();
        let toml_path = dir.join("Competitivo.toml");
        std::fs::write(&toml_path, toml::to_string_pretty(&custom).unwrap()).expect("write toml");
        let toml_prof = import_profile_from_path(&toml_path).expect("import toml");
        assert_eq!(toml_prof.name, "Competitivo");

        // 3) TOML intentando sobrescribir Default se rechaza.
        let mut bad_def = ProfileConfig::default_x360();
        bad_def.name = "default.toml".to_string();
        let bad_def_path = dir.join("bad_def.toml");
        std::fs::write(&bad_def_path, toml::to_string_pretty(&bad_def).unwrap())
            .expect("write bad default");
        assert!(import_profile_from_path(&bad_def_path).is_err());

        // 4) Archivo > 1 MiB se rechaza antes de parsear.
        let huge_path = dir.join("huge.toml");
        std::fs::write(&huge_path, vec![b' '; (MAX_PROFILE_IMPORT_BYTES as usize) + 16])
            .expect("write huge");
        assert!(import_profile_from_path(&huge_path).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dark_theme_and_fixed_cell_split_button_render_cleanly() {
        let ctx = egui::Context::default();
        apply_apexpad_dark_theme(&ctx);
        let style = ctx.global_style();
        assert!(!style.spacing.scroll.floating);
        assert_eq!(style.spacing.scroll.bar_width, 12.0);
        assert_eq!(style.visuals.text_edit_bg_color, Some(INPUT_BG));
        assert_eq!(style.visuals.widgets.inactive.weak_bg_fill, INPUT_BG);
        assert_eq!(style.visuals.selection.bg_fill, ACCENT_CYAN);

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let r1 = draw_fixed_cell(
                ui,
                Vec2::new(96.0, 24.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.label("100%");
                },
            );
            assert!((r1.width() - 96.0).abs() < 0.01);
            let split = draw_wpf_split_button(ui, "test_split", "Editar", Vec2::new(66.0, 20.0), false);
            assert!(!split.primary_clicked && !split.dropdown_clicked);
            assert!((split.rect.width() - 66.0).abs() < 0.01);
        });
        out.textures_delta.clear();

        // Tema claro y oscuro conmutan `dark_mode` y preservan los colores exactos del tema oscuro.
        apply_apexpad_theme(&ctx, true);
        assert!(!ctx.global_style().visuals.dark_mode);
        apply_apexpad_theme(&ctx, false);
        assert!(ctx.global_style().visuals.dark_mode);
        assert_eq!(ctx.global_style().visuals.panel_fill, BG_DARK);
        assert_eq!(ctx.global_style().visuals.window_stroke, Stroke::new(1.0, BORDER_DARK));
        assert!(resolve_light_mode(1));
        assert!(!resolve_light_mode(2));
    }
}
