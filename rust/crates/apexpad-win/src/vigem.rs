//! Emulación virtual Xbox 360 y DualShock 4 sobre ViGEmBus en Rust puro (`vigem-client` + IOCTLs
//! verificados de ViGEmBus para notificaciones de vibración y barra de luz DS4).

use std::os::windows::io::AsRawHandle;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use apexpad_core::mapping::scale_axis_x360;
use apexpad_core::state::{ControllerState, OutputTargetKind, RgbColor};
use vigem_client::{Client, DS4Report, TargetId, XButtons, XGamepad, Xbox360Wired};
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, ERROR_IO_PENDING, GetLastError, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

use crate::sys::OwnedHandle;

// Códigos IOCTL verificados directamente contra `ViGEmBus.sys 1.21.442.0` y `vigemclient.dll` (build local):
const IOCTL_VIGEM_PLUGIN_TARGET: u32 = 0x002A_A004;
const IOCTL_VIGEM_UNPLUG_TARGET: u32 = 0x002A_A008;
const IOCTL_VIGEM_WAIT_DEVICE_READY: u32 = 0x002A_A010;
const IOCTL_DS4_SUBMIT_REPORT: u32 = 0x002A_A80C;
const IOCTL_DS4_REQUEST_NOTIFICATION: u32 = 0x002A_A810;
const TARGET_TYPE_DUALSHOCK4_WIRED: i32 = 2;
/// Máximo de frames idénticos consecutivos que se omiten antes de enviar un keep-alive a ViGEmBus.
const MAX_UNCHANGED_SKIPS: u16 = 250;

#[repr(C)]
struct VigemPluginTarget {
    size: u32,
    serial_no: u32,
    target_type: i32,
    vendor_id: u16,
    product_id: u16,
}

#[repr(C)]
struct VigemTargetSerial {
    size: u32,
    serial_no: u32,
}

#[repr(C)]
struct VigemDs4SubmitReport {
    size: u32,
    serial_no: u32,
    report: DS4Report,
}

/// Estructura binaria `DS4_REQUEST_NOTIFICATION` verificada en `ViGEmBus.sys 1.21.442.0` (`minIn=0x10`, `minOut=0x10`).
/// Orden real de bytes en `DS4_OUTPUT_REPORT`: `+8=small_motor`, `+9=large_motor`, `+10=R`, `+11=G`, `+12=B`.
#[repr(C)]
#[derive(Clone, Copy)]
struct VigemDs4RequestNotification {
    size: u32,
    serial_no: u32,
    small_motor: u8,
    large_motor: u8,
    lightbar_r: u8,
    lightbar_g: u8,
    lightbar_b: u8,
    _reserved: [u8; 3],
}

impl VigemDs4RequestNotification {
    const fn new(serial_no: u32) -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            serial_no,
            small_motor: 0,
            large_motor: 0,
            lightbar_r: 0,
            lightbar_g: 0,
            lightbar_b: 0,
            _reserved: [0; 3],
        }
    }

    fn decode_feedback(&self) -> (u8, u8, RgbColor) {
        (
            self.large_motor,
            self.small_motor,
            RgbColor::new(self.lightbar_r, self.lightbar_g, self.lightbar_b),
        )
    }
}

/// Estado compartido atómico para recibir vibración desde los juegos sin locks en el bucle HID.
#[derive(Default)]
pub struct SharedRumbleState {
    pub large_left_slow: AtomicU8,
    pub small_right_fast: AtomicU8,
}

impl SharedRumbleState {
    pub fn store(&self, large: u8, small: u8) {
        self.large_left_slow.store(large, Ordering::Relaxed);
        self.small_right_fast.store(small, Ordering::Relaxed);
    }

    pub fn load(&self) -> (u8, u8) {
        (
            self.large_left_slow.load(Ordering::Relaxed),
            self.small_right_fast.load(Ordering::Relaxed),
        )
    }
}

/// Target DualShock 4 nativo sobre el handle de `vigem_client::Client` para soportar
/// `IOCTL_DS4_REQUEST_NOTIFICATION` (no expuesto en `vigem-client 0.1.4`).
struct Ds4NativeTarget {
    bus: Arc<Client>,
    event: OwnedHandle,
    serial_no: u32,
    id: TargetId,
}

