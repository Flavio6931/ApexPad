//! Servidor y cliente IPC local endurecido sobre Win32 Named Pipe (`\\.\pipe\ApexPad_Rust_IPC_v1`).
//! Usa DACL explícito restringido al SID del usuario actual, `FILE_FLAG_FIRST_PIPE_INSTANCE` con
//! instancia única persistente (`nMaxInstances = 1`), e I/O overlapped con timeouts acotados.

use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use apexpad_core::ipc::{IPC_PIPE_NAME, IpcRequest, IpcResponse};
use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, GetLastError, HLOCAL, LocalFree,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcessToken, ResetEvent, WaitForSingleObject,
};

use crate::sys::{OwnedHandle, to_wide_null};

/// Límite máximo de una petición IPC entrante en el servidor (256 KiB).
const MAX_IPC_REQ_BYTES: usize = 256 * 1024;
/// Límite máximo de una respuesta IPC leída por el cliente (2 MiB, soporta snapshots con muchos perfiles/logs).
const MAX_IPC_RESP_BYTES: usize = 2 * 1024 * 1024;
/// Timeout total por operación de lectura o escritura IPC (evita congelación por clientes lentos/colgados).
const IPC_IO_TIMEOUT_MS: u32 = 1500;
/// Intervalo de sondeo de `stop` mientras el servidor espera en `ConnectNamedPipe`.
const IPC_CONNECT_POLL_MS: u32 = 100;
/// Ventana breve tras escribir la respuesta para que un cliente honesto cierre su handle antes de desconectar.
const IPC_CLOSE_GRACE_MS: u32 = 250;
/// Presupuesto máximo del cliente para conectar cuando la instancia única está atendiendo otra petición.
const IPC_CLIENT_CONNECT_BUDGET_MS: u64 = 1500;

/// Guardia RAII para buffers asignados por Win32 que deben liberarse con `LocalFree`.
struct LocalMemGuard(HLOCAL);

impl Drop for LocalMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

/// Descriptor de seguridad Win32 propietario con DACL restringido exclusivamente al SID del usuario actual.
struct OwnedSecurityDescriptor {
    raw: PSECURITY_DESCRIPTOR,
}

impl OwnedSecurityDescriptor {
    /// Construye un descriptor de seguridad `D:P(A;;GA;;;{SID})` a partir del token del proceso actual.
    fn current_user_only() -> Option<Self> {
        let sid_str = query_current_user_sid_string()?;
        if !sid_str.starts_with("S-1-")
            || !sid_str
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
        let sddl = format!("D:P(A;;GA;;;{sid_str})");
        let wide_sddl = to_wide_null(&sddl);
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            ) != 0
        };
        if !ok || sd.is_null() {
            return None;
        }
        Some(Self { raw: sd })
    }

    fn as_security_attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.raw,
            bInheritHandle: 0,
        }
    }
}

impl Drop for OwnedSecurityDescriptor {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                LocalFree(self.raw);
            }
        }
    }
}

fn query_current_user_sid_string() -> Option<String> {
    let mut raw_token = ptr::null_mut();
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) != 0 };
    if !ok {
        return None;
    }
    let token = OwnedHandle::from_raw(raw_token)?;

    let mut needed = 0u32;
    let first = unsafe {
        GetTokenInformation(
            token.as_raw(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if first != 0 || unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
        return None;
    }
    let needed_bytes = needed as usize;
    if needed_bytes < std::mem::size_of::<TOKEN_USER>() || needed_bytes > 65536 {
        return None;
    }

    // Buffer alineado a 8 bytes (`Vec<u64>`) para casteo seguro a `*const TOKEN_USER`.
    let mut buf = vec![0u64; needed_bytes.div_ceil(std::mem::size_of::<u64>())];
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw(),
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        ) != 0
    };
    if !ok {
        return None;
    }

    let sid = unsafe {
        let token_user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        token_user.User.Sid
    };
    if sid.is_null() {
        return None;
    }

    let mut sid_wide_ptr = ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut sid_wide_ptr) == 0 } || sid_wide_ptr.is_null() {
        return None;
    }
    let _sid_guard = LocalMemGuard(sid_wide_ptr.cast());

    let mut len = 0usize;
    while len < 256 {
        let ch = unsafe { *sid_wide_ptr.add(len) };
        if ch == 0 {
            break;
        }
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(sid_wide_ptr, len) };
    Some(String::from_utf16_lossy(slice))
}

