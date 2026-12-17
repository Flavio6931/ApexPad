//! Servidor UDP Cemuhook DSU (`DSUC`/`DSUS`) en hilo dedicado con emisión adaptativa y cierre RAII.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use apexpad_core::dsu_protocol::{
    DSU_MAX_SLOTS, DsuClientRegistry, DsuClientRequest, DsuPadState, build_pad_data_response,
    build_port_info_response, build_version_response, parse_dsu_request,
};

/// Timeout de lectura en modo reposo (sin clientes suscritos): consumo ~0% CPU y apagado <= 20 ms.
const IDLE_READ_TIMEOUT: Duration = Duration::from_millis(20);
/// Timeout de lectura con clientes activos para mantener emisión fluida (~200 Hz).
const ACTIVE_READ_TIMEOUT: Duration = Duration::from_millis(4);
/// Intervalo objetivo entre broadcasts `PadData` (~200 Hz, dentro del rango 120–250 Hz).
const BROADCAST_INTERVAL: Duration = Duration::from_millis(5);
/// Máximo de datagramas entrantes drenados antes de comprobar si toca emitir telemetría.
const MAX_RECV_PER_TICK: usize = 16;
/// Tamaño del buffer de recepción UDP (suficiente para cualquier datagrama `DSUC`).
const RECV_BUF_LEN: usize = 1024;

/// Configuración de red del servidor UDP Cemuhook DSU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UdpServerConfig {
    pub bind_ip: String,
    pub port: u16,
    /// Mantenido por compatibilidad de configuración; el filtrado 1€ de giroscopio corre en `engine.rs`.
    pub smoothing: bool,
}

impl Default for UdpServerConfig {
    fn default() -> Self {
        Self {
            bind_ip: "127.0.0.1".to_string(),
            port: 26760,
            smoothing: false,
        }
    }
}

/// Valida y construye la dirección de enlace UDP DSU sin resolución DNS (solo loopback y puerto no nulo).
fn parse_and_validate_bind_addr(bind_ip: &str, port: u16) -> Result<SocketAddr, String> {
    if port == 0 {
        return Err("Puerto UDP inválido (0)".to_string());
    }
    let trimmed = bind_ip.trim();
    let ip: IpAddr = if trimmed.is_empty() {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        trimmed.parse::<IpAddr>().map_err(|_| {
            format!("Dirección IP UDP DSU inválida (se requiere IP literal sin DNS): {trimmed}")
        })?
    };
    if !ip.is_loopback() {
        return Err(
            "Por seguridad, el servidor UDP DSU solo admite direcciones locales (127.0.0.1 / ::1)."
                .to_string(),
        );
    }
    Ok(SocketAddr::new(ip, port))
}

/// Genera un `server_id` pseudoaleatorio no nulo sin dependencias externas.
fn generate_server_id() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let pid = u64::from(std::process::id());
    let mixed = (nanos ^ (pid.wrapping_mul(0x517C_C1B7_2722_0A95))).wrapping_mul(0x9E37_79B9);
    let id = ((mixed >> 32) ^ mixed) as u32;
    if id == 0 { 0x4150_4558 } else { id }
}

/// Manejador RAII del hilo servidor UDP DSU (se detiene de forma determinista en `stop()` o `Drop`).
pub struct UdpServerHandle {
    stop: Arc<AtomicBool>,
    local_addr: SocketAddr,
    thread: Option<JoinHandle<()>>,
}

