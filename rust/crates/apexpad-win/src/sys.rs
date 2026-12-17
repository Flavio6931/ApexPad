//! Primitivas del sistema operativo Windows: RAII de handles, timer 1 ms, Anti-EcoQoS, instancia única y RAM.

use std::ffi::OsStr;
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;
use std::sync::OnceLock;

use apexpad_core::settings::ProcessPriorityOption;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE, SYSTEMTIME,
};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemDirectoryW};
use windows_sys::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, CreateMutexW, GetCurrentProcess, GetCurrentThread,
    GetThreadPriority, HIGH_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetPriorityClass,
    SetProcessInformation, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    THREAD_PRIORITY_TIME_CRITICAL,
};

const PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION: u32 = 0x4;
/// Valor de error de `GetThreadPriority` según `WinBase.h` (`MAXLONG` = `0x7FFF_FFFF`).
const THREAD_PRIORITY_ERROR_RETURN: i32 = i32::MAX;
const MMCSS_GAMES_TASK_W: [u16; 6] = [
    b'G' as u16,
    b'a' as u16,
    b'm' as u16,
    b'e' as u16,
    b's' as u16,
    0,
];
const AV_SET_MM_THREAD_CHARACTERISTICS_W: &[u8] = b"AvSetMmThreadCharacteristicsW\0";
const AV_REVERT_MM_THREAD_CHARACTERISTICS: &[u8] = b"AvRevertMmThreadCharacteristics\0";

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut core::ffi::c_void;
    fn GetProcAddress(
        h_module: *mut core::ffi::c_void,
        lp_proc_name: *const u8,
    ) -> *const core::ffi::c_void;
    fn FreeLibrary(h_lib_module: *mut core::ffi::c_void) -> i32;
}

type AvSetMmThreadCharacteristicsWFn =
    unsafe extern "system" fn(task_name: *const u16, task_index: *mut u32) -> HANDLE;
type AvRevertMmThreadCharacteristicsFn = unsafe extern "system" fn(avrt_handle: HANDLE) -> i32;

struct AvrtApi {
    set_characteristics: AvSetMmThreadCharacteristicsWFn,
    revert_characteristics: AvRevertMmThreadCharacteristicsFn,
}

static AVRT_API: OnceLock<Option<AvrtApi>> = OnceLock::new();

fn load_system_dll(dll_name: &str) -> Option<*mut core::ffi::c_void> {
    let mut sys_dir = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(sys_dir.as_mut_ptr(), sys_dir.len() as u32) } as usize;
    let wide = if len > 0 && len < sys_dir.len() {
        let mut full = Vec::with_capacity(len + 1 + dll_name.len() + 1);
        full.extend_from_slice(&sys_dir[..len]);
        if full.last().copied() != Some(b'\\' as u16) {
            full.push(b'\\' as u16);
        }
        full.extend(OsStr::new(dll_name).encode_wide());
        full.push(0);
        full
    } else {
        to_wide_null(dll_name)
    };
    let module = unsafe { LoadLibraryW(wide.as_ptr()) };
    if module.is_null() { None } else { Some(module) }
}

fn load_avrt_api() -> Option<AvrtApi> {
    let module = load_system_dll("avrt.dll")?;
    let set_ptr = unsafe { GetProcAddress(module, AV_SET_MM_THREAD_CHARACTERISTICS_W.as_ptr()) };
    let revert_ptr =
        unsafe { GetProcAddress(module, AV_REVERT_MM_THREAD_CHARACTERISTICS.as_ptr()) };
    if set_ptr.is_null() || revert_ptr.is_null() {
        unsafe {
            FreeLibrary(module);
        }
        return None;
    }
    let set_characteristics: AvSetMmThreadCharacteristicsWFn =
        unsafe { std::mem::transmute(set_ptr) };
    let revert_characteristics: AvRevertMmThreadCharacteristicsFn =
        unsafe { std::mem::transmute(revert_ptr) };
    Some(AvrtApi {
        set_characteristics,
        revert_characteristics,
    })
}

fn avrt_api() -> Option<&'static AvrtApi> {
    AVRT_API.get_or_init(load_avrt_api).as_ref()
}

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