fn create_manual_reset_event() -> Option<OwnedHandle> {
    let raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    OwnedHandle::from_raw(raw)
}

/// Envía una petición IPC al motor residente y devuelve su respuesta deserializada (hasta 2 MiB).
pub fn send_ipc_request(request: &IpcRequest) -> Result<IpcResponse, String> {
    send_ipc_request_on_pipe(IPC_PIPE_NAME, request)
}

fn send_ipc_request_on_pipe(pipe_name: &str, request: &IpcRequest) -> Result<IpcResponse, String> {
    let handle = open_client_pipe_overlapped(pipe_name)?;
    let io_event = create_manual_reset_event()
        .ok_or_else(|| "No se pudo crear evento Win32 para I/O IPC".to_string())?;

    let mut payload =
        serde_json::to_vec(request).map_err(|e| format!("Error serializando IPC: {e}"))?;
    payload.push(b'\n');

    write_all_overlapped(&handle, &io_event, &payload, IPC_IO_TIMEOUT_MS)?;
    let line = read_line_overlapped(&handle, &io_event, MAX_IPC_RESP_BYTES, IPC_IO_TIMEOUT_MS)?;
    serde_json::from_slice(&line).map_err(|e| format!("Error deserializando respuesta IPC: {e}"))
}

fn open_client_pipe_overlapped(pipe_name: &str) -> Result<OwnedHandle, String> {
    let wide = to_wide_null(pipe_name);
    let deadline = Instant::now() + Duration::from_millis(IPC_CLIENT_CONNECT_BUDGET_MS);
    let mut waited_not_found = false;

    loop {
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if let Some(handle) = OwnedHandle::from_raw(raw) {
            return Ok(handle);
        }

        let err = unsafe { GetLastError() };
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let rem_ms = (deadline - now).as_millis().clamp(1, 400) as u32;

        if err == ERROR_PIPE_BUSY {
            unsafe {
                WaitNamedPipeW(wide.as_ptr(), rem_ms);
            }
            continue;
        }
        if err == ERROR_FILE_NOT_FOUND && !waited_not_found {
            waited_not_found = true;
            unsafe {
                WaitNamedPipeW(wide.as_ptr(), rem_ms);
            }
            continue;
        }
        break;
    }

    Err("El motor de ApexPad no está respondiendo en el pipe IPC".to_string())
}

/// Ejecuta el bucle servidor IPC en un hilo dedicado hasta que `stop` se active.
/// Mantiene una única instancia persistente con `FILE_FLAG_FIRST_PIPE_INSTANCE`, DACL de usuario actual
/// e I/O overlapped con timeouts cortos para impedir secuestro del pipe y DoS por bloqueo.
pub fn run_ipc_server<F>(stop: Arc<AtomicBool>, handler: F)
where
    F: Fn(IpcRequest) -> IpcResponse,
{
    run_ipc_server_on_pipe(IPC_PIPE_NAME, stop, None, handler);
}

fn run_ipc_server_on_pipe<F>(
    pipe_name: &str,
    stop: Arc<AtomicBool>,
    ready_tx: Option<std::sync::mpsc::Sender<bool>>,
    handler: F,
) where
    F: Fn(IpcRequest) -> IpcResponse,
{
    let Some(sd) = OwnedSecurityDescriptor::current_user_only() else {
        if let Some(tx) = ready_tx {
            let _ = tx.send(false);
        }
        return;
    };
    let Some(io_event) = create_manual_reset_event() else {
        if let Some(tx) = ready_tx {
            let _ = tx.send(false);
        }
        return;
    };

    let wide = to_wide_null(pipe_name);
    let sa = sd.as_security_attributes();

    // Crear la instancia exclusiva del pipe una sola vez y reutilizarla durante toda la vida del servidor
    // para cerrar por completo la ventana TOCTOU entre clientes.
    let pipe_handle = loop {
        if stop.load(Ordering::Relaxed) {
            if let Some(tx) = ready_tx {
                let _ = tx.send(false);
            }
            return;
        }
        let raw = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                65536,
                IPC_IO_TIMEOUT_MS,
                &sa,
            )
        };
        if let Some(handle) = OwnedHandle::from_raw(raw) {
            break handle;
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    if let Some(tx) = ready_tx {
        let _ = tx.send(true);
    }

    while !stop.load(Ordering::Relaxed) {
        if !connect_pipe_overlapped(&pipe_handle, &io_event, &stop) {
            continue;
        }
        if stop.load(Ordering::Relaxed) {
            unsafe {
                DisconnectNamedPipe(pipe_handle.as_raw());
            }
            break;
        }

        // Defensa en profundidad: exigir PID local válido además del DACL y PIPE_REJECT_REMOTE_CLIENTS.
        let mut client_pid = 0u32;
        let has_local_pid =
            unsafe { GetNamedPipeClientProcessId(pipe_handle.as_raw(), &mut client_pid) != 0 }
                && client_pid != 0;

        if has_local_pid
            && let Ok(line) = read_line_overlapped(
                &pipe_handle,
                &io_event,
                MAX_IPC_REQ_BYTES,
                IPC_IO_TIMEOUT_MS,
            )
        {
            let response = match serde_json::from_slice::<IpcRequest>(&line) {
                Ok(req) => handler(req),
                Err(e) => IpcResponse::Error {
                    message: format!("Petición IPC inválida: {e}"),
                },
            };
            if let Ok(mut bytes) = serde_json::to_vec(&response) {
                bytes.push(b'\n');
                if write_all_overlapped(&pipe_handle, &io_event, &bytes, IPC_IO_TIMEOUT_MS).is_ok()
                {
                    wait_client_close_grace(&pipe_handle, &io_event, IPC_CLOSE_GRACE_MS);
                }
            }
        }

        unsafe {
            DisconnectNamedPipe(pipe_handle.as_raw());
        }
    }
}

