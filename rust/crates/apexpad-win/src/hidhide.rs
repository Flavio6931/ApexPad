//! Cliente IOCTL nativo para HidHide (`\\.\HidHide`) sin dependencias externas.

use std::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, GENERIC_READ, GetLastError,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

use crate::sys::{OwnedHandle, dos_path_to_nt_device_path, to_wide_null};

const CONTROL_DEVICE_FILENAME: &str = r"\\.\HidHide";
const IOCTL_GET_WHITELIST: u32 = 0x80016000;
const IOCTL_SET_WHITELIST: u32 = 0x80016004;
const IOCTL_GET_BLACKLIST: u32 = 0x80016008;
const IOCTL_SET_BLACKLIST: u32 = 0x8001600C;
const IOCTL_GET_ACTIVE: u32 = 0x80016010;
const IOCTL_SET_ACTIVE: u32 = 0x80016014;
const IOCTL_GET_WL_INVERT: u32 = 0x80016018;

const MAX_HIDHIDE_BUFFER_BYTES: usize = 1024 * 1024;
const MAX_HIDHIDE_READ_RETRIES: usize = 3;

/// Cliente abierto contra el controlador kernel HidHide.
pub struct HidHideClient {
    handle: OwnedHandle,
}

impl HidHideClient {
    /// Abre el dispositivo de control `\\.\HidHide` si el driver está instalado.
    pub fn open() -> Option<Self> {
        let wide = to_wide_null(CONTROL_DEVICE_FILENAME);
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            )
        };
        OwnedHandle::from_raw(raw).map(|handle| Self { handle })
    }

    pub fn is_active(&self) -> bool {
        self.ioctl_get_bool(IOCTL_GET_ACTIVE).unwrap_or(false)
    }

    pub fn set_active(&self, active: bool) -> bool {
        let val: u8 = if active { 1 } else { 0 };
        let mut returned = 0u32;
        unsafe {
            DeviceIoControl(
                self.handle.as_raw(),
                IOCTL_SET_ACTIVE,
                (&val as *const u8).cast(),
                1,
                ptr::null_mut(),
                0,
                &mut returned,
                ptr::null_mut(),
            ) != 0
        }
    }

    pub fn is_whitelist_inverted(&self) -> bool {
        self.ioctl_get_bool(IOCTL_GET_WL_INVERT).unwrap_or(false)
    }

    /// Obtiene la lista blanca actual de ejecutables en formato NT o código Win32 si falla el IOCTL.
    pub fn get_whitelist(&self) -> Result<Vec<String>, u32> {
        self.ioctl_get_multi_sz(IOCTL_GET_WHITELIST)
    }

    pub fn set_whitelist(&self, paths: &[String]) -> bool {
        self.ioctl_set_multi_sz(IOCTL_SET_WHITELIST, paths)
    }

    /// Obtiene la lista negra actual de instancias HID ocultas o código Win32 si falla el IOCTL.
    pub fn get_blacklist(&self) -> Result<Vec<String>, u32> {
        self.ioctl_get_multi_sz(IOCTL_GET_BLACKLIST)
    }

    pub fn set_blacklist(&self, instances: &[String]) -> bool {
        self.ioctl_set_multi_sz(IOCTL_SET_BLACKLIST, instances)
    }

    /// Asegura que el ejecutable actual de ApexPad esté en la lista blanca de HidHide.
    /// Si la lectura de estado/lista falla, aborta sin escribir para jamás sobrescribir reglas del usuario.
    pub fn ensure_current_exe_whitelisted(&self) -> bool {
        let Some(inverted) = self.ioctl_get_bool(IOCTL_GET_WL_INVERT) else {
            return false;
        };
        if inverted {
            return true;
        }
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let Some(nt_path) = dos_path_to_nt_device_path(&exe.to_string_lossy()) else {
            return false;
        };

        let Ok(mut list) = self.get_whitelist() else {
            return false;
        };
        if list.iter().any(|p| p.eq_ignore_ascii_case(&nt_path)) {
            return true;
        }
        list.push(nt_path);
        self.set_whitelist(&list)
    }

    /// Añade un identificador de instancia HID a la lista de dispositivos ocultos y activa HidHide.
    /// Si falla la lectura previa de la lista negra, aborta sin sobrescribir reglas existentes.
    pub fn hide_instance(&self, instance_id: &str) -> bool {
        if instance_id.is_empty() {
            return false;
        }
        let Ok(mut list) = self.get_blacklist() else {
            return false;
        };
        if !list.iter().any(|i| i.eq_ignore_ascii_case(instance_id)) {
            list.push(instance_id.to_string());
            if !self.set_blacklist(&list) {
                return false;
            }
        }
        if !self.is_active() {
            return self.set_active(true);
        }
        true
    }

    /// Elimina un identificador de instancia HID de la lista negra de HidHide sin alterar el resto de reglas.
    pub fn unhide_instance(&self, instance_id: &str) -> bool {
        if instance_id.is_empty() {
            return false;
        }
        let Ok(mut list) = self.get_blacklist() else {
            return false;
        };
        if !remove_case_insensitive(&mut list, instance_id) {
            return true;
        }
        self.set_blacklist(&list)
    }

    fn ioctl_get_bool(&self, code: u32) -> Option<bool> {
        let mut out = 0u8;
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                self.handle.as_raw(),
                code,
                ptr::null(),
                0,
                (&mut out as *mut u8).cast(),
                1,
                &mut returned,
                ptr::null_mut(),
            ) != 0
        };
        if ok { Some(out != 0) } else { None }
    }

    fn ioctl_get_multi_sz(&self, code: u32) -> Result<Vec<String>, u32> {
        retry_multi_sz_read(MAX_HIDHIDE_READ_RETRIES, || {
            let mut required = 0u32;
            let query_ok = unsafe {
                DeviceIoControl(
                    self.handle.as_raw(),
                    code,
                    ptr::null(),
                    0,
                    ptr::null_mut(),
                    0,
                    &mut required,
                    ptr::null_mut(),
                ) != 0
            };
            if !query_ok {
                let err = unsafe { GetLastError() };
                if err != ERROR_INSUFFICIENT_BUFFER && err != ERROR_MORE_DATA {
                    return Err(err);
                }
            }
            if required == 0 || (query_ok && required < 2) {
                return Ok(Vec::new());
            }
            let req_bytes = required as usize;
            if req_bytes > MAX_HIDHIDE_BUFFER_BYTES {
                return Err(ERROR_INSUFFICIENT_BUFFER);
            }

            let mut buf = vec![0u16; req_bytes.div_ceil(2)];
            let out_bytes = (buf.len() * 2) as u32;
            let mut returned = 0u32;
            let ok = unsafe {
                DeviceIoControl(
                    self.handle.as_raw(),
                    code,
                    ptr::null(),
                    0,
                    buf.as_mut_ptr().cast(),
                    out_bytes,
                    &mut returned,
                    ptr::null_mut(),
                ) != 0
            };
            if !ok {
                return Err(unsafe { GetLastError() });
            }
            let units = (returned as usize / 2).min(buf.len());
            if units == 0 {
                return Ok(Vec::new());
            }
            Ok(decode_multi_sz(&buf[..units]))
        })
    }

    fn ioctl_set_multi_sz(&self, code: u32, items: &[String]) -> bool {
        let buf = encode_multi_sz(items);
        let Ok(byte_len) = u32::try_from(buf.len().saturating_mul(2)) else {
            return false;
        };
        let mut returned = 0u32;
        unsafe {
            DeviceIoControl(
                self.handle.as_raw(),
                code,
                buf.as_ptr().cast(),
                byte_len,
                ptr::null_mut(),
                0,
                &mut returned,
                ptr::null_mut(),
            ) != 0
        }
    }
}