impl UdpServerHandle {
    /// Abre el socket UDP y arranca el hilo servidor DSU; devuelve `Err` si la dirección/puerto son inválidos o falla el bind.
    pub fn start(
        config: UdpServerConfig,
        pad_provider: Arc<dyn Fn() -> Vec<DsuPadState> + Send + Sync>,
    ) -> Result<Self, String> {
        let bind_addr = parse_and_validate_bind_addr(&config.bind_ip, config.port)?;
        let socket = UdpSocket::bind(bind_addr)
            .map_err(|e| format!("No se pudo enlazar el servidor UDP DSU en {bind_addr}: {e}"))?;

        socket
            .set_read_timeout(Some(IDLE_READ_TIMEOUT))
            .map_err(|e| format!("No se pudo configurar timeout UDP DSU: {e}"))?;

        let local_addr = socket
            .local_addr()
            .map_err(|e| format!("No se pudo obtener la dirección local UDP DSU: {e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let server_id = generate_server_id();

        let thread = thread::Builder::new()
            .name("apexpad-dsu-udp".to_string())
            .spawn(move || {
                run_udp_loop(socket, stop_worker, server_id, pad_provider);
            })
            .map_err(|e| format!("No se pudo iniciar el hilo del servidor UDP DSU: {e}"))?;

        Ok(Self {
            stop,
            local_addr,
            thread: Some(thread),
        })
    }

    /// Dirección IP y puerto reales en los que escucha el socket UDP.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Indica si el servidor continúa en ejecución.
    pub fn is_running(&self) -> bool {
        self.thread.is_some() && !self.stop.load(Ordering::Acquire)
    }

    /// Señala el apagado y espera de forma determinista a que finalice el hilo servidor.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for UdpServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_udp_loop(
    socket: UdpSocket,
    stop: Arc<AtomicBool>,
    server_id: u32,
    pad_provider: Arc<dyn Fn() -> Vec<DsuPadState> + Send + Sync>,
) {
    let mut registry = DsuClientRegistry::new();
    let mut recv_buf = [0u8; RECV_BUF_LEN];
    let mut active_mode = false;
    let mut next_broadcast = Instant::now();
    let mut fallback_counters = [0u32; DSU_MAX_SLOTS];

    while !stop.load(Ordering::Relaxed) {
        let mut processed = 0usize;

        loop {
            match socket.recv_from(&mut recv_buf) {
                Ok((len, peer)) => {
                    let now = Instant::now();
                    if let Some(req) = parse_dsu_request(&recv_buf[..len]) {
                        handle_client_request(
                            &socket,
                            peer,
                            req,
                            server_id,
                            &pad_provider,
                            &mut registry,
                            now,
                        );
                    }
                    processed += 1;
                    // Al salir de reposo, rompe para activar el ciclo normal acotado (~200 Hz) sin esperar 20 ms.
                    if !active_mode && registry.has_active_clients(now) {
                        break;
                    }
                    // Drenado acotado por tick sin amplificar respuestas ante ráfagas de peticiones.
                    if processed >= MAX_RECV_PER_TICK {
                        break;
                    }
                    if active_mode && Instant::now() >= next_broadcast {
                        break;
                    }
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorKind::WouldBlock
                            | ErrorKind::TimedOut
                            | ErrorKind::Interrupted
                            | ErrorKind::ConnectionReset
                    ) =>
                {
                    // En Windows, ConnectionReset (WSAECONNRESET 10054) ocurre cuando un cliente UDP cerró su puerto.
                    break;
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(5));
                    break;
                }
            }
        }

        if stop.load(Ordering::Relaxed) {
            break;
        }

        let now = Instant::now();
        let has_clients = registry.has_active_clients(now);

        if has_clients != active_mode {
            active_mode = has_clients;
            let timeout = if active_mode {
                ACTIVE_READ_TIMEOUT
            } else {
                IDLE_READ_TIMEOUT
            };
            let _ = socket.set_read_timeout(Some(timeout));
            if active_mode {
                next_broadcast = now;
            }
        }

        if active_mode && now >= next_broadcast {
            let mut pads = (pad_provider)();
            for pad in &mut pads {
                let slot_idx = pad.slot as usize;
                if slot_idx >= DSU_MAX_SLOTS {
                    continue;
                }
                if pad.packet_counter == 0 {
                    fallback_counters[slot_idx] = fallback_counters[slot_idx].wrapping_add(1);
                    pad.packet_counter = fallback_counters[slot_idx];
                }
                let subscribers = registry.subscribers_for_pad(pad, now);
                if subscribers.is_empty() {
                    continue;
                }
                let packet = build_pad_data_response(server_id, pad);
                for dest in subscribers {
                    let _ = socket.send_to(&packet, dest);
                }
            }
            next_broadcast = now + BROADCAST_INTERVAL;
        }
    }
}

fn handle_client_request(
    socket: &UdpSocket,
    peer: SocketAddr,
    req: DsuClientRequest,
    server_id: u32,
    pad_provider: &Arc<dyn Fn() -> Vec<DsuPadState> + Send + Sync>,
    registry: &mut DsuClientRegistry,
    now: Instant,
) {
    match req {
        DsuClientRequest::Version => {
            let rsp = build_version_response(server_id);
            let _ = socket.send_to(&rsp, peer);
        }
        DsuClientRequest::Ports { slots } => {
            let pads = (pad_provider)();
            for slot in slots {
                let pad = pads
                    .iter()
                    .find(|p| p.slot == slot)
                    .cloned()
                    .unwrap_or_else(|| DsuPadState {
                        slot,
                        connected: false,
                        ..Default::default()
                    });
                let rsp = build_port_info_response(server_id, &pad);
                let _ = socket.send_to(&rsp, peer);
            }
        }
        DsuClientRequest::PadData { flags, slot, mac } => {
            // Solo registra/renueva suscripción; la emisión ocurre únicamente en el ciclo acotado (~200 Hz).
            let _ = registry.register_at(peer, flags, slot, mac, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apexpad_core::dsu_protocol::{
        DSU_HEADER_LEN, DSU_MAGIC_CLIENT, DSU_MAGIC_SERVER, DSU_PAD_DATA_RESPONSE_LEN,
        DSU_PORT_INFO_RESPONSE_LEN, DSU_PROTOCOL_VERSION, DSU_VERSION_RESPONSE_LEN, MSG_PAD_DATA,
        MSG_PORTS, MSG_VERSION, compute_dsu_crc32, parse_mac_bytes, verify_dsu_crc32,
    };

    fn pick_free_udp_port() -> u16 {
        let sock = UdpSocket::bind("127.0.0.1:0").expect("bind ephemeral loopback socket");
        let port = sock.local_addr().expect("ephemeral local_addr").port();
        assert_ne!(port, 0);
        port
    }

    fn make_dsuc_packet(msg_type: u32, body: &[u8]) -> Vec<u8> {
        let payload_len = (4 + body.len()) as u16;
        let mut pkt = Vec::with_capacity(DSU_HEADER_LEN + 4 + body.len());
        pkt.extend_from_slice(DSU_MAGIC_CLIENT);
        pkt.extend_from_slice(&DSU_PROTOCOL_VERSION.to_le_bytes());
        pkt.extend_from_slice(&payload_len.to_le_bytes());
        pkt.extend_from_slice(&[0u8; 4]);
        pkt.extend_from_slice(&1u32.to_le_bytes());
        pkt.extend_from_slice(&msg_type.to_le_bytes());
        pkt.extend_from_slice(body);
        let crc = compute_dsu_crc32(&pkt).expect("valid DSU header");
        pkt[8..12].copy_from_slice(&crc.to_le_bytes());
        pkt
    }

    #[test]
    fn udp_server_handles_version_ports_and_pad_data_over_loopback() {
        let provider: Arc<dyn Fn() -> Vec<DsuPadState> + Send + Sync> = Arc::new(|| {
            vec![DsuPadState {
                slot: 0,
                connected: true,
                mac: parse_mac_bytes("AA:BB:CC:DD:EE:01"),
                battery_pct: 90,
                cross: true,
                gyro_dps: [1.5, -2.5, 3.0],
                accel_g: [0.0, 1.0, 0.0],
                ..Default::default()
            }]
        });

        // bind_ip vacío debe caer de forma segura en 127.0.0.1 con puerto explícito no nulo.
        let mut server = None;
        for _ in 0..5 {
            let cfg = UdpServerConfig {
                bind_ip: String::new(),
                port: pick_free_udp_port(),
                smoothing: true,
            };
            if let Ok(handle) = UdpServerHandle::start(cfg, Arc::clone(&provider)) {
                server = Some(handle);
                break;
            }
        }
        let mut server = server.expect("start UDP DSU server on free loopback port");
        assert!(server.local_addr().ip().is_loopback());
        assert_ne!(server.local_addr().port(), 0);
        assert!(server.is_running());

        let client = UdpSocket::bind("127.0.0.1:0").expect("bind test client");
        client
            .set_read_timeout(Some(Duration::from_millis(500)))
            .expect("set timeout");
        let server_addr = server.local_addr();

        // 1. Version
        let ver_req = make_dsuc_packet(MSG_VERSION, &[]);
        client.send_to(&ver_req, server_addr).expect("send version");
        let mut buf = [0u8; 256];
        let (len, _) = client.recv_from(&mut buf).expect("recv version");
        assert_eq!(len, DSU_VERSION_RESPONSE_LEN);
        assert_eq!(&buf[0..4], DSU_MAGIC_SERVER);
        assert!(verify_dsu_crc32(&buf[..len]));

        // 2. Ports (slot 0 conectado + slot 1 desconectado)
        let mut ports_body = Vec::new();
        ports_body.extend_from_slice(&2u32.to_le_bytes());
        ports_body.extend_from_slice(&[0, 1]);
        client
            .send_to(&make_dsuc_packet(MSG_PORTS, &ports_body), server_addr)
            .expect("send ports");

        let (len0, _) = client.recv_from(&mut buf).expect("recv port 0");
        assert_eq!(len0, DSU_PORT_INFO_RESPONSE_LEN);
        assert!(verify_dsu_crc32(&buf[..len0]));
        assert_eq!(buf[20], 0);
        assert_eq!(buf[21], 2); // Connected

        let (len1, _) = client.recv_from(&mut buf).expect("recv port 1");
        assert_eq!(len1, DSU_PORT_INFO_RESPONSE_LEN);
        assert!(verify_dsu_crc32(&buf[..len1]));
        assert_eq!(buf[20], 1);
        assert_eq!(buf[21], 0); // Disconnected

        // 3. PadData subscription (flags = 0 -> todos los slots)
        client
            .send_to(&make_dsuc_packet(MSG_PAD_DATA, &[0; 8]), server_addr)
            .expect("send pad_data sub");
        let (len_pad, _) = client.recv_from(&mut buf).expect("recv pad_data");
        assert_eq!(len_pad, DSU_PAD_DATA_RESPONSE_LEN);
        assert!(verify_dsu_crc32(&buf[..len_pad]));
        assert_eq!(buf[37] & 0x40, 0x40); // Cross

        // Verifica que no haya doble suavizado exponencial aunque smoothing = true.
        let gyro_pitch = f32::from_le_bytes([buf[88], buf[89], buf[90], buf[91]]);
        assert!((gyro_pitch - 1.5).abs() < 1e-5);

        server.stop();
        assert!(!server.is_running());
    }

    #[test]
    fn udp_server_rejects_zero_port() {
        let provider: Arc<dyn Fn() -> Vec<DsuPadState> + Send + Sync> = Arc::new(Vec::new);
        let cfg = UdpServerConfig {
            bind_ip: "127.0.0.1".to_string(),
            port: 0,
            smoothing: false,
        };
        let err = UdpServerHandle::start(cfg, provider)
            .err()
            .expect("port 0 must fail");
        assert!(err.contains("Puerto UDP inválido (0)"), "error inesperado: {err}");
    }

    #[test]
    fn udp_server_rejects_non_loopback_bind_addresses() {
        let provider: Arc<dyn Fn() -> Vec<DsuPadState> + Send + Sync> = Arc::new(Vec::new);
        for non_local in ["0.0.0.0", "::", "192.168.1.50", "8.8.8.8"] {
            let cfg = UdpServerConfig {
                bind_ip: non_local.to_string(),
                port: 26760,
                smoothing: false,
            };
            let err = UdpServerHandle::start(cfg, Arc::clone(&provider))
                .err()
                .unwrap_or_else(|| panic!("debe rechazar {non_local}"));
            assert_eq!(
                err,
                "Por seguridad, el servidor UDP DSU solo admite direcciones locales (127.0.0.1 / ::1)."
            );
        }
    }

    #[test]
    fn udp_server_rejects_dns_hostnames_and_invalid_bind_address() {
        let provider: Arc<dyn Fn() -> Vec<DsuPadState> + Send + Sync> = Arc::new(Vec::new);
        for bad in ["localhost", "example.com", "999.999.999.999"] {
            let cfg = UdpServerConfig {
                bind_ip: bad.to_string(),
                port: 26760,
                smoothing: false,
            };
            let res = UdpServerHandle::start(cfg, Arc::clone(&provider));
            assert!(res.is_err(), "debe rechazar '{bad}' sin DNS");
        }
    }

    #[test]
    fn udp_server_validates_loopback_v4_v6_and_empty_bind_ip() {
        assert_eq!(
            parse_and_validate_bind_addr("", 26760).expect("empty -> 127.0.0.1"),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 26760)
        );
        assert_eq!(
            parse_and_validate_bind_addr(" 127.0.0.1 ", 26760).expect("127.0.0.1"),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 26760)
        );
        assert!(
            parse_and_validate_bind_addr("::1", 26760)
                .expect("::1")
                .ip()
                .is_loopback()
        );
    }

    #[test]
    fn udp_server_does_not_amplify_pad_data_burst() {
        let provider: Arc<dyn Fn() -> Vec<DsuPadState> + Send + Sync> = Arc::new(|| {
            vec![DsuPadState {
                slot: 0,
                connected: true,
                mac: parse_mac_bytes("AA:BB:CC:DD:EE:02"),
                ..Default::default()
            }]
        });

        let mut server = None;
        for _ in 0..5 {
            let cfg = UdpServerConfig {
                bind_ip: "127.0.0.1".to_string(),
                port: pick_free_udp_port(),
                smoothing: false,
            };
            if let Ok(handle) = UdpServerHandle::start(cfg, Arc::clone(&provider)) {
                server = Some(handle);
                break;
            }
        }
        let mut server = server.expect("start UDP DSU server");
        let server_addr = server.local_addr();

        let client = UdpSocket::bind("127.0.0.1:0").expect("bind client");
        client
            .set_read_timeout(Some(Duration::from_millis(15)))
            .expect("set timeout");

        let sub_pkt = make_dsuc_packet(MSG_PAD_DATA, &[0; 8]);
        for _ in 0..25 {
            client.send_to(&sub_pkt, server_addr).expect("send burst");
        }

        // Recolecta respuestas durante ~25 ms (~5 ciclos máximo a 200 Hz, nunca 25 respuestas).
        let deadline = Instant::now() + Duration::from_millis(25);
        let mut received = 0usize;
        let mut buf = [0u8; 256];
        while Instant::now() < deadline {
            if let Ok((len, _)) = client.recv_from(&mut buf)
                && len == DSU_PAD_DATA_RESPONSE_LEN
            {
                received += 1;
            }
        }
        assert!(received >= 1, "debe emitir al menos un paquete de datos");
        assert!(
            received < 15,
            "amplificación detectada: se recibieron {received} paquetes tras ráfaga de 25"
        );

        server.stop();
    }
}
