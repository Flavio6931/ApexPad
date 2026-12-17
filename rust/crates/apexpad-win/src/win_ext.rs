//! Utilidades Win32 extendidas: ventana en primer plano, apps visibles, inicio con Windows,
//! desconexión Bluetooth, inyección de teclado/ratón (`SendInput`), enumeración de monitores,
//! tema de Windows, lanzamiento seguro de ejecutables, actualización HTTPS WinHTTP y selector nativo de carpetas.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;

use windows_sys::Win32::Devices::Bluetooth::{
    BLUETOOTH_FIND_RADIO_PARAMS, BluetoothFindFirstRadio, BluetoothFindNextRadio,
    BluetoothFindRadioClose, HBLUETOOTH_RADIO_FIND,
};
use windows_sys::Win32::Foundation::{
    BOOL, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, FALSE, GetLastError,
    HANDLE, HWND, LPARAM, MAX_PATH, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK, TRUE,
};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
    WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE,
    REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, MapVirtualKeyW, SendInput, VK_APPS, VK_DELETE, VK_DIVIDE, VK_DOWN, VK_END, VK_HOME,
    VK_INSERT, VK_LEFT, VK_LWIN, VK_NEXT, VK_NUMLOCK, VK_PRIOR, VK_RCONTROL, VK_RIGHT, VK_RMENU,
    VK_RWIN, VK_SNAPSHOT, VK_UP,
};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{
    BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW,
    SHGetPathFromIDListW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, MONITORINFOF_PRIMARY, SM_CXSCREEN,
    SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::sys::{OwnedHandle, to_wide_null};

const STARTUP_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_VALUE_NAME: &str = "ApexPadRust";
const PERSONALIZE_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const APPS_USE_LIGHT_THEME_VALUE: &str = "AppsUseLightTheme";
const IOCTL_BTH_DISCONNECT_DEVICE: u32 = 0x0041_000C;
const MAX_TITLE_UTF16: usize = 1024;
const MAX_IMAGE_PATH_UTF16: usize = 32768;
const MAX_BT_RADIOS: usize = 64;
const MAX_DISPLAY_MONITORS: usize = 64;
const MAX_PROFILE_PROGRAM_PATH_LEN: usize = 4096;
const WINHTTP_USER_AGENT: &str = "ApexPad-Rust/0.2.0";
const WINHTTP_TIMEOUT_MS: i32 = 4000;
const GITHUB_API_HOST: &str = "api.github.com";
const HTTPS_PORT: u16 = 443;
const MAX_GITHUB_RELEASE_BYTES: usize = 128 * 1024;
const GITHUB_HTML_URL_PREFIX: &str = "https://github.com/";

/// Rectángulo de un monitor (o escritorio virtual completo en índice `0`) en coordenadas de escritorio Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayMonitorRect {
    pub index: u8,
    pub label: String,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl DisplayMonitorRect {
    /// Devuelve la tupla `(left, top, width, height)` compatible con [`send_mouse_move_abs`].
    #[inline]
    pub const fn rect(&self) -> (i32, i32, i32, i32) {
        (self.left, self.top, self.width, self.height)
    }
}

/// Resultado validado de la comprobación de última versión en GitHub Releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseCheckResult {
    pub tag: String,
    pub html_url: String,
}

/// Guardia RAII para handles `HINTERNET` de WinHTTP (`WinHttpCloseHandle`).
struct OwnedWinHttpHandle(*mut core::ffi::c_void);

impl OwnedWinHttpHandle {
    fn from_raw(raw: *mut core::ffi::c_void) -> Option<Self> {
        if raw.is_null() {
            None
        } else {
            Some(Self(raw))
        }
    }

    #[inline]
    fn as_raw(&self) -> *mut core::ffi::c_void {
        self.0
    }
}

impl Drop for OwnedWinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// Información del proceso y ventana asociada para el motor de perfiles automáticos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundWindowInfo {
    pub exe_path: String,
    pub exe_name: String,
    pub window_title: String,
}

/// Guardia RAII para claves abiertas del Registro de Windows (`HKEY`).
struct OwnedRegKey(HKEY);

impl OwnedRegKey {
    #[inline]
    fn as_raw(&self) -> HKEY {
        self.0
    }
}

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

/// Guardia RAII para el enumerador de radios Bluetooth de `BluetoothAPIs.dll`.
struct OwnedBtRadioFind(HBLUETOOTH_RADIO_FIND);

impl OwnedBtRadioFind {
    fn from_raw(raw: HBLUETOOTH_RADIO_FIND) -> Option<Self> {
        if raw.is_null() {
            None
        } else {
            Some(Self(raw))
        }
    }

    #[inline]
    fn as_raw(&self) -> HBLUETOOTH_RADIO_FIND {
        self.0
    }
}

impl Drop for OwnedBtRadioFind {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                BluetoothFindRadioClose(self.0);
            }
        }
    }
}

/// Obtiene la ruta de ejecutable, nombre base y título de la ventana actualmente en primer plano.
pub fn get_foreground_window_info() -> Option<ForegroundWindowInfo> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }
    query_window_info(hwnd)
}

/// Enumera las aplicaciones con ventanas visibles y título no vacío, deduplicadas por ruta de ejecutable.
pub fn list_visible_window_apps() -> Vec<ForegroundWindowInfo> {
    struct Collector {
        apps: Vec<ForegroundWindowInfo>,
        seen_paths: HashSet<String>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if hwnd.is_null() || lparam == 0 {
            return TRUE;
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if unsafe { IsWindowVisible(hwnd) } == 0 {
                return;
            }
            if unsafe { GetWindowTextLengthW(hwnd) } <= 0 {
                return;
            }
            let Some(info) = query_window_info(hwnd) else {
                return;
            };
            if info.exe_path.is_empty() || info.window_title.trim().is_empty() {
                return;
            }
            let collector = unsafe { &mut *(lparam as *mut Collector) };
            let key = info.exe_path.to_lowercase();
            if collector.seen_paths.insert(key) {
                collector.apps.push(info);
            }
        }));
        TRUE
    }

    let mut collector = Collector {
        apps: Vec::new(),
        seen_paths: HashSet::new(),
    };
    unsafe {
        EnumWindows(
            Some(enum_proc),
            (&mut collector as *mut Collector) as LPARAM,
        );
    }

    collector.apps.sort_by(|a, b| {
        a.exe_name
            .to_lowercase()
            .cmp(&b.exe_name.to_lowercase())
            .then_with(|| a.window_title.to_lowercase().cmp(&b.window_title.to_lowercase()))
    });
    collector.apps
}

