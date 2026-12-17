//! Internacionalización ligera de la interfaz de ApexPad (`es` / `en`) sin asignaciones en runtime.

/// Idioma activo de la interfaz de usuario derivado de `AppSettings::language`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiLang {
    #[default]
    Es,
    En,
}

impl UiLang {
    /// Convierte el valor persistido en `settings.toml` (`"english"`, `"en"`, `"en-US"`, etc.) a `UiLang`.
    pub fn from_setting(s: &str) -> Self {
        let norm = s.trim().to_ascii_lowercase();
        if norm == "en"
            || norm == "english"
            || norm.starts_with("en-")
            || norm.starts_with("en_")
        {
            Self::En
        } else {
            Self::Es
        }
    }

    /// Devuelve el valor canónico persistido en `settings.toml` para el idioma actual.
    #[allow(dead_code)]
    pub const fn as_setting(self) -> &'static str {
        match self {
            Self::Es => "español",
            Self::En => "english",
        }
    }
}

/// Traduce una etiqueta estática en español al idioma activo (`UiLang::Es` devuelve `es` sin copia).
pub fn tr(lang: UiLang, es: &'static str) -> &'static str {
    if lang == UiLang::Es {
        return es;
    }

    match es {
        // Pestañas principales
        "Mandos" => "Controllers",
        "Perfiles" => "Profiles",
        "Perfiles automáticos" => "Auto Profiles",
        "Ranuras de salida" => "Output Slots",
        "Opciones" => "Settings",
        "Registro" => "Log",

        // Barra inferior y estados globales
        "Detener" => "Stop",
        "Iniciar" => "Start",
        "Atajos/Acerca de" => "Shortcuts/About",
        "No hay mandos conectados (Máx. 8)" => "No controllers connected (Max 8)",
        "Servicio detenido" => "Service stopped",
        "Usando modo compartido" => "Using Shared Mode",
        "HidHide activo" => "HidHide active",
        "Esperando motor residente..." => "Waiting for resident engine...",
        "Conectando con motor ApexPad..." => "Connecting to ApexPad engine...",
        "Esperando respuesta del motor residente..." => "Waiting for resident engine response...",

        // Pestaña Mandos (cabeceras, botones y menú contextual)
        "Estado" => "Status",
        "Batería" => "Battery",
        "Vincular perfil/ID" => "Link Profile/ID",
        "Perfil seleccionado" => "Selected Profile",
        "Vibración" => "Rumble",
        "Probar" => "Test",
        "Editar perfil" => "Edit Profile",
        "Nuevo perfil" => "New Profile",
        "Seleccionar color:" => "Select Color:",

        // Barra de herramientas de Perfiles y acciones comunes
        "Nuevo" => "New",
        "Editar" => "Edit",
        "Eliminar" => "Delete",
        "Renombrar" => "Rename",
        "Duplicar" => "Duplicate",
        "Importar" => "Import",
        "Exportar" => "Export",
        "Vaciar" => "Clear",
        "Guardar" => "Save",
        "Cancelar" => "Cancel",
        "Aplicar" => "Apply",
        "Aceptar" => "OK",
        "Cerrar" => "Close",
        "Preajustes" => "Presets",
        "Nombre" => "Name",
        "Nombre:" => "Name:",
        "Mando" => "Controller",

        // Editor de perfiles (pestañas y secciones)
        "Controles" => "Controls",
        "Acciones especiales" => "Special Actions",
        "Lecturas del mando" => "Controller Readings",
        "Config. de ejes" => "Axis Config",
        "Barra de luz" => "Lightbar",
        "Panel táctil" => "Touchpad",
        "Giroscopio" => "Gyro",
        "Otro" => "Other",
        "Predeterminado" => "Default",
        "Sin asignar" => "Unbound",
        "Nueva acción" => "New Action",
        "Editar acción" => "Edit Action",
        "Quitar acción" => "Remove Action",
        "Exportar acciones" => "Export Actions",
        "Sin acciones especiales configuradas." => "No special actions configured.",
        "Configuración del mando virtual" => "Virtual Controller Settings",
        "Mando emulado" => "Emulated Controller",
        "Desactivar mando virtual" => "Disable Virtual Controller",
        "Invertir motores" => "Invert Motors",
        "Aceleración del ratón" => "Mouse Acceleration",
        "Activar alternancia de panel táctil" => "Enable Touchpad Toggle",
        "Deslizar" => "Slide",
        "Pulsar" => "Tap",
        "Desplazar" => "Scroll",
        "Habilitada" => "Enabled",
        "Tipo:" => "Type:",
        "Perfil destino:" => "Target Profile:",
        "Motor fuerte:" => "Heavy Motor:",
        "Motor suave:" => "Light Motor:",
        "Personalizada" => "Custom",
        "Personalizado" => "Custom",
        "Tasa de sondeo BT DS4:" => "DS4 BT Poll Rate:",
        "0 ms (Máx. ~1000 Hz)" => "0 ms (Max ~1000 Hz)",
        "Intervalo de sondeo Bluetooth del DS4: 0 ms solicita el máximo rendimiento (~1000 Hz, byte de intervalo 0xC0)." => {
            "DS4 Bluetooth polling interval: 0 ms requests maximum rate (~1000 Hz, interval byte 0xC0)."
        }
        "Lineal" => "Linear",
        "Calibrar giroscopio" => "Calibrate Gyro",
        "Iniciar programa con perfil" => "Launch Program with Profile",
        "Desconectar tras inactividad" => "Idle Disconnect",
        "Modo de salida:" => "Output Mode:",
        "Zona muerta" => "Dead Zone",
        "Antizona muerta" => "Anti-Dead Zone",
        "Zona máx." => "Max Zone",
        "Sensibilidad" => "Sensitivity",
        "Curva de salida" => "Output Curve",
        "Rotación" => "Rotation",
        "Seleccionar botón virtual de destino:" => "Select target virtual button:",
        "Desconectar mando Bluetooth" => "Disconnect Bluetooth Controller",

        // Rapid Trigger (Config. de ejes -> L2 / R2)
        "Rapid Trigger dinámico" => "Dynamic Rapid Trigger",
        "Activa y libera el gatillo de forma instantánea según el desplazamiento relativo (más rápido que Hair Trigger fijo)." => {
            "Instantly actuates and releases the trigger based on relative travel (faster than fixed Hair Trigger)."
        }
        "Activar (Δ)" => "Actuate (Δ)",
        "Soltar (Δ)" => "Release (Δ)",

        // Calibración por MAC, Anti-Snapback y Tester Digital (Controller Readings)
        "Calibración por MAC (LS/RS + L2/R2)" => "Per-MAC Calibration (LS/RS + L2/R2)",
        "Sin mando conectado — conecta un mando para calibrar por MAC." => {
            "No controller connected — connect a controller to calibrate by MAC."
        }
        "MAC no disponible para este mando." => "MAC address unavailable for this controller.",
        "Calibración activa" => "Calibration active",
        "Sin calibrar" => "Uncalibrated",
        "Centros:" => "Centers:",
        "Circularidad:" => "Circularity:",
        "Gatillos:" => "Triggers:",
        "Sectores 360°:" => "360° Sectors:",
        "Gira ambos sticks 360° al tope y pulsa L2/R2 a fondo, luego guarda." => {
            "Rotate both sticks 360° to the edge and fully pull L2/R2, then save."
        }
        "Calibrar centro (64 muestras)" => "Calibrate Center (64 samples)",
        "Iniciar barrido 360°" => "Start 360° Sweep",
        "Guardar barrido 360°" => "Save 360° Sweep",
        "Restablecer" => "Reset",
        "Analizador de Anti-Snapback (LS / RS)" => "Anti-Snapback Analyzer (LS / RS)",
        "Inclina al tope y suelta rápido el stick para medir rebotes de retorno." => {
            "Push to the edge and flick-release the stick to measure return rebounds."
        }
        "Rebotes:" => "Rebounds:",
        "Δ máx:" => "Max Δ:",
        "Sugerido:" => "Suggested:",
        "Aplicar al perfil" => "Apply to Profile",
        "Reiniciar" => "Reset",
        "Tester Digital y Debounce Individual" => "Digital Tester & Per-Button Debounce",
        "Alerta de rebote (< 35 ms):" => "Bounce alert (< 35 ms):",
        "Botón:" => "Button:",
        "Pulsaciones:" => "Presses:",
        "Rebotes (< 35 ms):" => "Bounces (< 35 ms):",
        "Mín:" => "Min:",
        "Sin rebotes (< 35 ms)" => "No bounces (< 35 ms)",
        "Debounce:" => "Debounce:",
        "Perfil global" => "Global Profile",
        "0 ms instantáneo" => "0 ms Instant",
        "Personalizado (ms)" => "Custom (ms)",
        "Usar sugerido" => "Use Suggested",
        "Guardar debounce (MAC)" => "Save Debounce (MAC)",
        "Guardado (MAC):" => "Saved (MAC):",
        "△ Triángulo" => "△ Triangle",
        "○ Círculo" => "○ Circle",
        "✕ Cruz" => "✕ Cross",
        "□ Cuadrado" => "□ Square",
        "↑ Cruceta Arriba" => "↑ D-Pad Up",
        "↓ Cruceta Abajo" => "↓ D-Pad Down",
        "← Cruceta Izquierda" => "← D-Pad Left",
        "→ Cruceta Derecha" => "→ D-Pad Right",
        "Click táctil" => "Touch Click",

        // Pestaña Opciones (8 GroupBox y controles)
        "General y comportamiento" => "General & Behavior",
        "Ocultar mando DS4" => "Hide DS4 Controller",
        "Deslizar el panel táctil para cambiar de perfil" => "Swipe Touchpad to Switch Profiles",
        "Desconectar de BT al detener" => "Disconnect from BT when Stopping",
        "Apagar Bluetooth al conectar USB" => "Turn Off Bluetooth on USB Connect",
        "Parpadear barra de luz con latencia alta" => "Flash Lightbar at High Latency",

        "Ventana, bandeja y notificaciones" => "Window, Tray & Notifications",
        "Iniciar minimizado" => "Start Minimized",
        "Minimizar a la barra de tareas" => "Minimize to Taskbar",
        "Cerrar minimizado" => "Close Minimizes",
        "Ejecutar en el arranque" => "Run at Startup",
        "Mostrar notificaciones" => "Show Notifications",
        "Ninguno" => "None",
        "Solo avisos" => "Warnings Only",
        "Todo" => "All",
        "Mostrar notificación al cambiar de perfil" => "Show Notification on Profile Switch",

        "Apariencia e idioma" => "Appearance & Language",
        "Usar paquete de idioma:" => "Use Language Pack:",
        "Selección de icono:" => "Icon Choice:",
        "Color" => "Color",
        "Blanco" => "White",
        "Negro" => "Black",
        "Tema de la aplicación:" => "App Theme:",
        "Claro" => "Light",
        "Oscuro" => "Dark",
        "Monitor de pantalla abs.:" => "Abs. Display Monitor:",
        "0: Todos los monitores" => "0: All Monitors",
        "1: Monitor principal" => "1: Primary Monitor",

        "Actualizaciones" => "Updates",
        "Modo Offline (cero red / sin actualizaciones)" => {
            "Offline Mode (zero network / no updates)"
        }
        "Bloquea toda conexión de red saliente (WinHTTP / GitHub Releases) para operar 100 % sin conexión." => {
            "Blocks all outbound network connections (WinHTTP / GitHub Releases) to operate 100% offline."
        }
        "Buscar actualizaciones de ApexPad al iniciar" => "Check for ApexPad Updates at Startup",
        "Comprueba automáticamente la última versión en GitHub Releases al iniciar el motor" => {
            "Automatically checks for the latest version on GitHub Releases when the engine starts"
        }
        "Deshabilitado por Modo Offline (desactiva Modo Offline para comprobar actualizaciones)." => {
            "Disabled by Offline Mode (turn off Offline Mode to check for updates)."
        }
        "Consulta en vivo la última versión disponible en GitHub Releases" => {
            "Checks live for the latest available version on GitHub Releases"
        }
        "Comprobar cada" => "Check Every",
        "Horas" => "Hours",
        "Días" => "Days",

        "Dispositivos y sistema" => "Devices & System",
        "Prioridad del proceso:" => "Process Priority:",
        "Modo Competitivo (MMCSS Games + cero I/O en juego)" => {
            "Competitive Mode (MMCSS Games + zero I/O in-game)"
        }
        "Activa la prioridad MMCSS \"Games\" + hilo TIME_CRITICAL y omite escrituras de registro en disco durante la partida para minimizar jitter." => {
            "Enables MMCSS \"Games\" priority + TIME_CRITICAL thread scheduling and skips disk log writes during gameplay to minimize jitter."
        }
        "Por encima de normal" => "Above Normal",
        "Alta" => "High",
        "Opciones de dispositivo" => "Device Options",
        "Nombre del exe personalizado" => "Custom Exe Name",
        "Usar carpeta personalizada de Steam" => "Use Custom Steam Folder",
        "Examinar..." => "Browse...",
        "Seleccionar carpeta de Steam" => "Select Steam Folder",

        "Servidor UDP" => "UDP Server",
        "Activar servidor" => "Enable Server",
        "Puerto" => "Port",
        "Usar suavizado" => "Use Smoothing",

        "Control y monitorización OSC externa" => "External OSC Control & Monitoring",
        "Activar servidor de control" => "Enable Control Server",
        "Interpretar mensajes de monitorización" => "Interpret Monitoring Messages",
        "Activar servicio de monitorización" => "Enable Monitoring Service",

        "Utilidades" => "Utilities",
        "Carpeta de perfil" => "Profile Folder",
        "Panel de Control" => "Control Panel",
        "Prueba de gamepad" => "Gamepad Tester",
        "Configuración del mando/driver" => "Controller/Driver Setup",
        "Probar vibración" => "Test Rumble",
        "Buscar actualizaciones" => "Check for Updates",
        "Registro de cambios" => "Changelog",

        // Pestaña Ranuras de salida
        "Conectar" => "Connect",
        "Desconectar" => "Disconnect",
        "Entrada #" => "Input #",
        "Actual" => "Current",
        "Solicitado" => "Requested",
        "Activo" => "Active",
        "Vacío" => "Empty",
        "Dinámica" => "Dynamic",
        "Permanente" => "Permanent",

        // Pestaña Perfiles automáticos
        "Añadir programas" => "Add Programs",
        "Ocultar desmarcado" => "Hide Unchecked",
        "Quitar" => "Remove",
        "Programa (.exe):" => "Program (.exe):",
        "Añadir" => "Add",
        "Ventanas abiertas:" => "Open Windows:",
        "Actualizar" => "Refresh",
        "(ninguno)" => "(none)",
        "Desactivar ApexPad temporalmente" => "Turn ApexPad Off Temporarily",
        "Volver al perfil predeterminado si es desconocido" => {
            "Revert to Default Profile if Unknown"
        }
        "Programa" => "Program",
        "Ruta" => "Path",

        // Pestaña Registro
        "Fecha / Hora" => "Time",
        "Mensaje" => "Message",

        // Modales y bandeja
        "Minimizar a bandeja" => "Minimize to Tray",
        "Cerrar motor completo" => "Shut Down Engine",
        "Abrir ApexPad" => "Open ApexPad",
        "Iniciar servicio" => "Start Service",
        "Detener servicio" => "Stop Service",
        "Iniciar / Detener servicio" => "Start / Stop Service",
        "Probar vibración (Mando #1)" => "Test Rumble (Controller #1)",
        "Desconectar BT (Mandos)" => "Disconnect BT (Controllers)",
        "Abrir carpeta de perfiles" => "Open Profiles Folder",
        "Salir" => "Exit",
        "Inactivo" => "Inactive",
        "Desactivado" => "Disabled",
        "Disponible" => "Available",
        "ViGEmBus: Conectado" => "ViGEmBus: Connected",
        "ViGEmBus: No detectado" => "ViGEmBus: Not detected",
        "No instalado (modo compartido)" => "Not installed (shared mode)",
        "Registro detallado (Verbose)" => "Verbose Logging",

        // Fallback seguro: devolver el texto original intacto.
        _ => es,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_setting_parses_english_and_defaults_to_spanish() {
        assert_eq!(UiLang::from_setting("english"), UiLang::En);
        assert_eq!(UiLang::from_setting("English"), UiLang::En);
        assert_eq!(UiLang::from_setting("  EN  "), UiLang::En);
        assert_eq!(UiLang::from_setting("en-US"), UiLang::En);
        assert_eq!(UiLang::from_setting("en_GB"), UiLang::En);

        assert_eq!(UiLang::from_setting("español"), UiLang::Es);
        assert_eq!(UiLang::from_setting("es"), UiLang::Es);
        assert_eq!(UiLang::from_setting(""), UiLang::Es);
        assert_eq!(UiLang::from_setting("fr"), UiLang::Es);
    }

    #[test]
    fn tr_returns_exact_spanish_and_english_labels() {
        let samples = [
            ("Mandos", "Controllers"),
            ("Perfiles", "Profiles"),
            ("Perfiles automáticos", "Auto Profiles"),
            ("Ranuras de salida", "Output Slots"),
            ("Opciones", "Settings"),
            ("Registro", "Log"),
            ("Detener", "Stop"),
            ("Iniciar", "Start"),
            ("Atajos/Acerca de", "Shortcuts/About"),
            (
                "No hay mandos conectados (Máx. 8)",
                "No controllers connected (Max 8)",
            ),
            ("Usando modo compartido", "Using Shared Mode"),
            ("Nuevo", "New"),
            ("Editar", "Edit"),
            ("Eliminar", "Delete"),
            ("Renombrar", "Rename"),
            ("Duplicar", "Duplicate"),
            ("Importar", "Import"),
            ("Exportar", "Export"),
            ("Vaciar", "Clear"),
            ("Guardar", "Save"),
            ("Cancelar", "Cancel"),
            ("Aplicar", "Apply"),
            ("Preajustes", "Presets"),
            ("Controles", "Controls"),
            ("Config. de ejes", "Axis Config"),
            ("Barra de luz", "Lightbar"),
            ("Panel táctil", "Touchpad"),
            ("Giroscopio", "Gyro"),
            ("Otro", "Other"),
            ("General y comportamiento", "General & Behavior"),
            (
                "Ventana, bandeja y notificaciones",
                "Window, Tray & Notifications",
            ),
            ("Apariencia e idioma", "Appearance & Language"),
            ("Actualizaciones", "Updates"),
            ("Dispositivos y sistema", "Devices & System"),
            ("Servidor UDP", "UDP Server"),
            (
                "Control y monitorización OSC externa",
                "External OSC Control & Monitoring",
            ),
            ("Utilidades", "Utilities"),
            ("Conectar", "Connect"),
            ("Desconectar", "Disconnect"),
            ("Añadir programas", "Add Programs"),
            ("Ocultar desmarcado", "Hide Unchecked"),
            ("Quitar", "Remove"),
        ];

        for (es, expected_en) in samples {
            assert_eq!(tr(UiLang::Es, es), es);
            assert_eq!(tr(UiLang::En, es), expected_en);
        }

        // Clave desconocida debe devolver el literal original sin alterar.
        assert_eq!(tr(UiLang::En, "Etiqueta personalizada"), "Etiqueta personalizada");
        assert_eq!(tr(UiLang::Es, "Etiqueta personalizada"), "Etiqueta personalizada");
    }

    #[test]
    fn tr_translates_offline_competitive_and_bt_poll_rate_labels() {
        let samples = [
            (
                "Modo Offline (cero red / sin actualizaciones)",
                "Offline Mode (zero network / no updates)",
            ),
            (
                "Modo Competitivo (MMCSS Games + cero I/O en juego)",
                "Competitive Mode (MMCSS Games + zero I/O in-game)",
            ),
            ("0 ms (Máx. ~1000 Hz)", "0 ms (Max ~1000 Hz)"),
            ("Tasa de sondeo BT DS4:", "DS4 BT Poll Rate:"),
            ("Personalizado", "Custom"),
            (
                "Deshabilitado por Modo Offline (desactiva Modo Offline para comprobar actualizaciones).",
                "Disabled by Offline Mode (turn off Offline Mode to check for updates).",
            ),
        ];

        for (es, expected_en) in samples {
            assert_eq!(tr(UiLang::Es, es), es);
            assert_eq!(tr(UiLang::En, es), expected_en);
        }
    }

    #[test]
    fn tr_translates_rapid_trigger_calibration_and_tester_labels() {
        let samples = [
            ("Rapid Trigger dinámico", "Dynamic Rapid Trigger"),
            ("Activar (Δ)", "Actuate (Δ)"),
            ("Soltar (Δ)", "Release (Δ)"),
            (
                "Calibración por MAC (LS/RS + L2/R2)",
                "Per-MAC Calibration (LS/RS + L2/R2)",
            ),
            ("Calibración activa", "Calibration active"),
            ("Sin calibrar", "Uncalibrated"),
            ("Circularidad:", "Circularity:"),
            (
                "Calibrar centro (64 muestras)",
                "Calibrate Center (64 samples)",
            ),
            ("Iniciar barrido 360°", "Start 360° Sweep"),
            ("Guardar barrido 360°", "Save 360° Sweep"),
            ("Restablecer", "Reset"),
            (
                "Analizador de Anti-Snapback (LS / RS)",
                "Anti-Snapback Analyzer (LS / RS)",
            ),
            ("Aplicar al perfil", "Apply to Profile"),
            ("Reiniciar", "Reset"),
            (
                "Tester Digital y Debounce Individual",
                "Digital Tester & Per-Button Debounce",
            ),
            ("Perfil global", "Global Profile"),
            ("0 ms instantáneo", "0 ms Instant"),
            ("Personalizado (ms)", "Custom (ms)"),
            ("Guardar debounce (MAC)", "Save Debounce (MAC)"),
            ("△ Triángulo", "△ Triangle"),
            ("○ Círculo", "○ Circle"),
            ("✕ Cruz", "✕ Cross"),
            ("□ Cuadrado", "□ Square"),
        ];

        for (es, expected_en) in samples {
            assert_eq!(tr(UiLang::Es, es), es);
            assert_eq!(tr(UiLang::En, es), expected_en);
        }
    }
}
