//! Protocolo UDP Cemuhook DSU (DualShock UDP) versión 1001 con CRC-32 IEEE y registro defensivo de clientes.
//!
//! Referencia de offsets de paquete: `ApexPad/Control/UdpServer.cs` (`PadDataRspPacket`, `ProcessIncoming`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// Cabecera mágica de peticiones entrantes del cliente DSU.
pub const DSU_MAGIC_CLIENT: &[u8; 4] = b"DSUC";
/// Cabecera mágica de respuestas salientes del servidor DSU.
pub const DSU_MAGIC_SERVER: &[u8; 4] = b"DSUS";
/// Versión máxima soportada del protocolo Cemuhook DSU.
pub const DSU_PROTOCOL_VERSION: u16 = 1001;

/// Tipo de mensaje: consulta / respuesta de versión del protocolo.
pub const MSG_VERSION: u32 = 0x0010_0000;
/// Tipo de mensaje: listado / información de puertos (slots).
pub const MSG_PORTS: u32 = 0x0010_0001;
/// Tipo de mensaje: suscripción / envío de datos completos del mando (100 bytes).
pub const MSG_PAD_DATA: u32 = 0x0010_0002;

/// Tope máximo simultáneo de clientes UDP suscritos (protección contra agotamiento de memoria/CPU).
pub const MAX_DSU_CLIENTS: usize = 64;
/// Tiempo de expiración en milisegundos para una suscripción DSU inactiva.
pub const DSU_CLIENT_TIMEOUT_MS: u64 = 5000;

/// Longitud de la cabecera fija DSU (magic + version + payload_len + crc32 + peer_id).
pub const DSU_HEADER_LEN: usize = 16;
/// Longitud mínima válida de un datagrama DSU (cabecera 16B + message_type 4B).
pub const DSU_MIN_PACKET_LEN: usize = 20;
/// Máximo número de puertos solicitables en una petición `MSG_PORTS`.
pub const DSU_MAX_PORTS_PER_REQ: usize = 4;
/// Número máximo de slots de mando soportados (`0..8`).
pub const DSU_MAX_SLOTS: usize = 8;

/// Tamaño exacto del paquete de respuesta de versión.
pub const DSU_VERSION_RESPONSE_LEN: usize = 24;
/// Tamaño exacto del paquete de respuesta de información de puerto.
pub const DSU_PORT_INFO_RESPONSE_LEN: usize = 32;
/// Tamaño exacto del paquete de respuesta con datos completos del mando.
pub const DSU_PAD_DATA_RESPONSE_LEN: usize = 100;

/// Estado DSU de conexión del mando.
pub const DSU_STATE_DISCONNECTED: u8 = 0x00;
pub const DSU_STATE_CONNECTED: u8 = 0x02;

/// Modelo de mando DSU (`2` = DualShock 4 con giroscopio completo).
pub const DSU_MODEL_NONE: u8 = 0x00;
pub const DSU_MODEL_DS4: u8 = 0x02;

/// Tipo de enlace físico reportado en DSU.
pub const DSU_CONN_NONE: u8 = 0x00;
pub const DSU_CONN_USB: u8 = 0x01;
pub const DSU_CONN_BLUETOOTH: u8 = 0x02;

/// Límite de suscripciones por dirección MAC almacenadas por cada cliente.
const MAX_MAC_SUBS_PER_CLIENT: usize = 16;

/// Estado autocontenido de un mando para serialización Cemuhook DSU sin acoplarse a `state.rs`.
#[derive(Debug, Clone, PartialEq)]
pub struct DsuPadState {
    pub slot: u8,
    pub connected: bool,
    /// Enlace físico DSU: `0` = ninguno, `1` = USB, `2` = Bluetooth.
    pub connection_type: u8,
    pub mac: [u8; 6],
    pub battery_pct: u8,
    pub charging: bool,
    pub packet_counter: u32,
    pub timestamp_us: u64,
    // Sticks (0..=255, centro 128; Y en convención HID 0=arriba, invertido a convención DSU al serializar)
    pub lx: u8,
    pub ly: u8,
    pub rx: u8,
    pub ry: u8,
    // Gatillos analógicos
    pub l2: u8,
    pub r2: u8,
    // Botones digitales y cruceta
    pub dpad_up: bool,
    pub dpad_down: bool,
    pub dpad_left: bool,
    pub dpad_right: bool,
    pub square: bool,
    pub cross: bool,
    pub circle: bool,
    pub triangle: bool,
    pub l1: bool,
    pub r1: bool,
    pub l2_btn: bool,
    pub r2_btn: bool,
    pub share: bool,
    pub options: bool,
    pub l3: bool,
    pub r3: bool,
    pub ps: bool,
    pub touch_button: bool,
    // Panel táctil (dos dedos)
    pub touch0_active: bool,
    pub touch0_id: u8,
    pub touch0_x: u16,
    pub touch0_y: u16,
    pub touch1_active: bool,
    pub touch1_id: u8,
    pub touch1_x: u16,
    pub touch1_y: u16,
    /// Acelerómetro en unidades G `[x, y, z]` según ejes Cemuhook DSU.
    pub accel_g: [f32; 3],
    /// Giroscopio en grados por segundo `[pitch, yaw, roll]`.
    pub gyro_dps: [f32; 3],
}