/// Valida la ruta del ejecutable contra inyección de comillas o caracteres de control y construye el comando de arranque.
pub fn format_startup_command(exe_path: &Path) -> Result<String, String> {
    let raw = exe_path
        .to_str()
        .ok_or_else(|| "La ruta del ejecutable contiene caracteres UTF-8 inválidos".to_string())?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("La ruta del ejecutable no puede estar vacía".to_string());
    }
    if trimmed.len() > 1024 {
        return Err("La ruta del ejecutable excede la longitud máxima permitida".to_string());
    }
    if !Path::new(trimmed).is_absolute() {
        return Err("La ruta de inicio automático debe ser absoluta".to_string());
    }
    if trimmed
        .chars()
        .any(|c| c == '"' || c.is_control() || matches!(c, '<' | '>' | '|' | '?' | '*'))
    {
        return Err("La ruta del ejecutable contiene caracteres prohibidos".to_string());
    }

    Ok(format!("\"{trimmed}\" --minimized"))
}

/// Habilita o deshabilita el inicio automático de ApexPad en `HKCU\...\Run` sin privilegios de administrador.
pub fn set_run_at_startup(enabled: bool, exe_path: &Path) -> Result<(), String> {
    let subkey = to_wide_null(STARTUP_RUN_SUBKEY);
    let value_name = to_wide_null(STARTUP_VALUE_NAME);

    if enabled {
        let command = format_startup_command(exe_path)?;
        let wide_cmd = to_wide_null(&command);

        let mut raw_key: HKEY = ptr::null_mut();
        let open_status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                ptr::null(),
                &mut raw_key,
                ptr::null_mut(),
            )
        };
        if open_status != ERROR_SUCCESS || raw_key.is_null() {
            return Err(format!(
                "No se pudo abrir la clave HKCU\\...\\Run (código {open_status})"
            ));
        }
        let key = OwnedRegKey(raw_key);

        let byte_len = u32::try_from(wide_cmd.len().saturating_mul(2))
            .map_err(|_| "Longitud del comando de inicio inválida".to_string())?;
        let set_status = unsafe {
            RegSetValueExW(
                key.as_raw(),
                value_name.as_ptr(),
                0,
                REG_SZ,
                wide_cmd.as_ptr().cast(),
                byte_len,
            )
        };
        if set_status != ERROR_SUCCESS {
            return Err(format!(
                "No se pudo escribir el valor de inicio automático (código {set_status})"
            ));
        }
        Ok(())
    } else {
        let mut raw_key: HKEY = ptr::null_mut();
        let open_status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut raw_key,
            )
        };
        if open_status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if open_status != ERROR_SUCCESS || raw_key.is_null() {
            return Err(format!(
                "No se pudo abrir la clave HKCU\\...\\Run (código {open_status})"
            ));
        }
        let key = OwnedRegKey(raw_key);

        let del_status = unsafe { RegDeleteValueW(key.as_raw(), value_name.as_ptr()) };
        if del_status == ERROR_SUCCESS || del_status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!(
                "No se pudo eliminar el valor de inicio automático (código {del_status})"
            ))
        }
    }
}

/// Comprueba si existe la entrada `ApexPadRust` en `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn is_run_at_startup_enabled() -> bool {
    let subkey = to_wide_null(STARTUP_RUN_SUBKEY);
    let value_name = to_wide_null(STARTUP_VALUE_NAME);

    let mut raw_key: HKEY = ptr::null_mut();
    let open_status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut raw_key,
        )
    };
    if open_status != ERROR_SUCCESS || raw_key.is_null() {
        return false;
    }
    let key = OwnedRegKey(raw_key);

    let mut value_type = 0u32;
    let mut byte_len = 0u32;
    let query_status = unsafe {
        RegQueryValueExW(
            key.as_raw(),
            value_name.as_ptr(),
            ptr::null(),
            &mut value_type,
            ptr::null_mut(),
            &mut byte_len,
        )
    };
    query_status == ERROR_SUCCESS && value_type == REG_SZ && byte_len > 2
}

/// Convierte una dirección MAC Bluetooth (`AA:BB:CC:DD:EE:FF`, `AA-BB-CC-DD-EE-FF` o `AABBCCDDEEFF`) a `BTH_ADDR` (`u64`).
pub fn parse_mac_to_bth_addr(mac: &str) -> Option<u64> {
    let trimmed = mac.trim();
    let bytes: [u8; 6] = if trimmed.len() == 17 {
        let sep = trimmed.as_bytes()[2];
        if sep != b':' && sep != b'-' {
            return None;
        }
        let mut parsed = [0u8; 6];
        let mut count = 0usize;
        for part in trimmed.split(sep as char) {
            if count >= 6 || part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            parsed[count] = u8::from_str_radix(part, 16).ok()?;
            count += 1;
        }
        if count != 6 {
            return None;
        }
        parsed
    } else if trimmed.len() == 12 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut parsed = [0u8; 6];
        for (i, chunk) in trimmed.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            let hex = std::str::from_utf8(chunk).ok()?;
            parsed[i] = u8::from_str_radix(hex, 16).ok()?;
        }
        parsed
    } else {
        return None;
    };

    let mut addr = 0u64;
    for byte in bytes {
        addr = (addr << 8) | (byte as u64);
    }
    Some(addr)
}

/// Desconecta un dispositivo Bluetooth emparejado enviando `IOCTL_BTH_DISCONNECT_DEVICE` a los radios locales.
pub fn disconnect_bluetooth_device(mac: &str) -> bool {
    let Some(bth_addr) = parse_mac_to_bth_addr(mac) else {
        return false;
    };
    if bth_addr == 0 {
        return false;
    }

    let addr_le = bth_addr.to_le_bytes();
    let params = BLUETOOTH_FIND_RADIO_PARAMS {
        dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
    };

    let mut raw_radio: HANDLE = ptr::null_mut();
    let raw_find = unsafe { BluetoothFindFirstRadio(&params, &mut raw_radio) };
    let Some(find_guard) = OwnedBtRadioFind::from_raw(raw_find) else {
        return false;
    };

    for i in 0..MAX_BT_RADIOS {
        if let Some(radio) = OwnedHandle::from_raw(raw_radio) {
            let mut bytes_returned = 0u32;
            let ok = unsafe {
                DeviceIoControl(
                    radio.as_raw(),
                    IOCTL_BTH_DISCONNECT_DEVICE,
                    addr_le.as_ptr().cast(),
                    addr_le.len() as u32,
                    ptr::null_mut(),
                    0,
                    &mut bytes_returned,
                    ptr::null_mut(),
                ) != 0
            };
            if ok {
                return true;
            }
        }

        if i + 1 == MAX_BT_RADIOS {
            break;
        }

        raw_radio = ptr::null_mut();
        let has_next = unsafe { BluetoothFindNextRadio(find_guard.as_raw(), &mut raw_radio) };
        if has_next == 0 {
            break;
        }
    }

    false
}