/// Helper no bloqueante de compatibilidad para despertar de inmediato un servidor IPC en espera.
/// No bloquea nunca si el servidor está ocupado o detenido (el servidor también sondea `stop` cada 100 ms).
pub fn wake_ipc_server() {
    let wide = to_wide_null(IPC_PIPE_NAME);
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            ptr::null_mut(),
        )
    };
    let _handle = OwnedHandle::from_raw(raw);
}

fn connect_pipe_overlapped(
    pipe_handle: &OwnedHandle,
    io_event: &OwnedHandle,
    stop: &AtomicBool,
) -> bool {
    unsafe {
        ResetEvent(io_event.as_raw());
    }
    let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
    ov.hEvent = io_event.as_raw();

    let ok = unsafe { ConnectNamedPipe(pipe_handle.as_raw(), &mut ov) != 0 };
    if ok {
        return true;
    }

    let err = unsafe { GetLastError() };
    if err == ERROR_PIPE_CONNECTED {
        return true;
    }
    if err != ERROR_IO_PENDING {
        unsafe {
            DisconnectNamedPipe(pipe_handle.as_raw());
        }
        std::thread::sleep(Duration::from_millis(25));
        return false;
    }

    loop {
        let wait = unsafe { WaitForSingleObject(io_event.as_raw(), IPC_CONNECT_POLL_MS) };
        if wait == WAIT_OBJECT_0 {
            let mut dummy = 0u32;
            let got = unsafe { GetOverlappedResult(pipe_handle.as_raw(), &ov, &mut dummy, 0) != 0 };
            return got;
        }
        if wait == WAIT_TIMEOUT {
            if stop.load(Ordering::Relaxed) {
                cancel_and_drain_overlapped(pipe_handle, &ov);
                return false;
            }
            continue;
        }
        cancel_and_drain_overlapped(pipe_handle, &ov);
        return false;
    }
}

/// Espera brevemente a que el cliente cierre el extremo del pipe tras leer la respuesta
/// sin usar `FlushFileBuffers` bloqueante (que permitiría DoS por cliente que no lee).
fn wait_client_close_grace(pipe_handle: &OwnedHandle, io_event: &OwnedHandle, grace_ms: u32) {
    unsafe {
        ResetEvent(io_event.as_raw());
    }
    let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
    ov.hEvent = io_event.as_raw();
    let mut probe = [0u8; 1];
    let mut read = 0u32;

    let ok = unsafe {
        ReadFile(
            pipe_handle.as_raw(),
            probe.as_mut_ptr(),
            1,
            &mut read,
            &mut ov,
        ) != 0
    };
    if ok {
        return;
    }
    if unsafe { GetLastError() } != ERROR_IO_PENDING {
        return;
    }

    let wait = unsafe { WaitForSingleObject(io_event.as_raw(), grace_ms) };
    if wait == WAIT_OBJECT_0 {
        let mut transferred = 0u32;
        unsafe {
            GetOverlappedResult(pipe_handle.as_raw(), &ov, &mut transferred, 0);
        }
    } else {
        cancel_and_drain_overlapped(pipe_handle, &ov);
    }
}

