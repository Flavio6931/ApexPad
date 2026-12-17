//! Servicio OSC 1.0 (receptor de comandos `/apexpad/*` y emisor periódico de telemetría de slots) con cierre RAII.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use apexpad_core::osc_protocol::{
    MAX_OSC_PACKET_LEN, OscArg, OscControlCommand, OscMessage, decode_osc_message,
    encode_osc_message, parse_control_command,
};

/// Timeout de lectura del servidor OSC (apagado determinista <= 50 ms).
const OSC_SERVER_READ_TIMEOUT: Duration = Duration::from_millis(50);
/// Periodo de envío de telemetría OSC por slot (250 ms).
const OSC_SENDER_INTERVAL_MS: u64 = 250;
/// Paso de espera del emisor OSC para reaccionar rápido ante `stop()`.
const OSC_SENDER_SLEEP_STEP_MS: u64 = 25;
/// Tasa sostenida máxima de comandos OSC entrantes aceptados por segundo.
const OSC_RATE_LIMIT_MAX_PER_SEC: f64 = 20.0;
/// Capacidad máxima de ráfaga del limitador de tasa de comandos OSC entrantes.
const OSC_RATE_LIMIT_BURST: f64 = 10.0;

/// Limitador de tasa por cubeta de tokens (token bucket) para comandos OSC entrantes.
#[derive(Debug, Clone)]
struct OscRateLimiter {
    capacity: f64,
    refill_per_sec: f64,
    tokens: f64,
    last_refill: Instant,
}

impl OscRateLimiter {
    /// Crea un limitador lleno con capacidad `capacity` y recarga `refill_per_sec` tokens/s.
    fn new(capacity: f64, refill_per_sec: f64, now: Instant) -> Self {
        Self {
            capacity,
            refill_per_sec,
            tokens: capacity,
            last_refill: now,
        }
    }

    /// Consume un token en el instante `now`; devuelve `false` si se superó la tasa permitida.
    fn allow_at(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last_refill).as_secs_f64();
        if elapsed > 0.0 {
            self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.capacity);
            self.last_refill = now;
        }
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Configuración del servidor y emisor OSC 1.0 de ApexPad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OscServiceConfig {
    pub enable_server: bool,
    pub server_port: u16,
    pub enable_sender: bool,
    pub sender_ip: String,
    pub sender_port: u16,
    pub interpreting_monitoring: bool,
}

impl Default for OscServiceConfig {
    fn default() -> Self {
        Self {
            enable_server: false,
            server_port: 9000,
            enable_sender: false,
            sender_ip: "127.0.0.1".to_string(),
            sender_port: 9001,
            interpreting_monitoring: false,
        }
    }
}

/// Instantánea ligera de telemetría por slot publicada por el emisor OSC cada 250 ms.
#[derive(Debug, Clone, PartialEq)]
pub struct OscMonitorSlot {
    pub slot: usize,
    pub battery: u8,
    pub charging: bool,
    pub latency_ms: f32,
    pub profile_name: String,
}

/// Manejador RAII del servicio OSC 1.0 (servidor receptor + emisor periódico).
pub struct OscServiceHandle {
    stop: Arc<AtomicBool>,
    server_local_addr: Option<SocketAddr>,
    server_thread: Option<JoinHandle<()>>,
    sender_thread: Option<JoinHandle<()>>,
}

