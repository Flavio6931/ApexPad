//! Configuración global de ApexPad persistida en `%APPDATA%\ApexPadRust\settings.toml`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::state::{OutputTargetKind, RgbColor};

const fn default_true() -> bool {
    true
}

/// Serializa `[Option<OutputTargetKind>; 8]` como arreglo de 8 cadenas (`""`, `"Xbox360"`, `"DualShock4"`)
/// garantizando compatibilidad completa con TOML (que prohíbe `null` en arrays) y JSON.
mod serde_permanent_slots {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::state::OutputTargetKind;

    pub fn serialize<S>(
        slots: &[Option<OutputTargetKind>; 8],
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let arr: [&str; 8] = std::array::from_fn(|i| match slots[i] {
            None => "",
            Some(OutputTargetKind::Xbox360) => "Xbox360",
            Some(OutputTargetKind::DualShock4) => "DualShock4",
        });
        arr.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<[Option<OutputTargetKind>; 8], D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Vec::<Option<String>>::deserialize(deserializer)?;
        let mut out = [None; 8];
        for (dst, item) in out.iter_mut().zip(raw) {
            *dst = item.and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
                "xbox360" | "x360" => Some(OutputTargetKind::Xbox360),
                "dualshock4" | "ds4" => Some(OutputTargetKind::DualShock4),
                _ => None,
            });
        }
        Ok(out)
    }
}

/// Prioridad del proceso del motor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProcessPriorityOption {
    Normal,
    AboveNormal,
    #[default]
    High,
}

/// Configuración global reflejada en la pestaña `Opciones`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    // General y comportamiento
    pub hide_ds4_controller: bool,
    pub swipe_touchpad_switch_profile: bool,
    pub disconnect_bt_on_stop: bool,
    pub quick_charge: bool,
    pub flash_high_latency: bool,
    pub flash_high_latency_ms: u16,

    // Ventana, bandeja y notificaciones
    pub start_minimized: bool,
    pub minimize_to_taskbar: bool,
    pub close_minimizes: bool,
    pub run_at_startup: bool,
    pub notifications_mode: u8, // 0=Ninguno, 1=Solo avisos, 2=Todo
    pub profile_switch_notification: bool,

    // Apariencia e idioma
    pub language: String,
    pub icon_choice: u8, // 0=Predeterminado, 1=Color, 2=Blanco, 3=Negro, 4=Batería
    pub app_theme: u8,   // 0=Predeterminado, 1=Claro, 2=Oscuro

    // Actualizaciones
    pub check_updates_startup: bool,
    pub check_every: u8,
    pub check_every_unit: u8, // 0=Horas, 1=Días

    // Dispositivos y sistema
    pub process_priority: ProcessPriorityOption,
    pub custom_exe_name: String,
    pub use_custom_steam_folder: bool,
    pub custom_steam_folder: String,

    // Servidor UDP
    pub use_udp_server: bool,
    pub udp_ip: String,
    pub udp_port: u16,
    pub use_udp_smoothing: bool,

    // OSC
    pub use_osc_server: bool,
    pub osc_port: u16,
    pub osc_interpreting_monitoring: bool,
    pub use_osc_sender: bool,
    pub osc_sender_ip: String,
    pub osc_sender_port: u16,

    // Monitor de ratón absoluto, familias de mando habilitadas y registro detallado
    pub abs_mouse_monitor: u8,
    pub enable_ds4: bool,
    pub enable_dualsense: bool,
    pub enable_switch_pro: bool,
    pub enable_joycon: bool,
    pub verbose_log: bool,

    // Modo offline (bloquea tráfico externo WinHTTP) y modo competitivo de baja latencia (MMCSS Games)
    /// Bloquea todo tráfico de red externo (WinHTTP) para operar 100 % offline por defecto.
    #[serde(default = "default_true")]
    pub offline_mode: bool,
    /// Activa MMCSS `"Games"` y omite trabajo/IO prescindible durante el bucle de juego.
    #[serde(default = "default_true")]
    pub competitive_low_latency: bool,

    // Ranuras virtuales permanentes (0..8)
    #[serde(default, with = "serde_permanent_slots")]
    pub permanent_slots: [Option<OutputTargetKind>; 8],

    // Persistencia por dirección MAC (tablas TOML al final del struct)
    pub linked_profiles: BTreeMap<String, String>,
    pub custom_slot_colors: BTreeMap<String, RgbColor>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            hide_ds4_controller: false,
            swipe_touchpad_switch_profile: true,
            disconnect_bt_on_stop: false,
            quick_charge: false,
            flash_high_latency: true,
            flash_high_latency_ms: 500,

            start_minimized: false,
            minimize_to_taskbar: false,
            close_minimizes: true,
            run_at_startup: false,
            notifications_mode: 2,
            profile_switch_notification: false,

            language: "español".to_string(),
            icon_choice: 0,
            app_theme: 2,

            check_updates_startup: false,
            check_every: 1,
            check_every_unit: 1,

            process_priority: ProcessPriorityOption::High,
            custom_exe_name: String::new(),
            use_custom_steam_folder: false,
            custom_steam_folder: String::new(),

            use_udp_server: false,
            udp_ip: "127.0.0.1".to_string(),
            udp_port: 26760,
            use_udp_smoothing: false,

            use_osc_server: false,
            osc_port: 9000,
            osc_interpreting_monitoring: false,
            use_osc_sender: false,
            osc_sender_ip: "127.0.0.1".to_string(),
            osc_sender_port: 9001,

            abs_mouse_monitor: 0,
            enable_ds4: true,
            enable_dualsense: true,
            enable_switch_pro: true,
            enable_joycon: true,
            verbose_log: false,
            offline_mode: true,
            competitive_low_latency: true,
            permanent_slots: [None; 8],
            linked_profiles: BTreeMap::new(),
            custom_slot_colors: BTreeMap::new(),
        }
    }
}

