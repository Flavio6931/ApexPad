//! Reglas de perfiles automáticos por proceso activo y título de ventana persistidas en TOML.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Serializa `[Option<String>; 8]` como arreglo de 8 cadenas (`""` para `None`) compatible con TOML y JSON.
mod serde_slot_profiles {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S>(slots: &[Option<String>; 8], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let arr: [&str; 8] = std::array::from_fn(|i| slots[i].as_deref().unwrap_or(""));
        arr.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<[Option<String>; 8], D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Vec::<Option<String>>::deserialize(deserializer)?;
        let mut out: [Option<String>; 8] = Default::default();
        for (dst, item) in out.iter_mut().zip(raw) {
            *dst = item.and_then(|s| {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            });
        }
        Ok(out)
    }
}

/// Regla individual que asocia un ejecutable (y opcionalmente un título de ventana) a perfiles por slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoProfileRule {
    pub id: String,
    pub program_path: String,
    pub window_title: String,
    pub profile_name: String,
    pub enabled: bool,
    pub turn_off_controller: bool,
    #[serde(default, with = "serde_slot_profiles")]
    pub slot_profiles: [Option<String>; 8],
}

impl Default for AutoProfileRule {
    fn default() -> Self {
        Self {
            id: String::new(),
            program_path: String::new(),
            window_title: String::new(),
            profile_name: String::new(),
            enabled: true,
            turn_off_controller: false,
            slot_profiles: Default::default(),
        }
    }
}

impl AutoProfileRule {
    /// Devuelve el perfil asignado a `slot` (`0..8`); en slot `0` hace fallback a `profile_name` si `slot_profiles[0]` es `None`.
    pub fn profile_for_slot(&self, slot: usize) -> Option<&str> {
        if slot >= 8 {
            return None;
        }
        if let Some(name) = self.slot_profiles[slot].as_deref() {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
        if slot == 0 {
            let legacy = self.profile_name.trim();
            if !legacy.is_empty() {
                return Some(legacy);
            }
        }
        None
    }

    /// Sincroniza bidireccionalmente `slot_profiles[0]` y el campo legado `profile_name`, saneando entradas vacías.
    pub fn sync_slot0_and_legacy(&mut self) {
        for slot in &mut self.slot_profiles {
            *slot = slot.take().and_then(|s| {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            });
        }

        if let Some(ref s0) = self.slot_profiles[0] {
            self.profile_name = s0.clone();
        } else {
            let legacy = self.profile_name.trim();
            if !legacy.is_empty() {
                let clean = legacy.to_string();
                self.profile_name = clean.clone();
                self.slot_profiles[0] = Some(clean);
            } else {
                self.profile_name.clear();
            }
        }
    }
}

/// Almacén global de reglas de perfiles automáticos (`auto_profiles.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoProfileStore {
    pub enabled: bool,
    pub revert_to_default: bool,
    pub rules: Vec<AutoProfileRule>,
}

impl Default for AutoProfileStore {
    fn default() -> Self {
        Self {
            enabled: false,
            revert_to_default: true,
            rules: Vec::new(),
        }
    }
}

/// Carga las reglas de perfiles automáticos desde TOML o devuelve valores por defecto si no existe o falla.
pub fn load_auto_profiles(path: &Path) -> AutoProfileStore {
    fs::read_to_string(path)
        .ok()
        .and_then(|txt| toml::from_str::<AutoProfileStore>(&txt).ok())
        .unwrap_or_default()
}

/// Persiste el almacén de perfiles automáticos en disco de forma atómica en formato TOML legible.
pub fn save_auto_profiles(path: &Path, store: &AutoProfileStore) -> Result<(), String> {
    let body = toml::to_string_pretty(store)
        .map_err(|e| format!("Error serializando perfiles automáticos: {e}"))?;
    crate::profile::atomic_write_string(path, &body)
        .map_err(|e| format!("Error guardando perfiles automáticos: {e}"))
}