impl Default for DsuPadState {
    fn default() -> Self {
        Self {
            slot: 0,
            connected: false,
            connection_type: DSU_CONN_USB,
            mac: [0; 6],
            battery_pct: 0,
            charging: false,
            packet_counter: 0,
            timestamp_us: 0,
            lx: 128,
            ly: 128,
            rx: 128,
            ry: 128,
            l2: 0,
            r2: 0,
            dpad_up: false,
            dpad_down: false,
            dpad_left: false,
            dpad_right: false,
            square: false,
            cross: false,
            circle: false,
            triangle: false,
            l1: false,
            r1: false,
            l2_btn: false,
            r2_btn: false,
            share: false,
            options: false,
            l3: false,
            r3: false,
            ps: false,
            touch_button: false,
            touch0_active: false,
            touch0_id: 0,
            touch0_x: 0,
            touch0_y: 0,
            touch1_active: false,
            touch1_id: 0,
            touch1_x: 0,
            touch1_y: 0,
            accel_g: [0.0; 3],
            gyro_dps: [0.0; 3],
        }
    }
}

/// Petición válida decodificada desde un cliente Cemuhook (`DSUC`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DsuClientRequest {
    Version,
    Ports { slots: Vec<u8> },
    PadData { flags: u8, slot: u8, mac: [u8; 6] },
}

/// Convierte una dirección MAC en texto (`AA:BB:CC:DD:EE:FF`, `AA-BB-...` o `AABBCCDDEEFF`) a `[u8; 6]`.
///
/// Devuelve `[0; 6]` si la entrada es inválida o no contiene exactamente 12 dígitos hexadecimales.
pub fn parse_mac_bytes(mac: &str) -> [u8; 6] {
    let mut hex_digits = [0u8; 12];
    let mut count = 0usize;

    for b in mac.bytes() {
        if matches!(b, b':' | b'-' | b' ' | b'\t' | b'\r' | b'\n') {
            continue;
        }
        let Some(nibble) = hex_nibble(b) else {
            return [0; 6];
        };
        if count >= 12 {
            return [0; 6];
        }
        hex_digits[count] = nibble;
        count += 1;
    }

    if count != 12 {
        return [0; 6];
    }

    let mut out = [0u8; 6];
    for i in 0..6 {
        out[i] = (hex_digits[i * 2] << 4) | hex_digits[i * 2 + 1];
    }
    out
}

#[inline]
const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Codifica porcentaje de batería y estado de carga al enumerado `DsBattery` de Cemuhook.
#[inline]
pub const fn encode_dsu_battery(battery_pct: u8, charging: bool) -> u8 {
    if charging {
        if battery_pct >= 100 { 0xEF } else { 0xEE }
    } else if battery_pct >= 95 {
        0x05
    } else if battery_pct >= 70 {
        0x04
    } else if battery_pct >= 50 {
        0x03
    } else if battery_pct >= 20 {
        0x02
    } else if battery_pct >= 5 {
        0x01
    } else {
        0x00
    }
}

/// Calcula el CRC-32 IEEE de un paquete DSU poniendo a cero los 4 bytes del campo CRC (`[8..12]`).
pub fn compute_dsu_crc32(packet: &[u8]) -> Option<u32> {
    if packet.len() < DSU_HEADER_LEN {
        return None;
    }
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&packet[0..8]);
    hasher.update(&[0u8; 4]);
    hasher.update(&packet[12..]);
    Some(hasher.finalize())
}

/// Verifica que el campo CRC-32 IEEE (`[8..12]` LE) coincida con el contenido del paquete DSU.
pub fn verify_dsu_crc32(packet: &[u8]) -> bool {
    let Some(expected) = compute_dsu_crc32(packet) else {
        return false;
    };
    let received = u32::from_le_bytes([packet[8], packet[9], packet[10], packet[11]]);
    received == expected
}