impl Ds4NativeTarget {
    fn new(bus: Arc<Client>, id: TargetId) -> Result<Self, String> {
        let ev_raw = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
        let event = OwnedHandle::from_raw(ev_raw)
            .ok_or_else(|| "No se pudo crear evento Win32 para DS4 virtual".to_string())?;
        Ok(Self {
            bus,
            event,
            serial_no: 0,
            id,
        })
    }

    #[inline]
    fn device_handle(&self) -> HANDLE {
        self.bus.as_raw_handle().cast()
    }

    fn ioctl_sync<T>(&self, code: u32, payload: &mut T) -> Result<(), u32> {
        let mut transferred = 0u32;
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = self.event.as_raw();
        let dev = self.device_handle();
        unsafe {
            DeviceIoControl(
                dev,
                code,
                (payload as *mut T).cast(),
                std::mem::size_of::<T>() as u32,
                ptr::null_mut(),
                0,
                &mut transferred,
                &mut ov,
            );
            if GetOverlappedResult(dev, &ov, &mut transferred, 1) == 0 {
                return Err(GetLastError());
            }
        }
        Ok(())
    }

    fn plugin(&mut self) -> Result<(), String> {
        if self.serial_no != 0 {
            return Ok(());
        }
        let mut req = VigemPluginTarget {
            size: std::mem::size_of::<VigemPluginTarget>() as u32,
            serial_no: 1,
            target_type: TARGET_TYPE_DUALSHOCK4_WIRED,
            vendor_id: self.id.vendor,
            product_id: self.id.product,
        };
        while self.ioctl_sync(IOCTL_VIGEM_PLUGIN_TARGET, &mut req).is_err() {
            req.serial_no += 1;
            if req.serial_no >= u16::MAX as u32 {
                return Err("No hay ranuras libres en ViGEmBus para DS4 virtual".to_string());
            }
        }
        self.serial_no = req.serial_no;
        Ok(())
    }

    fn wait_ready(&self) -> Result<(), String> {
        if self.serial_no == 0 {
            return Err("DS4 virtual no conectado".to_string());
        }
        let mut req = VigemTargetSerial {
            size: std::mem::size_of::<VigemTargetSerial>() as u32,
            serial_no: self.serial_no,
        };
        match self.ioctl_sync(IOCTL_VIGEM_WAIT_DEVICE_READY, &mut req) {
            Ok(()) => Ok(()),
            // ViGEmBus < 1.17 no implementa WAIT_DEVICE_READY y devuelve ERROR_INVALID_PARAMETER.
            Err(ERROR_INVALID_PARAMETER) => Ok(()),
            Err(err) => Err(format!("Error esperando DS4 virtual (Win32 {err})")),
        }
    }

    fn update(&self, report: &DS4Report) -> Result<(), String> {
        if self.serial_no == 0 {
            return Err("DS4 virtual no conectado".to_string());
        }
        let mut req = VigemDs4SubmitReport {
            size: std::mem::size_of::<VigemDs4SubmitReport>() as u32,
            serial_no: self.serial_no,
            report: *report,
        };
        self.ioctl_sync(IOCTL_DS4_SUBMIT_REPORT, &mut req)
            .map_err(|err| format!("Error enviando reporte DS4 (Win32 {err})"))
    }

    fn unplug(&mut self) -> Result<(), u32> {
        if self.serial_no == 0 {
            return Ok(());
        }
        let mut req = VigemTargetSerial {
            size: std::mem::size_of::<VigemTargetSerial>() as u32,
            serial_no: self.serial_no,
        };
        let res = self.ioctl_sync(IOCTL_VIGEM_UNPLUG_TARGET, &mut req);
        self.serial_no = 0;
        res
    }