fn cancel_and_drain_overlapped(handle: &OwnedHandle, ov: &OVERLAPPED) -> (bool, u32) {
    let mut drained = 0u32;
    let ok = unsafe {
        CancelIoEx(handle.as_raw(), ov);
        GetOverlappedResult(handle.as_raw(), ov, &mut drained, 1) != 0
    };
    (ok, drained)
}

fn write_all_overlapped(
    handle: &OwnedHandle,
    io_event: &OwnedHandle,
    mut data: &[u8],
    timeout_ms: u32,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);

    while !data.is_empty() {
        let now = Instant::now();
        if now >= deadline {
            return Err("Timeout al escribir en el pipe IPC".to_string());
        }
        let rem_ms = (deadline - now).as_millis().clamp(1, u32::MAX as u128) as u32;

        unsafe {
            ResetEvent(io_event.as_raw());
        }
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = io_event.as_raw();

        let chunk_len = data.len().min(65536) as u32;
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                handle.as_raw(),
                data.as_ptr(),
                chunk_len,
                &mut written,
                &mut ov,
            ) != 0
        };

        let bytes_done = if ok {
            written
        } else {
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(format!("Fallo al escribir en el pipe IPC (error {err})"));
            }
            let wait = unsafe { WaitForSingleObject(io_event.as_raw(), rem_ms) };
            if wait == WAIT_OBJECT_0 {
                let mut transferred = 0u32;
                let got =
                    unsafe { GetOverlappedResult(handle.as_raw(), &ov, &mut transferred, 0) != 0 };
                if !got {
                    return Err("Fallo completando escritura en el pipe IPC".to_string());
                }
                transferred
            } else {
                let (drain_ok, drained) = cancel_and_drain_overlapped(handle, &ov);
                if wait == WAIT_TIMEOUT && drain_ok && drained > 0 {
                    drained
                } else {
                    return Err("Timeout al escribir en el pipe IPC".to_string());
                }
            }
        };

        if bytes_done == 0 {
            return Err("Fallo al escribir en el pipe IPC (0 bytes escritos)".to_string());
        }
        data = &data[(bytes_done as usize).min(data.len())..];
    }

    Ok(())
}