/// Decodifica y valida de forma defensiva un datagrama DSU entrante (`DSUC`).
///
/// Comprueba longitud mínima (`>= 20`), cabecera mágica `DSUC`, versión `1..=1001`, longitud declarada,
/// CRC-32 IEEE y límites estrictos (`ports_count <= 4`, `slot < 8`). Nunca entra en pánico.
pub fn parse_dsu_request(packet: &[u8]) -> Option<DsuClientRequest> {
    if packet.len() < DSU_MIN_PACKET_LEN {
        return None;
    }
    if &packet[0..4] != DSU_MAGIC_CLIENT {
        return None;
    }

    let protocol_version = u16::from_le_bytes([packet[4], packet[5]]);
    if protocol_version == 0 || protocol_version > DSU_PROTOCOL_VERSION {
        return None;
    }

    let payload_len = u16::from_le_bytes([packet[6], packet[7]]) as usize;
    if payload_len < 4 {
        return None;
    }
    let frame_len = DSU_HEADER_LEN.checked_add(payload_len)?;
    if frame_len > packet.len() {
        return None;
    }

    let frame = &packet[..frame_len];
    if !verify_dsu_crc32(frame) {
        return None;
    }

    let msg_type = u32::from_le_bytes([frame[16], frame[17], frame[18], frame[19]]);
    match msg_type {
        MSG_VERSION => Some(DsuClientRequest::Version),
        MSG_PORTS => {
            if frame.len() < 24 {
                return None;
            }
            let ports_count = u32::from_le_bytes([frame[20], frame[21], frame[22], frame[23]]) as usize;
            if ports_count > DSU_MAX_PORTS_PER_REQ {
                return None;
            }
            let end = 24usize.checked_add(ports_count)?;
            if frame.len() < end {
                return None;
            }
            let raw_slots = &frame[24..end];
            if raw_slots.iter().any(|&slot| (slot as usize) >= DSU_MAX_SLOTS) {
                return None;
            }
            Some(DsuClientRequest::Ports {
                slots: raw_slots.to_vec(),
            })
        }
        MSG_PAD_DATA => {
            if frame.len() < 28 {
                return None;
            }
            let flags = frame[20];
            let slot = frame[21];
            if (flags & 0x01) != 0 && (slot as usize) >= DSU_MAX_SLOTS {
                return None;
            }
            let mut mac = [0u8; 6];
            mac.copy_from_slice(&frame[22..28]);
            Some(DsuClientRequest::PadData { flags, slot, mac })
        }
        _ => None,
    }
}

/// Rellena la cabecera común de respuesta `DSUS` (16 bytes) dejando el campo CRC a cero.
#[inline]
fn write_server_header(buf: &mut [u8], payload_len: u16, server_id: u32) {
    buf[0..4].copy_from_slice(DSU_MAGIC_SERVER);
    buf[4..6].copy_from_slice(&DSU_PROTOCOL_VERSION.to_le_bytes());
    buf[6..8].copy_from_slice(&payload_len.to_le_bytes());
    buf[8..12].fill(0);
    buf[12..16].copy_from_slice(&server_id.to_le_bytes());
}

/// Calcula e inserta el CRC-32 IEEE sobre un paquete de respuesta completo.
#[inline]
fn finalize_server_packet(buf: &mut [u8]) {
    buf[8..12].fill(0);
    let crc = crc32fast::hash(buf);
    buf[8..12].copy_from_slice(&crc.to_le_bytes());
}