/// Ejecuta lecturas MULTI_SZ con reintentos acotados ante `ERROR_INSUFFICIENT_BUFFER` / `ERROR_MORE_DATA`.
fn retry_multi_sz_read<F>(max_attempts: usize, mut attempt_fn: F) -> Result<Vec<String>, u32>
where
    F: FnMut() -> Result<Vec<String>, u32>,
{
    let mut last_err = ERROR_INSUFFICIENT_BUFFER;
    for _ in 0..max_attempts.max(1) {
        match attempt_fn() {
            Ok(items) => return Ok(items),
            Err(err) if err == ERROR_INSUFFICIENT_BUFFER || err == ERROR_MORE_DATA => {
                last_err = err;
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err)
}

fn remove_case_insensitive(items: &mut Vec<String>, target: &str) -> bool {
    let before = items.len();
    items.retain(|item| !item.eq_ignore_ascii_case(target));
    items.len() != before
}

/// Convierte una ruta de interfaz HID (`\\?\hid#vid_054c&pid_09cc#...#{guid}`) a Device Instance ID (`HID\...`).
pub fn device_path_to_instance_id(device_path: &str) -> Option<String> {
    let trimmed = device_path
        .strip_prefix(r"\\?\")
        .or_else(|| device_path.strip_prefix(r"\??\"))?;
    let without_guid = trimmed.split("#{").next()?;
    let instance = without_guid.replace('#', r"\").to_ascii_uppercase();
    if instance.is_empty() {
        None
    } else {
        Some(instance)
    }
}

fn decode_multi_sz(units: &[u16]) -> Vec<String> {
    units
        .split(|&u| u == 0)
        .filter(|slice| !slice.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

fn encode_multi_sz(items: &[String]) -> Vec<u16> {
    let mut out = Vec::new();
    for item in items {
        if item.is_empty() {
            continue;
        }
        out.extend(item.encode_utf16());
        out.push(0);
    }
    if out.is_empty() {
        out.push(0);
    }
    out.push(0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_sz_roundtrip_and_instance_id_parsing() {
        let items = vec![
            r"HID\VID_054C&PID_09CC\1".to_string(),
            r"HID\TEST\2".to_string(),
        ];
        let encoded = encode_multi_sz(&items);
        assert_eq!(decode_multi_sz(&encoded), items);

        // Lista vacía codificada como doble NUL decodifica en Vec vacío.
        let empty = encode_multi_sz(&[]);
        assert_eq!(empty, vec![0u16, 0u16]);
        assert!(decode_multi_sz(&empty).is_empty());

        let inst = device_path_to_instance_id(
            r"\\?\hid#vid_054c&pid_09cc#7&123456&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}",
        )
        .expect("valid HID path");
        assert_eq!(inst, r"HID\VID_054C&PID_09CC\7&123456&0&0000");
    }

    #[test]
    fn retry_multi_sz_retries_insufficient_buffer_and_aborts_on_fatal_error() {
        let mut calls = 0usize;
        let ok = retry_multi_sz_read(MAX_HIDHIDE_READ_RETRIES, || {
            calls += 1;
            if calls < 3 {
                Err(ERROR_INSUFFICIENT_BUFFER)
            } else {
                Ok(vec![r"HID\EXISTING\1".to_string()])
            }
        });
        assert_eq!(calls, 3);
        assert_eq!(ok, Ok(vec![r"HID\EXISTING\1".to_string()]));

        // Error fatal (ej. ERROR_ACCESS_DENIED = 5) aborta en el primer intento sin sobrescribir.
        let mut fatal_calls = 0usize;
        let err = retry_multi_sz_read(MAX_HIDHIDE_READ_RETRIES, || {
            fatal_calls += 1;
            Err(5)
        });
        assert_eq!(fatal_calls, 1);
        assert_eq!(err, Err(5));

        // Agotar reintentos devuelve Err(ERROR_INSUFFICIENT_BUFFER).
        let mut exhausted = 0usize;
        let err2 = retry_multi_sz_read(MAX_HIDHIDE_READ_RETRIES, || {
            exhausted += 1;
            Err(ERROR_INSUFFICIENT_BUFFER)
        });
        assert_eq!(exhausted, 3);
        assert_eq!(err2, Err(ERROR_INSUFFICIENT_BUFFER));
    }

    #[test]
    fn remove_case_insensitive_preserves_other_entries() {
        let mut list = vec![
            r"HID\VID_054C&PID_09CC\1".to_string(),
            r"HID\VID_057E&PID_2009\2".to_string(),
        ];
        assert!(remove_case_insensitive(&mut list, r"hid\vid_054c&pid_09cc\1"));
        assert_eq!(list, vec![r"HID\VID_057E&PID_2009\2".to_string()]);
        assert!(!remove_case_insensitive(&mut list, r"HID\MISSING\9"));
    }
}