    fn spawn_notification_thread(
        &self,
        rumble: Arc<SharedRumbleState>,
        lightbar: Arc<Mutex<Option<RgbColor>>>,
        stop: Arc<AtomicBool>,
    ) -> Result<(Arc<Client>, thread::JoinHandle<()>), String> {
        if self.serial_no == 0 {
            return Err("DS4 virtual no conectado para notificaciones".to_string());
        }
        let notify_client = Arc::new(
            self.bus
                .try_clone()
                .map_err(|e| format!("Error duplicando handle ViGEmBus para DS4: {e:?}"))?,
        );
        let ev_raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        let ev = OwnedHandle::from_raw(ev_raw)
            .ok_or_else(|| "No se pudo crear evento de notificación DS4".to_string())?;

        let serial_no = self.serial_no;
        let client_for_thread = Arc::clone(&notify_client);
        let handle = thread::Builder::new()
            .name(format!("apexpad-vigem-ds4-{serial_no}"))
            .spawn(move || {
                let dev: HANDLE = client_for_thread.as_raw_handle().cast();
                let notif_size = std::mem::size_of::<VigemDs4RequestNotification>() as u32;

                while !stop.load(Ordering::Acquire) {
                    let mut notif = VigemDs4RequestNotification::new(serial_no);
                    unsafe {
                        ResetEvent(ev.as_raw());
                    }
                    let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
                    ov.hEvent = ev.as_raw();
                    let mut transferred = 0u32;

                    let immediate = unsafe {
                        DeviceIoControl(
                            dev,
                            IOCTL_DS4_REQUEST_NOTIFICATION,
                            (&mut notif as *mut VigemDs4RequestNotification).cast(),
                            notif_size,
                            (&mut notif as *mut VigemDs4RequestNotification).cast(),
                            notif_size,
                            &mut transferred,
                            &mut ov,
                        ) != 0
                    };

                    if immediate {
                        let (large, small, color) = notif.decode_feedback();
                        rumble.store(large, small);
                        if let Ok(mut guard) = lightbar.lock() {
                            *guard = Some(color);
                        }
                        continue;
                    }

                    let err = unsafe { GetLastError() };
                    if err != ERROR_IO_PENDING {
                        break;
                    }

                    let mut completed = false;
                    loop {
                        let wait = unsafe { WaitForSingleObject(ev.as_raw(), 200) };
                        if wait == WAIT_OBJECT_0 {
                            let got = unsafe {
                                GetOverlappedResult(dev, &ov, &mut transferred, 0) != 0
                            };
                            if got {
                                let (large, small, color) = notif.decode_feedback();
                                rumble.store(large, small);
                                if let Ok(mut guard) = lightbar.lock() {
                                    *guard = Some(color);
                                }
                                completed = true;
                            }
                            break;
                        }
                        if wait == WAIT_TIMEOUT {
                            if stop.load(Ordering::Acquire) {
                                let mut drained = 0u32;
                                unsafe {
                                    CancelIoEx(dev, &ov);
                                    GetOverlappedResult(dev, &ov, &mut drained, 1);
                                }
                                break;
                            }
                            continue;
                        }
                        let mut drained = 0u32;
                        unsafe {
                            CancelIoEx(dev, &ov);
                            GetOverlappedResult(dev, &ov, &mut drained, 1);
                        }
                        break;
                    }

                    if !completed {
                        break;
                    }
                }
            })
            .map_err(|e| format!("Error iniciando hilo de notificación DS4: {e}"))?;

        Ok((notify_client, handle))
    }
}

impl Drop for Ds4NativeTarget {
    fn drop(&mut self) {
        let _ = self.unplug();
    }
}

enum VirtualTarget {
    Xbox360 {
        target: Xbox360Wired<Arc<Client>>,
        rumble: Arc<SharedRumbleState>,
        notify_thread: Option<thread::JoinHandle<()>>,
        last_x360: Option<XGamepad>,
        unchanged_skips: u16,
    },
    DualShock4 {
        target: Ds4NativeTarget,
        rumble: Arc<SharedRumbleState>,
        lightbar: Arc<Mutex<Option<RgbColor>>>,
        notify_stop: Arc<AtomicBool>,
        notify_client: Option<Arc<Client>>,
        notify_thread: Option<thread::JoinHandle<()>>,
        last_ds4: Option<DS4Report>,
        unchanged_skips: u16,
    },
}

/// Mando virtual activo conectado al bus ViGEm con cierre determinista de hilos de notificación.
pub struct VirtualController {
    inner: VirtualTarget,
}

impl VirtualController {
    /// Conecta una nueva instancia de ViGEmBus compartible entre múltiples mandos.
    pub fn connect_bus() -> Result<Arc<Client>, String> {
        Client::connect()
            .map(Arc::new)
            .map_err(|e| format!("No se pudo conectar a ViGEmBus: {e:?}"))
    }