fn read_line_overlapped(
    handle: &OwnedHandle,
    io_event: &OwnedHandle,
    max_bytes: usize,
    timeout_ms: u32,
) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    let mut out = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err("Timeout leyendo mensaje del pipe IPC".to_string());
        }
        let rem_ms = (deadline - now).as_millis().clamp(1, u32::MAX as u128) as u32;

        unsafe {
            ResetEvent(io_event.as_raw());
        }
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = io_event.as_raw();

        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                handle.as_raw(),
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                &mut read,
                &mut ov,
            ) != 0
        };

        let bytes_read = if ok {
            read
        } else {
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                if !out.is_empty() {
                    break;
                }
                return Err(format!("Pipe IPC cerrado antes de recibir datos (error {err})"));
            }
            let wait = unsafe { WaitForSingleObject(io_event.as_raw(), rem_ms) };
            if wait == WAIT_OBJECT_0 {
                let mut transferred = 0u32;
                let got =
                    unsafe { GetOverlappedResult(handle.as_raw(), &ov, &mut transferred, 0) != 0 };
                if !got {
                    if !out.is_empty() {
                        break;
                    }
                    return Err("Pipe IPC cerrado durante la lectura".to_string());
                }
                transferred
            } else {
                let (drain_ok, drained) = cancel_and_drain_overlapped(handle, &ov);
                if wait == WAIT_TIMEOUT && drain_ok && drained > 0 {
                    drained
                } else {
                    return Err("Timeout leyendo mensaje del pipe IPC".to_string());
                }
            }
        };

        if bytes_read == 0 {
            if !out.is_empty() {
                break;
            }
            return Err("Pipe IPC cerrado antes de recibir datos".to_string());
        }

        let slice = &chunk[..(bytes_read as usize).min(chunk.len())];
        if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
            if out.len() + pos > max_bytes {
                return Err("Mensaje IPC excede el límite permitido".to_string());
            }
            out.extend_from_slice(&slice[..pos]);
            break;
        }
        if out.len() + slice.len() > max_bytes {
            return Err("Mensaje IPC excede el límite permitido".to_string());
        }
        out.extend_from_slice(slice);
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static TEST_PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

    fn unique_test_pipe() -> String {
        let id = TEST_PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        format!(
            r"\\.\pipe\ApexPad_Rust_IPC_Test_{}_{}",
            std::process::id(),
            id
        )
    }

    #[test]
    fn current_user_security_descriptor_builds_cleanly() {
        let sid = query_current_user_sid_string().expect("current user SID must resolve");
        assert!(sid.starts_with("S-1-"));
        let sd = OwnedSecurityDescriptor::current_user_only()
            .expect("SDDL descriptor for current user must build");
        let sa = sd.as_security_attributes();
        assert!(!sa.lpSecurityDescriptor.is_null());
        assert_eq!(sa.bInheritHandle, 0);
    }

    #[test]
    fn ipc_roundtrip_and_large_response_over_256kib_succeed_and_stop_cleanly() {
        let pipe_name = unique_test_pipe();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let pipe_srv = pipe_name.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();

        let srv = std::thread::spawn(move || {
            run_ipc_server_on_pipe(&pipe_srv, stop_srv, Some(ready_tx), |req| match req {
                IpcRequest::ClearLogs => IpcResponse::Ok {
                    message: "logs-cleared".to_string(),
                },
                IpcRequest::GetSnapshot => IpcResponse::Ok {
                    // > 300 KiB para verificar que MAX_IPC_RESP_BYTES (2 MiB) supera el antiguo tope de 256 KiB.
                    message: "X".repeat(320 * 1024),
                },
                _ => IpcResponse::Error {
                    message: "unexpected".to_string(),
                },
            });
        });

        assert!(
            ready_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("server must signal ready"),
            "CreateNamedPipeW with current-user DACL must succeed"
        );

        // Esperar a que el servidor publique el pipe y probar roundtrip normal.
        let resp = send_ipc_request_on_pipe(&pipe_name, &IpcRequest::ClearLogs)
            .expect("roundtrip ClearLogs must succeed");
        match resp {
            IpcResponse::Ok { message } => assert_eq!(message, "logs-cleared"),
            other => panic!("unexpected response: {other:?}"),
        }

        // Probar respuesta grande (> 256 KiB, < 2 MiB).
        let big = send_ipc_request_on_pipe(&pipe_name, &IpcRequest::GetSnapshot)
            .expect("large IPC response >256KiB must succeed");
        match big {
            IpcResponse::Ok { message } => assert_eq!(message.len(), 320 * 1024),
            other => panic!("unexpected large response: {other:?}"),
        }

        // Verificar que FILE_FLAG_FIRST_PIPE_INSTANCE + nMaxInstances=1 impide crear una segunda instancia.
        let wide = to_wide_null(&pipe_name);
        let dup = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                4096,
                100,
                ptr::null(),
            )
        };
        assert!(OwnedHandle::from_raw(dup).is_none());

        // Apagado limpio sin wake_ipc_server: debe terminar en < 600 ms.
        let t0 = Instant::now();
        stop.store(true, Ordering::Relaxed);
        srv.join().expect("IPC server thread should join cleanly");
        assert!(t0.elapsed() < Duration::from_millis(800));
    }

    #[test]
    fn silent_client_without_newline_times_out_and_does_not_freeze_server() {
        let pipe_name = unique_test_pipe();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let pipe_srv = pipe_name.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();

        let srv = std::thread::spawn(move || {
            run_ipc_server_on_pipe(&pipe_srv, stop_srv, Some(ready_tx), |_req| {
                IpcResponse::Ok {
                    message: "alive-after-silent-client".to_string(),
                }
            });
        });

        assert!(
            ready_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("server must signal ready"),
            "CreateNamedPipeW with current-user DACL must succeed"
        );

        // Cliente silencioso: abre el pipe y NO envía '\n' ni cierra el handle durante la prueba.
        let _silent_client = open_client_pipe_overlapped(&pipe_name)
            .expect("silent client should connect to test pipe");

        // Esperar ligeramente más que IPC_IO_TIMEOUT_MS (1500 ms) y comprobar que el servidor sigue vivo.
        std::thread::sleep(Duration::from_millis(1850));

        let resp = send_ipc_request_on_pipe(&pipe_name, &IpcRequest::ClearLogs)
            .expect("honest client must succeed after silent client timed out");
        match resp {
            IpcResponse::Ok { message } => assert_eq!(message, "alive-after-silent-client"),
            other => panic!("unexpected response after silent client: {other:?}"),
        }

        stop.store(true, Ordering::Relaxed);
        srv.join().expect("IPC server thread should exit cleanly");
    }
}