/// Guardia RAII para inicialización COM STA requerida por `SHBrowseForFolderW` con `BIF_NEWDIALOGSTYLE`.
struct ComStaGuard {
    should_uninit: bool,
    sta_available: bool,
}

impl ComStaGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        if hr == S_OK || hr == S_FALSE {
            Self {
                should_uninit: true,
                sta_available: true,
            }
        } else {
            Self {
                should_uninit: false,
                sta_available: hr != RPC_E_CHANGED_MODE,
            }
        }
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Guardia RAII para un `ITEMIDLIST` devuelto por `SHBrowseForFolderW` (`CoTaskMemFree`).
struct OwnedPidl(*mut ITEMIDLIST);

impl Drop for OwnedPidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(self.0.cast());
            }
        }
    }
}

fn build_mouse_move_input(dx: i32, dy: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn build_mouse_button_input(left: bool, down: bool) -> INPUT {
    let dw_flags = match (left, down) {
        (true, true) => MOUSEEVENTF_LEFTDOWN,
        (true, false) => MOUSEEVENTF_LEFTUP,
        (false, true) => MOUSEEVENTF_RIGHTDOWN,
        (false, false) => MOUSEEVENTF_RIGHTUP,
    };
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: dw_flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Envía un desplazamiento relativo de puntero de ratón mediante Win32 `SendInput` (soporte Touchpad-as-Mouse).
pub fn send_mouse_move(dx: i32, dy: i32) {
    if dx == 0 && dy == 0 {
        return;
    }
    let input = build_mouse_move_input(dx, dy);
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Envía pulsación o liberación del botón izquierdo (`left = true`) o derecho (`left = false`) vía `SendInput`.
pub fn send_mouse_button(left: bool, down: bool) {
    let input = build_mouse_button_input(left, down);
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

fn virtual_screen_rect() -> (i32, i32, i32, i32) {
    let left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let width = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    if width > 0 && height > 0 {
        (left, top, width, height)
    } else {
        let fallback_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1);
        let fallback_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1);
        (0, 0, fallback_w, fallback_h)
    }
}

fn compute_abs_mouse_coords(
    norm_x: f32,
    norm_y: f32,
    monitor_rect: Option<(i32, i32, i32, i32)>,
    virtual_rect: (i32, i32, i32, i32),
) -> Option<(i32, i32)> {
    if !norm_x.is_finite() || !norm_y.is_finite() {
        return None;
    }
    let (vx, vy, vw, vh) = virtual_rect;
    if vw <= 0 || vh <= 0 {
        return None;
    }

    let nx = f64::from(norm_x.clamp(0.0, 1.0));
    let ny = f64::from(norm_y.clamp(0.0, 1.0));

    let (tx, ty, tw, th) = match monitor_rect {
        Some((mx, my, mw, mh)) if mw > 0 && mh > 0 => (mx, my, mw, mh),
        _ => (vx, vy, vw, vh),
    };

    let px = f64::from(tx) + nx * f64::from(tw - 1);
    let py = f64::from(ty) + ny * f64::from(th - 1);

    let abs_x = if vw > 1 {
        ((px - f64::from(vx)) * 65535.0 / f64::from(vw - 1)).round()
    } else {
        0.0
    };
    let abs_y = if vh > 1 {
        ((py - f64::from(vy)) * 65535.0 / f64::from(vh - 1)).round()
    } else {
        0.0
    };

    Some((
        abs_x.clamp(0.0, 65535.0) as i32,
        abs_y.clamp(0.0, 65535.0) as i32,
    ))
}

fn build_mouse_move_abs_input(abs_x: i32, abs_y: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: abs_x,
                dy: abs_y,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn build_mouse_wheel_input(delta_ticks: i32) -> INPUT {
    let wheel_delta = (delta_ticks.clamp(-20, 20) * 120) as u32;
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: wheel_delta,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn build_mouse_middle_button_input(down: bool) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: if down {
                    MOUSEEVENTF_MIDDLEDOWN
                } else {
                    MOUSEEVENTF_MIDDLEUP
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

#[inline]
fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        VK_LEFT
            | VK_RIGHT
            | VK_UP
            | VK_DOWN
            | VK_INSERT
            | VK_DELETE
            | VK_HOME
            | VK_END
            | VK_PRIOR
            | VK_NEXT
            | VK_RCONTROL
            | VK_RMENU
            | VK_LWIN
            | VK_RWIN
            | VK_APPS
            | VK_DIVIDE
            | VK_NUMLOCK
            | VK_SNAPSHOT
    )
}

fn build_keyboard_vk_input(vk: u16, scan: u16, down: bool) -> INPUT {
    let mut flags = 0u32;
    if is_extended_vk(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Mueve el puntero a coordenadas normalizadas (`0.0..=1.0`) dentro de `monitor_rect` `(left, top, width, height)`
/// o sobre todo el escritorio virtual si `monitor_rect` es `None`, usando `MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_ABSOLUTE`.
pub fn send_mouse_move_abs(norm_x: f32, norm_y: f32, monitor_rect: Option<(i32, i32, i32, i32)>) {
    let virtual_rect = virtual_screen_rect();
    let Some((abs_x, abs_y)) = compute_abs_mouse_coords(norm_x, norm_y, monitor_rect, virtual_rect)
    else {
        return;
    };
    let input = build_mouse_move_abs_input(abs_x, abs_y);
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Envía desplazamiento vertical de rueda de ratón (`delta_ticks` acotado a `-20..=20`, múltiplo de `120`).
pub fn send_mouse_wheel(delta_ticks: i32) {
    if delta_ticks == 0 {
        return;
    }
    let input = build_mouse_wheel_input(delta_ticks);
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Envía pulsación o liberación del botón central del ratón mediante `SendInput`.
pub fn send_mouse_middle_button(down: bool) {
    let input = build_mouse_middle_button_input(down);
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Envía pulsación o liberación de una tecla virtual Windows (`vk`) con código de escaneo y bandera `EXTENDEDKEY` si aplica.
pub fn send_keyboard_vk(vk: u16, down: bool) {
    if vk == 0 {
        return;
    }
    let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) as u16 };
    let input = build_keyboard_vk_input(vk, scan, down);
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Enumera los monitores físicos del sistema vía `EnumDisplayMonitors`, anteponiendo índice `0` ("Todos los monitores").
pub fn enumerate_monitors() -> Vec<DisplayMonitorRect> {
    struct RawMonitor {
        left: i32,
        top: i32,
        width: i32,
        height: i32,
        is_primary: bool,
    }

    unsafe extern "system" fn enum_monitor_proc(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        if hmonitor.is_null() || lparam == 0 {
            return TRUE;
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let list = unsafe { &mut *(lparam as *mut Vec<RawMonitor>) };
            if list.len() >= MAX_DISPLAY_MONITORS {
                return;
            }
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                rcMonitor: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                rcWork: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                dwFlags: 0,
            };
            let ok = unsafe { GetMonitorInfoW(hmonitor, &mut info) != 0 };
            if !ok {
                return;
            }
            let width = info.rcMonitor.right.saturating_sub(info.rcMonitor.left);
            let height = info.rcMonitor.bottom.saturating_sub(info.rcMonitor.top);
            if width <= 0 || height <= 0 {
                return;
            }
            list.push(RawMonitor {
                left: info.rcMonitor.left,
                top: info.rcMonitor.top,
                width,
                height,
                is_primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
            });
        }));
        TRUE
    }

    let (vx, vy, vw, vh) = virtual_screen_rect();
    let mut monitors = Vec::with_capacity(4);
    monitors.push(DisplayMonitorRect {
        index: 0,
        label: "0: Todos los monitores".to_string(),
        left: vx,
        top: vy,
        width: vw,
        height: vh,
    });

    let mut raw: Vec<RawMonitor> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(enum_monitor_proc),
            (&mut raw as *mut Vec<RawMonitor>) as LPARAM,
        );
    }

    raw.sort_by_key(|m| (!m.is_primary, m.left, m.top));

    for (pos, m) in raw.into_iter().take(MAX_DISPLAY_MONITORS).enumerate() {
        let idx = (pos + 1) as u8;
        monitors.push(DisplayMonitorRect {
            index: idx,
            label: format!("{idx}: Monitor {idx} ({}x{})", m.width, m.height),
            left: m.left,
            top: m.top,
            width: m.width,
            height: m.height,
        });
    }

    monitors
}

/// Detecta si Windows tiene activo el tema claro para aplicaciones (`HKCU\...\Personalize\AppsUseLightTheme == 1`).
pub fn is_windows_light_theme() -> bool {
    let subkey = to_wide_null(PERSONALIZE_SUBKEY);
    let value_name = to_wide_null(APPS_USE_LIGHT_THEME_VALUE);

    let mut raw_key: HKEY = ptr::null_mut();
    let open_status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut raw_key,
        )
    };
    if open_status != ERROR_SUCCESS || raw_key.is_null() {
        return false;
    }
    let key = OwnedRegKey(raw_key);

    let mut value_type = 0u32;
    let mut data = 0u32;
    let mut byte_len = std::mem::size_of::<u32>() as u32;
    let query_status = unsafe {
        RegQueryValueExW(
            key.as_raw(),
            value_name.as_ptr(),
            ptr::null(),
            &mut value_type,
            (&mut data as *mut u32).cast(),
            &mut byte_len,
        )
    };
    query_status == ERROR_SUCCESS
        && value_type == REG_DWORD
        && byte_len == std::mem::size_of::<u32>() as u32
        && data == 1
}