impl OscServiceHandle {
    /// Arranca los hilos configurados (`enable_server` y/o `enable_sender`) validando sockets antes de lanzarlos.
    pub fn start(
        config: OscServiceConfig,
        on_command: Arc<dyn Fn(OscControlCommand) + Send + Sync>,
        monitor_provider: Arc<dyn Fn() -> Vec<OscMonitorSlot> + Send + Sync>,
    ) -> Result<Self, String> {
        // Fase 1: abrir y validar todos los sockets antes de crear hilos (inicio atómico sin fugas).
        let server_setup = if config.enable_server {
            let bind_addr = validate_server_bind_addr(config.server_port)?;
            let sock = UdpSocket::bind(bind_addr)
                .map_err(|e| format!("No se pudo abrir servidor OSC en {bind_addr}: {e}"))?;
            sock.set_read_timeout(Some(OSC_SERVER_READ_TIMEOUT))
                .map_err(|e| format!("No se pudo configurar timeout del servidor OSC: {e}"))?;
            let local_addr = sock
                .local_addr()
                .map_err(|e| format!("No se pudo consultar dirección local OSC: {e}"))?;
            Some((sock, local_addr))
        } else {
            None
        };

        let sender_setup = if config.enable_sender {
            let dest_addr = resolve_sender_dest(&config.sender_ip, config.sender_port)?;
            let bind_local = if dest_addr.is_ipv6() {
                SocketAddr::from((Ipv6Addr::LOCALHOST, 0))
            } else {
                SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
            };
            let sock = UdpSocket::bind(bind_local)
                .map_err(|e| format!("No se pudo abrir socket emisor OSC: {e}"))?;
            Some((sock, dest_addr))
        } else {
            None
        };

        // Fase 2: lanzar hilos con bandera compartida de apagado.
        let stop = Arc::new(AtomicBool::new(false));
        let server_local_addr = server_setup.as_ref().map(|(_, addr)| *addr);

        let interpreting_monitoring = config.interpreting_monitoring;
        let server_thread = if let Some((sock, _)) = server_setup {
            let stop_srv = Arc::clone(&stop);
            Some(
                thread::Builder::new()
                    .name("apexpad-osc-server".to_string())
                    .spawn(move || {
                        run_osc_server_loop(sock, stop_srv, interpreting_monitoring, on_command)
                    })
                    .map_err(|e| format!("No se pudo iniciar hilo servidor OSC: {e}"))?,
            )
        } else {
            None
        };

        let sender_thread = if let Some((sock, dest_addr)) = sender_setup {
            let stop_snd = Arc::clone(&stop);
            match thread::Builder::new()
                .name("apexpad-osc-sender".to_string())
                .spawn(move || run_osc_sender_loop(sock, dest_addr, stop_snd, monitor_provider))
            {
                Ok(handle) => Some(handle),
                Err(e) => {
                    // Limpieza determinista si falló el segundo hilo tras arrancar el servidor.
                    stop.store(true, Ordering::SeqCst);
                    if let Some(h) = server_thread {
                        let _ = h.join();
                    }
                    return Err(format!("No se pudo iniciar hilo emisor OSC: {e}"));
                }
            }
        } else {
            None
        };

        Ok(Self {
            stop,
            server_local_addr,
            server_thread,
            sender_thread,
        })
    }

    /// Dirección local real del socket servidor OSC, si `enable_server` está activo.
    pub fn server_local_addr(&self) -> Option<SocketAddr> {
        self.server_local_addr
    }

    /// Indica si al menos uno de los hilos OSC (servidor o emisor) sigue activo.
    pub fn is_running(&self) -> bool {
        (self.server_thread.is_some() || self.sender_thread.is_some())
            && !self.stop.load(Ordering::Acquire)
    }

