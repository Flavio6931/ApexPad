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
        "Buscar actualizaciones de ApexPad al iniciar" => "Check for ApexPad Updates at Startup",
        "Comprobar cada" => "Check Every",
        "Horas" => "Hours",
        "Días" => "Days",

        "Dispositivos y sistema" => "Devices & System",
        "Prioridad del proceso:" => "Process Priority:",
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
}
