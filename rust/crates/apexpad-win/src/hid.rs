//! Enumeración e I/O HID nativo en Windows multi-mando (DS4, DualSense/Edge, Switch Pro, Joy-Con)
//! con lectura overlapped cancelable y soporte Control Transfer / Interrupt.

use std::cell::Cell;
use std::marker::PhantomData;
use std::ptr;
use std::time::Duration;

use apexpad_core::ds4_protocol::format_mac_from_feature_report;
use apexpad_core::dualsense_protocol;
use apexpad_core::protocols::detect_supported_kind;
use apexpad_core::state::{ConnectionType, ControllerKind};
use apexpad_core::switch_protocol;

const BLUETOOTH_HID_GUID: &str = "{00001124-0000-1000-8000-00805F9B34FB}";
const MAX_DEVICE_DETAIL_BYTES: usize = 4096;
const MAX_PNP_ANCESTOR_DEPTH: usize = 32;
const MAX_PNP_STRING_BYTES: usize = 8192;
const VIGEM_MAC_PREFIX_COLON: &[u8] = b"C0:13:37:";
const VIGEM_MAC_PREFIX_DASH: &[u8] = b"C0-13-37-";
const VIGEM_MAC_PREFIX_HEX: &[u8] = b"C01337";
/// Hardware IDs de hubs virtuales legítimos de origen (reWASD / VirtualHere), equivalente a `ScpUtil.cs:1478-1482`.
const EXCLUDED_VIRTUAL_SOURCE_HWIDS: [&str; 2] = [r"ROOT\HIDGAMEMAP", r"ROOT\VHUSB3HC"];
/// Secuencia completa de handshake USB Nintendo Switch Pro (`SwitchProDevice.cs:793-820`).
const SWITCH_USB_HANDSHAKE_SEQ: [u8; 5] = [0x01, 0x02, 0x03, 0x02, 0x04];
/// Pausa breve entre comandos de inicialización Switch para evitar descarte por firmware sin ACK.
const SWITCH_INIT_CMD_DELAY: Duration = Duration::from_millis(15);
const DS4_BT_CALIBRATION_FEATURE_ID: u8 = 0x05;
const DS4_BT_CALIBRATION_FEATURE_LEN: usize = 41;
const DS4_USB_CALIBRATION_FEATURE_ID: u8 = 0x02;
const DS4_USB_CALIBRATION_FEATURE_LEN: usize = 37;
const STACK_OUTPUT_PAD_LEN: usize = 512;
const STACK_DRAIN_BUF_LEN: usize = 1024;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_DRP_HARDWAREID, CM_Get_DevNode_Registry_PropertyW, CM_Get_Device_ID_Size,
    CM_Get_Device_IDW, CM_Get_Parent, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW,
    CR_BUFFER_SMALL, CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HIDD_ATTRIBUTES, HIDP_CAPS, HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature,
    HidD_GetHidGuid, HidD_GetPreparsedData, HidD_GetSerialNumberString, HidD_SetNumInputBuffers,
    HidD_SetOutputReport, HidP_GetCaps,
};
use windows_sys::Win32::Foundation::{
    ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, GetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
    WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

use crate::sys::{OwnedHandle, to_wide_null};

struct DevInfoSet(HDEVINFO);

impl Drop for DevInfoSet {
    fn drop(&mut self) {
        if self.0 != 0 && self.0 != -1 {
            unsafe {
                SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

/// Información descubierta de un mando HID soportado antes de abrir el flujo de lectura.
#[derive(Debug, Clone)]
pub struct DiscoveredHidDevice {
    pub device_path: String,
    pub vid: u16,
    pub pid: u16,
    pub kind: ControllerKind,
    pub connection: ConnectionType,
    pub input_report_len: usize,
    pub output_report_len: usize,
}

/// Resultado de una lectura HID overlapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HidReadOutcome {
    Ok(usize),
    Timeout,
    Disconnected(u32),
}

/// Escritor exclusivo de reportes de salida HID (`Send`, `!Sync`) desacoplable a un hilo dedicado por ranura.
pub struct HidOutputWriter {
    info: DiscoveredHidDevice,
    write_handle: OwnedHandle,
    _not_sync: PhantomData<Cell<()>>,
}

impl HidOutputWriter {
    /// Devuelve los metadatos descubiertos del dispositivo HID asociado a este escritor.
    #[inline]
    pub fn info(&self) -> &DiscoveredHidDevice {
        &self.info
    }

    /// Envía un reporte de salida usando la estrategia óptima (Control Transfer / Interrupt con fallback).
    pub fn write_output_report(&self, report: &[u8]) -> bool {
        write_output_report_raw(&self.info, &self.write_handle, report)
    }
}

/// Dispositivo HID abierto con handles RAII de lectura overlapped, evento y escritura opcional desacoplable.
/// Es `Send` pero deliberadamente `!Sync` porque `read_event` y los buffers overlapped son de uso exclusivo.
pub struct OpenHidDevice {
    pub info: DiscoveredHidDevice,
    pub mac: String,
    read_handle: OwnedHandle,
    write_handle: Option<OwnedHandle>,
    read_event: OwnedHandle,
    _not_sync: PhantomData<Cell<()>>,
}

impl OpenHidDevice {
    /// Abre un mando HID descubierto, fija 2 buffers de entrada, lee su dirección MAC
    /// y activa los reportes completos en DS4 Bluetooth (`0x05`/`0x02`) y DualSense Bluetooth (`0x05`).
    /// Descarta cualquier mando virtual de ViGEmBus (por ruta o MAC OUI `C0:13:37:`) cerrando sus handles RAII.
    pub fn open(mut info: DiscoveredHidDevice) -> Option<Self> {
        if is_virtual_device_path(&info.device_path) {
            return None;
        }

        // Normalizar conexión DualSense/Edge según longitud de reporte de entrada (>= 78B => Bluetooth).
        if matches!(
            info.kind,
            ControllerKind::DualSense | ControllerKind::DualSenseEdge
        ) {
            info.connection = if info.input_report_len >= dualsense_protocol::BT_INPUT_REPORT_LEN {
                ConnectionType::Bluetooth
            } else {
                ConnectionType::Usb
            };
        }

        let wide = to_wide_null(&info.device_path);
        let read_raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        let read_handle = OwnedHandle::from_raw(read_raw)?;

        let write_raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        let write_handle = OwnedHandle::from_raw(write_raw)?;

        let ev_raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        let read_event = OwnedHandle::from_raw(ev_raw)?;

        unsafe {
            HidD_SetNumInputBuffers(read_handle.as_raw(), 2);
        }

        let feature_len = query_feature_report_len(&write_handle).unwrap_or(64);
        let mac = read_controller_mac(&write_handle, info.kind, info.connection, feature_len)
            .unwrap_or_else(|| fallback_mac_from_path(&info.device_path));

        // Defensa en profundidad: rechazar clones virtuales ViGEmBus (`C0:13:37:*`) y cerrar handles RAII al instante.
        if is_vigem_virtual_mac(&mac) {
            return None;
        }

        // En DS4 sobre Bluetooth, consultar Feature Report 0x05 (41 B) o fallback 0x02 (37 B)
        // conmuta el mando del modo simple 0x01 al modo extendido 0x11 incluso si la MAC vino por serial string.
        if matches!(
            info.kind,
            ControllerKind::DualShock4V1 | ControllerKind::DualShock4V2
        ) && info.connection == ConnectionType::Bluetooth
        {
            enable_ds4_bt_full_reports(&write_handle, feature_len);
        }

        // En DualSense/Edge sobre Bluetooth, leer el Feature Report 0x05 conmuta el firmware
        // del modo simple 0x01 (10B) al modo extendido 0x31 (78B con IMU, touchpad y CRC-32).
        if matches!(
            info.kind,
            ControllerKind::DualSense | ControllerKind::DualSenseEdge
        ) && info.connection == ConnectionType::Bluetooth
        {
            enable_dualsense_bt_full_reports(&write_handle, feature_len);
        }

        Some(Self {
            info,
            mac,
            read_handle,
            write_handle: Some(write_handle),
            read_event,
            _not_sync: PhantomData,
        })
    }

    /// Extrae el handle de escritura a un [`HidOutputWriter`] independiente para un hilo de salida por ranura.
    /// Devuelve `None` si el escritor ya fue extraído previamente.
    pub fn take_output_writer(&mut self) -> Option<HidOutputWriter> {
        let write_handle = self.write_handle.take()?;
        Some(HidOutputWriter {
            info: self.info.clone(),
            write_handle,
            _not_sync: PhantomData,
        })
    }

    /// Ejecuta la inicialización de sesión específica del protocolo sin bloquear si algún comando falla.
    /// Para Switch Pro USB envía la secuencia completa `0x80` (`0x01, 0x02, 0x03, 0x02, 0x04`) y para toda la
    /// familia Switch/Joy-Con configura modo completo `0x30`, IMU (`0x40`) y vibración (`0x48`) con pausas de ~15 ms.
    pub fn init_controller_session(&self) -> bool {
        match self.info.kind {
            ControllerKind::SwitchPro | ControllerKind::JoyConL | ControllerKind::JoyConR => {
                if self.info.connection == ConnectionType::Usb {
                    for cmd in SWITCH_USB_HANDSHAKE_SEQ {
                        let pkt = switch_protocol::build_usb_handshake_report(cmd);
                        let _ = self.write_output_report(&pkt);
                        std::thread::sleep(SWITCH_INIT_CMD_DELAY);
                    }
                }

                let mode_cmd = switch_protocol::build_set_input_mode_report(
                    0,
                    switch_protocol::FULL_INPUT_REPORT_ID,
                );
                let imu_cmd = switch_protocol::build_enable_imu_report(1, true);
                let vib_cmd = switch_protocol::build_enable_vibration_report(2, true);
                let neutral_rumble =
                    switch_protocol::build_rumble_report_for_kind(self.info.kind, 3, 0, 0);

                let ok_mode = self.write_output_report(&mode_cmd);
                std::thread::sleep(SWITCH_INIT_CMD_DELAY);
                let ok_imu = self.write_output_report(&imu_cmd);
                std::thread::sleep(SWITCH_INIT_CMD_DELAY);
                let ok_vib = self.write_output_report(&vib_cmd);
                std::thread::sleep(SWITCH_INIT_CMD_DELAY);
                let _ = self.write_output_report(&neutral_rumble);
                ok_mode && ok_imu && ok_vib
            }
            _ => true,
        }
    }

    /// Lee un reporte HID en `buffer` con espera acotada y cancelación determinista vía `CancelIoEx`.
    /// Exige `&mut self` para impedir carreras de stack/evento sobre `read_event` desde Rust seguro.
    pub fn read_report(&mut self, buffer: &mut [u8], timeout_ms: u32) -> HidReadOutcome {
        unsafe {
            ResetEvent(self.read_event.as_raw());
        }
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = self.read_event.as_raw();

        let mut bytes_read = 0u32;
        let max_len = buffer.len().min(u32::MAX as usize) as u32;
        let ok = unsafe {
            ReadFile(
                self.read_handle.as_raw(),
                buffer.as_mut_ptr(),
                max_len,
                &mut bytes_read,
                &mut overlapped,
            )
        };

        if ok != 0 {
            return HidReadOutcome::Ok(bytes_read as usize);
        }

        let err = unsafe { GetLastError() };
        if err != ERROR_IO_PENDING {
            return HidReadOutcome::Disconnected(err);
        }

        let wait = unsafe { WaitForSingleObject(self.read_event.as_raw(), timeout_ms) };
        if wait == WAIT_OBJECT_0 {
            let mut transferred = 0u32;
            let got = unsafe {
                GetOverlappedResult(
                    self.read_handle.as_raw(),
                    &overlapped,
                    &mut transferred,
                    0,
                )
            };
            if got != 0 {
                HidReadOutcome::Ok(transferred as usize)
            } else {
                HidReadOutcome::Disconnected(unsafe { GetLastError() })
            }
        } else {
            // Capturar el error de espera antes de CancelIoEx/GetOverlappedResult para no sobrescribir GetLastError().
            let wait_err = if wait == WAIT_TIMEOUT {
                0
            } else {
                unsafe { GetLastError() }
            };
            // Cancelar y drenar el I/O pendiente antes de retornar para proteger el stack buffer.
            let mut drained = 0u32;
            let drain_ok = unsafe {
                CancelIoEx(self.read_handle.as_raw(), &overlapped);
                GetOverlappedResult(self.read_handle.as_raw(), &overlapped, &mut drained, 1) != 0
            };
            if wait == WAIT_TIMEOUT {
                if drain_ok && drained > 0 {
                    HidReadOutcome::Ok(drained as usize)
                } else {
                    HidReadOutcome::Timeout
                }
            } else {
                HidReadOutcome::Disconnected(wait_err)
            }
        }
    }

    /// Drena hasta `max_drains` reportes en cola con lecturas no bloqueantes (`timeout_ms = 0`)
    /// para saltar tramas atrasadas tras un pico de CPU; conserva `buffer` intacto si no hay paquete más nuevo.
    pub fn drain_pending_report(&mut self, buffer: &mut [u8], max_drains: usize) -> Option<usize> {
        drain_with_reader(buffer, max_drains, |scratch| self.read_report(scratch, 0))
    }

    /// Envía un reporte de salida si el handle de escritura no ha sido extraído con [`Self::take_output_writer`]:
    /// en DS4 Bluetooth prioriza Control Transfer (`HidD_SetOutputReport`); en el resto prioriza Interrupt (`WriteFile`).
    pub fn write_output_report(&self, report: &[u8]) -> bool {
        let Some(handle) = self.write_handle.as_ref() else {
            return false;
        };
        write_output_report_raw(&self.info, handle, report)
    }
}

fn drain_with_reader<F>(
    buffer: &mut [u8],
    max_drains: usize,
    mut read_once: F,
) -> Option<usize>
where
    F: FnMut(&mut [u8]) -> HidReadOutcome,
{
    if max_drains == 0 || buffer.is_empty() {
        return None;
    }

    let len = buffer.len();
    let mut stack_buf = [0u8; STACK_DRAIN_BUF_LEN];
    let mut heap_buf = Vec::new();
    let scratch: &mut [u8] = if len <= STACK_DRAIN_BUF_LEN {
        &mut stack_buf[..len]
    } else {
        heap_buf.resize(len, 0);
        &mut heap_buf[..len]
    };

    let mut latest = None;
    for _ in 0..max_drains {
        match read_once(scratch) {
            HidReadOutcome::Ok(n) if n > 0 && n <= len => {
                buffer[..n].copy_from_slice(&scratch[..n]);
                latest = Some(n);
            }
            _ => break,
        }
    }
    latest
}

fn write_output_report_raw(
    info: &DiscoveredHidDevice,
    handle: &OwnedHandle,
    report: &[u8],
) -> bool {
    if report.is_empty() {
        return false;
    }
    let prefer_control = info.connection == ConnectionType::Bluetooth
        && matches!(
            info.kind,
            ControllerKind::DualShock4V1
                | ControllerKind::DualShock4V2
                | ControllerKind::DualShock4WirelessAdapter
        );

    if prefer_control {
        if write_via_control_transfer(handle, report) {
            return true;
        }
        return write_via_interrupt(info, handle, report);
    }

    if write_via_interrupt(info, handle, report) {
        return true;
    }
    // Fallback seguro por Control Transfer (`HidD_SetOutputReport`) tanto en BT como en USB.
    write_via_control_transfer(handle, report)
}

fn write_via_control_transfer(handle: &OwnedHandle, report: &[u8]) -> bool {
    let len = report.len().min(u32::MAX as usize) as u32;
    unsafe { HidD_SetOutputReport(handle.as_raw(), report.as_ptr().cast(), len) != 0 }
}

fn write_via_interrupt(info: &DiscoveredHidDevice, handle: &OwnedHandle, report: &[u8]) -> bool {
    let mut written = 0u32;
    if info.output_report_len > report.len() {
        if info.output_report_len <= STACK_OUTPUT_PAD_LEN {
            let mut padded = [0u8; STACK_OUTPUT_PAD_LEN];
            padded[..report.len()].copy_from_slice(report);
            unsafe {
                WriteFile(
                    handle.as_raw(),
                    padded.as_ptr(),
                    info.output_report_len as u32,
                    &mut written,
                    ptr::null_mut(),
                ) != 0
            }
        } else {
            let mut padded = vec![0u8; info.output_report_len];
            padded[..report.len()].copy_from_slice(report);
            unsafe {
                WriteFile(
                    handle.as_raw(),
                    padded.as_ptr(),
                    padded.len().min(u32::MAX as usize) as u32,
                    &mut written,
                    ptr::null_mut(),
                ) != 0
            }
        }
    } else {
        unsafe {
            WriteFile(
                handle.as_raw(),
                report.as_ptr(),
                report.len().min(u32::MAX as usize) as u32,
                &mut written,
                ptr::null_mut(),
            ) != 0
        }
    }
}

/// Devuelve `true` si la MAC corresponde al prefijo OUI oficial de mandos virtuales ViGEmBus (`C0:13:37:`).
pub fn is_vigem_virtual_mac(mac: &str) -> bool {
    let bytes = mac.trim().as_bytes();
    if let Some(prefix) = bytes.get(..9)
        && (prefix.eq_ignore_ascii_case(VIGEM_MAC_PREFIX_COLON)
            || prefix.eq_ignore_ascii_case(VIGEM_MAC_PREFIX_DASH))
    {
        return true;
    }
    bytes.len() == 12
        && bytes.iter().all(u8::is_ascii_hexdigit)
        && bytes[..6].eq_ignore_ascii_case(VIGEM_MAC_PREFIX_HEX)
}

/// Devuelve `true` si la ruta de interfaz HID señala explícitamente un bus virtual (`ViGEmBus`, `ROOT\SYSTEM` o `ROOT\USB`).
pub fn is_virtual_device_path(device_path: &str) -> bool {
    let lower = device_path.to_ascii_lowercase();
    lower.contains("vigem")
        || lower.contains("root#system")
        || lower.contains(r"root\system")
        || lower.contains("root#usb")
        || lower.contains(r"root\usb")
}

/// Alias retrocompatible que delega en `enumerate_supported_devices()`.
pub fn enumerate_ds4_devices() -> Vec<DiscoveredHidDevice> {
    enumerate_supported_devices()
}

/// Enumera todos los mandos HID soportados (DS4, DualSense/Edge, Switch Pro y Joy-Con) presentes en Windows.
pub fn enumerate_supported_devices() -> Vec<DiscoveredHidDevice> {
    let mut hid_guid = unsafe { std::mem::zeroed() };
    unsafe {
        HidD_GetHidGuid(&mut hid_guid);
    }

    let raw_set = unsafe {
        SetupDiGetClassDevsW(
            &hid_guid,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if raw_set == 0 || raw_set == -1 {
        return Vec::new();
    }
    let dev_set = DevInfoSet(raw_set);

    let mut result = Vec::new();
    let mut index = 0u32;
    loop {
        let mut iface_data: SP_DEVICE_INTERFACE_DATA = unsafe { std::mem::zeroed() };
        iface_data.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        let ok = unsafe {
            SetupDiEnumDeviceInterfaces(
                dev_set.0,
                ptr::null(),
                &hid_guid,
                index,
                &mut iface_data,
            )
        };
        if ok == 0 {
            break;
        }
        index += 1;

        let mut required_size = 0u32;
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_set.0,
                &iface_data,
                ptr::null_mut(),
                0,
                &mut required_size,
                ptr::null_mut(),
            );
        }
        let min_detail_size = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        let req_bytes = required_size as usize;
        if req_bytes < min_detail_size || req_bytes > MAX_DEVICE_DETAIL_BYTES {
            continue;
        }

        // Buffer alineado a 4 bytes (`Vec<u32>`) para cumplir la alineación de `SP_DEVICE_INTERFACE_DETAIL_DATA_W` y `u16`.
        let word_count = req_bytes.div_ceil(std::mem::size_of::<u32>());
        let mut detail_buf = vec![0u32; word_count];
        let detail_ptr = detail_buf
            .as_mut_ptr()
            .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        unsafe {
            (*detail_ptr).cbSize = min_detail_size as u32;
        }

        let mut dev_info_data: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
        dev_info_data.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;

        let got = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_set.0,
                &iface_data,
                detail_ptr,
                required_size,
                ptr::null_mut(),
                &mut dev_info_data,
            )
        };
        if got == 0 {
            continue;
        }

        let Some(device_path) = extract_device_path_from_detail(&detail_buf, req_bytes) else {
            continue;
        };

        if is_virtual_device_path(&device_path) {
            continue;
        }

        if let Some(info) = probe_hid_device(&device_path) {
            let devinst = resolve_devinst(dev_info_data.DevInst, &device_path);
            if is_virtual_pnp_device(devinst) {
                continue;
            }
            result.push(info);
        }
    }

    result
}

fn probe_hid_device(device_path: &str) -> Option<DiscoveredHidDevice> {
    if is_virtual_device_path(device_path) {
        return None;
    }
    let wide = to_wide_null(device_path);
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    let handle = OwnedHandle::from_raw(raw)?;

    let mut attrs: HIDD_ATTRIBUTES = unsafe { std::mem::zeroed() };
    attrs.Size = std::mem::size_of::<HIDD_ATTRIBUTES>() as u32;
    if unsafe { HidD_GetAttributes(handle.as_raw(), &mut attrs) } == 0 {
        return None;
    }

    let kind = detect_supported_kind(attrs.VendorID, attrs.ProductID)?;

    let mut preparsed = 0isize;
    if unsafe { HidD_GetPreparsedData(handle.as_raw(), &mut preparsed) } == 0 || preparsed == 0 {
        return None;
    }

    let mut caps: HIDP_CAPS = unsafe { std::mem::zeroed() };
    let status = unsafe { HidP_GetCaps(preparsed, &mut caps) };
    unsafe {
        HidD_FreePreparsedData(preparsed);
    }
    if status < 0 {
        return None;
    }

    // Filtrar colecciones Gamepad (0x05) o Joystick (0x04) en Generic Desktop (0x01); ignora audio/vendor HID (HidDevices.cs:63-64).
    if caps.UsagePage != 0x01 || (caps.Usage != 0x05 && caps.Usage != 0x04) {
        return None;
    }

    let input_len = caps.InputReportByteLength as usize;
    let output_len = caps.OutputReportByteLength as usize;
    let connection = detect_connection_type(kind, input_len, device_path);

    Some(DiscoveredHidDevice {
        device_path: device_path.to_string(),
        vid: attrs.VendorID,
        pid: attrs.ProductID,
        kind,
        connection,
        input_report_len: input_len,
        output_report_len: output_len,
    })
}

fn detect_connection_type(
    kind: ControllerKind,
    input_len: usize,
    device_path: &str,
) -> ConnectionType {
    match kind {
        ControllerKind::DualShock4WirelessAdapter => ConnectionType::SonyAdapter,
        ControllerKind::DualSense | ControllerKind::DualSenseEdge => {
            if input_len >= dualsense_protocol::BT_INPUT_REPORT_LEN {
                ConnectionType::Bluetooth
            } else {
                ConnectionType::Usb
            }
        }
        ControllerKind::SwitchPro | ControllerKind::JoyConL | ControllerKind::JoyConR => {
            if input_len > switch_protocol::USB_INPUT_REPORT_LEN
                || device_path
                    .to_ascii_uppercase()
                    .contains(BLUETOOTH_HID_GUID)
            {
                ConnectionType::Bluetooth
            } else {
                ConnectionType::Usb
            }
        }
        ControllerKind::DualShock4V1 | ControllerKind::DualShock4V2 => {
            if input_len > 64 {
                ConnectionType::Bluetooth
            } else {
                ConnectionType::Usb
            }
        }
    }
}

fn query_feature_report_len(handle: &OwnedHandle) -> Option<usize> {
    let mut preparsed = 0isize;
    if unsafe { HidD_GetPreparsedData(handle.as_raw(), &mut preparsed) } == 0 || preparsed == 0 {
        return None;
    }
    let mut caps: HIDP_CAPS = unsafe { std::mem::zeroed() };
    let status = unsafe { HidP_GetCaps(preparsed, &mut caps) };
    unsafe {
        HidD_FreePreparsedData(preparsed);
    }
    if status < 0 || caps.FeatureReportByteLength == 0 {
        None
    } else {
        Some(caps.FeatureReportByteLength as usize)
    }
}

fn extract_device_path_from_detail(detail_buf: &[u32], valid_bytes: usize) -> Option<String> {
    let min_detail_size = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    let total_bytes = std::mem::size_of_val(detail_buf);
    if valid_bytes < min_detail_size || valid_bytes > total_bytes {
        return None;
    }
    let path_offset = std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
    if path_offset >= valid_bytes || !path_offset.is_multiple_of(std::mem::align_of::<u16>()) {
        return None;
    }
    let max_u16s = (valid_bytes - path_offset) / std::mem::size_of::<u16>();
    let u16_slice = unsafe {
        let base_bytes = detail_buf.as_ptr().cast::<u8>();
        std::slice::from_raw_parts(base_bytes.add(path_offset).cast::<u16>(), max_u16s)
    };
    let nul_pos = u16_slice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(u16_slice.len());
    Some(String::from_utf16_lossy(&u16_slice[..nul_pos]))
}

fn enable_ds4_bt_full_reports(handle: &OwnedHandle, feature_len: usize) {
    // Solicitar primero Feature Report 0x05 (41 B, calibración BT) y, si falla, 0x02 (37 B)
    // para garantizar la transición de DS4 BT al reporte extendido 0x11.
    let mut feat_05 = vec![0u8; feature_len.max(DS4_BT_CALIBRATION_FEATURE_LEN)];
    feat_05[0] = DS4_BT_CALIBRATION_FEATURE_ID;
    let ok_05 = unsafe {
        HidD_GetFeature(
            handle.as_raw(),
            feat_05.as_mut_ptr().cast(),
            feat_05.len() as u32,
        ) != 0
    };
    if !ok_05 {
        let mut feat_02 = vec![0u8; feature_len.max(DS4_USB_CALIBRATION_FEATURE_LEN)];
        feat_02[0] = DS4_USB_CALIBRATION_FEATURE_ID;
        unsafe {
            let _ = HidD_GetFeature(
                handle.as_raw(),
                feat_02.as_mut_ptr().cast(),
                feat_02.len() as u32,
            );
        }
    }
}

fn enable_dualsense_bt_full_reports(handle: &OwnedHandle, feature_len: usize) {
    let buf_len = feature_len.max(41);
    let mut feat = vec![0u8; buf_len];
    feat[0] = dualsense_protocol::CALIBRATION_FEATURE_ID; // 0x05
    unsafe {
        let _ = HidD_GetFeature(handle.as_raw(), feat.as_mut_ptr().cast(), feat.len() as u32);
    }
}

fn read_serial_number_mac(handle: &OwnedHandle) -> Option<String> {
    let mut serial_buf = [0u16; 64];
    if unsafe {
        HidD_GetSerialNumberString(
            handle.as_raw(),
            serial_buf.as_mut_ptr().cast(),
            (serial_buf.len() * 2) as u32,
        ) != 0
    } {
        let end = serial_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(serial_buf.len());
        let clean: String = String::from_utf16_lossy(&serial_buf[..end])
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .collect();
        if clean.len() == 12 {
            return Some(format!(
                "{}:{}:{}:{}:{}:{}",
                clean[0..2].to_ascii_uppercase(),
                clean[2..4].to_ascii_uppercase(),
                clean[4..6].to_ascii_uppercase(),
                clean[6..8].to_ascii_uppercase(),
                clean[8..10].to_ascii_uppercase(),
                clean[10..12].to_ascii_uppercase(),
            ));
        }
    }
    None
}

fn read_mac_feature_report(handle: &OwnedHandle, report_id: u8, feature_len: usize) -> Option<String> {
    let buf_len = feature_len.max(16);
    let mut feat = vec![0u8; buf_len];
    feat[0] = report_id;
    if unsafe { HidD_GetFeature(handle.as_raw(), feat.as_mut_ptr().cast(), feat.len() as u32) != 0 }
    {
        return format_mac_from_feature_report(&feat);
    }
    None
}

fn read_controller_mac(
    handle: &OwnedHandle,
    kind: ControllerKind,
    connection: ConnectionType,
    feature_len: usize,
) -> Option<String> {
    match kind {
        ControllerKind::DualShock4V1
        | ControllerKind::DualShock4V2
        | ControllerKind::DualShock4WirelessAdapter => {
            if connection == ConnectionType::Bluetooth {
                read_serial_number_mac(handle)
                    .or_else(|| read_mac_feature_report(handle, 0x81, feature_len))
            } else {
                read_mac_feature_report(handle, 0x12, feature_len)
                    .or_else(|| read_serial_number_mac(handle))
            }
        }
        ControllerKind::DualSense | ControllerKind::DualSenseEdge => {
            if connection == ConnectionType::Bluetooth {
                read_serial_number_mac(handle).or_else(|| {
                    read_mac_feature_report(
                        handle,
                        dualsense_protocol::SERIAL_FEATURE_ID,
                        feature_len,
                    )
                })
            } else {
                read_mac_feature_report(handle, dualsense_protocol::SERIAL_FEATURE_ID, feature_len)
                    .or_else(|| read_serial_number_mac(handle))
            }
        }
        ControllerKind::SwitchPro | ControllerKind::JoyConL | ControllerKind::JoyConR => {
            read_serial_number_mac(handle)
        }
    }
}

fn fallback_mac_from_path(path: &str) -> String {
    let hex: String = path
        .rsplit('#')
        .nth(1)
        .unwrap_or("000000000000")
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .take(12)
        .collect();
    if hex.len() == 12 {
        format!(
            "{}:{}:{}:{}:{}:{}",
            hex[0..2].to_ascii_uppercase(),
            hex[2..4].to_ascii_uppercase(),
            hex[4..6].to_ascii_uppercase(),
            hex[6..8].to_ascii_uppercase(),
            hex[8..10].to_ascii_uppercase(),
            hex[10..12].to_ascii_uppercase(),
        )
    } else {
        "00:00:00:00:00:00".to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PnpNodeInfo {
    instance_id: String,
    hardware_ids: Vec<String>,
}

/// Evalúa la cadena PnP desde el nodo HID hasta `HTREE\ROOT\0` replicando `Global.CheckIfVirtualDevice`
/// (`ApexPad/Control/ScpUtil.cs:1465-1512`) y añadiendo detección explícita de `ViGEmBus`.
fn is_virtual_pnp_ancestor_chain(ancestors: &[PnpNodeInfo]) -> bool {
    let mut top_non_root_id: Option<&str> = None;

    for node in ancestors {
        if node.instance_id.eq_ignore_ascii_case(r"HTREE\ROOT\0") {
            break;
        }

        if node.hardware_ids.iter().any(|hw| {
            EXCLUDED_VIRTUAL_SOURCE_HWIDS
                .iter()
                .any(|allowed| hw.eq_ignore_ascii_case(allowed))
        }) {
            return false;
        }

        if node
            .hardware_ids
            .iter()
            .any(|hw| hw.to_ascii_lowercase().contains("vigembus"))
            || node.instance_id.to_ascii_lowercase().contains("vigem")
        {
            return true;
        }

        top_non_root_id = Some(node.instance_id.as_str());
    }

    if let Some(top) = top_non_root_id {
        let upper = top.to_ascii_uppercase();
        return upper.starts_with(r"ROOT\SYSTEM") || upper.starts_with(r"ROOT\USB");
    }

    false
}

fn resolve_devinst(devinst: u32, device_path: &str) -> u32 {
    if devinst != 0 {
        return devinst;
    }
    let Some(inst_id) = crate::hidhide::device_path_to_instance_id(device_path) else {
        return 0;
    };
    let wide = to_wide_null(&inst_id);
    let mut located = 0u32;
    let ret = unsafe { CM_Locate_DevNodeW(&mut located, wide.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
    if ret == CR_SUCCESS { located } else { 0 }
}

fn is_virtual_pnp_device(mut devinst: u32) -> bool {
    if devinst == 0 {
        return false;
    }
    let mut ancestors = Vec::with_capacity(8);
    for _ in 0..MAX_PNP_ANCESTOR_DEPTH {
        let Some(instance_id) = read_devinst_id(devinst) else {
            break;
        };
        let is_root = instance_id.eq_ignore_ascii_case(r"HTREE\ROOT\0");
        let hardware_ids = if is_root {
            Vec::new()
        } else {
            read_devinst_hardware_ids(devinst)
        };
        ancestors.push(PnpNodeInfo {
            instance_id,
            hardware_ids,
        });
        if is_root {
            break;
        }
        let mut parent = 0u32;
        if unsafe { CM_Get_Parent(&mut parent, devinst, 0) } != CR_SUCCESS
            || parent == 0
            || parent == devinst
        {
            break;
        }
        devinst = parent;
    }
    is_virtual_pnp_ancestor_chain(&ancestors)
}

fn read_devinst_id(devinst: u32) -> Option<String> {
    let mut char_len = 0u32;
    if unsafe { CM_Get_Device_ID_Size(&mut char_len, devinst, 0) } != CR_SUCCESS {
        return None;
    }
    let buf_chars = (char_len as usize).checked_add(1)?;
    if buf_chars > MAX_PNP_STRING_BYTES / 2 {
        return None;
    }
    let mut buf = vec![0u16; buf_chars];
    if unsafe { CM_Get_Device_IDW(devinst, buf.as_mut_ptr(), buf_chars as u32, 0) } != CR_SUCCESS {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

fn read_devinst_hardware_ids(devinst: u32) -> Vec<String> {
    let mut reg_type = 0u32;
    let mut byte_len = 0u32;
    let ret = unsafe {
        CM_Get_DevNode_Registry_PropertyW(
            devinst,
            CM_DRP_HARDWAREID,
            &mut reg_type,
            ptr::null_mut(),
            &mut byte_len,
            0,
        )
    };
    if (ret != CR_SUCCESS && ret != CR_BUFFER_SMALL)
        || byte_len == 0
        || (byte_len as usize) > MAX_PNP_STRING_BYTES
    {
        return Vec::new();
    }
    let u16_len = (byte_len as usize).div_ceil(2);
    let mut buf = vec![0u16; u16_len];
    let mut actual_bytes = (u16_len * 2) as u32;
    let ret = unsafe {
        CM_Get_DevNode_Registry_PropertyW(
            devinst,
            CM_DRP_HARDWAREID,
            &mut reg_type,
            buf.as_mut_ptr().cast(),
            &mut actual_bytes,
            0,
        )
    };
    if ret != CR_SUCCESS || actual_bytes == 0 {
        return Vec::new();
    }
    let valid_units = (actual_bytes as usize / 2).min(buf.len());
    decode_utf16_multi_sz(&buf[..valid_units])
}

fn decode_utf16_multi_sz(units: &[u16]) -> Vec<String> {
    units
        .split(|&c| c == 0)
        .filter(|slice| !slice.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_connection_type_distinguishes_usb_bt_and_adapter() {
        assert_eq!(
            detect_connection_type(ControllerKind::DualShock4WirelessAdapter, 64, ""),
            ConnectionType::SonyAdapter
        );
        assert_eq!(
            detect_connection_type(ControllerKind::DualShock4V2, 64, ""),
            ConnectionType::Usb
        );
        assert_eq!(
            detect_connection_type(ControllerKind::DualShock4V2, 547, ""),
            ConnectionType::Bluetooth
        );
        assert_eq!(
            detect_connection_type(ControllerKind::DualSense, 64, ""),
            ConnectionType::Usb
        );
        assert_eq!(
            detect_connection_type(ControllerKind::DualSense, 78, ""),
            ConnectionType::Bluetooth
        );
        assert_eq!(
            detect_connection_type(ControllerKind::DualSenseEdge, 78, ""),
            ConnectionType::Bluetooth
        );
        assert_eq!(
            detect_connection_type(ControllerKind::SwitchPro, 64, r"\\?\hid#vid_057e&pid_2009"),
            ConnectionType::Usb
        );
        assert_eq!(
            detect_connection_type(ControllerKind::SwitchPro, 362, ""),
            ConnectionType::Bluetooth
        );
        assert_eq!(
            detect_connection_type(
                ControllerKind::SwitchPro,
                64,
                r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002057e_pid&2009"
            ),
            ConnectionType::Bluetooth
        );
    }

    #[test]
    fn detail_buffer_alignment_and_bounds_extraction() {
        assert!(
            std::mem::align_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>()
                <= std::mem::align_of::<u32>()
        );
        let min_sz = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        let path_off = std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);

        // Tamaños menores a size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() o fuera de buffer se rechazan sin OOB.
        let small_buf = vec![0u32; 4];
        assert!(extract_device_path_from_detail(&small_buf, 0).is_none());
        assert!(extract_device_path_from_detail(&small_buf, min_sz - 1).is_none());
        assert!(extract_device_path_from_detail(&small_buf, 32).is_none());

        // Simular relleno de DevicePath UTF-16 dentro de un buffer Vec<u32> alineado.
        let sample = r"\\?\hid#vid_054c&pid_09cc";
        let wide: Vec<u16> = sample.encode_utf16().chain(std::iter::once(0)).collect();
        let valid_bytes = path_off + wide.len() * 2;
        let mut buf = vec![0u32; valid_bytes.div_ceil(4)];
        unsafe {
            let dst = buf.as_mut_ptr().cast::<u8>().add(path_off).cast::<u16>();
            ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        }
        assert_eq!(
            extract_device_path_from_detail(&buf, valid_bytes).as_deref(),
            Some(sample)
        );
    }

    #[test]
    fn open_hid_device_and_output_writer_are_send_for_worker_transfer() {
        fn assert_send<T: Send>() {}
        assert_send::<OpenHidDevice>();
        assert_send::<HidOutputWriter>();
    }

    #[test]
    fn take_output_writer_splits_once_and_gates_device_writes() {
        let new_event = || {
            let raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            OwnedHandle::from_raw(raw).expect("CreateEventW should succeed")
        };
        let info = DiscoveredHidDevice {
            device_path: r"\\?\hid#vid_054c&pid_09cc#test".to_string(),
            vid: 0x054C,
            pid: 0x09CC,
            kind: ControllerKind::DualShock4V2,
            connection: ConnectionType::Usb,
            input_report_len: 64,
            output_report_len: 32,
        };
        let mut dev = OpenHidDevice {
            info: info.clone(),
            mac: "AA:BB:CC:DD:EE:FF".to_string(),
            read_handle: new_event(),
            write_handle: Some(new_event()),
            read_event: new_event(),
            _not_sync: PhantomData,
        };

        let writer = dev
            .take_output_writer()
            .expect("first take_output_writer should succeed");
        assert_eq!(writer.info().device_path, info.device_path);
        assert_eq!(writer.info().kind, ControllerKind::DualShock4V2);
        assert_eq!(writer.info().output_report_len, 32);

        // Segunda extracción debe devolver None y write_output_report en OpenHidDevice debe devolver false sin pánico.
        assert!(dev.take_output_writer().is_none());
        assert!(!dev.write_output_report(&[0x05, 0x00]));

        // Drenaje con max_drains = 0 no intenta leer y conserva el buffer original.
        let mut buf = [0x11u8; 64];
        assert_eq!(dev.drain_pending_report(&mut buf, 0), None);
        assert_eq!(buf[0], 0x11);

        // Verificar que las firmas públicas existen para el hilo de salida desacoplado.
        let _write_fn: fn(&HidOutputWriter, &[u8]) -> bool = HidOutputWriter::write_output_report;
        let _drain_fn: fn(&mut OpenHidDevice, &mut [u8], usize) -> Option<usize> =
            OpenHidDevice::drain_pending_report;
    }

    #[test]
    fn drain_with_reader_respects_limits_and_preserves_latest_valid_frame() {
        // max_drains == 0 y buffer vacío nunca invocan al lector.
        let mut buf = [0xAAu8; 8];
        let mut calls = 0usize;
        assert_eq!(
            drain_with_reader(&mut buf, 0, |_| {
                calls += 1;
                HidReadOutcome::Ok(4)
            }),
            None
        );
        assert_eq!(calls, 0);
        assert_eq!(buf, [0xAAu8; 8]);

        let mut empty = [];
        assert_eq!(
            drain_with_reader(&mut empty, 4, |_| {
                calls += 1;
                HidReadOutcome::Ok(0)
            }),
            None
        );
        assert_eq!(calls, 0);

        // Timeout inmediato conserva intacto el buffer previo.
        let mut orig = [0x42u8; 8];
        assert_eq!(
            drain_with_reader(&mut orig, 4, |scratch| {
                scratch.fill(0x99);
                HidReadOutcome::Timeout
            }),
            None
        );
        assert_eq!(orig, [0x42u8; 8]);

        // 2 paquetes pendientes seguidos de Timeout: conserva el 2.º sin corromperlo en el intento 3.
        let mut buf2 = [0u8; 8];
        let mut step = 0usize;
        let got = drain_with_reader(&mut buf2, 5, |scratch| {
            step += 1;
            match step {
                1 => {
                    scratch[..4].copy_from_slice(&[1, 2, 3, 4]);
                    HidReadOutcome::Ok(4)
                }
                2 => {
                    scratch[..6].copy_from_slice(&[9, 8, 7, 6, 5, 4]);
                    HidReadOutcome::Ok(6)
                }
                _ => {
                    scratch.fill(0xEE);
                    HidReadOutcome::Timeout
                }
            }
        });
        assert_eq!(got, Some(6));
        assert_eq!(step, 3);
        assert_eq!(&buf2[..6], &[9, 8, 7, 6, 5, 4]);

        // Cola mayor que max_drains se detiene exactamente en max_drains.
        let mut buf3 = [0u8; 4];
        let mut count = 0u8;
        let got3 = drain_with_reader(&mut buf3, 3, |scratch| {
            count += 1;
            scratch.fill(count);
            HidReadOutcome::Ok(4)
        });
        assert_eq!(got3, Some(4));
        assert_eq!(count, 3);
        assert_eq!(buf3, [3, 3, 3, 3]);

        // Desconexión después de un paquete drenado devuelve el paquete válido sin pisarlo.
        let mut buf4 = [0u8; 4];
        let mut disc_step = 0usize;
        let got4 = drain_with_reader(&mut buf4, 4, |scratch| {
            disc_step += 1;
            if disc_step == 1 {
                scratch.copy_from_slice(&[7, 7, 7, 7]);
                HidReadOutcome::Ok(4)
            } else {
                scratch.fill(0xFF);
                HidReadOutcome::Disconnected(1167)
            }
        });
        assert_eq!(got4, Some(4));
        assert_eq!(buf4, [7, 7, 7, 7]);

        // Buffer grande (> 1024 B) usa fallback en heap respetando el límite.
        let mut big = vec![0u8; STACK_DRAIN_BUF_LEN + 64];
        let mut big_step = 0usize;
        let got_big = drain_with_reader(&mut big, 2, |scratch| {
            big_step += 1;
            scratch[0] = 0x55;
            scratch[scratch.len() - 1] = 0x77;
            HidReadOutcome::Ok(scratch.len())
        });
        assert_eq!(got_big, Some(STACK_DRAIN_BUF_LEN + 64));
        assert_eq!(big_step, 2);
        assert_eq!(big[0], 0x55);
        assert_eq!(big[big.len() - 1], 0x77);
    }

    #[test]
    fn vigem_virtual_mac_detection() {
        assert!(is_vigem_virtual_mac("C0:13:37:85:A7:21"));
        assert!(is_vigem_virtual_mac("c0:13:37:00:00:01"));
        assert!(is_vigem_virtual_mac("C0-13-37-FF-EE-DD"));
        assert!(is_vigem_virtual_mac("c0133785a721"));
        assert!(is_vigem_virtual_mac("  C0:13:37:11:22:33  "));

        assert!(!is_vigem_virtual_mac("C3:38:2C:84:E1:9C"));
        assert!(!is_vigem_virtual_mac("00:C0:13:37:00:01"));
        assert!(!is_vigem_virtual_mac("C0:13:38:00:00:01"));
        assert!(!is_vigem_virtual_mac(""));
        assert!(!is_vigem_virtual_mac("éééééééééé"));
    }

    #[test]
    fn virtual_device_path_detection() {
        assert!(is_virtual_device_path(
            r"\\?\hid#vigembus&vid_054c&pid_05c4#1&0#{4d1e55b2}"
        ));
        assert!(is_virtual_device_path(r"\\?\root#system#0001#{4d1e55b2}"));
        assert!(is_virtual_device_path(r"\\?\ROOT#USB#0000#{4d1e55b2}"));

        assert!(!is_virtual_device_path(
            r"\\?\hid#vid_054c&pid_09cc&mi_03#a&b865e93&0&0000#{4d1e55b2}"
        ));
        assert!(!is_virtual_device_path(
            r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&09cc#b&46fe675&0&c3382c84e19c"
        ));
    }

    #[test]
    fn pnp_ancestor_chain_filters_vigembus_and_preserves_real_ds4() {
        let vigem_ds4 = vec![
            PnpNodeInfo {
                instance_id: r"HID\VID_054C&PID_05C4&REV_0100\2&130C1E12&1&0000".to_string(),
                hardware_ids: vec![r"HID\VID_054C&PID_05C4&REV_0100".to_string()],
            },
            PnpNodeInfo {
                instance_id: r"USB\VID_054C&PID_05C4&REV_0100\1&79f5d87&0&01".to_string(),
                hardware_ids: vec![r"USB\VID_054C&PID_05C4&REV_0100".to_string()],
            },
            PnpNodeInfo {
                instance_id: r"ROOT\SYSTEM\0001".to_string(),
                hardware_ids: vec![r"Nefarius\ViGEmBus\Gen1".to_string()],
            },
            PnpNodeInfo {
                instance_id: r"HTREE\ROOT\0".to_string(),
                hardware_ids: Vec::new(),
            },
        ];
        assert!(is_virtual_pnp_ancestor_chain(&vigem_ds4));

        // Incluso sin HardwareIds en el nodo padre, `ROOT\SYSTEM\*` bajo `HTREE\ROOT\0` se filtra como bus virtual.
        let root_system_only = vec![
            PnpNodeInfo {
                instance_id: r"HID\VID_054C&PID_05C4&REV_0100\2&130C1E12&1&0000".to_string(),
                hardware_ids: Vec::new(),
            },
            PnpNodeInfo {
                instance_id: r"ROOT\SYSTEM\0001".to_string(),
                hardware_ids: Vec::new(),
            },
            PnpNodeInfo {
                instance_id: r"HTREE\ROOT\0".to_string(),
                hardware_ids: Vec::new(),
            },
        ];
        assert!(is_virtual_pnp_ancestor_chain(&root_system_only));

        // Mando DS4 físico por USB termina en `ROOT\ACPI_HAL\0000`.
        let real_ds4_usb = vec![
            PnpNodeInfo {
                instance_id: r"HID\VID_054C&PID_09CC&MI_03\A&B865E93&0&0000".to_string(),
                hardware_ids: vec![r"HID\VID_054C&PID_09CC&MI_03".to_string()],
            },
            PnpNodeInfo {
                instance_id: r"USB\VID_054C&PID_09CC\8&1952cf23&0&7".to_string(),
                hardware_ids: vec![r"USB\VID_054C&PID_09CC".to_string()],
            },
            PnpNodeInfo {
                instance_id: r"ROOT\ACPI_HAL\0000".to_string(),
                hardware_ids: vec!["acpiapic".to_string()],
            },
            PnpNodeInfo {
                instance_id: r"HTREE\ROOT\0".to_string(),
                hardware_ids: Vec::new(),
            },
        ];
        assert!(!is_virtual_pnp_ancestor_chain(&real_ds4_usb));

        // Hubs virtuales de origen explícitamente permitidos (reWASD / VirtualHere) no se descartan.
        let virtualhere_source = vec![
            PnpNodeInfo {
                instance_id: r"HID\VID_054C&PID_09CC\1".to_string(),
                hardware_ids: Vec::new(),
            },
            PnpNodeInfo {
                instance_id: r"ROOT\SYSTEM\0002".to_string(),
                hardware_ids: vec![r"ROOT\VHUSB3HC".to_string()],
            },
            PnpNodeInfo {
                instance_id: r"HTREE\ROOT\0".to_string(),
                hardware_ids: Vec::new(),
            },
        ];
        assert!(!is_virtual_pnp_ancestor_chain(&virtualhere_source));
        assert!(!is_virtual_pnp_ancestor_chain(&[]));
    }

    #[test]
    fn decode_utf16_multi_sz_splits_and_ignores_empty_terminators() {
        let mut raw: Vec<u16> = r"Nefarius\ViGEmBus\Gen1".encode_utf16().collect();
        raw.push(0);
        raw.extend(r"USB\VID_054C&PID_05C4".encode_utf16());
        raw.push(0);
        raw.push(0);
        assert_eq!(
            decode_utf16_multi_sz(&raw),
            vec![
                r"Nefarius\ViGEmBus\Gen1".to_string(),
                r"USB\VID_054C&PID_05C4".to_string(),
            ]
        );
    }
}
