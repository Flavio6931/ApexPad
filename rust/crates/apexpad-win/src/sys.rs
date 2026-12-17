//! Primitivas del sistema operativo Windows: RAII de handles, timer 1 ms, Anti-EcoQoS, instancia única y RAM.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;

use apexpad_core::settings::ProcessPriorityOption;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE, SYSTEMTIME,
};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, CreateMutexW, GetCurrentProcess, GetCurrentThread,
    HIGH_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetPriorityClass, SetProcessInformation, SetThreadPriority,
    THREAD_PRIORITY_HIGHEST,
};

const PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION: u32 = 0x4;

/// Contenedor RAII para un HANDLE Win32 válido.
pub struct OwnedHandle(HANDLE);

unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    /// Envuelve un handle verificando que no sea nulo ni `INVALID_HANDLE_VALUE`.
    pub fn from_raw(raw: HANDLE) -> Option<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(raw))
        }
    }

    #[inline]
    pub fn as_raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Convierte un `&str` a UTF-16 terminado en nulo para APIs Win32 `*W`.
pub fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Guardia RAII para resolución del temporizador de sistema a 1 ms (`timeBeginPeriod(1)`).
pub struct LowLatencyGuard {
    timer_active: bool,
}

impl LowLatencyGuard {
    /// Eleva prioridad del proceso, fija resolución de timer a 1 ms y desactiva EcoQoS/throttling.
    pub fn activate() -> Self {
        let timer_active = unsafe { timeBeginPeriod(1) == 0 };
        unsafe {
            SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
            let state = PROCESS_POWER_THROTTLING_STATE {
                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED
                    | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
                StateMask: 0,
            };
            SetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            );
        }
        Self { timer_active }
    }
}

impl Drop for LowLatencyGuard {
    fn drop(&mut self) {
        if self.timer_active {
            unsafe {
                timeEndPeriod(1);
            }
        }
    }
}

/// Eleva la prioridad del hilo actual para minimizar jitter en la lectura HID 1000 Hz.
pub fn elevate_current_thread() {
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}

/// Aplica la prioridad de proceso elegida en Opciones al motor residente.
pub fn apply_process_priority(priority: ProcessPriorityOption) {
    let class = match priority {
        ProcessPriorityOption::Normal => NORMAL_PRIORITY_CLASS,
        ProcessPriorityOption::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
        ProcessPriorityOption::High => HIGH_PRIORITY_CLASS,
    };
    unsafe {
        SetPriorityClass(GetCurrentProcess(), class);
    }
}

/// Devuelve la fecha y hora local actual de Windows en formato `MM/DD/YYYY H:MM:SS AM/PM`.
pub fn local_timestamp_string() -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        GetLocalTime(&mut st);
    }
    let (hour12, suffix) = match st.wHour {
        0 => (12, "AM"),
        1..=11 => (st.wHour, "AM"),
        12 => (12, "PM"),
        _ => (st.wHour - 12, "PM"),
    };
    format!(
        "{}/{}/{} {}:{:02}:{:02} {}",
        st.wMonth, st.wDay, st.wYear, hour12, st.wMinute, st.wSecond, suffix
    )
}

/// Guardia de instancia única mediante Mutex nombrado de Windows.
pub struct SingleInstanceGuard {
    _handle: OwnedHandle,
    already_running: bool,
}

impl SingleInstanceGuard {
    pub fn acquire(name: &str) -> Option<Self> {
        let wide = to_wide_null(name);
        let raw = unsafe { CreateMutexW(ptr::null(), 0, wide.as_ptr()) };
        let err = unsafe { GetLastError() };
        let handle = OwnedHandle::from_raw(raw)?;
        Some(Self {
            _handle: handle,
            already_running: err == ERROR_ALREADY_EXISTS,
        })
    }

    pub fn already_running(&self) -> bool {
        self.already_running
    }
}

/// Devuelve la memoria privada comprometida del proceso en megabytes (MB).
pub fn current_working_set_mb() -> f32 {
    let mut pmc: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            pmc.cb,
        )
    };
    if ok != 0 {
        (pmc.PrivateUsage as f64 / (1024.0 * 1024.0)) as f32
    } else {
        0.0
    }
}

/// Convierte una ruta DOS (`C:\foo\bar.exe`, `\\?\C:\foo\bar.exe` o con `/`) a ruta de dispositivo NT (`\Device\HarddiskVolumeX\foo\bar.exe`).
pub fn dos_path_to_nt_device_path(path: &str) -> Option<String> {
    let stripped = path
        .strip_prefix(r"\\?\")
        .or_else(|| path.strip_prefix(r"\??\"))
        .unwrap_or(path);
    let bytes = stripped.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || (bytes[2] != b'\\' && bytes[2] != b'/')
    {
        return None;
    }
    let drive_letter = (bytes[0] as char).to_ascii_uppercase();
    let drive = format!("{drive_letter}:");
    let wide_drive = to_wide_null(&drive);
    let mut buf = vec![0u16; 512];
    let len = unsafe { QueryDosDeviceW(wide_drive.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return None;
    }
    let valid_len = (len as usize).min(buf.len());
    let end = buf[..valid_len]
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(valid_len);
    let nt_root = String::from_utf16_lossy(&buf[..end]);
    let rest = stripped[2..].replace('/', r"\");
    Some(format!("{nt_root}{rest}"))
}

/// Carpeta de datos de usuario aislada para la versión Rust (`%APPDATA%\ApexPadRust`).
pub fn app_data_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        PathBuf::from(appdata).join("ApexPadRust")
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("ApexPadRustData")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn working_set_and_nt_path_conversion_work_on_windows() {
        assert!(current_working_set_mb() > 0.1);
        let nt = dos_path_to_nt_device_path(r"C:\Windows\System32\cmd.exe")
            .expect("should resolve C: drive to NT device");
        assert!(nt.starts_with(r"\Device\"));
        assert!(nt.ends_with(r"\Windows\System32\cmd.exe"));

        let nt_ext = dos_path_to_nt_device_path(r"\\?\C:\Windows\System32\cmd.exe")
            .expect("should resolve extended \\\\?\\C: drive path");
        assert_eq!(nt_ext, nt);

        let nt_slashes = dos_path_to_nt_device_path("c:/Windows/System32/cmd.exe")
            .expect("should normalize forward slashes and lowercase drive");
        assert_eq!(nt_slashes, nt);

        assert!(dos_path_to_nt_device_path("").is_none());
        assert!(dos_path_to_nt_device_path(r"relative\cmd.exe").is_none());
        assert!(dos_path_to_nt_device_path(r"1:\Windows\cmd.exe").is_none());
    }
}