    /// Detiene y sincroniza (`join`) los hilos OSC de forma determinista e idempotente.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.server_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.sender_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for OscServiceHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Valida el puerto del servidor OSC y construye el destino loopback sin DNS.
fn validate_server_bind_addr(server_port: u16) -> Result<SocketAddr, String> {
    if server_port == 0 {
        return Err("Puerto servidor OSC inválido (0)".to_string());
    }
    Ok(SocketAddr::from((Ipv4Addr::LOCALHOST, server_port)))
}

/// Valida y construye el destino emisor OSC sin resolución DNS (solo direcciones locales loopback y puerto no nulo).
fn resolve_sender_dest(sender_ip: &str, sender_port: u16) -> Result<SocketAddr, String> {
    if sender_port == 0 {
        return Err("Puerto emisor OSC inválido (0)".to_string());
    }
    let trimmed = sender_ip.trim();
    let ip: IpAddr = if trimmed.is_empty() {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        trimmed.parse::<IpAddr>().map_err(|_| {
            format!("Dirección IP emisora OSC inválida (se requiere IP literal sin DNS): {trimmed}")
        })?
    };
    if !ip.is_loopback() {
        return Err(
            "Por seguridad, el emisor OSC solo admite direcciones locales (127.0.0.1 / ::1)."
                .to_string(),
        );
    }
    Ok(SocketAddr::new(ip, sender_port))
}

fn run_osc_server_loop(
    socket: UdpSocket,
    stop: Arc<AtomicBool>,
    interpreting_monitoring: bool,
    on_command: Arc<dyn Fn(OscControlCommand) + Send + Sync>,
) {
    let mut buf = [0u8; MAX_OSC_PACKET_LEN];
    let mut rate_limiter = OscRateLimiter::new(
        OSC_RATE_LIMIT_BURST,
        OSC_RATE_LIMIT_MAX_PER_SEC,
        Instant::now(),
    );

    while !stop.load(Ordering::Relaxed) {
        match socket.recv_from(&mut buf) {
            Ok((len, _peer)) => {
                if let Some(msg) = decode_osc_message(&buf[..len])
                    && let Some(cmd) = parse_control_command(&msg)
                {
                    if !interpreting_monitoring
                        && matches!(cmd, OscControlCommand::InjectButton { .. })
                    {
                        continue;
                    }
                    if rate_limiter.allow_at(Instant::now()) {
                        (on_command)(cmd);
                    }
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::WouldBlock
                        | ErrorKind::TimedOut
                        | ErrorKind::Interrupted
                        | ErrorKind::ConnectionReset
                ) => {}
            Err(_) => {
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn run_osc_sender_loop(
    socket: UdpSocket,
    dest_addr: SocketAddr,
    stop: Arc<AtomicBool>,
    monitor_provider: Arc<dyn Fn() -> Vec<OscMonitorSlot> + Send + Sync>,
) {
    let steps = (OSC_SENDER_INTERVAL_MS / OSC_SENDER_SLEEP_STEP_MS).max(1);

    while !stop.load(Ordering::Relaxed) {
        let slots = (monitor_provider)();
        for slot in slots {
            send_slot_telemetry(&socket, dest_addr, &slot);
        }

        for _ in 0..steps {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_millis(OSC_SENDER_SLEEP_STEP_MS));
        }
    }
}

fn send_slot_telemetry(socket: &UdpSocket, dest_addr: SocketAddr, slot: &OscMonitorSlot) {
    let n = slot.slot;
    let latency = if slot.latency_ms.is_finite() {
        slot.latency_ms
    } else {
        0.0
    };

    let battery_msg = OscMessage::new(
        format!("/apexpad/slot/{n}/battery"),
        vec![OscArg::Int(i32::from(slot.battery)), OscArg::Bool(slot.charging)],
    );
    let latency_msg = OscMessage::new(
        format!("/apexpad/slot/{n}/latency"),
        vec![OscArg::Float(latency)],
    );
    let profile_msg = OscMessage::new(
        format!("/apexpad/slot/{n}/profile"),
        vec![OscArg::Str(slot.profile_name.clone())],
    );

    let _ = socket.send_to(&encode_osc_message(&battery_msg), dest_addr);
    let _ = socket.send_to(&encode_osc_message(&latency_msg), dest_addr);
    let _ = socket.send_to(&encode_osc_message(&profile_msg), dest_addr);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn pick_free_udp_port() -> u16 {
        let sock = UdpSocket::bind("127.0.0.1:0").expect("bind ephemeral loopback socket");
        let port = sock.local_addr().expect("ephemeral local_addr").port();
        assert_ne!(port, 0);
        port
    }

    #[test]
    fn osc_server_receives_control_commands_and_ignores_garbage() {
        let received: Arc<Mutex<Vec<OscControlCommand>>> = Arc::new(Mutex::new(Vec::new()));
        let mut handle = None;
        for _ in 0..5 {
            let received_cb = Arc::clone(&received);
            let cfg = OscServiceConfig {
                enable_server: true,
                server_port: pick_free_udp_port(),
                enable_sender: false,
                sender_ip: "127.0.0.1".to_string(),
                sender_port: 9001,
                interpreting_monitoring: false,
            };
            if let Ok(h) = OscServiceHandle::start(
                cfg,
                Arc::new(move |cmd| {
                    received_cb.lock().expect("lock").push(cmd);
                }),
                Arc::new(Vec::new),
            ) {
                handle = Some(h);
                break;
            }
        }
        let mut handle = handle.expect("start OSC server on free loopback port");

        let server_addr = handle.server_local_addr().expect("server local addr");
        let sender = UdpSocket::bind("127.0.0.1:0").expect("bind client");

        // Paquete corrupto que debe ignorarse sin afectar al hilo
        sender.send_to(b"not-valid-osc", server_addr).expect("send garbage");

        let cmd1 = encode_osc_message(&OscMessage::new(
            "/apexpad/profile",
            vec![OscArg::Int(1), OscArg::Str("Competitivo".into())],
        ));
        let cmd2 = encode_osc_message(&OscMessage::new(
            "/apexpad/rumble",
            vec![OscArg::Int(0)],
        ));
        let cmd3 = encode_osc_message(&OscMessage::new(
            "/apexpad/service",
            vec![OscArg::Bool(false)],
        ));

        sender.send_to(&cmd1, server_addr).expect("send cmd1");
        sender.send_to(&cmd2, server_addr).expect("send cmd2");
        sender.send_to(&cmd3, server_addr).expect("send cmd3");

        // Espera acotada a que se procesen los 3 mensajes
        let deadline = Instant::now() + Duration::from_millis(600);
        while Instant::now() < deadline {
            if received.lock().expect("lock").len() >= 3 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        let got = received.lock().expect("lock").clone();
        assert_eq!(
            got,
            vec![
                OscControlCommand::SelectProfile {
                    slot: 1,
                    profile_name: "Competitivo".to_string(),
                },
                OscControlCommand::TestRumble { slot: 0 },
                OscControlCommand::SetServiceActive { active: false },
            ]
        );

        handle.stop();
        assert!(!handle.is_running());
    }

    #[test]
    fn osc_sender_emits_slot_telemetry_messages() {
        let receiver = UdpSocket::bind("127.0.0.1:0").expect("bind receiver");
        receiver
            .set_read_timeout(Some(Duration::from_millis(600)))
            .expect("set timeout");
        let recv_port = receiver.local_addr().expect("local addr").port();

        let cfg = OscServiceConfig {
            enable_server: false,
            server_port: 0,
            enable_sender: true,
            sender_ip: "127.0.0.1".to_string(),
            sender_port: recv_port,
            interpreting_monitoring: false,
        };

        let mut handle = OscServiceHandle::start(
            cfg,
            Arc::new(|_| {}),
            Arc::new(|| {
                vec![OscMonitorSlot {
                    slot: 0,
                    battery: 85,
                    charging: true,
                    latency_ms: 1.25,
                    profile_name: "Default".to_string(),
                }]
            }),
        )
        .expect("start OSC sender");

        let mut msgs = Vec::new();
        let mut buf = [0u8; 512];
        for _ in 0..3 {
            let (len, _) = receiver.recv_from(&mut buf).expect("recv telemetry");
            let msg = decode_osc_message(&buf[..len]).expect("decode telemetry");
            msgs.push(msg);
        }

        assert_eq!(
            msgs[0],
            OscMessage::new(
                "/apexpad/slot/0/battery",
                vec![OscArg::Int(85), OscArg::Bool(true)],
            )
        );
        assert_eq!(
            msgs[1],
            OscMessage::new("/apexpad/slot/0/latency", vec![OscArg::Float(1.25)])
        );
        assert_eq!(
            msgs[2],
            OscMessage::new(
                "/apexpad/slot/0/profile",
                vec![OscArg::Str("Default".to_string())],
            )
        );

        handle.stop();
        assert!(!handle.is_running());
    }

    #[test]
    fn osc_service_rejects_invalid_and_dns_sender_ip_without_panicking() {
        for bad in ["999.999.999.999", "localhost", "example.com"] {
            let cfg = OscServiceConfig {
                enable_server: false,
                server_port: 9000,
                enable_sender: true,
                sender_ip: bad.to_string(),
                sender_port: 9001,
                interpreting_monitoring: false,
            };
            let res = OscServiceHandle::start(cfg, Arc::new(|_| {}), Arc::new(Vec::new));
            assert!(res.is_err(), "debe rechazar '{bad}' sin resolución DNS");
        }
    }

    #[test]
    fn osc_service_rejects_non_loopback_sender_ip() {
        for non_local in ["0.0.0.0", "::", "192.168.1.10", "8.8.8.8"] {
            let cfg = OscServiceConfig {
                enable_server: false,
                server_port: 9000,
                enable_sender: true,
                sender_ip: non_local.to_string(),
                sender_port: 9001,
                interpreting_monitoring: false,
            };
            let err = OscServiceHandle::start(cfg, Arc::new(|_| {}), Arc::new(Vec::new))
                .err()
                .unwrap_or_else(|| panic!("debe rechazar destino no local {non_local}"));
            assert!(
                err.contains("solo admite direcciones locales"),
                "error inesperado para {non_local}: {err}"
            );
        }
    }

    #[test]
    fn osc_service_rejects_zero_ports() {
        let cfg_srv = OscServiceConfig {
            enable_server: true,
            server_port: 0,
            enable_sender: false,
            sender_ip: "127.0.0.1".to_string(),
            sender_port: 9001,
            interpreting_monitoring: false,
        };
        assert!(OscServiceHandle::start(cfg_srv, Arc::new(|_| {}), Arc::new(Vec::new)).is_err());

        let cfg_snd = OscServiceConfig {
            enable_server: false,
            server_port: 9000,
            enable_sender: true,
            sender_ip: "127.0.0.1".to_string(),
            sender_port: 0,
            interpreting_monitoring: false,
        };
        assert!(OscServiceHandle::start(cfg_snd, Arc::new(|_| {}), Arc::new(Vec::new)).is_err());
    }

    #[test]
    fn osc_sender_dest_accepts_loopback_v4_v6_and_empty() {
        assert_eq!(
            resolve_sender_dest("", 9001).expect("empty -> 127.0.0.1"),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9001)
        );
        assert_eq!(
            resolve_sender_dest("127.0.0.1", 9001).expect("127.0.0.1"),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9001)
        );
        assert!(
            resolve_sender_dest("::1", 9001)
                .expect("::1")
                .ip()
                .is_loopback()
        );
    }

    #[test]
    fn osc_rate_limiter_enforces_burst_and_refill_rate() {
        let t0 = Instant::now();
        let mut limiter = OscRateLimiter::new(OSC_RATE_LIMIT_BURST, OSC_RATE_LIMIT_MAX_PER_SEC, t0);

        // Ráfaga inicial de 10 comandos permitida de inmediato.
        for i in 0..10 {
            assert!(limiter.allow_at(t0), "debe permitir comando #{i} dentro de ráfaga");
        }
        // El 11.º comando instantáneo debe descartarse.
        assert!(!limiter.allow_at(t0), "debe rechazar exceso inmediato de ráfaga");

        // A 20 cmd/s, en 25 ms solo se recarga 0.5 token -> aún rechazado.
        let t1 = t0 + Duration::from_millis(25);
        assert!(!limiter.allow_at(t1));

        // A los 50 ms acumulados ya hay 1.0 token -> permitido 1, siguiente rechazado.
        let t2 = t0 + Duration::from_millis(50);
        assert!(limiter.allow_at(t2));
        assert!(!limiter.allow_at(t2));

        // Tras mucho tiempo inactivo, la cubeta se topa en la capacidad máxima de ráfaga (10).
        let t3 = t2 + Duration::from_secs(10);
        for i in 0..10 {
            assert!(limiter.allow_at(t3), "debe recargar hasta ráfaga completa (#{i})");
        }
        assert!(!limiter.allow_at(t3), "nunca debe exceder la capacidad máxima de ráfaga");
    }

    #[test]
    fn osc_server_drops_excess_commands_under_burst_flood() {
        let received: Arc<Mutex<Vec<OscControlCommand>>> = Arc::new(Mutex::new(Vec::new()));
        let mut handle = None;
        for _ in 0..5 {
            let received_cb = Arc::clone(&received);
            let cfg = OscServiceConfig {
                enable_server: true,
                server_port: pick_free_udp_port(),
                enable_sender: false,
                sender_ip: "127.0.0.1".to_string(),
                sender_port: 9001,
                interpreting_monitoring: false,
            };
            if let Ok(h) = OscServiceHandle::start(
                cfg,
                Arc::new(move |cmd| {
                    received_cb.lock().expect("lock").push(cmd);
                }),
                Arc::new(Vec::new),
            ) {
                handle = Some(h);
                break;
            }
        }
        let mut handle = handle.expect("start OSC server");
        let server_addr = handle.server_local_addr().expect("server local addr");
        let sender = UdpSocket::bind("127.0.0.1:0").expect("bind flood sender");
        let cmd = encode_osc_message(&OscMessage::new(
            "/apexpad/rumble",
            vec![OscArg::Int(0)],
        ));

        for _ in 0..30 {
            sender.send_to(&cmd, server_addr).expect("send flood pkt");
        }

        // Espera breve a que el hilo drene la cola del socket.
        thread::sleep(Duration::from_millis(80));
        handle.stop();

        let count = received.lock().expect("lock").len();
        assert!(
            (10..=14).contains(&count),
            "el rate-limiter debe acotar la ráfaga de 30 comandos (~10 aceptados), observados: {count}"
        );
    }

    #[test]
    fn osc_server_gates_inject_button_by_interpreting_monitoring_and_dispatches_pulse_rumble() {
        use apexpad_core::remap::GamepadButton;

        let run_case = |interpreting_monitoring: bool| -> Vec<OscControlCommand> {
            let received: Arc<Mutex<Vec<OscControlCommand>>> = Arc::new(Mutex::new(Vec::new()));
            let mut handle = None;
            for _ in 0..5 {
                let received_cb = Arc::clone(&received);
                let cfg = OscServiceConfig {
                    enable_server: true,
                    server_port: pick_free_udp_port(),
                    enable_sender: false,
                    interpreting_monitoring,
                    ..OscServiceConfig::default()
                };
                if let Ok(h) = OscServiceHandle::start(
                    cfg,
                    Arc::new(move |cmd| {
                        received_cb.lock().expect("lock").push(cmd);
                    }),
                    Arc::new(Vec::new),
                ) {
                    handle = Some(h);
                    break;
                }
            }
            let mut handle = handle.expect("start OSC server");
            let server_addr = handle.server_local_addr().expect("server local addr");
            let sender = UdpSocket::bind("127.0.0.1:0").expect("bind client");

            let inject_pkt = encode_osc_message(&OscMessage::new(
                "/ds4windows/0/press",
                vec![OscArg::Str("Cross".into()), OscArg::Int(1)],
            ));
            let rumble_pkt = encode_osc_message(&OscMessage::new(
                "/ds4windows/1/rumble",
                vec![OscArg::Int(190), OscArg::Int(95)],
            ));

            sender.send_to(&inject_pkt, server_addr).expect("send inject");
            sender.send_to(&rumble_pkt, server_addr).expect("send rumble");

            let expected_len = if interpreting_monitoring { 2 } else { 1 };
            let deadline = Instant::now() + Duration::from_millis(600);
            while Instant::now() < deadline {
                if received.lock().expect("lock").len() >= expected_len {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            // Pausa corta extra para comprobar que no llega ningún comando filtrado adicional.
            thread::sleep(Duration::from_millis(40));
            handle.stop();
            let guard = received.lock().expect("lock");
            guard.clone()
        };

        let disabled_res = run_case(false);
        assert_eq!(
            disabled_res,
            vec![OscControlCommand::PulseRumble {
                slot: 1,
                heavy: 190,
                light: 95,
            }]
        );

        let enabled_res = run_case(true);
        assert_eq!(
            enabled_res,
            vec![
                OscControlCommand::InjectButton {
                    slot: 0,
                    button: GamepadButton::Cross,
                    pressed: true,
                },
                OscControlCommand::PulseRumble {
                    slot: 1,
                    heavy: 190,
                    light: 95,
                },
            ]
        );
    }
}
