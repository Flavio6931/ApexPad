//! Script de compilación de recursos PE Win32 (`.rsrc`: icono, `VERSIONINFO` y manifiesto DPI/UAC)
//! sin dependencias externas de crates.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const RELATIVE_ICON_PATH: &str = "../../../ApexPad/ApexPad.ico";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={RELATIVE_ICON_PATH}");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let Ok(out_dir_raw) = env::var("OUT_DIR") else {
        println!("cargo:warning=OUT_DIR no definido; se omite la generación de recursos Win32.");
        return;
    };
    let Ok(manifest_dir_raw) = env::var("CARGO_MANIFEST_DIR") else {
        println!(
            "cargo:warning=CARGO_MANIFEST_DIR no definido; se omite la generación de recursos Win32."
        );
        return;
    };

    let out_dir = PathBuf::from(out_dir_raw);
    let manifest_dir = PathBuf::from(manifest_dir_raw);

    let (ver_major, ver_minor, ver_patch) = read_pkg_version_tuple();
    let ver_csv = format!("{ver_major},{ver_minor},{ver_patch},0");
    let ver_dot = format!("{ver_major}.{ver_minor}.{ver_patch}.0");

    // 1. Generar manifiesto Windows estándar (asInvoker + PerMonitorV2 DPI).
    let manifest_path = out_dir.join("apexpad.manifest");
    let manifest_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="{ver_dot}" processorArchitecture="*" name="ApexPad" type="win32"/>
  <description>ApexPad Native Rust Controller Engine</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/PM</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
    </application>
  </compatibility>
</assembly>
"#
    );
    if let Err(err) = fs::write(&manifest_path, manifest_xml) {
        println!(
            "cargo:warning=No se pudo escribir {}: {err}",
            manifest_path.display()
        );
        return;
    }

    // 2. Resolver ruta absoluta del icono escapada para el compilador rc.exe.
    let icon_line = match resolve_icon_rc_path(&manifest_dir) {
        Some(escaped) => format!("1 ICON \"{escaped}\"\n"),
        None => {
            println!(
                "cargo:warning=No se encontró {RELATIVE_ICON_PATH}; se compila .rsrc sin icono Win32."
            );
            String::new()
        }
    };

    // 3. Generar script de recursos apexpad.rc (autosuficiente sin cabeceras #include externas).
    let rc_path = out_dir.join("apexpad.rc");
    let rc_source = format!(
        r#"#define VS_VERSION_INFO 1
{icon_line}1 24 "apexpad.manifest"

VS_VERSION_INFO VERSIONINFO
FILEVERSION {ver_csv}
PRODUCTVERSION {ver_csv}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "Flavio Morales (Flavio6931)\0"
            VALUE "FileDescription", "ApexPad Native Rust Controller Engine\0"
            VALUE "FileVersion", "{ver_dot}\0"
            VALUE "InternalName", "apexpad.exe\0"
            VALUE "LegalCopyright", "GPLv3\0"
            VALUE "OriginalFilename", "apexpad.exe\0"
            VALUE "ProductName", "ApexPad\0"
            VALUE "ProductVersion", "{ver_dot}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );
    if let Err(err) = fs::write(&rc_path, rc_source) {
        println!(
            "cargo:warning=No se pudo escribir {}: {err}",
            rc_path.display()
        );
        return;
    }

    // 4. Localizar rc.exe en PATH o en Windows Kits 10 (versión más reciente).
    let Some(rc_exe) = find_rc_exe() else {
        println!(
            "cargo:warning=No se encontró rc.exe en PATH ni en Windows Kits 10; se omite el recurso PE (.rsrc)."
        );
        return;
    };

    let res_path = out_dir.join("apexpad.res");
    let output = match Command::new(&rc_exe)
        .current_dir(&out_dir)
        .args(["/nologo", "/c65001", "/fo"])
        .arg(&res_path)
        .arg(&rc_path)
        .output()
    {
        Ok(out) => out,
        Err(err) => {
            println!(
                "cargo:warning=Error al invocar {}: {err}",
                rc_exe.display()
            );
            return;
        }
    };

    if !output.status.success() || !res_path.is_file() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "rc.exe ({}) falló al compilar {} (código {:?}):\nstdout: {}\nstderr: {}",
            rc_exe.display(),
            rc_path.display(),
            output.status.code(),
            stdout.trim(),
            stderr.trim(),
        );
    }

    println!("cargo:rustc-link-arg-bins={}", res_path.display());
}

/// Lee `(major, minor, patch)` desde las variables de versión de Cargo con respaldo `0.2.0`.
fn read_pkg_version_tuple() -> (u16, u16, u16) {
    let major = env::var("CARGO_PKG_VERSION_MAJOR")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(0);
    let minor = env::var("CARGO_PKG_VERSION_MINOR")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(2);
    let patch = env::var("CARGO_PKG_VERSION_PATCH")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(0);
    (major, minor, patch)
}

/// Resuelve la ruta absoluta de `ApexPad.ico` sin prefijo `\\?\` y escapada para sintaxis `.rc`.
fn resolve_icon_rc_path(manifest_dir: &Path) -> Option<String> {
    let raw = manifest_dir.join(RELATIVE_ICON_PATH);
    if !raw.is_file() {
        return None;
    }
    let resolved = fs::canonicalize(&raw).unwrap_or(raw);
    let as_str = resolved.to_string_lossy();
    let stripped = as_str.strip_prefix(r"\\?\").unwrap_or(&as_str);
    Some(stripped.replace('\\', r"\\").replace('"', r#"\""#))
}

/// Busca `rc.exe` primero en `PATH` y luego en `Windows Kits\10\bin\*\<arch>\rc.exe` (versión más reciente).
fn find_rc_exe() -> Option<PathBuf> {
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let arch_order: &[&str] = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86") => &["x86", "x64"],
        Ok("aarch64") => &["arm64", "x64"],
        _ => &["x64", "x86"],
    };

    let mut kit_roots: Vec<PathBuf> = Vec::new();
    if let Some(pf86) = env::var_os("ProgramFiles(x86)") {
        kit_roots.push(PathBuf::from(pf86).join(r"Windows Kits\10\bin"));
    }
    kit_roots.push(PathBuf::from(
        r"C:\Program Files (x86)\Windows Kits\10\bin",
    ));
    if let Some(pf) = env::var_os("ProgramFiles") {
        kit_roots.push(PathBuf::from(pf).join(r"Windows Kits\10\bin"));
    }

    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    for root in kit_roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let entry_path = entry.path();
            if !entry_path.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Some(version_key) = parse_version_dir(&name) else {
                continue;
            };
            for arch in arch_order {
                let candidate = entry_path.join(arch).join("rc.exe");
                if candidate.is_file() {
                    let is_newer = match &best {
                        Some((best_ver, _)) => version_key > *best_ver,
                        None => true,
                    };
                    if is_newer {
                        best = Some((version_key, candidate));
                    }
                    break;
                }
            }
        }
    }

    best.map(|(_, path)| path)
}

/// Parsea nombres de carpeta de SDK como `10.0.26100.0` en segmentos numéricos ordenables.
fn parse_version_dir(name: &str) -> Option<Vec<u32>> {
    let parts: Vec<u32> = name
        .split('.')
        .map(|seg| seg.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    if parts.is_empty() { None } else { Some(parts) }
}