    /// Conecta un mando virtual X360 o DS4 y suscribe notificaciones de vibración (y barra de luz en DS4).
    pub fn create(bus: Arc<Client>, kind: OutputTargetKind) -> Result<Self, String> {
        let rumble = Arc::new(SharedRumbleState::default());
        match kind {
            OutputTargetKind::Xbox360 => {
                let mut target = Xbox360Wired::new(bus, TargetId::XBOX360_WIRED);
                target
                    .plugin()
                    .map_err(|e| format!("Error conectando X360 virtual: {e:?}"))?;
                target
                    .wait_ready()
                    .map_err(|e| format!("Error esperando X360 virtual: {e:?}"))?;
                let notify_thread = target.request_notification().ok().map(|reqn| {
                    let rumble_cb = Arc::clone(&rumble);
                    reqn.spawn_thread(move |_, notif| {
                        rumble_cb.store(notif.large_motor, notif.small_motor);
                    })
                });
                Ok(Self {
                    inner: VirtualTarget::Xbox360 {
                        target,
                        rumble,
                        notify_thread,
                        last_x360: None,
                        unchanged_skips: 0,
                    },
                })
            }
            OutputTargetKind::DualShock4 => {
                let mut target = Ds4NativeTarget::new(bus, TargetId::DUALSHOCK4_WIRED)?;
                target.plugin()?;
                target.wait_ready()?;

                let lightbar = Arc::new(Mutex::new(None));
                let notify_stop = Arc::new(AtomicBool::new(false));
                let (notify_client, notify_thread) = match target.spawn_notification_thread(
                    Arc::clone(&rumble),
                    Arc::clone(&lightbar),
                    Arc::clone(&notify_stop),
                ) {
                    Ok((cli, th)) => (Some(cli), Some(th)),
                    Err(_) => (None, None),
                };

                Ok(Self {
                    inner: VirtualTarget::DualShock4 {
                        target,
                        rumble,
                        lightbar,
                        notify_stop,
                        notify_client,
                        notify_thread,
                        last_ds4: None,
                        unchanged_skips: 0,
                    },
                })
            }
        }
    }

    pub fn kind(&self) -> OutputTargetKind {
        match self.inner {
            VirtualTarget::Xbox360 { .. } => OutputTargetKind::Xbox360,
            VirtualTarget::DualShock4 { .. } => OutputTargetKind::DualShock4,
        }
    }

    /// Devuelve `(large_left_slow, small_right_fast)` recibido del juego tanto en X360 como en DS4 virtual.
    pub fn rumble_state(&self) -> (u8, u8) {
        match &self.inner {
            VirtualTarget::Xbox360 { rumble, .. } | VirtualTarget::DualShock4 { rumble, .. } => {
                rumble.load()
            }
        }
    }

    /// Devuelve el último color de barra de luz solicitado por un juego al DS4 virtual (`None` en X360 o sin cambios).
    pub fn ds4_lightbar_state(&self) -> Option<RgbColor> {
        match &self.inner {
            VirtualTarget::Xbox360 { .. } => None,
            VirtualTarget::DualShock4 { lightbar, .. } => lightbar.lock().ok().and_then(|g| *g),
        }
    }

    /// Envía el frame mapeado al controlador virtual, omitiendo `DeviceIoControl` redundantes
    /// cuando el reporte es idéntico al último enviado (con refresco keep-alive cada 250 frames).
    pub fn update(&mut self, state: &ControllerState) -> Result<(), String> {
        match &mut self.inner {
            VirtualTarget::Xbox360 {
                target,
                last_x360,
                unchanged_skips,
                ..
            } => {
                let report = to_x360_gamepad(state);
                if should_skip_unchanged_report(
                    last_x360.as_ref(),
                    &report,
                    unchanged_skips,
                    x360_reports_equal,
                ) {
                    return Ok(());
                }
                target
                    .update(&report)
                    .map_err(|e| format!("Error enviando reporte X360: {e:?}"))?;
                *last_x360 = Some(report);
                *unchanged_skips = 0;
                Ok(())
            }
            VirtualTarget::DualShock4 {
                target,
                last_ds4,
                unchanged_skips,
                ..
            } => {
                let report = to_ds4_report(state);
                if should_skip_unchanged_report(
                    last_ds4.as_ref(),
                    &report,
                    unchanged_skips,
                    ds4_reports_equal,
                ) {
                    return Ok(());
                }
                target.update(&report)?;
                *last_ds4 = Some(report);
                *unchanged_skips = 0;
                Ok(())
            }
        }
    }
}