fn validate_profile_program_path(exe_path: &Path) -> Result<PathBuf, String> {
    let raw = exe_path
        .to_str()
        .ok_or_else(|| "La ruta del programa contiene caracteres UTF-8 inválidos".to_string())?;
    if raw.chars().any(char::is_control) {
        return Err("La ruta del programa contiene caracteres de control prohibidos".to_string());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("La ruta del programa no puede estar vacía".to_string());
    }
    if trimmed.len() > MAX_PROFILE_PROGRAM_PATH_LEN {
        return Err("La ruta del programa excede la longitud máxima permitida".to_string());
    }

    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err("La ruta del programa debe ser absoluta".to_string());
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "La ruta del programa no apunta a un archivo válido".to_string())?;
    if file_name.contains(':') {
        return Err("La ruta del programa contiene un flujo NTFS no permitido".to_string());
    }
    let is_exe = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if !is_exe {
        return Err("Solo se permiten ejecutables con extensión .exe".to_string());
    }

    let meta = std::fs::metadata(path)
        .map_err(|e| format!("El ejecutable no existe o no es accesible: {e}"))?;
    if !meta.is_file() {
        return Err("La ruta del programa no corresponde a un archivo regular".to_string());
    }

    Ok(path.to_path_buf())
}

/// Valida y lanza un ejecutable `.exe` asociado a un perfil directamente vía `Command::new` sin shell (`cmd /c`).
pub fn launch_profile_program(exe_path: &Path) -> Result<(), String> {
    let validated = validate_profile_program_path(exe_path)?;
    let mut cmd = Command::new(&validated);
    if let Some(parent) = validated.parent()
        && parent.is_dir()
    {
        cmd.current_dir(parent);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_child| ())
        .map_err(|e| format!("No se pudo lanzar el programa del perfil: {e}"))
}

fn validate_github_segment<'a>(segment: &'a str, field: &str) -> Result<&'a str, String> {
    if segment.chars().any(char::is_control) {
        return Err(format!(
            "Parámetro GitHub '{field}' contiene caracteres de control"
        ));
    }
    let trimmed = segment.trim();
    if trimmed.is_empty() || trimmed.len() > 100 || trimmed == "." || trimmed == ".." {
        return Err(format!("Parámetro GitHub '{field}' inválido"));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!(
            "Parámetro GitHub '{field}' contiene caracteres no permitidos"
        ));
    }
    Ok(trimmed)
}

/// Parsea y valida la respuesta JSON de `/repos/{owner}/{repo}/releases/latest` (testeable offline).
/// Exige `tag_name` no vacío sin caracteres de control y `html_url` con prefijo estricto `https://github.com/`.
pub fn parse_github_release_json(body: &str) -> Result<ReleaseCheckResult, String> {
    if body.len() > MAX_GITHUB_RELEASE_BYTES {
        return Err("La respuesta JSON de GitHub excede el tamaño máximo permitido".to_string());
    }
    let parsed: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| format!("JSON de release de GitHub inválido: {e}"))?;

    let tag = parsed
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.chars().any(char::is_control))
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .ok_or_else(|| "La respuesta de GitHub no contiene un 'tag_name' válido".to_string())?;

    let html_url = parsed
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.chars().any(char::is_control))
        .map(str::trim)
        .filter(|s| {
            s.starts_with(GITHUB_HTML_URL_PREFIX)
                && s.len() > GITHUB_HTML_URL_PREFIX.len()
                && s.len() <= 512
                && !s.chars().any(char::is_whitespace)
        })
        .ok_or_else(|| {
            "La respuesta de GitHub no contiene una 'html_url' segura de https://github.com/"
                .to_string()
        })?;

    Ok(ReleaseCheckResult {
        tag: tag.to_string(),
        html_url: html_url.to_string(),
    })
}