#[inline]
fn sanitize_f32(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

/// Construye el paquete `DSUS` de respuesta de versión (24 bytes exactos con CRC-32 IEEE).
pub fn build_version_response(server_id: u32) -> [u8; DSU_VERSION_RESPONSE_LEN] {
    let mut buf = [0u8; DSU_VERSION_RESPONSE_LEN];
    write_server_header(&mut buf, (DSU_VERSION_RESPONSE_LEN - DSU_HEADER_LEN) as u16, server_id);
    buf[16..20].copy_from_slice(&MSG_VERSION.to_le_bytes());
    buf[20..22].copy_from_slice(&DSU_PROTOCOL_VERSION.to_le_bytes());
    buf[22] = 0;
    buf[23] = 0;
    finalize_server_packet(&mut buf);
    buf
}

/// Construye el paquete `DSUS` con metadatos de un puerto/slot (32 bytes exactos con CRC-32 IEEE).
pub fn build_port_info_response(server_id: u32, pad: &DsuPadState) -> [u8; DSU_PORT_INFO_RESPONSE_LEN] {
    let mut buf = [0u8; DSU_PORT_INFO_RESPONSE_LEN];
    write_server_header(&mut buf, (DSU_PORT_INFO_RESPONSE_LEN - DSU_HEADER_LEN) as u16, server_id);
    buf[16..20].copy_from_slice(&MSG_PORTS.to_le_bytes());
    write_pad_meta(&mut buf[20..31], pad);
    buf[31] = 0;
    finalize_server_packet(&mut buf);
    buf
}

/// Construye el paquete `DSUS` de datos completos del mando (100 bytes exactos, compatible con `PadDataRspPacket`).
pub fn build_pad_data_response(server_id: u32, pad: &DsuPadState) -> [u8; DSU_PAD_DATA_RESPONSE_LEN] {
    let mut buf = [0u8; DSU_PAD_DATA_RESPONSE_LEN];
    write_server_header(&mut buf, (DSU_PAD_DATA_RESPONSE_LEN - DSU_HEADER_LEN) as u16, server_id);
    buf[16..20].copy_from_slice(&MSG_PAD_DATA.to_le_bytes());

    // Metadatos del mando [20..32]
    write_pad_meta(&mut buf[20..31], pad);
    buf[31] = u8::from(pad.connected);
    buf[32..36].copy_from_slice(&pad.packet_counter.to_le_bytes());

    // Máscaras digitales de botones [36..40]
    let mut buttons1 = 0u8;
    if pad.dpad_left {
        buttons1 |= 0x80;
    }
    if pad.dpad_down {
        buttons1 |= 0x40;
    }
    if pad.dpad_right {
        buttons1 |= 0x20;
    }
    if pad.dpad_up {
        buttons1 |= 0x10;
    }
    if pad.options {
        buttons1 |= 0x08;
    }
    if pad.r3 {
        buttons1 |= 0x04;
    }
    if pad.l3 {
        buttons1 |= 0x02;
    }
    if pad.share {
        buttons1 |= 0x01;
    }

    let mut buttons2 = 0u8;
    if pad.square {
        buttons2 |= 0x80;
    }
    if pad.cross {
        buttons2 |= 0x40;
    }
    if pad.circle {
        buttons2 |= 0x20;
    }
    if pad.triangle {
        buttons2 |= 0x10;
    }
    if pad.r1 {
        buttons2 |= 0x08;
    }
    if pad.l1 {
        buttons2 |= 0x04;
    }
    if pad.r2_btn {
        buttons2 |= 0x02;
    }
    if pad.l2_btn {
        buttons2 |= 0x01;
    }

    buf[36] = buttons1;
    buf[37] = buttons2;
    buf[38] = u8::from(pad.ps);
    buf[39] = u8::from(pad.touch_button);

    // Sticks [40..44] (convención Cemuhook: eje Y invertido respecto a HID)
    buf[40] = pad.lx;
    buf[41] = 255u8.wrapping_sub(pad.ly);
    buf[42] = pad.rx;
    buf[43] = 255u8.wrapping_sub(pad.ry);

    // Botones analógicos [44..56] (nota: R2 en offset 54 y L2 en offset 55 según PadDataRspPacket)
    buf[44] = if pad.dpad_left { 0xFF } else { 0x00 };
    buf[45] = if pad.dpad_down { 0xFF } else { 0x00 };
    buf[46] = if pad.dpad_right { 0xFF } else { 0x00 };
    buf[47] = if pad.dpad_up { 0xFF } else { 0x00 };
    buf[48] = if pad.square { 0xFF } else { 0x00 };
    buf[49] = if pad.cross { 0xFF } else { 0x00 };
    buf[50] = if pad.circle { 0xFF } else { 0x00 };
    buf[51] = if pad.triangle { 0xFF } else { 0x00 };
    buf[52] = if pad.r1 { 0xFF } else { 0x00 };
    buf[53] = if pad.l1 { 0xFF } else { 0x00 };
    buf[54] = pad.r2;
    buf[55] = pad.l2;

    // Panel táctil dedo 0 [56..62] y dedo 1 [62..68]
    buf[56] = u8::from(pad.touch0_active);
    buf[57] = pad.touch0_id;
    buf[58..60].copy_from_slice(&pad.touch0_x.to_le_bytes());
    buf[60..62].copy_from_slice(&pad.touch0_y.to_le_bytes());

    buf[62] = u8::from(pad.touch1_active);
    buf[63] = pad.touch1_id;
    buf[64..66].copy_from_slice(&pad.touch1_x.to_le_bytes());
    buf[66..68].copy_from_slice(&pad.touch1_y.to_le_bytes());

    // Timestamp de movimiento [68..76]
    buf[68..76].copy_from_slice(&pad.timestamp_us.to_le_bytes());

    // Acelerómetro en G [76..88]
    buf[76..80].copy_from_slice(&sanitize_f32(pad.accel_g[0]).to_le_bytes());
    buf[80..84].copy_from_slice(&sanitize_f32(pad.accel_g[1]).to_le_bytes());
    buf[84..88].copy_from_slice(&sanitize_f32(pad.accel_g[2]).to_le_bytes());

    // Giroscopio en deg/s [88..100]
    buf[88..92].copy_from_slice(&sanitize_f32(pad.gyro_dps[0]).to_le_bytes());
    buf[92..96].copy_from_slice(&sanitize_f32(pad.gyro_dps[1]).to_le_bytes());
    buf[96..100].copy_from_slice(&sanitize_f32(pad.gyro_dps[2]).to_le_bytes());

    finalize_server_packet(&mut buf);
    buf
}

#[inline]
fn write_pad_meta(dst: &mut [u8], pad: &DsuPadState) {
    dst[0] = pad.slot;
    if pad.connected {
        dst[1] = DSU_STATE_CONNECTED;
        dst[2] = DSU_MODEL_DS4;
        dst[3] = if pad.connection_type == DSU_CONN_BLUETOOTH {
            DSU_CONN_BLUETOOTH
        } else {
            DSU_CONN_USB
        };
        dst[4..10].copy_from_slice(&pad.mac);
        dst[10] = encode_dsu_battery(pad.battery_pct, pad.charging);
    } else {
        dst[1] = DSU_STATE_DISCONNECTED;
        dst[2] = DSU_MODEL_NONE;
        dst[3] = DSU_CONN_NONE;
        dst[4..10].fill(0);
        dst[10] = 0x00;
    }
}

#[derive(Debug, Clone, Default)]
struct ClientSubscription {
    all_pads: Option<Instant>,
    slots: [Option<Instant>; DSU_MAX_SLOTS],
    macs: HashMap<[u8; 6], Instant>,
}

impl ClientSubscription {
    fn update(&mut self, flags: u8, slot: u8, mac: [u8; 6], now: Instant) {
        if flags == 0 {
            self.all_pads = Some(now);
            return;
        }
        if (flags & 0x01) != 0 && (slot as usize) < DSU_MAX_SLOTS {
            self.slots[slot as usize] = Some(now);
        }
        if (flags & 0x02) != 0
            && (self.macs.contains_key(&mac) || self.macs.len() < MAX_MAC_SUBS_PER_CLIENT)
        {
            self.macs.insert(mac, now);
        }
    }

    fn prune(&mut self, now: Instant, timeout: Duration) -> bool {
        if let Some(t) = self.all_pads
            && now.saturating_duration_since(t) >= timeout
        {
            self.all_pads = None;
        }
        for entry in &mut self.slots {
            if let Some(t) = *entry
                && now.saturating_duration_since(t) >= timeout
            {
                *entry = None;
            }
        }
        self.macs
            .retain(|_, &mut t| now.saturating_duration_since(t) < timeout);

        self.all_pads.is_some()
            || self.slots.iter().any(Option::is_some)
            || !self.macs.is_empty()
    }

    fn matches(&self, pad: &DsuPadState, now: Instant, timeout: Duration) -> bool {
        if let Some(t) = self.all_pads
            && now.saturating_duration_since(t) < timeout
        {
            return true;
        }
        if (pad.slot as usize) < DSU_MAX_SLOTS
            && let Some(t) = self.slots[pad.slot as usize]
            && now.saturating_duration_since(t) < timeout
        {
            return true;
        }
        if let Some(&t) = self.macs.get(&pad.mac)
            && now.saturating_duration_since(t) < timeout
        {
            return true;
        }
        false
    }
}

/// Registro defensivo de clientes DSU suscritos con límite máximo (`MAX_DSU_CLIENTS = 64`) y expiración de 5 s.
#[derive(Debug, Default)]
pub struct DsuClientRegistry {
    clients: HashMap<SocketAddr, ClientSubscription>,
}

impl DsuClientRegistry {
    /// Crea un registro vacío de clientes DSU.
    pub fn new() -> Self {
        Self {
            clients: HashMap::new(),
        }
    }

    /// Registra o renueva la suscripción de un cliente usando `Instant::now()`.
    ///
    /// Devuelve `false` si se alcanzó el tope de `MAX_DSU_CLIENTS` (64) clientes activos.
    pub fn register(&mut self, addr: SocketAddr, flags: u8, slot: u8, mac: [u8; 6]) -> bool {
        self.register_at(addr, flags, slot, mac, Instant::now())
    }

    /// Registra o renueva la suscripción de un cliente en un instante determinista `now`.
    pub fn register_at(
        &mut self,
        addr: SocketAddr,
        flags: u8,
        slot: u8,
        mac: [u8; 6],
        now: Instant,
    ) -> bool {
        // Ignorar flags inválidos que no suscriben nada (ej. bit 0x01 con slot fuera de rango y sin 0x02).
        if flags != 0 && ((flags & 0x01) == 0 || (slot as usize) >= DSU_MAX_SLOTS) && (flags & 0x02) == 0 {
            return false;
        }

        if let Some(existing) = self.clients.get_mut(&addr) {
            existing.update(flags, slot, mac, now);
            return true;
        }

        if self.clients.len() >= MAX_DSU_CLIENTS {
            self.prune_expired(now);
            if self.clients.len() >= MAX_DSU_CLIENTS {
                return false;
            }
        }

        let mut sub = ClientSubscription::default();
        sub.update(flags, slot, mac, now);
        self.clients.insert(addr, sub);
        true
    }

    /// Elimina todas las suscripciones y clientes expirados (`>= DSU_CLIENT_TIMEOUT_MS`).
    pub fn prune_expired(&mut self, now: Instant) {
        let timeout = Duration::from_millis(DSU_CLIENT_TIMEOUT_MS);
        self.clients.retain(|_, sub| sub.prune(now, timeout));
    }

    /// Purga clientes expirados y devuelve los destinos suscritos a `pad` (por `all`, `slot` o `mac`).
    pub fn subscribers_for_pad(&mut self, pad: &DsuPadState, now: Instant) -> Vec<SocketAddr> {
        let timeout = Duration::from_millis(DSU_CLIENT_TIMEOUT_MS);
        self.clients.retain(|_, sub| sub.prune(now, timeout));
        self.clients
            .iter()
            .filter_map(|(&addr, sub)| sub.matches(pad, now, timeout).then_some(addr))
            .collect()
    }

    /// Indica si queda al menos un cliente activo tras expirar entradas antiguas.
    pub fn has_active_clients(&mut self, now: Instant) -> bool {
        self.prune_expired(now);
        !self.clients.is_empty()
    }

    /// Cantidad de clientes almacenados actualmente.
    pub fn len(&self) -> usize {
        self.clients.len()
    }

    /// Indica si no hay ningún cliente almacenado.
    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    fn make_client_packet(msg_type: u32, body: &[u8]) -> Vec<u8> {
        let payload_len = (4 + body.len()) as u16;
        let mut pkt = Vec::with_capacity(DSU_HEADER_LEN + 4 + body.len());
        pkt.extend_from_slice(DSU_MAGIC_CLIENT);
        pkt.extend_from_slice(&DSU_PROTOCOL_VERSION.to_le_bytes());
        pkt.extend_from_slice(&payload_len.to_le_bytes());
        pkt.extend_from_slice(&[0u8; 4]); // CRC placeholder
        pkt.extend_from_slice(&0x1234_5678u32.to_le_bytes()); // client_id
        pkt.extend_from_slice(&msg_type.to_le_bytes());
        pkt.extend_from_slice(body);
        let crc = crc32fast::hash(&pkt);
        pkt[8..12].copy_from_slice(&crc.to_le_bytes());
        pkt
    }

    fn client_addr(port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
    }

    #[test]
    fn parse_valid_client_requests_and_reject_corrupt_crc() {
        let ver_pkt = make_client_packet(MSG_VERSION, &[]);
        assert_eq!(parse_dsu_request(&ver_pkt), Some(DsuClientRequest::Version));

        let mut bad_crc = ver_pkt.clone();
        bad_crc[15] ^= 0x01;
        assert_eq!(parse_dsu_request(&bad_crc), None);

        let mut ports_body = Vec::new();
        ports_body.extend_from_slice(&3u32.to_le_bytes());
        ports_body.extend_from_slice(&[0, 1, 7]);
        let ports_pkt = make_client_packet(MSG_PORTS, &ports_body);
        assert_eq!(
            parse_dsu_request(&ports_pkt),
            Some(DsuClientRequest::Ports {
                slots: vec![0, 1, 7]
            })
        );

        let mut pad_body = Vec::new();
        pad_body.push(0x03); // slot + mac
        pad_body.push(2); // slot 2
        pad_body.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        let pad_pkt = make_client_packet(MSG_PAD_DATA, &pad_body);
        assert_eq!(
            parse_dsu_request(&pad_pkt),
            Some(DsuClientRequest::PadData {
                flags: 0x03,
                slot: 2,
                mac: [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF],
            })
        );
    }

    #[test]
    fn parse_rejects_truncated_malformed_and_out_of_bounds_packets() {
        // Longitudes truncadas (0..20) sin pánico
        for len in 0..DSU_MIN_PACKET_LEN {
            let buf = vec![0u8; len];
            assert_eq!(parse_dsu_request(&buf), None);
        }

        // Magic incorrecta
        let mut bad_magic = make_client_packet(MSG_VERSION, &[]);
        bad_magic[0] = b'X';
        assert_eq!(parse_dsu_request(&bad_magic), None);

        // Versión 0 o superior a 1001
        let mut bad_ver = make_client_packet(MSG_VERSION, &[]);
        bad_ver[4..6].copy_from_slice(&1002u16.to_le_bytes());
        bad_ver[8..12].fill(0);
        let crc = crc32fast::hash(&bad_ver);
        bad_ver[8..12].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(parse_dsu_request(&bad_ver), None);

        // ports_count > 4 rechazado
        let mut too_many_ports = Vec::new();
        too_many_ports.extend_from_slice(&5u32.to_le_bytes());
        too_many_ports.extend_from_slice(&[0, 1, 2, 3, 4]);
        let pkt = make_client_packet(MSG_PORTS, &too_many_ports);
        assert_eq!(parse_dsu_request(&pkt), None);

        // ports_count negativo (i32 = -1 -> u32::MAX) rechazado
        let neg_ports = make_client_packet(MSG_PORTS, &(-1i32).to_le_bytes());
        assert_eq!(parse_dsu_request(&neg_ports), None);

        // slot >= 8 rechazado en Ports y en PadData con flag de slot
        let mut bad_slot_ports = Vec::new();
        bad_slot_ports.extend_from_slice(&1u32.to_le_bytes());
        bad_slot_ports.push(8);
        assert_eq!(parse_dsu_request(&make_client_packet(MSG_PORTS, &bad_slot_ports)), None);

        let bad_slot_pad = make_client_packet(MSG_PAD_DATA, &[0x01, 8, 0, 0, 0, 0, 0, 0]);
        assert_eq!(parse_dsu_request(&bad_slot_pad), None);

        // PadData truncado (< 8 bytes de cuerpo)
        let short_pad = make_client_packet(MSG_PAD_DATA, &[0x00, 0x00, 0x01]);
        assert_eq!(parse_dsu_request(&short_pad), None);

        // payload_len excede el buffer real
        let mut overlong = make_client_packet(MSG_VERSION, &[]);
        overlong[6..8].copy_from_slice(&200u16.to_le_bytes());
        assert_eq!(parse_dsu_request(&overlong), None);
    }

    #[test]
    fn build_version_and_port_info_responses_match_spec_and_crc() {
        let server_id = 0xCAFE_BABE;
        let ver = build_version_response(server_id);
        assert_eq!(ver.len(), 24);
        assert_eq!(&ver[0..4], DSU_MAGIC_SERVER);
        assert_eq!(u16::from_le_bytes([ver[4], ver[5]]), DSU_PROTOCOL_VERSION);
        assert_eq!(u16::from_le_bytes([ver[6], ver[7]]), 8);
        assert_eq!(u32::from_le_bytes([ver[12], ver[13], ver[14], ver[15]]), server_id);
        assert_eq!(u32::from_le_bytes([ver[16], ver[17], ver[18], ver[19]]), MSG_VERSION);
        assert_eq!(u16::from_le_bytes([ver[20], ver[21]]), DSU_PROTOCOL_VERSION);
        assert!(verify_dsu_crc32(&ver));

        let pad = DsuPadState {
            slot: 2,
            connected: true,
            connection_type: DSU_CONN_BLUETOOTH,
            mac: parse_mac_bytes("AA:BB:CC:DD:EE:FF"),
            battery_pct: 80,
            charging: false,
            ..Default::default()
        };
        let info = build_port_info_response(server_id, &pad);
        assert_eq!(info.len(), 32);
        assert_eq!(&info[0..4], DSU_MAGIC_SERVER);
        assert_eq!(u16::from_le_bytes([info[6], info[7]]), 16);
        assert_eq!(u32::from_le_bytes([info[16], info[17], info[18], info[19]]), MSG_PORTS);
        assert_eq!(info[20], 2);
        assert_eq!(info[21], DSU_STATE_CONNECTED);
        assert_eq!(info[22], DSU_MODEL_DS4);
        assert_eq!(info[23], DSU_CONN_BLUETOOTH);
        assert_eq!(&info[24..30], &[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        assert_eq!(info[30], 0x04); // High (70..94%)
        assert_eq!(info[31], 0x00);
        assert!(verify_dsu_crc32(&info));
    }

    #[test]
    fn build_pad_data_response_matches_all_100_byte_offsets() {
        let pad = DsuPadState {
            slot: 1,
            connected: true,
            connection_type: DSU_CONN_USB,
            mac: [0x11, 0x22, 0x33, 0x44, 0x55, 0x66],
            battery_pct: 100,
            charging: true,
            packet_counter: 42,
            timestamp_us: 0x0102_0304_0506_0708,
            lx: 10,
            ly: 20, // invertido a 235
            rx: 240,
            ry: 250, // invertido a 5
            l2: 111,
            r2: 222,
            dpad_left: true,
            dpad_up: true,
            share: true,
            options: true,
            cross: true,
            triangle: true,
            r1: true,
            l2_btn: true,
            ps: true,
            touch_button: true,
            touch0_active: true,
            touch0_id: 7,
            touch0_x: 960,
            touch0_y: 470,
            touch1_active: false,
            touch1_id: 9,
            touch1_x: 100,
            touch1_y: 200,
            accel_g: [0.25, -0.5, 1.0],
            gyro_dps: [12.5, f32::NAN, -30.0],
            ..Default::default()
        };

        let pkt = build_pad_data_response(0xDEAD_BEEF, &pad);
        assert_eq!(pkt.len(), 100);
        assert!(verify_dsu_crc32(&pkt));
        assert_eq!(&pkt[0..4], DSU_MAGIC_SERVER);
        assert_eq!(u16::from_le_bytes([pkt[6], pkt[7]]), 84);
        assert_eq!(u32::from_le_bytes([pkt[16], pkt[17], pkt[18], pkt[19]]), MSG_PAD_DATA);

        assert_eq!(pkt[20], 1);
        assert_eq!(pkt[21], DSU_STATE_CONNECTED);
        assert_eq!(pkt[22], DSU_MODEL_DS4);
        assert_eq!(pkt[23], DSU_CONN_USB);
        assert_eq!(&pkt[24..30], &[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
        assert_eq!(pkt[30], 0xEF); // Charged
        assert_eq!(pkt[31], 1); // isActive
        assert_eq!(u32::from_le_bytes([pkt[32], pkt[33], pkt[34], pkt[35]]), 42);

        // buttons1: dpad_left(0x80) | dpad_up(0x10) | options(0x08) | share(0x01) = 0x99
        assert_eq!(pkt[36], 0x99);
        // buttons2: cross(0x40) | triangle(0x10) | r1(0x08) | l2_btn(0x01) = 0x59
        assert_eq!(pkt[37], 0x59);
        assert_eq!(pkt[38], 1); // ps
        assert_eq!(pkt[39], 1); // touch_button

        assert_eq!((pkt[40], pkt[41], pkt[42], pkt[43]), (10, 235, 240, 5));
        assert_eq!(pkt[44], 0xFF); // dpad_left analog
        assert_eq!(pkt[45], 0x00); // dpad_down analog
        assert_eq!(pkt[47], 0xFF); // dpad_up analog
        assert_eq!(pkt[49], 0xFF); // cross analog
        assert_eq!(pkt[51], 0xFF); // triangle analog
        assert_eq!(pkt[52], 0xFF); // r1 analog
        assert_eq!(pkt[53], 0x00); // l1 analog
        assert_eq!(pkt[54], 222); // r2
        assert_eq!(pkt[55], 111); // l2

        // Touch 0 & 1
        assert_eq!(pkt[56], 1);
        assert_eq!(pkt[57], 7);
        assert_eq!(u16::from_le_bytes([pkt[58], pkt[59]]), 960);
        assert_eq!(u16::from_le_bytes([pkt[60], pkt[61]]), 470);
        assert_eq!(pkt[62], 0);
        assert_eq!(pkt[63], 9);
        assert_eq!(u16::from_le_bytes([pkt[64], pkt[65]]), 100);
        assert_eq!(u16::from_le_bytes([pkt[66], pkt[67]]), 200);

        // Timestamp + IMU
        assert_eq!(
            u64::from_le_bytes(pkt[68..76].try_into().unwrap()),
            0x0102_0304_0506_0708
        );
        assert_eq!(f32::from_le_bytes(pkt[76..80].try_into().unwrap()), 0.25);
        assert_eq!(f32::from_le_bytes(pkt[80..84].try_into().unwrap()), -0.5);
        assert_eq!(f32::from_le_bytes(pkt[84..88].try_into().unwrap()), 1.0);
        assert_eq!(f32::from_le_bytes(pkt[88..92].try_into().unwrap()), 12.5);
        assert_eq!(f32::from_le_bytes(pkt[92..96].try_into().unwrap()), 0.0); // NaN saneado
        assert_eq!(f32::from_le_bytes(pkt[96..100].try_into().unwrap()), -30.0);
    }

    #[test]
    fn parse_mac_bytes_handles_valid_and_invalid_formats() {
        assert_eq!(parse_mac_bytes("AA:BB:CC:DD:EE:FF"), [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        assert_eq!(parse_mac_bytes("01-23-45-67-89-ab"), [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB]);
        assert_eq!(parse_mac_bytes(" 112233445566 "), [0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
        assert_eq!(parse_mac_bytes(""), [0; 6]);
        assert_eq!(parse_mac_bytes("AA:BB:CC"), [0; 6]);
        assert_eq!(parse_mac_bytes("ZZ:BB:CC:DD:EE:FF"), [0; 6]);
    }

    #[test]
    fn registry_enforces_64_client_cap_subscriptions_and_expiration() {
        let mut reg = DsuClientRegistry::new();
        let t0 = Instant::now();

        for i in 0..MAX_DSU_CLIENTS {
            assert!(reg.register_at(client_addr(10_000 + i as u16), 0, 0, [0; 6], t0));
        }
        assert_eq!(reg.len(), MAX_DSU_CLIENTS);

        // El cliente #65 es rechazado mientras los 64 sigan vigentes.
        assert!(!reg.register_at(client_addr(20_000), 0, 0, [0; 6], t0));
        // Un cliente ya existente sí puede renovar su suscripción.
        assert!(reg.register_at(client_addr(10_000), 0, 0, [0; 6], t0 + Duration::from_secs(2)));

        // Tras 5001 ms desde t0, los 63 no renovados expiran y el #65 ya puede entrar.
        let t_expired = t0 + Duration::from_millis(DSU_CLIENT_TIMEOUT_MS + 1);
        assert!(reg.register_at(client_addr(20_000), 0x01, 3, [0; 6], t_expired));
        assert_eq!(reg.len(), 2);

        // Filtrado por all / slot / mac
        let mac_pad = [0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01];
        assert!(reg.register_at(client_addr(20_001), 0x02, 0, mac_pad, t_expired));

        let pad_slot3 = DsuPadState {
            slot: 3,
            connected: true,
            mac: [0x01; 6],
            ..Default::default()
        };
        let subs3 = reg.subscribers_for_pad(&pad_slot3, t_expired);
        assert!(subs3.contains(&client_addr(10_000))); // all
        assert!(subs3.contains(&client_addr(20_000))); // slot 3
        assert!(!subs3.contains(&client_addr(20_001))); // solo MAC

        let pad_mac = DsuPadState {
            slot: 0,
            connected: true,
            mac: mac_pad,
            ..Default::default()
        };
        let subs_mac = reg.subscribers_for_pad(&pad_mac, t_expired);
        assert!(subs_mac.contains(&client_addr(10_000)));
        assert!(!subs_mac.contains(&client_addr(20_000)));
        assert!(subs_mac.contains(&client_addr(20_001)));

        // Expiración total
        let t_all_gone = t_expired + Duration::from_millis(DSU_CLIENT_TIMEOUT_MS + 1);
        assert!(!reg.has_active_clients(t_all_gone));
        assert!(reg.is_empty());
    }
}