impl Drop for VirtualController {
    fn drop(&mut self) {
        match &mut self.inner {
            VirtualTarget::Xbox360 {
                target,
                notify_thread,
                ..
            } => {
                // Desenchufar ANTES de unir el hilo para abortar el IRP de notificación inmediatamente.
                let _ = target.unplug();
                if let Some(handle) = notify_thread.take() {
                    let _ = handle.join();
                }
            }
            VirtualTarget::DualShock4 {
                target,
                notify_stop,
                notify_client,
                notify_thread,
                ..
            } => {
                notify_stop.store(true, Ordering::Release);
                let _ = target.unplug();
                if let Some(client) = notify_client.as_ref() {
                    unsafe {
                        CancelIoEx(client.as_raw_handle().cast(), ptr::null_mut());
                    }
                }
                if let Some(handle) = notify_thread.take() {
                    let _ = handle.join();
                }
            }
        }
    }
}

/// Compara todos los campos de dos reportes XInput de Xbox 360 (exactitud de 1 bit/LSB sin padding).
#[inline]
pub fn x360_reports_equal(a: &XGamepad, b: &XGamepad) -> bool {
    a.buttons.raw == b.buttons.raw
        && a.left_trigger == b.left_trigger
        && a.right_trigger == b.right_trigger
        && a.thumb_lx == b.thumb_lx
        && a.thumb_ly == b.thumb_ly
        && a.thumb_rx == b.thumb_rx
        && a.thumb_ry == b.thumb_ry
}

/// Compara todos los campos de dos reportes DualShock 4 de ViGEmBus (exactitud de 1 bit/LSB sin padding).
#[inline]
pub fn ds4_reports_equal(a: &DS4Report, b: &DS4Report) -> bool {
    a.thumb_lx == b.thumb_lx
        && a.thumb_ly == b.thumb_ly
        && a.thumb_rx == b.thumb_rx
        && a.thumb_ry == b.thumb_ry
        && a.buttons == b.buttons
        && a.special == b.special
        && a.trigger_l == b.trigger_l
        && a.trigger_r == b.trigger_r
}

#[inline]
fn should_skip_unchanged_report<T, F>(
    last: Option<&T>,
    current: &T,
    unchanged_skips: &mut u16,
    equal: F,
) -> bool
where
    F: FnOnce(&T, &T) -> bool,
{
    if let Some(prev) = last
        && equal(prev, current)
        && *unchanged_skips < MAX_UNCHANGED_SKIPS
    {
        *unchanged_skips += 1;
        true
    } else {
        false
    }
}

/// Convierte un estado de mando normalizado al reporte XInput de Xbox 360.
pub fn to_x360_gamepad(s: &ControllerState) -> XGamepad {
    let mut bits = 0u16;
    if s.dpad_up { bits |= XButtons::UP; }
    if s.dpad_down { bits |= XButtons::DOWN; }
    if s.dpad_left { bits |= XButtons::LEFT; }
    if s.dpad_right { bits |= XButtons::RIGHT; }
    if s.options { bits |= XButtons::START; }
    if s.share { bits |= XButtons::BACK; }
    if s.l3 { bits |= XButtons::LTHUMB; }
    if s.r3 { bits |= XButtons::RTHUMB; }
    if s.l1 { bits |= XButtons::LB; }
    if s.r1 { bits |= XButtons::RB; }
    if s.ps { bits |= XButtons::GUIDE; }
    if s.cross { bits |= XButtons::A; }
    if s.circle { bits |= XButtons::B; }
    if s.square { bits |= XButtons::X; }
    if s.triangle { bits |= XButtons::Y; }

    XGamepad {
        buttons: XButtons { raw: bits },
        left_trigger: s.l2,
        right_trigger: s.r2,
        thumb_lx: scale_axis_x360(s.lx, false),
        thumb_ly: scale_axis_x360(s.ly, true),
        thumb_rx: scale_axis_x360(s.rx, false),
        thumb_ry: scale_axis_x360(s.ry, true),
    }
}