/// Guardia RAII que registra el hilo actual en MMCSS `"Games"` y eleva su prioridad Win32.
/// Es `!Send` y `!Sync` porque MMCSS y la prioridad deben revertirse en el mismo hilo en `Drop`.
pub struct GamingThreadGuard {
    mmcss_handle: Option<HANDLE>,
    previous_priority: Option<i32>,
    priority_elevated: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl GamingThreadGuard {
    /// Registra el hilo actual en MMCSS `"Games"` (si `avrt.dll` está disponible) y fija prioridad
    /// `THREAD_PRIORITY_TIME_CRITICAL` cuando `time_critical` es `true`, o `THREAD_PRIORITY_HIGHEST` si es `false`.
    pub fn enter(time_critical: bool) -> Self {
        let thread = unsafe { GetCurrentThread() };
        let raw_prev = unsafe { GetThreadPriority(thread) };
        let previous_priority = if raw_prev == THREAD_PRIORITY_ERROR_RETURN {
            None
        } else {
            Some(raw_prev)
        };

        let mmcss_handle = avrt_api().and_then(|api| {
            let mut task_index = 0u32;
            let raw = unsafe {
                (api.set_characteristics)(MMCSS_GAMES_TASK_W.as_ptr(), &mut task_index)
            };
            if !raw.is_null() && raw != INVALID_HANDLE_VALUE {
                Some(raw)
            } else {
                None
            }
        });

        let target_priority = if time_critical {
            THREAD_PRIORITY_TIME_CRITICAL
        } else {
            THREAD_PRIORITY_HIGHEST
        };
        let priority_elevated = unsafe { SetThreadPriority(thread, target_priority) != 0 };

        Self {
            mmcss_handle,
            previous_priority,
            priority_elevated,
            _not_send_sync: PhantomData,
        }
    }

    /// Indica si el hilo quedó registrado activamente en MMCSS (`avrt.dll`, tarea `"Games"`).
    #[inline]
    pub fn is_mmcss_active(&self) -> bool {
        self.mmcss_handle.is_some()
    }
}

impl Drop for GamingThreadGuard {
    fn drop(&mut self) {
        if let (Some(handle), Some(api)) = (self.mmcss_handle.take(), avrt_api()) {
            unsafe {
                let _ = (api.revert_characteristics)(handle);
            }
        }
        if self.priority_elevated
            && let Some(prev) = self.previous_priority
        {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), prev);
            }
        }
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

    #[test]
    fn gaming_thread_guard_enters_and_reverts_priority_and_mmcss_cleanly() {
        let initial_prio = unsafe { GetThreadPriority(GetCurrentThread()) };
        assert_ne!(initial_prio, THREAD_PRIORITY_ERROR_RETURN);

        {
            let guard_tc = GamingThreadGuard::enter(true);
            let prio_tc = unsafe { GetThreadPriority(GetCurrentThread()) };
            assert_eq!(prio_tc, THREAD_PRIORITY_TIME_CRITICAL);
            // Verificar que el acceso a estado MMCSS es seguro independientemente de si el servicio está activo.
            let _ = guard_tc.is_mmcss_active();
        }
        assert_eq!(
            unsafe { GetThreadPriority(GetCurrentThread()) },
            initial_prio
        );

        {
            let guard_hi = GamingThreadGuard::enter(false);
            let prio_hi = unsafe { GetThreadPriority(GetCurrentThread()) };
            assert_eq!(prio_hi, THREAD_PRIORITY_HIGHEST);
            let _ = guard_hi.is_mmcss_active();
        }
        assert_eq!(
            unsafe { GetThreadPriority(GetCurrentThread()) },
            initial_prio
        );

        // Ciclos repetidos de entrada/salida no deben generar pánico ni fugas de handles MMCSS.
        for cycle in 0..16 {
            let guard = GamingThreadGuard::enter(cycle % 2 == 0);
            drop(guard);
        }
        assert_eq!(
            unsafe { GetThreadPriority(GetCurrentThread()) },
            initial_prio
        );
    }
}