/// Carga `settings.toml` o devuelve valores predeterminados si no existe.
pub fn load_settings(path: &Path) -> AppSettings {
    fs::read_to_string(path)
        .ok()
        .and_then(|txt| toml::from_str(&txt).ok())
        .unwrap_or_default()
}

/// Persiste la configuración global en disco de forma atómica.
pub fn save_settings(path: &Path, settings: &AppSettings) -> Result<(), String> {
    let body =
        toml::to_string_pretty(settings).map_err(|e| format!("Error serializando opciones: {e}"))?;
    crate::profile::atomic_write_string(path, &body)
        .map_err(|e| format!("Error guardando settings.toml: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_toml_roundtrip_preserves_fields() {
        let dir = std::env::temp_dir().join(format!("apexpad_cfg_{}", std::process::id()));
        let path = dir.join("settings.toml");
        let s = AppSettings {
            hide_ds4_controller: true,
            flash_high_latency_ms: 250,
            udp_port: 26761,
            ..AppSettings::default()
        };
        save_settings(&path, &s).expect("save settings");
        let mut updated = s.clone();
        updated.udp_port = 26765;
        save_settings(&path, &updated).expect("atomic overwrite settings");
        let loaded = load_settings(&path);
        assert_eq!(loaded, updated);
        let leftover = fs::read_dir(&dir)
            .expect("list dir")
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".tmp."));
        assert!(!leftover);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_new_fields_roundtrip_and_legacy_toml_uses_defaults() {
        let legacy = r#"
hide_ds4_controller = true
udp_port = 26769
"#;
        let parsed_legacy: AppSettings = toml::from_str(legacy).expect("parse legacy settings");
        assert!(parsed_legacy.hide_ds4_controller);
        assert_eq!(parsed_legacy.udp_port, 26769);
        assert_eq!(parsed_legacy.abs_mouse_monitor, 0);
        assert!(parsed_legacy.enable_ds4);
        assert!(parsed_legacy.enable_dualsense);
        assert!(parsed_legacy.enable_switch_pro);
        assert!(parsed_legacy.enable_joycon);
        assert!(!parsed_legacy.verbose_log);
        assert!(parsed_legacy.linked_profiles.is_empty());
        assert!(parsed_legacy.custom_slot_colors.is_empty());
        assert_eq!(parsed_legacy.permanent_slots, [None; 8]);

        let mut full = AppSettings {
            abs_mouse_monitor: 2,
            enable_ds4: true,
            enable_dualsense: false,
            enable_switch_pro: true,
            enable_joycon: false,
            verbose_log: true,
            ..AppSettings::default()
        };
        full.permanent_slots[0] = Some(OutputTargetKind::Xbox360);
        full.permanent_slots[3] = Some(OutputTargetKind::DualShock4);
        full.linked_profiles
            .insert("AA:BB:CC:DD:EE:FF".to_string(), "FPS".to_string());
        full.custom_slot_colors
            .insert("AA:BB:CC:DD:EE:FF".to_string(), RgbColor::new(12, 234, 56));

        let encoded = toml::to_string_pretty(&full).expect("serialize full settings");
        let decoded: AppSettings = toml::from_str(&encoded).expect("deserialize full settings");
        assert_eq!(decoded, full);
    }

    #[test]
    fn offline_and_competitive_low_latency_default_true_on_legacy_toml_and_roundtrip() {
        let legacy = r#"
hide_ds4_controller = false
udp_port = 26760
verbose_log = false
"#;
        let parsed_legacy: AppSettings =
            toml::from_str(legacy).expect("parse legacy settings without offline/competitive fields");
        assert!(parsed_legacy.offline_mode);
        assert!(parsed_legacy.competitive_low_latency);

        let custom = AppSettings {
            offline_mode: false,
            competitive_low_latency: false,
            ..AppSettings::default()
        };
        let encoded = toml::to_string_pretty(&custom).expect("serialize custom offline/competitive");
        let decoded: AppSettings =
            toml::from_str(&encoded).expect("deserialize custom offline/competitive");
        assert_eq!(decoded, custom);
        assert!(!decoded.offline_mode);
        assert!(!decoded.competitive_low_latency);

        let defaults = AppSettings::default();
        assert!(defaults.offline_mode);
        assert!(defaults.competitive_low_latency);
        let encoded_def = toml::to_string_pretty(&defaults).expect("serialize default settings");
        let decoded_def: AppSettings =
            toml::from_str(&encoded_def).expect("deserialize default settings");
        assert_eq!(decoded_def, defaults);
    }
}
