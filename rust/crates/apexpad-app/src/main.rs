//! Punto de entrada único de ApexPad (Rust):
//! - Sin flags: arranca el motor residente en bandeja (~3-6 MB RAM, sin librerías GPU).
//! - `--ui`: abre la interfaz nativa oscura `egui` conectada por Named Pipe y libera toda su RAM al cerrarse.
//! - `--minimized`: arranca el motor en bandeja sin abrir la ventana `--ui`.
//! - `--status`: consulta al motor activo por IPC e imprime JSON en stdout (diagnóstico).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod engine;
mod i18n;
mod icon;
mod osc_service;
mod tray;
mod udp_server;
mod ui;
mod ui_auto_profiles;
mod ui_profile_editor;
mod ui_settings;
mod ui_widgets;

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use apexpad_core::ipc::IpcRequest;
use apexpad_win::pipe::send_ipc_request;
use apexpad_win::sys::{LowLatencyGuard, SingleInstanceGuard};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};

const ATTACH_PARENT_PROCESS: u32 = u32::MAX;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn AttachConsole(dwProcessId: u32) -> i32;
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--ui") {
        ui::run_ui_window();
        return;
    }

    if args.iter().any(|a| a == "--status") {
        // En compilaciones release (`windows_subsystem = "windows"`), adjuntar la consola padre
        // permite emitir el JSON en terminales interactivas sin alterar salidas redirigidas.
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
        match send_ipc_request(&IpcRequest::GetSnapshot) {
            Ok(resp) => {
                if let Ok(json) = serde_json::to_string_pretty(&resp) {
                    let _ = writeln!(std::io::stdout(), "{json}");
                    let _ = std::io::stdout().flush();
                }
            }
            Err(err) => {
                let _ = writeln!(std::io::stderr(), "{err}");
                let _ = std::io::stderr().flush();
                std::process::exit(1);
            }
        }
        return;
    }

    let minimized_arg = args.iter().any(|a| a == "--minimized");

    let Some(instance_guard) =
        SingleInstanceGuard::acquire("Local\\ApexPad_Rust_SingleInstance_7c49e8a1")
    else {
        return;
    };

    if instance_guard.already_running() {
        if !minimized_arg {
            tray::spawn_ui_process();
        }
        return;
    }

    let _low_latency = LowLatencyGuard::activate();
    let stop_all = Arc::new(AtomicBool::new(false));
    let (notif_tx, notif_rx) = std::sync::mpsc::channel::<tray::TrayNotification>();
    let engine = engine::ApexEngine::new_with_notifications(Arc::clone(&stop_all), Some(notif_tx));
    let start_minimized = minimized_arg || engine.start_minimized();

    // Obtener Thread ID del hilo principal para despertar GetMessageW si llega StopEngine por IPC.
    let main_thread_id = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    let on_exit: Arc<dyn Fn() + Send + Sync> = Arc::new(move || unsafe {
        PostThreadMessageW(main_thread_id, WM_QUIT, 0, 0);
    });

    engine.start_background_threads(on_exit);

    if !start_minimized {
        tray::spawn_ui_process();
    }

    tray::run_tray_loop_with_notifications(Arc::clone(&engine), stop_all, main_thread_id, notif_rx);
    engine.shutdown();
}