/// Convierte un estado de mando normalizado al reporte DualShock 4 de ViGEmBus.
pub fn to_ds4_report(s: &ControllerState) -> DS4Report {
    let dpad: u16 = match (s.dpad_up, s.dpad_right, s.dpad_down, s.dpad_left) {
        (true, false, false, false) => 0x0,
        (true, true, false, false) => 0x1,
        (false, true, false, false) => 0x2,
        (false, true, true, false) => 0x3,
        (false, false, true, false) => 0x4,
        (false, false, true, true) => 0x5,
        (false, false, false, true) => 0x6,
        (true, false, false, true) => 0x7,
        _ => 0x8,
    };

    let mut buttons = dpad;
    if s.square { buttons |= 1 << 4; }
    if s.cross { buttons |= 1 << 5; }
    if s.circle { buttons |= 1 << 6; }
    if s.triangle { buttons |= 1 << 7; }
    if s.l1 { buttons |= 1 << 8; }
    if s.r1 { buttons |= 1 << 9; }
    if s.l2_btn || s.l2 > 0 { buttons |= 1 << 10; }
    if s.r2_btn || s.r2 > 0 { buttons |= 1 << 11; }
    if s.share { buttons |= 1 << 12; }
    if s.options { buttons |= 1 << 13; }
    if s.l3 { buttons |= 1 << 14; }
    if s.r3 { buttons |= 1 << 15; }

    let mut special = 0u8;
    if s.ps { special |= 0x01; }
    if s.touch_button { special |= 0x02; }

    DS4Report {
        thumb_lx: s.lx,
        thumb_ly: s.ly,
        thumb_rx: s.rx,
        thumb_ry: s.ry,
        buttons,
        special,
        trigger_l: s.l2,
        trigger_r: s.r2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x360_and_ds4_report_mappings_encode_buttons_and_axes() {
        let st = ControllerState {
            cross: true,
            circle: true,
            square: true,
            triangle: true,
            l1: true,
            r1: true,
            l3: true,
            r3: true,
            share: true,
            options: true,
            dpad_up: true,
            dpad_right: true,
            ps: true,
            touch_button: true,
            lx: 0,
            ly: 0, // arriba en DS4 -> +32767 en X360
            rx: 255,
            ry: 255, // abajo en DS4 -> -32768 en X360
            l2: 120,
            r2: 255,
            ..ControllerState::default()
        };

        let x = to_x360_gamepad(&st);
        let expected_x = XButtons::A
            | XButtons::B
            | XButtons::X
            | XButtons::Y
            | XButtons::LB
            | XButtons::RB
            | XButtons::LTHUMB
            | XButtons::RTHUMB
            | XButtons::BACK
            | XButtons::START
            | XButtons::UP
            | XButtons::RIGHT
            | XButtons::GUIDE;
        assert_eq!(x.buttons.raw, expected_x);
        assert_eq!(x.thumb_lx, i16::MIN);
        assert_eq!(x.thumb_ly, i16::MAX);
        assert_eq!(x.thumb_rx, i16::MAX);
        assert_eq!(x.thumb_ry, i16::MIN);
        assert_eq!((x.left_trigger, x.right_trigger), (120, 255));

        let d = to_ds4_report(&st);
        assert_eq!(d.buttons & 0x0F, 0x1); // NE
        assert_ne!(d.buttons & (1 << 4), 0); // Square
        assert_ne!(d.buttons & (1 << 5), 0); // Cross
        assert_ne!(d.buttons & (1 << 6), 0); // Circle
        assert_ne!(d.buttons & (1 << 7), 0); // Triangle
        assert_ne!(d.buttons & (1 << 8), 0); // L1
        assert_ne!(d.buttons & (1 << 9), 0); // R1
        assert_ne!(d.buttons & (1 << 10), 0); // L2 btn
        assert_ne!(d.buttons & (1 << 11), 0); // R2 btn
        assert_ne!(d.buttons & (1 << 12), 0); // Share
        assert_ne!(d.buttons & (1 << 13), 0); // Options
        assert_ne!(d.buttons & (1 << 14), 0); // L3
        assert_ne!(d.buttons & (1 << 15), 0); // R3
        assert_eq!(d.special, 0x03); // PS + Touchpad
        assert_eq!((d.thumb_lx, d.thumb_ly, d.thumb_rx, d.thumb_ry), (0, 0, 255, 255));
        assert_eq!((d.trigger_l, d.trigger_r), (120, 255));

        // D-pad neutral en DS4 debe ser 0x8.
        let neutral = to_ds4_report(&ControllerState::default());
        assert_eq!(neutral.buttons, 0x8);
        assert_eq!(neutral.special, 0);
    }

    #[test]
    fn vigem_ds4_ioctl_layouts_match_vigembus_abi() {
        assert_eq!(std::mem::size_of::<VigemPluginTarget>(), 0x10);
        assert_eq!(std::mem::size_of::<VigemTargetSerial>(), 0x08);
        assert_eq!(std::mem::size_of::<VigemDs4SubmitReport>(), 0x14);
        assert_eq!(std::mem::size_of::<VigemDs4RequestNotification>(), 0x10);

        assert_eq!(std::mem::offset_of!(VigemDs4RequestNotification, small_motor), 8);
        assert_eq!(std::mem::offset_of!(VigemDs4RequestNotification, large_motor), 9);
        assert_eq!(std::mem::offset_of!(VigemDs4RequestNotification, lightbar_r), 10);
        assert_eq!(std::mem::offset_of!(VigemDs4RequestNotification, lightbar_g), 11);
        assert_eq!(std::mem::offset_of!(VigemDs4RequestNotification, lightbar_b), 12);

        let mut notif = VigemDs4RequestNotification::new(7);
        notif.small_motor = 90;
        notif.large_motor = 210;
        notif.lightbar_r = 12;
        notif.lightbar_g = 34;
        notif.lightbar_b = 56;
        assert_eq!(notif.decode_feedback(), (210, 90, RgbColor::new(12, 34, 56)));

        let rumble = SharedRumbleState::default();
        rumble.store(210, 90);
        assert_eq!(rumble.load(), (210, 90));
    }

    #[test]
    fn report_equality_helpers_detect_identical_and_single_bit_or_lsb_changes() {
        let base = ControllerState::default();
        let x_base = to_x360_gamepad(&base);
        let d_base = to_ds4_report(&base);

        assert!(x360_reports_equal(&x_base, &to_x360_gamepad(&base)));
        assert!(ds4_reports_equal(&d_base, &to_ds4_report(&base)));

        type StateMutator = fn(&mut ControllerState);

        // Cualquier botón individual (incluido Triángulo) debe marcar diferencia en X360 y DS4.
        let toggle_cases: [(&str, StateMutator); 21] = [
            ("cross", |s| s.cross = true),
            ("circle", |s| s.circle = true),
            ("square", |s| s.square = true),
            ("triangle", |s| s.triangle = true),
            ("l1", |s| s.l1 = true),
            ("r1", |s| s.r1 = true),
            ("l3", |s| s.l3 = true),
            ("r3", |s| s.r3 = true),
            ("share", |s| s.share = true),
            ("options", |s| s.options = true),
            ("ps", |s| s.ps = true),
            ("dpad_up", |s| s.dpad_up = true),
            ("dpad_down", |s| s.dpad_down = true),
            ("dpad_left", |s| s.dpad_left = true),
            ("dpad_right", |s| s.dpad_right = true),
            // Cambios de 1 LSB en sticks y gatillos.
            ("lx+1", |s| s.lx = s.lx.saturating_add(1)),
            ("ly+1", |s| s.ly = s.ly.saturating_add(1)),
            ("rx-1", |s| s.rx = s.rx.saturating_sub(1)),
            ("ry-1", |s| s.ry = s.ry.saturating_sub(1)),
            ("l2+1", |s| s.l2 = 1),
            ("r2+1", |s| s.r2 = 1),
        ];
        for (name, mutate) in toggle_cases {
            let mut changed = base;
            mutate(&mut changed);
            assert!(
                !x360_reports_equal(&x_base, &to_x360_gamepad(&changed)),
                "X360 must detect change for {name}"
            );
            assert!(
                !ds4_reports_equal(&d_base, &to_ds4_report(&changed)),
                "DS4 must detect change for {name}"
            );
        }

        // Botones exclusivos de DS4 (touch_button, l2_btn/r2_btn digitales).
        for (name, mutate) in [
            ("touch_button", (|s: &mut ControllerState| s.touch_button = true) as fn(&mut ControllerState)),
            ("l2_btn", |s: &mut ControllerState| s.l2_btn = true),
            ("r2_btn", |s: &mut ControllerState| s.r2_btn = true),
        ] {
            let mut changed = base;
            mutate(&mut changed);
            assert!(
                !ds4_reports_equal(&d_base, &to_ds4_report(&changed)),
                "DS4 must detect change for {name}"
            );
        }

        // Verificar 1 LSB directo sobre los campos nativos de XGamepad y DS4Report.
        let mut x_1lsb = x_base;
        x_1lsb.thumb_lx = x_1lsb.thumb_lx.wrapping_add(1);
        assert!(!x360_reports_equal(&x_base, &x_1lsb));
        let mut x_trig = x_base;
        x_trig.left_trigger = 1;
        assert!(!x360_reports_equal(&x_base, &x_trig));
        let mut x_btn = x_base;
        x_btn.buttons.raw ^= XButtons::Y;
        assert!(!x360_reports_equal(&x_base, &x_btn));

        let mut d_1lsb = d_base;
        d_1lsb.thumb_ry = d_1lsb.thumb_ry.wrapping_add(1);
        assert!(!ds4_reports_equal(&d_base, &d_1lsb));
    }

    #[test]
    fn unchanged_skip_counter_suppresses_250_frames_then_refreshes_and_resets_on_change() {
        let base = to_x360_gamepad(&ControllerState::default());
        let mut last: Option<XGamepad> = None;
        let mut skips = 0u16;

        // Primer frame siempre se envía.
        assert!(!should_skip_unchanged_report(
            last.as_ref(),
            &base,
            &mut skips,
            x360_reports_equal
        ));
        last = Some(base);
        skips = 0;

        // Exactamente 250 frames idénticos consecutivos se omiten.
        for expected in 1..=MAX_UNCHANGED_SKIPS {
            assert!(should_skip_unchanged_report(
                last.as_ref(),
                &base,
                &mut skips,
                x360_reports_equal
            ));
            assert_eq!(skips, expected);
        }

        // El frame 251 idéntico fuerza un envío keep-alive.
        assert!(!should_skip_unchanged_report(
            last.as_ref(),
            &base,
            &mut skips,
            x360_reports_equal
        ));
        skips = 0;

        // Cualquier cambio (ej. pulsar Triángulo) en mitad del conteo envía inmediatamente.
        assert!(should_skip_unchanged_report(
            last.as_ref(),
            &base,
            &mut skips,
            x360_reports_equal
        ));
        assert_eq!(skips, 1);

        let triangle_state = ControllerState {
            triangle: true,
            ..ControllerState::default()
        };
        let triangle_report = to_x360_gamepad(&triangle_state);
        assert!(!should_skip_unchanged_report(
            last.as_ref(),
            &triangle_report,
            &mut skips,
            x360_reports_equal
        ));

        // Mismo comportamiento determinista para DS4 virtual (keep-alive a 250 + cambio 1 LSB / Triángulo).
        let ds4_base = to_ds4_report(&ControllerState::default());
        let mut ds4_skips = 0u16;
        assert!(!should_skip_unchanged_report(
            None,
            &ds4_base,
            &mut ds4_skips,
            ds4_reports_equal
        ));
        for expected in 1..=MAX_UNCHANGED_SKIPS {
            assert!(should_skip_unchanged_report(
                Some(&ds4_base),
                &ds4_base,
                &mut ds4_skips,
                ds4_reports_equal
            ));
            assert_eq!(ds4_skips, expected);
        }
        assert!(!should_skip_unchanged_report(
            Some(&ds4_base),
            &ds4_base,
            &mut ds4_skips,
            ds4_reports_equal
        ));
        ds4_skips = 0;
        let ds4_triangle = to_ds4_report(&triangle_state);
        assert!(!should_skip_unchanged_report(
            Some(&ds4_base),
            &ds4_triangle,
            &mut ds4_skips,
            ds4_reports_equal
        ));
    }
}