/// Busca la primera regla habilitada que coincida con la ruta del ejecutable y el título de ventana activos.
pub fn match_auto_profile<'a>(
    store: &'a AutoProfileStore,
    exe_path: &str,
    window_title: &str,
) -> Option<&'a AutoProfileRule> {
    if !store.enabled {
        return None;
    }
    let norm_exe = normalize_path(exe_path);
    if norm_exe.is_empty() {
        return None;
    }
    let exe_basename = extract_basename(&norm_exe);
    let norm_window_title = window_title.to_lowercase();

    for rule in &store.rules {
        if !rule.enabled {
            continue;
        }
        let norm_rule_path = normalize_path(&rule.program_path);
        if norm_rule_path.is_empty() {
            continue;
        }

        let path_matches = if norm_rule_path.contains('\\') {
            norm_exe == norm_rule_path
        } else {
            exe_basename == norm_rule_path
        };
        if !path_matches {
            continue;
        }

        let rule_title = rule.window_title.trim();
        if !rule_title.is_empty() && !norm_window_title.contains(&rule_title.to_lowercase()) {
            continue;
        }

        return Some(rule);
    }

    None
}

fn normalize_path(path: &str) -> String {
    path.trim().replace('/', "\\").to_lowercase()
}

fn extract_basename(normalized_path: &str) -> &str {
    normalized_path
        .rsplit('\\')
        .next()
        .unwrap_or(normalized_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rule(
        id: &str,
        program_path: &str,
        window_title: &str,
        profile_name: &str,
        enabled: bool,
    ) -> AutoProfileRule {
        AutoProfileRule {
            id: id.to_string(),
            program_path: program_path.to_string(),
            window_title: window_title.to_string(),
            profile_name: profile_name.to_string(),
            enabled,
            turn_off_controller: false,
            slot_profiles: Default::default(),
        }
    }

    #[test]
    fn toml_roundtrip_preserves_store_and_rules() {
        let dir = std::env::temp_dir().join(format!("apexpad_autoprof_{}", std::process::id()));
        let path = dir.join("auto_profiles.toml");
        let _ = fs::remove_dir_all(&dir);

        let store = AutoProfileStore {
            enabled: true,
            revert_to_default: false,
            rules: vec![
                sample_rule(
                    "r1",
                    r"C:\Games\Shooter\game.exe",
                    "Ranked",
                    "FPS",
                    true,
                ),
                AutoProfileRule {
                    id: "r2".to_string(),
                    program_path: "notepad.exe".to_string(),
                    window_title: String::new(),
                    profile_name: "Default".to_string(),
                    enabled: false,
                    turn_off_controller: true,
                    slot_profiles: Default::default(),
                },
            ],
        };

        save_auto_profiles(&path, &store).expect("save auto profiles");
        // Verifica sobrescritura atómica sin archivos temporales residuales.
        let mut updated = store.clone();
        updated.revert_to_default = true;
        save_auto_profiles(&path, &updated).expect("atomic overwrite auto profiles");
        let loaded = load_auto_profiles(&path);
        assert_eq!(loaded, updated);
        let leftover = fs::read_dir(&dir)
            .expect("list dir")
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".tmp."));
        assert!(!leftover);

        // Si el archivo no existe, devuelve configuración por defecto sin fallo.
        let missing = load_auto_profiles(&dir.join("missing.toml"));
        assert_eq!(missing, AutoProfileStore::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn matches_by_basename_case_insensitive() {
        let store = AutoProfileStore {
            enabled: true,
            revert_to_default: true,
            rules: vec![sample_rule("r1", "ApexLegends.EXE", "", "Competitivo", true)],
        };

        let matched = match_auto_profile(
            &store,
            r"D:/Games/Steam/steamapps/common/Apex/apexlegends.exe",
            "Apex Legends",
        );
        assert_eq!(matched.map(|r| r.id.as_str()), Some("r1"));
        assert!(match_auto_profile(&store, r"D:\Games\other.exe", "Other").is_none());
    }

    #[test]
    fn matches_by_full_path_normalizing_slashes_and_case() {
        let store = AutoProfileStore {
            enabled: true,
            revert_to_default: true,
            rules: vec![sample_rule(
                "full",
                "C:/Program Files/MyGame/Bin/Game.exe",
                "",
                "DS4 Nativo",
                true,
            )],
        };

        let matched = match_auto_profile(
            &store,
            r"c:\program files\mygame\bin\game.exe",
            "MyGame",
        );
        assert_eq!(matched.map(|r| r.id.as_str()), Some("full"));

        // Mismo nombre base en otra carpeta NO debe coincidir cuando la regla tiene ruta completa.
        assert!(
            match_auto_profile(&store, r"D:\Other\Game.exe", "MyGame").is_none()
        );
    }

    #[test]
    fn filters_by_window_title_case_insensitive() {
        let store = AutoProfileStore {
            enabled: true,
            revert_to_default: true,
            rules: vec![sample_rule(
                "titled",
                "retroarch.exe",
                "PlayStation",
                "DS4 Nativo",
                true,
            )],
        };

        assert!(
            match_auto_profile(
                &store,
                r"C:\Emu\retroarch.exe",
                "RetroArch - Sony playstation (Beetle)"
            )
            .is_some()
        );
        assert!(
            match_auto_profile(&store, r"C:\Emu\retroarch.exe", "RetroArch - SNES").is_none()
        );
    }

    #[test]
    fn respects_rule_priority_disabled_rules_empty_paths_and_global_toggle() {
        let mut store = AutoProfileStore {
            enabled: true,
            revert_to_default: true,
            rules: vec![
                sample_rule("disabled", "game.exe", "", "Ignorado", false),
                sample_rule("empty", "   ", "", "Invalido", true),
                sample_rule("specific", "game.exe", "Boss", "BossProfile", true),
                sample_rule("fallback", "game.exe", "", "GeneralProfile", true),
            ],
        };

        let boss = match_auto_profile(&store, r"C:\Games\game.exe", "Final Boss Arena")
            .expect("should match specific rule first");
        assert_eq!(boss.id, "specific");

        let general = match_auto_profile(&store, r"C:\Games\game.exe", "Main Menu")
            .expect("should fall through to fallback rule");
        assert_eq!(general.id, "fallback");

        // Con el interruptor global apagado nunca coincide ninguna regla.
        store.enabled = false;
        assert!(match_auto_profile(&store, r"C:\Games\game.exe", "Final Boss Arena").is_none());
    }

    #[test]
    fn partial_toml_uses_serde_defaults() {
        let raw = r#"
enabled = true

[[rules]]
program_path = "game.exe"
profile_name = "FPS"
"#;
        let parsed: AutoProfileStore = toml::from_str(raw).expect("parse partial toml");
        assert!(parsed.enabled);
        assert!(parsed.revert_to_default);
        assert_eq!(parsed.rules.len(), 1);
        assert!(parsed.rules[0].enabled);
        assert!(!parsed.rules[0].turn_off_controller);
        assert!(parsed.rules[0].window_title.is_empty());
        assert_eq!(parsed.rules[0].slot_profiles, [const { None }; 8]);
        assert_eq!(parsed.rules[0].profile_for_slot(0), Some("FPS"));
        assert_eq!(parsed.rules[0].profile_for_slot(1), None);
    }

    #[test]
    fn slot_profiles_roundtrip_fallback_and_sync_slot0() {
        let mut rule = AutoProfileRule {
            id: "multi".to_string(),
            program_path: "rocketleague.exe".to_string(),
            profile_name: "LegacyP1".to_string(),
            ..AutoProfileRule::default()
        };

        // Fallback de slot 0 a profile_name cuando slot_profiles[0] es None.
        assert_eq!(rule.profile_for_slot(0), Some("LegacyP1"));
        assert_eq!(rule.profile_for_slot(3), None);
        assert_eq!(rule.profile_for_slot(8), None);

        // sync_slot0_and_legacy copia profile_name -> slot_profiles[0].
        rule.sync_slot0_and_legacy();
        assert_eq!(rule.slot_profiles[0].as_deref(), Some("LegacyP1"));

        // Configurar slots 0..8 independientemente y sincronizar hacia legacy.
        rule.slot_profiles[0] = Some("P1_FPS".to_string());
        rule.slot_profiles[1] = Some("P2_DS4".to_string());
        rule.slot_profiles[7] = Some("P8_Guest".to_string());
        rule.sync_slot0_and_legacy();
        assert_eq!(rule.profile_name, "P1_FPS");
        assert_eq!(rule.profile_for_slot(0), Some("P1_FPS"));
        assert_eq!(rule.profile_for_slot(1), Some("P2_DS4"));
        assert_eq!(rule.profile_for_slot(2), None);
        assert_eq!(rule.profile_for_slot(7), Some("P8_Guest"));

        // Roundtrip TOML completo con slots vacíos y ocupados mezclados.
        let store = AutoProfileStore {
            enabled: true,
            revert_to_default: true,
            rules: vec![rule.clone()],
        };
        let encoded = toml::to_string_pretty(&store).expect("serialize slot_profiles");
        let decoded: AutoProfileStore = toml::from_str(&encoded).expect("deserialize slot_profiles");
        assert_eq!(decoded.rules[0], rule);
    }
}