/// Consulta la última release publicada en GitHub vía WinHTTP HTTPS nativo (TLS real, timeout 4 s, tope 128 KiB).
pub fn check_latest_github_release(
    repo_owner: &str,
    repo_name: &str,
) -> Result<ReleaseCheckResult, String> {
    let owner = validate_github_segment(repo_owner, "repo_owner")?;
    let repo = validate_github_segment(repo_name, "repo_name")?;

    let wide_ua = to_wide_null(WINHTTP_USER_AGENT);
    let raw_session = unsafe {
        let primary = WinHttpOpen(
            wide_ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
        if primary.is_null() {
            WinHttpOpen(
                wide_ua.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            )
        } else {
            primary
        }
    };
    let session = OwnedWinHttpHandle::from_raw(raw_session).ok_or_else(|| {
        format!(
            "No se pudo abrir la sesión WinHTTP (error {})",
            unsafe { GetLastError() }
        )
    })?;

    unsafe {
        WinHttpSetTimeouts(
            session.as_raw(),
            WINHTTP_TIMEOUT_MS,
            WINHTTP_TIMEOUT_MS,
            WINHTTP_TIMEOUT_MS,
            WINHTTP_TIMEOUT_MS,
        );
        let tls_modern = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        if WinHttpSetOption(
            session.as_raw(),
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            (&tls_modern as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        ) == 0
        {
            let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
            WinHttpSetOption(
                session.as_raw(),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                (&tls12 as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }

    let wide_host = to_wide_null(GITHUB_API_HOST);
    let raw_connect =
        unsafe { WinHttpConnect(session.as_raw(), wide_host.as_ptr(), HTTPS_PORT, 0) };
    let connect = OwnedWinHttpHandle::from_raw(raw_connect).ok_or_else(|| {
        format!(
            "No se pudo conectar con api.github.com (error WinHTTP {})",
            unsafe { GetLastError() }
        )
    })?;

    let wide_verb = to_wide_null("GET");
    let endpoint = format!("/repos/{owner}/{repo}/releases/latest");
    let wide_path = to_wide_null(&endpoint);
    let raw_request = unsafe {
        WinHttpOpenRequest(
            connect.as_raw(),
            wide_verb.as_ptr(),
            wide_path.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    let request = OwnedWinHttpHandle::from_raw(raw_request).ok_or_else(|| {
        format!(
            "No se pudo crear la petición HTTPS de actualización (error WinHTTP {})",
            unsafe { GetLastError() }
        )
    })?;

    unsafe {
        WinHttpSetTimeouts(
            request.as_raw(),
            WINHTTP_TIMEOUT_MS,
            WINHTTP_TIMEOUT_MS,
            WINHTTP_TIMEOUT_MS,
            WINHTTP_TIMEOUT_MS,
        );
    }

    let headers = to_wide_null("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n");
    let headers_len = headers.len().saturating_sub(1) as u32;
    let send_ok = unsafe {
        WinHttpSendRequest(
            request.as_raw(),
            headers.as_ptr(),
            headers_len,
            ptr::null(),
            0,
            0,
            0,
        ) != 0
    };
    if !send_ok {
        return Err(format!(
            "Error enviando petición HTTPS a GitHub (error WinHTTP {})",
            unsafe { GetLastError() }
        ));
    }

    let recv_ok = unsafe { WinHttpReceiveResponse(request.as_raw(), ptr::null_mut()) != 0 };
    if !recv_ok {
        return Err(format!(
            "Error recibiendo respuesta HTTPS de GitHub (error WinHTTP {})",
            unsafe { GetLastError() }
        ));
    }

    let mut status_code = 0u32;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    let status_ok = unsafe {
        WinHttpQueryHeaders(
            request.as_raw(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&mut status_code as *mut u32).cast(),
            &mut status_len,
            ptr::null_mut(),
        ) != 0
    };
    if !status_ok {
        return Err(format!(
            "No se pudo leer el estado HTTP de GitHub (error WinHTTP {})",
            unsafe { GetLastError() }
        ));
    }
    if status_code != 200 {
        return Err(format!(
            "GitHub API devolvió HTTP {status_code} al consultar la última versión"
        ));
    }

    let mut body = Vec::new();
    loop {
        let mut available = 0u32;
        let query_ok = unsafe { WinHttpQueryDataAvailable(request.as_raw(), &mut available) != 0 };
        if !query_ok {
            return Err(format!(
                "Error consultando cuerpo HTTP de GitHub (error WinHTTP {})",
                unsafe { GetLastError() }
            ));
        }
        if available == 0 {
            break;
        }

        let remaining = MAX_GITHUB_RELEASE_BYTES.saturating_sub(body.len());
        if remaining == 0 {
            return Err(
                "La respuesta de GitHub excede el límite seguro de 128 KiB".to_string()
            );
        }

        let to_read = (available as usize).min(remaining).min(8192);
        let mut chunk = vec![0u8; to_read];
        let mut read_bytes = 0u32;
        let read_ok = unsafe {
            WinHttpReadData(
                request.as_raw(),
                chunk.as_mut_ptr().cast(),
                to_read as u32,
                &mut read_bytes,
            ) != 0
        };
        if !read_ok {
            return Err(format!(
                "Error leyendo respuesta HTTPS de GitHub (error WinHTTP {})",
                unsafe { GetLastError() }
            ));
        }
        if read_bytes == 0 {
            break;
        }
        let actual = (read_bytes as usize).min(chunk.len());
        body.extend_from_slice(&chunk[..actual]);
    }

    let body_str = std::str::from_utf8(&body)
        .map_err(|_| "La respuesta de GitHub no contiene UTF-8 válido".to_string())?;
    parse_github_release_json(body_str)
}

/// Abre un selector nativo de carpetas Win32 (`SHBrowseForFolderW` + `SHGetPathFromIDListW`, sin shell/cmd).
/// Libera el `ITEMIDLIST` con `CoTaskMemFree` mediante RAII.
pub fn pick_folder_dialog(hwnd_owner: *mut core::ffi::c_void, title: &str) -> Option<PathBuf> {
    let com = ComStaGuard::init();
    let wide_title = to_wide_null(title);
    let mut display_name = [0u16; MAX_PATH as usize];
    let flags = if com.sta_available {
        BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE
    } else {
        BIF_RETURNONLYFSDIRS
    };

    let bi = BROWSEINFOW {
        hwndOwner: hwnd_owner,
        pidlRoot: ptr::null_mut(),
        pszDisplayName: display_name.as_mut_ptr(),
        lpszTitle: wide_title.as_ptr(),
        ulFlags: flags,
        lpfn: None,
        lParam: 0,
        iImage: 0,
    };

    let pidl_raw = unsafe { SHBrowseForFolderW(&bi) };
    if pidl_raw.is_null() {
        return None;
    }
    let pidl = OwnedPidl(pidl_raw);

    let mut path_buf = [0u16; 1024];
    let ok = unsafe { SHGetPathFromIDListW(pidl.0, path_buf.as_mut_ptr()) != 0 };
    if !ok {
        return None;
    }
    let nul = path_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(path_buf.len());
    if nul == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&path_buf[..nul])))
}

fn resolve_windows_dir_from(system_root: Option<&str>, windir: Option<&str>) -> PathBuf {
    for candidate in [system_root, windir].into_iter().flatten() {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    PathBuf::from(r"C:\Windows")
}

/// Devuelve el directorio del sistema Windows desde `%SystemRoot%` (con fallback `%WINDIR%` y `C:\Windows`).
pub fn windows_system_dir() -> PathBuf {
    let sys_root = std::env::var("SystemRoot").ok();
    let windir = std::env::var("WINDIR").ok();
    resolve_windows_dir_from(sys_root.as_deref(), windir.as_deref())
}

fn query_window_info(hwnd: HWND) -> Option<ForegroundWindowInfo> {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid == 0 {
        return None;
    }

    let raw_proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    let proc_handle = OwnedHandle::from_raw(raw_proc)?;
    let exe_path = query_process_image_path(&proc_handle)?;
    let exe_name = Path::new(&exe_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&exe_path)
        .to_string();
    let window_title = query_window_title(hwnd);

    Some(ForegroundWindowInfo {
        exe_path,
        exe_name,
        window_title,
    })
}

fn query_process_image_path(proc_handle: &OwnedHandle) -> Option<String> {
    let mut buf_len = 512usize;
    loop {
        let mut buf = vec![0u16; buf_len];
        let mut out_len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                proc_handle.as_raw(),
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
        if err == ERROR_INSUFFICIENT_BUFFER && buf_len < MAX_IMAGE_PATH_UTF16 {
            buf_len = (buf_len * 2).min(MAX_IMAGE_PATH_UTF16);
            continue;
        }
        return None;
    }
}

fn query_window_title(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let cap = (len as usize).min(MAX_TITLE_UTF16);
    let mut buf = vec![0u16; cap + 1];
    let copied = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if copied <= 0 {
        return String::new();
    }
    let count = (copied as usize).min(cap);
    String::from_utf16_lossy(&buf[..count])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_mac_to_bth_addr_handles_valid_and_invalid_inputs() {
        assert_eq!(
            parse_mac_to_bth_addr("AA:BB:CC:DD:EE:FF"),
            Some(0x0000_AABB_CCDD_EEFF)
        );
        assert_eq!(
            parse_mac_to_bth_addr("01-23-45-67-89-ab"),
            Some(0x0000_0123_4567_89AB)
        );
        assert_eq!(
            parse_mac_to_bth_addr("aabbccddeeff"),
            Some(0x0000_AABB_CCDD_EEFF)
        );
        // Comprobar layout little-endian de 8 bytes enviado a IOCTL_BTH_DISCONNECT_DEVICE.
        assert_eq!(
            parse_mac_to_bth_addr("AA:BB:CC:DD:EE:FF")
                .unwrap()
                .to_le_bytes(),
            [0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA, 0x00, 0x00]
        );

        assert_eq!(parse_mac_to_bth_addr(""), None);
        assert_eq!(parse_mac_to_bth_addr("AA:BB:CC:DD:EE"), None);
        assert_eq!(parse_mac_to_bth_addr("AA:BB-CC:DD:EE:FF"), None);
        assert_eq!(parse_mac_to_bth_addr("GG:BB:CC:DD:EE:FF"), None);
        assert_eq!(parse_mac_to_bth_addr("AA:BB:CC:DD:EE:FF:00"), None);
    }

    #[test]
    fn foreground_and_visible_windows_run_without_crashing() {
        let fg = get_foreground_window_info();
        if let Some(info) = fg {
            assert!(!info.exe_path.is_empty());
            assert!(!info.exe_name.is_empty());
        }
        let apps = list_visible_window_apps();
        let mut unique = HashSet::new();
        for app in apps {
            assert!(!app.exe_path.is_empty());
            assert!(unique.insert(app.exe_path.to_lowercase()));
        }
    }

    #[test]
    fn startup_command_validates_path_and_blocks_injection() {
        let ok = format_startup_command(Path::new(r"C:\Program Files\ApexPad\ApexPad.exe"))
            .expect("valid absolute path");
        assert_eq!(ok, r#""C:\Program Files\ApexPad\ApexPad.exe" --minimized"#);

        assert!(format_startup_command(Path::new("")).is_err());
        assert!(format_startup_command(Path::new("ApexPad.exe")).is_err());
        assert!(
            format_startup_command(Path::new(r#"C:\Apps\ApexPad.exe" && calc.exe"#)).is_err()
        );
        assert!(format_startup_command(Path::new("C:\\Apps\\ApexPad.exe\n--evil")).is_err());
        assert!(format_startup_command(Path::new(r"C:\Apps\ApexPad.exe|cmd")).is_err());
        assert!(format_startup_command(Path::new("C:\\Apps\\Apex\0Pad.exe")).is_err());
    }

    #[test]
    fn disconnect_bluetooth_rejects_invalid_or_zero_mac_cleanly() {
        assert!(!disconnect_bluetooth_device("not-a-mac"));
        assert!(!disconnect_bluetooth_device("00:00:00:00:00:00"));
        // Consulta de solo lectura al registro HKCU\...\Run no debe fallar ni lanzar pánico.
        let _ = is_run_at_startup_enabled();
    }

    #[test]
    fn windows_system_dir_resolves_real_dir_and_fallbacks() {
        let dir = windows_system_dir();
        assert!(dir.is_absolute());
        assert!(dir.exists());

        assert_eq!(
            resolve_windows_dir_from(Some(r"D:\WinSys"), Some(r"C:\Windows")),
            PathBuf::from(r"D:\WinSys")
        );
        assert_eq!(
            resolve_windows_dir_from(Some("   "), Some(r"E:\WinAlt")),
            PathBuf::from(r"E:\WinAlt")
        );
        assert_eq!(
            resolve_windows_dir_from(None, None),
            PathBuf::from(r"C:\Windows")
        );
    }

    #[test]
    fn mouse_input_builders_encode_expected_win32_flags_without_moving_cursor() {
        let mv = build_mouse_move_input(-12, 34);
        assert_eq!(mv.r#type, INPUT_MOUSE);
        unsafe {
            assert_eq!(mv.Anonymous.mi.dx, -12);
            assert_eq!(mv.Anonymous.mi.dy, 34);
            assert_eq!(mv.Anonymous.mi.dwFlags, MOUSEEVENTF_MOVE);
        }

        let ldown = build_mouse_button_input(true, true);
        let lup = build_mouse_button_input(true, false);
        let rdown = build_mouse_button_input(false, true);
        let rup = build_mouse_button_input(false, false);
        unsafe {
            assert_eq!(ldown.Anonymous.mi.dwFlags, MOUSEEVENTF_LEFTDOWN);
            assert_eq!(lup.Anonymous.mi.dwFlags, MOUSEEVENTF_LEFTUP);
            assert_eq!(rdown.Anonymous.mi.dwFlags, MOUSEEVENTF_RIGHTDOWN);
            assert_eq!(rup.Anonymous.mi.dwFlags, MOUSEEVENTF_RIGHTUP);
        }
    }

    #[test]
    fn extended_mouse_and_keyboard_builders_encode_expected_win32_fields() {
        // Escritorio simple 1920x1080
        assert_eq!(
            compute_abs_mouse_coords(0.0, 0.0, None, (0, 0, 1920, 1080)),
            Some((0, 0))
        );
        assert_eq!(
            compute_abs_mouse_coords(1.0, 1.0, None, (0, 0, 1920, 1080)),
            Some((65535, 65535))
        );
        // Multi-monitor: monitor izquierdo en x = -1920..0 y primario en x = 0..1920 (virtual 3840x1080)
        let left_start = compute_abs_mouse_coords(
            0.0,
            0.5,
            Some((-1920, 0, 1920, 1080)),
            (-1920, 0, 3840, 1080),
        )
        .unwrap();
        let right_end = compute_abs_mouse_coords(
            1.0,
            0.5,
            Some((0, 0, 1920, 1080)),
            (-1920, 0, 3840, 1080),
        )
        .unwrap();
        assert_eq!(left_start.0, 0);
        assert_eq!(right_end.0, 65535);
        assert_eq!(
            compute_abs_mouse_coords(f32::NAN, 0.5, None, (0, 0, 1920, 1080)),
            None
        );
        assert_eq!(
            compute_abs_mouse_coords(0.5, f32::INFINITY, None, (0, 0, 1920, 1080)),
            None
        );

        let abs = build_mouse_move_abs_input(12345, 54321);
        assert_eq!(abs.r#type, INPUT_MOUSE);
        unsafe {
            assert_eq!(abs.Anonymous.mi.dx, 12345);
            assert_eq!(abs.Anonymous.mi.dy, 54321);
            assert_eq!(
                abs.Anonymous.mi.dwFlags,
                MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE
            );
        }

        let wheel_up = build_mouse_wheel_input(3);
        let wheel_down = build_mouse_wheel_input(-2);
        let wheel_clamped = build_mouse_wheel_input(999);
        let wheel_clamped_neg = build_mouse_wheel_input(-999);
        unsafe {
            assert_eq!(wheel_up.Anonymous.mi.dwFlags, MOUSEEVENTF_WHEEL);
            assert_eq!(wheel_up.Anonymous.mi.mouseData, 360);
            assert_eq!(wheel_down.Anonymous.mi.mouseData, (-240i32) as u32);
            assert_eq!(wheel_clamped.Anonymous.mi.mouseData, 2400);
            assert_eq!(wheel_clamped_neg.Anonymous.mi.mouseData, (-2400i32) as u32);
        }

        let mdown = build_mouse_middle_button_input(true);
        let mup = build_mouse_middle_button_input(false);
        unsafe {
            assert_eq!(mdown.Anonymous.mi.dwFlags, MOUSEEVENTF_MIDDLEDOWN);
            assert_eq!(mup.Anonymous.mi.dwFlags, MOUSEEVENTF_MIDDLEUP);
        }

        let key_a_down = build_keyboard_vk_input(0x41, 0x1E, true);
        let key_a_up = build_keyboard_vk_input(0x41, 0x1E, false);
        let key_right_down = build_keyboard_vk_input(VK_RIGHT, 0x4D, true);
        let key_del_up = build_keyboard_vk_input(VK_DELETE, 0x53, false);
        assert_eq!(key_a_down.r#type, INPUT_KEYBOARD);
        unsafe {
            assert_eq!(key_a_down.Anonymous.ki.wVk, 0x41);
            assert_eq!(key_a_down.Anonymous.ki.wScan, 0x1E);
            assert_eq!(key_a_down.Anonymous.ki.dwFlags, 0);
            assert_eq!(key_a_up.Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            assert_eq!(key_right_down.Anonymous.ki.dwFlags, KEYEVENTF_EXTENDEDKEY);
            assert_eq!(
                key_del_up.Anonymous.ki.dwFlags,
                KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP
            );
        }
        assert!(is_extended_vk(VK_LEFT));
        assert!(is_extended_vk(VK_UP));
        assert!(is_extended_vk(VK_DOWN));
        assert!(is_extended_vk(VK_INSERT));
        assert!(is_extended_vk(VK_HOME));
        assert!(is_extended_vk(VK_END));
        assert!(is_extended_vk(VK_PRIOR));
        assert!(is_extended_vk(VK_NEXT));
        assert!(is_extended_vk(VK_RCONTROL));
        assert!(is_extended_vk(VK_RMENU));
        assert!(!is_extended_vk(0x41));
    }

    #[test]
    fn enumerate_monitors_returns_virtual_desktop_first_with_valid_dimensions() {
        let monitors = enumerate_monitors();
        assert!(!monitors.is_empty());
        assert_eq!(monitors[0].index, 0);
        assert_eq!(monitors[0].label, "0: Todos los monitores");
        assert!(monitors[0].width > 0);
        assert!(monitors[0].height > 0);
        assert_eq!(
            monitors[0].rect(),
            (
                monitors[0].left,
                monitors[0].top,
                monitors[0].width,
                monitors[0].height
            )
        );

        for (i, monitor) in monitors.iter().enumerate().skip(1) {
            assert_eq!(monitor.index, i as u8);
            assert!(monitor.width > 0);
            assert!(monitor.height > 0);
            assert_eq!(
                monitor.label,
                format!(
                    "{}: Monitor {} ({}x{})",
                    monitor.index, monitor.index, monitor.width, monitor.height
                )
            );
        }
    }

    #[test]
    fn windows_light_theme_reads_without_panicking() {
        let _is_light: bool = is_windows_light_theme();
    }

    #[test]
    fn launch_profile_program_rejects_unsafe_relative_non_exe_and_missing_paths() {
        // Rutas vacías, relativas o con caracteres de control (jamás lanzan procesos).
        assert!(launch_profile_program(Path::new("")).is_err());
        assert!(launch_profile_program(Path::new("notepad.exe")).is_err());
        assert!(launch_profile_program(Path::new(r"relative\game.exe")).is_err());
        assert!(launch_profile_program(Path::new(r"C:game.exe")).is_err());
        assert!(launch_profile_program(Path::new(r"\Windows\notepad.exe")).is_err());
        assert!(launch_profile_program(Path::new("C:\\Windows\\notepad.exe\n")).is_err());
        assert!(launch_profile_program(Path::new("C:\\Windows\\note\0pad.exe")).is_err());

        // Extensiones no-.exe y spoofing ADS rechazados antes de tocar ejecución.
        assert!(launch_profile_program(Path::new(r"C:\Temp\script.bat")).is_err());
        assert!(launch_profile_program(Path::new(r"C:\Temp\script.cmd")).is_err());
        assert!(launch_profile_program(Path::new(r"C:\Temp\readme.txt")).is_err());
        assert!(launch_profile_program(Path::new(r"C:\Temp\evil.bat:fake.exe")).is_err());
        assert!(launch_profile_program(Path::new(r"C:\Windows\win.ini")).is_err());

        // Ejecutables inexistentes (minúscula y mayúscula .EXE).
        assert!(
            launch_profile_program(Path::new(
                r"C:\ApexPad_NonExistent_Test_Dir_7c49e8a1\missing.exe"
            ))
            .is_err()
        );
        assert!(
            launch_profile_program(Path::new(
                r"C:\ApexPad_NonExistent_Test_Dir_7c49e8a1\MISSING.EXE"
            ))
            .is_err()
        );

        // Un directorio cuyo nombre termine en `.exe` debe ser rechazado por no ser archivo regular.
        let fake_exe_dir = std::env::temp_dir().join(format!(
            "apexpad_fake_dir_{}.exe",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&fake_exe_dir);
        let dir_res = launch_profile_program(&fake_exe_dir);
        let _ = std::fs::remove_dir(&fake_exe_dir);
        assert!(dir_res.is_err());
    }

    #[test]
    fn parse_github_release_json_validates_payload_and_rejects_untrusted_urls() {
        let valid_json = r#"{
            "tag_name": "v0.3.1",
            "html_url": "https://github.com/Flavio6931/ApexPad/releases/tag/v0.3.1",
            "draft": false
        }"#;
        let parsed = parse_github_release_json(valid_json).expect("valid GitHub release JSON");
        assert_eq!(
            parsed,
            ReleaseCheckResult {
                tag: "v0.3.1".to_string(),
                html_url: "https://github.com/Flavio6931/ApexPad/releases/tag/v0.3.1".to_string(),
            }
        );

        // Rechazo de URLs fuera de https://github.com/
        assert!(
            parse_github_release_json(
                r#"{"tag_name":"v1.0","html_url":"http://github.com/a/b/releases"}"#
            )
            .is_err()
        );
        assert!(
            parse_github_release_json(
                r#"{"tag_name":"v1.0","html_url":"https://evil.example.com/a/b"}"#
            )
            .is_err()
        );
        assert!(
            parse_github_release_json(
                r#"{"tag_name":"v1.0","html_url":"https://github.com.evil.com/a/b"}"#
            )
            .is_err()
        );
        assert!(
            parse_github_release_json(
                r#"{"tag_name":"v1.0","html_url":"https://github.com@evil.com/a/b"}"#
            )
            .is_err()
        );
        assert!(
            parse_github_release_json(r#"{"tag_name":"v1.0","html_url":"https://github.com/"}"#)
                .is_err()
        );
        assert!(
            parse_github_release_json(
                r#"{"tag_name":"v1.0","html_url":"https://github.com/a/b\n--evil"}"#
            )
            .is_err()
        );

        // Rechazo de tags vacíos, faltantes, con control o JSON inválido / sobredimensionado
        assert!(
            parse_github_release_json(
                r#"{"tag_name":"   ","html_url":"https://github.com/a/b/releases/tag/v1"}"#
            )
            .is_err()
        );
        assert!(
            parse_github_release_json(
                r#"{"html_url":"https://github.com/a/b/releases/tag/v1"}"#
            )
            .is_err()
        );
        assert!(
            parse_github_release_json(
                r#"{"tag_name":"v1\u0000","html_url":"https://github.com/a/b/releases/tag/v1"}"#
            )
            .is_err()
        );
        assert!(parse_github_release_json("not-json").is_err());

        let oversized = " ".repeat(MAX_GITHUB_RELEASE_BYTES + 1);
        assert!(parse_github_release_json(&oversized).is_err());

        // Validación de segmentos repo_owner / repo_name (también bloquea antes de abrir WinHTTP)
        assert_eq!(validate_github_segment("Flavio6931", "owner"), Ok("Flavio6931"));
        assert_eq!(validate_github_segment("ApexPad-Rust_1.0", "repo"), Ok("ApexPad-Rust_1.0"));
        assert!(validate_github_segment("", "owner").is_err());
        assert!(validate_github_segment("..", "owner").is_err());
        assert!(validate_github_segment("a/b", "owner").is_err());
        assert!(validate_github_segment("repo?x=1", "repo").is_err());
        assert!(validate_github_segment("repo\r\nEvil: 1", "repo").is_err());
        assert!(validate_github_segment("owner\n", "owner").is_err());
        assert!(check_latest_github_release("../evil", "ApexPad").is_err());
        assert!(
            parse_github_release_json(
                r#"{"tag_name":"v1.0","html_url":"https://github.com/a/b\r\n"}"#
            )
            .is_err()
        );
    }
}
