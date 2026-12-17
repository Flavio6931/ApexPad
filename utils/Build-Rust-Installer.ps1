<#
.SYNOPSIS
    Compila (opcionalmente) ApexPad Rust (x64), empaqueta su distribución portable (.zip)
    y genera un instalador GUI autocontenido (.exe) para Windows con modo silencioso (/silent).

.DESCRIPTION
    Usa el compilador nativo csc.exe (.NET Framework 4.x) de Windows para crear un instalador
    que instala o reemplaza ApexPad directamente en %LOCALAPPDATA%\Programs\ApexPad\ApexPad.exe,
    limpiando automáticamente los archivos heredados de .NET 8 si había una versión C# previa
    sin tocar tus perfiles en %APPDATA%. Por defecto escribe los artefactos en
    %TEMP%\ApexPadRust_dist para mantener el repositorio Git 100 % libre de binarios.
#>
[CmdletBinding()]
param(
    [string]$Version = "0.2.0",
    [string]$DistDir = "",
    [string]$IconPath = "",
    [switch]$SkipCargoBuild,
    [switch]$NoDesktopCopy
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$rustDir = Join-Path $repoRoot "rust"
$releaseExe = Join-Path $rustDir "target\release\apexpad.exe"

if ([string]::IsNullOrWhiteSpace($DistDir)) {
    $DistDir = Join-Path $env:TEMP "ApexPadRust_dist"
}
if ([string]::IsNullOrWhiteSpace($IconPath)) {
    $IconPath = Join-Path $repoRoot "ApexPad\ApexPad.ico"
}

# Verificar compilador C# nativo incluido en Windows.
$cscPath = Join-Path $env:WINDIR "Microsoft.NET\Framework64\v4.0.30319\csc.exe"
if (-not (Test-Path $cscPath)) {
    throw "No se encontró csc.exe en $cscPath"
}
if (-not (Test-Path $IconPath)) {
    throw "No se encontró el icono en $IconPath"
}

# Compilar el workspace Rust en modo release salvo que se omita explícitamente.
if (-not $SkipCargoBuild) {
    $cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
    if ((Test-Path $cargoBin) -and ($env:PATH -notlike "*$cargoBin*")) {
        $env:PATH = "$cargoBin;$env:PATH"
    }
    Write-Host " -> Compilando ApexPad Rust v$Version (release x64 con GUARD_CF y rutas anonimizadas)..." -ForegroundColor Cyan
    $prevEncodedFlags = $env:CARGO_ENCODED_RUSTFLAGS
    $sep = [char]0x1F
    $cargoRegSrc = Join-Path $env:USERPROFILE ".cargo\registry\src"
    $env:CARGO_ENCODED_RUSTFLAGS = @(
        "-C", "control-flow-guard",
        "--remap-path-prefix=$($env:USERPROFILE)=/user",
        "--remap-path-prefix=$cargoRegSrc=/cargo-registry",
        "--remap-path-prefix=$repoRoot=/apexpad-src"
    ) -join $sep
    Push-Location $rustDir
    try {
        & cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) {
            throw "Fallo 'cargo build --release --workspace' (ExitCode=$LASTEXITCODE)."
        }
    }
    finally {
        $env:CARGO_ENCODED_RUSTFLAGS = $prevEncodedFlags
        Pop-Location
    }
}

if (-not (Test-Path $releaseExe)) {
    throw "No existe el binario compilado en $releaseExe. Ejecuta sin -SkipCargoBuild."
}

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

New-Item -ItemType Directory -Path $DistDir -Force | Out-Null

# Código fuente C# 5 compatible con csc.exe (.NET Framework 4.x) para el instalador GUI y /silent.
$installerSourceTemplate = @'
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;

[assembly: AssemblyTitle("Instalador de ApexPad")]
[assembly: AssemblyProduct("ApexPad")]
[assembly: AssemblyCompany("Flavio Morales")]
[assembly: AssemblyCopyright("GNU GPLv3 - Flavio Morales (Flavio6931)")]
[assembly: AssemblyVersion("__VERSION__.0")]
[assembly: AssemblyFileVersion("__VERSION__.0")]

namespace ApexPadSetup
{
    internal sealed class InstallOptions
    {
        public string TargetDir;
        public bool CreateDesktopShortcut;
        public bool RunAtStartup;
        public bool LaunchAfterInstall;
        public bool Silent;
    }

    internal static class Program
    {
        [STAThread]
        private static int Main(string[] args)
        {
            InstallOptions opts = ParseArgs(args);
            if (opts.Silent)
            {
                try
                {
                    InstallerEngine.Execute(opts, null);
                    return 0;
                }
                catch (Exception ex)
                {
                    try
                    {
                        string logPath = Path.Combine(Path.GetTempPath(), "ApexPad-Setup-error.log");
                        File.WriteAllText(logPath, ex.ToString(), new UTF8Encoding(true));
                    }
                    catch
                    {
                        // Ignorar error secundario al escribir log temporal.
                    }
                    return 1;
                }
            }

            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            Application.Run(new InstallerForm(opts));
            return 0;
        }

        private static InstallOptions ParseArgs(string[] args)
        {
            var opts = new InstallOptions
            {
                TargetDir = InstallerEngine.GetDefaultInstallDir(),
                CreateDesktopShortcut = true,
                RunAtStartup = false,
                LaunchAfterInstall = true,
                Silent = false
            };

            if (args == null) return opts;

            bool explicitLaunch = false;
            foreach (string raw in args)
            {
                if (string.IsNullOrWhiteSpace(raw)) continue;
                string arg = raw.Trim();
                string lower = arg.ToLowerInvariant();

                if (lower == "/silent" || lower == "--silent" || lower == "/s" || lower == "-silent")
                {
                    opts.Silent = true;
                }
                else if (lower == "/launch" || lower == "--launch")
                {
                    opts.LaunchAfterInstall = true;
                    explicitLaunch = true;
                }
                else if (lower == "/nolaunch" || lower == "--nolaunch")
                {
                    opts.LaunchAfterInstall = false;
                    explicitLaunch = true;
                }
                else if (lower == "/nodesktop" || lower == "--nodesktop")
                {
                    opts.CreateDesktopShortcut = false;
                }
                else if (lower == "/startup" || lower == "--startup")
                {
                    opts.RunAtStartup = true;
                }
                else if (lower.StartsWith("/dir=", StringComparison.Ordinal))
                {
                    string custom = arg.Substring(5).Trim().Trim('"');
                    if (!string.IsNullOrWhiteSpace(custom)) opts.TargetDir = custom;
                }
                else if (lower.StartsWith("--dir=", StringComparison.Ordinal))
                {
                    string custom = arg.Substring(6).Trim().Trim('"');
                    if (!string.IsNullOrWhiteSpace(custom)) opts.TargetDir = custom;
                }
            }

            // En modo silencioso no abrir la app salvo que se solicite explícitamente con /launch.
            if (opts.Silent && !explicitLaunch)
            {
                opts.LaunchAfterInstall = false;
            }

            return opts;
        }
    }

    internal static class InstallerEngine
    {
        public const string DisplayAppName = "ApexPad";
        public const string FolderName = "ApexPad";
        public const string ExeName = "ApexPad.exe";
        public const string AppVersion = "__VERSION__";
        public const string ArchLabel = "x64";
        public const string ResourceName = "ApexPad.payload.zip";
        private const string UninstallSubKey = @"Software\Microsoft\Windows\CurrentVersion\Uninstall\ApexPad";
        private const string AppPathsSubKey = @"Software\Microsoft\Windows\CurrentVersion\App Paths\ApexPad.exe";
        private const string LegacyRustUninstallSubKey = @"Software\Microsoft\Windows\CurrentVersion\Uninstall\ApexPadRust";
        private const string LegacyRustAppPathsSubKey = @"Software\Microsoft\Windows\CurrentVersion\App Paths\ApexPad-Rust.exe";
        private const string RunSubKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
        private const string RunValueName = "ApexPadRust";

        private static readonly string[] LegacyDotNetDirs = new string[]
        {
            "ar", "BezierCurveEditor", "cs", "de", "el", "es", "fi", "fr", "he",
            "hu-HU", "it", "ja", "ko", "ms", "nl", "pl", "Profiles", "pt", "pt-BR",
            "ru", "se", "tr", "uk-UA", "vi", "zh-CN", "zh-hans", "zh-Hant"
        };

        public static string GetDefaultInstallDir()
        {
            return Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Programs",
                FolderName);
        }

        public static string Execute(InstallOptions opts, Action<int, string> reportProgress)
        {
            if (opts == null || string.IsNullOrWhiteSpace(opts.TargetDir))
            {
                throw new ArgumentException("La carpeta de destino no puede estar vacía.");
            }

            string targetDir = Path.GetFullPath(opts.TargetDir.Trim());
            string exePath = Path.Combine(targetDir, ExeName);

            Notify(reportProgress, 6, "Cerrando instancias activas de ApexPad...");
            StopRunningInstances(exePath);

            Directory.CreateDirectory(targetDir);

            if (IsLegacyDotNetInstall(targetDir))
            {
                Notify(reportProgress, 12, "Reemplazando archivos obsoletos de ApexPad (.NET)...");
                CleanupLegacyDotNetFiles(targetDir);
            }

            Notify(reportProgress, 20, "Extrayendo binario nativo de ApexPad (Rust x64)...");
            long installedBytes = ExtractEmbeddedPayload(targetDir, reportProgress);

            if (!File.Exists(exePath))
            {
                throw new FileNotFoundException("No se encontró el binario tras la extracción.", exePath);
            }

            Notify(reportProgress, 85, "Actualizando accesos directos y registro de Windows...");
            const string shortcutDesc = "ApexPad - Emulador de mandos de baja latencia (Rust)";

            if (opts.CreateDesktopShortcut)
            {
                string desktopLnk = Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                    DisplayAppName + ".lnk");
                CreateShortcut(desktopLnk, exePath, targetDir, shortcutDesc);
            }

            // Registro obligatorio en raíz del Menú Inicio y subcarpeta para indexado inmediato en Windows Search.
            string programsDir = Environment.GetFolderPath(Environment.SpecialFolder.Programs);
            CreateShortcut(Path.Combine(programsDir, DisplayAppName + ".lnk"), exePath, targetDir, shortcutDesc);

            string startFolder = Path.Combine(programsDir, DisplayAppName);
            Directory.CreateDirectory(startFolder);
            CreateShortcut(Path.Combine(startFolder, DisplayAppName + ".lnk"), exePath, targetDir, shortcutDesc);

            string uninstallScript = WriteUninstallerScript(targetDir);
            RegisterUninstallEntry(targetDir, exePath, uninstallScript, installedBytes);
            RegisterAppPaths(targetDir, exePath);
            ConfigureStartupEntry(exePath, opts.RunAtStartup);
            CleanupLegacySideBySideRustInstall(targetDir);
            SHChangeNotify(0x08000000, 0x0000, IntPtr.Zero, IntPtr.Zero);

            Notify(reportProgress, 100, "Instalación completada correctamente.");

            if (opts.LaunchAfterInstall)
            {
                Process.Start(new ProcessStartInfo
                {
                    FileName = exePath,
                    WorkingDirectory = targetDir,
                    UseShellExecute = true
                });
            }

            return exePath;
        }

        private static void Notify(Action<int, string> callback, int pct, string msg)
        {
            if (callback != null) callback(pct, msg);
        }

        private static bool IsLegacyDotNetInstall(string targetDir)
        {
            return File.Exists(Path.Combine(targetDir, "ApexPad.dll")) ||
                   File.Exists(Path.Combine(targetDir, "ApexPad.runtimeconfig.json")) ||
                   File.Exists(Path.Combine(targetDir, "coreclr.dll"));
        }

        private static void CleanupLegacyDotNetFiles(string targetDir)
        {
            string[] filePatterns = new string[]
            {
                "*.dll", "*.pdb", "*.deps.json", "*.runtimeconfig.json",
                "createdump.exe", "NLog.config", "ApexPad.exe"
            };

            foreach (string pattern in filePatterns)
            {
                foreach (string file in Directory.GetFiles(targetDir, pattern, SearchOption.TopDirectoryOnly))
                {
                    try
                    {
                        File.Delete(file);
                    }
                    catch
                    {
                        // Continuar si un archivo está bloqueado temporalmente; la extracción sobrescribirá ApexPad.exe.
                    }
                }
            }

            foreach (string sub in LegacyDotNetDirs)
            {
                string subPath = Path.Combine(targetDir, sub);
                if (Directory.Exists(subPath))
                {
                    try
                    {
                        Directory.Delete(subPath, true);
                    }
                    catch
                    {
                        // Ignorar si alguna carpeta de idioma no se puede borrar en este instante.
                    }
                }
            }
        }

        private static void CleanupLegacySideBySideRustInstall(string currentTargetDir)
        {
            try
            {
                string legacyDir = Path.GetFullPath(Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    "Programs",
                    "ApexPadRust"));

                if (!string.Equals(legacyDir, currentTargetDir, StringComparison.OrdinalIgnoreCase) &&
                    Directory.Exists(legacyDir))
                {
                    Directory.Delete(legacyDir, true);
                }

                string desktopLegacy = Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                    "ApexPad Rust.lnk");
                if (File.Exists(desktopLegacy)) File.Delete(desktopLegacy);

                string programsDir = Environment.GetFolderPath(Environment.SpecialFolder.Programs);
                string startRootLegacy = Path.Combine(programsDir, "ApexPad Rust.lnk");
                if (File.Exists(startRootLegacy)) File.Delete(startRootLegacy);

                string startFolderLegacy = Path.Combine(programsDir, "ApexPad Rust");
                if (Directory.Exists(startFolderLegacy)) Directory.Delete(startFolderLegacy, true);

                Registry.CurrentUser.DeleteSubKeyTree(LegacyRustUninstallSubKey, false);
                Registry.CurrentUser.DeleteSubKeyTree(LegacyRustAppPathsSubKey, false);
            }
            catch
            {
                // Limpieza opcional de instalación paralela previa; no bloquear la instalación principal.
            }
        }

        private static void StopRunningInstances(string targetExePath)
        {
            int myPid = Process.GetCurrentProcess().Id;
            Process[] procs = Process.GetProcesses();
            foreach (Process p in procs)
            {
                try
                {
                    if (p.Id == myPid || p.HasExited) continue;

                    bool match =
                        string.Equals(p.ProcessName, "ApexPad", StringComparison.OrdinalIgnoreCase) ||
                        string.Equals(p.ProcessName, "ApexPad-Rust", StringComparison.OrdinalIgnoreCase);

                    if (!match)
                    {
                        try
                        {
                            string modPath = p.MainModule != null ? p.MainModule.FileName : null;
                            if (!string.IsNullOrEmpty(modPath) &&
                                string.Equals(Path.GetFullPath(modPath), targetExePath, StringComparison.OrdinalIgnoreCase))
                            {
                                match = true;
                            }
                        }
                        catch
                        {
                            // Ignorar procesos del sistema o elevados inaccesibles.
                        }
                    }

                    if (!match) continue;

                    p.CloseMainWindow();
                    if (!p.WaitForExit(1500))
                    {
                        p.Kill();
                        p.WaitForExit(1500);
                    }
                }
                catch
                {
                    // Continuar si el proceso cerró durante el recorrido.
                }
                finally
                {
                    p.Dispose();
                }
            }

            Thread.Sleep(300);
        }

        private static long ExtractEmbeddedPayload(string targetDir, Action<int, string> reportProgress)
        {
            long totalBytes = 0;
            Assembly asm = Assembly.GetExecutingAssembly();
            using (Stream stream = asm.GetManifestResourceStream(ResourceName))
            {
                if (stream == null)
                {
                    throw new InvalidOperationException("Recurso de instalación no encontrado en el ejecutable.");
                }

                using (var archive = new ZipArchive(stream, ZipArchiveMode.Read))
                {
                    int total = archive.Entries.Count;
                    if (total == 0) total = 1;
                    int index = 0;

                    string fullRoot = Path.GetFullPath(targetDir);
                    if (!fullRoot.EndsWith(Path.DirectorySeparatorChar.ToString(), StringComparison.Ordinal))
                    {
                        fullRoot += Path.DirectorySeparatorChar;
                    }

                    foreach (ZipArchiveEntry entry in archive.Entries)
                    {
                        index++;
                        string cleanRelative = entry.FullName.Replace('/', Path.DirectorySeparatorChar);
                        string destPath = Path.GetFullPath(Path.Combine(targetDir, cleanRelative));

                        if (!destPath.StartsWith(fullRoot, StringComparison.OrdinalIgnoreCase))
                        {
                            throw new IOException("Ruta inválida detectada en el paquete de instalación.");
                        }

                        if (string.IsNullOrEmpty(entry.Name))
                        {
                            Directory.CreateDirectory(destPath);
                            continue;
                        }

                        string parentDir = Path.GetDirectoryName(destPath);
                        if (!string.IsNullOrEmpty(parentDir))
                        {
                            Directory.CreateDirectory(parentDir);
                        }

                        entry.ExtractToFile(destPath, true);
                        totalBytes += entry.Length;

                        int pct = 24 + (int)(58.0 * index / total);
                        Notify(reportProgress, pct, string.Format("Extrayendo archivos ({0}/{1})...", index, total));
                    }
                }
            }
            return totalBytes;
        }

        [DllImport("shell32.dll")]
        private static extern void SHChangeNotify(int wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);

        private static void CreateShortcut(string shortcutPath, string targetExe, string workingDir, string description)
        {
            Type shellType = Type.GetTypeFromProgID("WScript.Shell");
            if (shellType == null)
            {
                shellType = Type.GetTypeFromCLSID(new Guid("72C24DD5-D70A-438B-8A42-98424B88AFB8"));
            }
            if (shellType == null) return;

            object shell = Activator.CreateInstance(shellType);
            object shortcut = null;
            try
            {
                shortcut = shellType.InvokeMember(
                    "CreateShortcut",
                    BindingFlags.InvokeMethod,
                    null,
                    shell,
                    new object[] { shortcutPath });

                Type shortcutType = shortcut.GetType();
                shortcutType.InvokeMember("TargetPath", BindingFlags.SetProperty, null, shortcut, new object[] { targetExe });
                shortcutType.InvokeMember("WorkingDirectory", BindingFlags.SetProperty, null, shortcut, new object[] { workingDir });
                shortcutType.InvokeMember("IconLocation", BindingFlags.SetProperty, null, shortcut, new object[] { targetExe + ",0" });
                shortcutType.InvokeMember("Description", BindingFlags.SetProperty, null, shortcut, new object[] { description });
                shortcutType.InvokeMember("Save", BindingFlags.InvokeMethod, null, shortcut, null);
            }
            finally
            {
                if (shortcut != null) Marshal.FinalReleaseComObject(shortcut);
                Marshal.FinalReleaseComObject(shell);
            }
        }

        private static string WriteUninstallerScript(string targetDir)
        {
            string scriptPath = Path.Combine(targetDir, "Uninstall.ps1");
            string content = @"param()
Add-Type -AssemblyName System.Windows.Forms
$resp = [System.Windows.Forms.MessageBox]::Show(
    '¿Deseas desinstalar ApexPad de este equipo? (Tus perfiles en %APPDATA%\ApexPadRust se conservarán)',
    'Desinstalar ApexPad',
    [System.Windows.Forms.MessageBoxButtons]::YesNo,
    [System.Windows.Forms.MessageBoxIcon]::Question
)
if ($resp -ne [System.Windows.Forms.DialogResult]::Yes) { exit 0 }

Get-Process | Where-Object { $_.ProcessName -ieq 'ApexPad' -or $_.ProcessName -ieq 'ApexPad-Rust' } | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 350

$programsDir = [Environment]::GetFolderPath('Programs')
$desktopLnk = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'ApexPad.lnk'
$startRootLnk = Join-Path $programsDir 'ApexPad.lnk'
$startFolder = Join-Path $programsDir 'ApexPad'

Remove-Item -Path $desktopLnk -Force -ErrorAction SilentlyContinue
Remove-Item -Path $startRootLnk -Force -ErrorAction SilentlyContinue
Remove-Item -Path $startFolder -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\ApexPad' -Force -ErrorAction SilentlyContinue
Remove-Item -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\ApexPad.exe' -Force -ErrorAction SilentlyContinue
Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'ApexPadRust' -ErrorAction SilentlyContinue

$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
Start-Process -FilePath 'cmd.exe' -ArgumentList ""/c timeout /t 2 /nobreak >nul & rmdir /s /q `""$dir`"""" -WindowStyle Hidden
";
            // UTF-8 con BOM para que Windows PowerShell 5.1 renderice acentos correctamente.
            File.WriteAllText(scriptPath, content, new UTF8Encoding(true));
            return scriptPath;
        }

        private static void RegisterUninstallEntry(string targetDir, string exePath, string uninstallScript, long installedBytes)
        {
            int sizeKb = (int)Math.Max(1, installedBytes / 1024);
            using (RegistryKey key = Registry.CurrentUser.CreateSubKey(UninstallSubKey))
            {
                if (key == null) return;
                key.SetValue("DisplayName", string.Format("{0} ({1})", DisplayAppName, ArchLabel));
                key.SetValue("DisplayVersion", AppVersion);
                key.SetValue("Publisher", "Flavio Morales (Flavio6931)");
                key.SetValue("URLInfoAbout", "https://github.com/Flavio6931/ApexPad");
                key.SetValue("InstallLocation", targetDir);
                key.SetValue("DisplayIcon", exePath);
                key.SetValue("EstimatedSize", sizeKb, RegistryValueKind.DWord);
                key.SetValue("NoModify", 1, RegistryValueKind.DWord);
                key.SetValue("NoRepair", 1, RegistryValueKind.DWord);
                key.SetValue("UninstallString",
                    string.Format("powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{0}\"", uninstallScript));
            }
        }

        private static void RegisterAppPaths(string targetDir, string exePath)
        {
            using (RegistryKey key = Registry.CurrentUser.CreateSubKey(AppPathsSubKey))
            {
                if (key == null) return;
                key.SetValue(string.Empty, exePath);
                key.SetValue("Path", targetDir);
            }
        }

        private static void ConfigureStartupEntry(string exePath, bool enableStartup)
        {
            using (RegistryKey key = Registry.CurrentUser.CreateSubKey(RunSubKey))
            {
                if (key == null) return;
                string existing = key.GetValue(RunValueName) as string;
                if (enableStartup || !string.IsNullOrWhiteSpace(existing))
                {
                    key.SetValue(RunValueName, string.Format("\"{0}\" --minimized", exePath));
                }
            }
        }
    }

    internal sealed class InstallerForm : Form
    {
        private readonly TextBox txtPath;
        private readonly Button btnBrowse;
        private readonly CheckBox chkDesktop;
        private readonly CheckBox chkStartMenu;
        private readonly CheckBox chkStartup;
        private readonly CheckBox chkLaunch;
        private readonly ProgressBar progressBar;
        private readonly Label lblStatus;
        private readonly Button btnInstall;
        private readonly Button btnCancel;

        private volatile bool isInstalling;

        [DllImport("dwmapi.dll")]
        private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);

        public InstallerForm(InstallOptions initialOpts)
        {
            Text = string.Format("Instalador de {0} v{1} ({2})",
                InstallerEngine.DisplayAppName, InstallerEngine.AppVersion, InstallerEngine.ArchLabel);
            ClientSize = new Size(548, 396);
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = false;
            StartPosition = FormStartPosition.CenterScreen;
            BackColor = Color.FromArgb(11, 17, 28);
            ForeColor = Color.FromArgb(226, 232, 240);
            Font = new Font("Segoe UI", 9.5f, FontStyle.Regular);

            try
            {
                Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
            }
            catch
            {
                // Ignorar si el sistema no puede extraer el icono.
            }

            var accentBar = new Panel
            {
                BackColor = Color.FromArgb(8, 145, 178),
                Location = new Point(0, 0),
                Size = new Size(548, 3)
            };

            var lblTitle = new Label
            {
                Text = string.Format("{0} v{1} ({2} — Rust)",
                    InstallerEngine.DisplayAppName, InstallerEngine.AppVersion, InstallerEngine.ArchLabel),
                Font = new Font("Segoe UI", 16f, FontStyle.Bold),
                ForeColor = Color.White,
                Location = new Point(24, 20),
                AutoSize = true
            };

            var lblSubtitle = new Label
            {
                Text = "Motor nativo en Rust (~3 MB RAM) para DualShock 4, DualSense, Switch Pro y Joy-Con.",
                ForeColor = Color.FromArgb(148, 163, 184),
                Location = new Point(26, 54),
                Size = new Size(496, 34)
            };

            var lblDest = new Label
            {
                Text = "Carpeta de instalación:",
                ForeColor = Color.FromArgb(226, 232, 240),
                Location = new Point(24, 94),
                AutoSize = true
            };

            txtPath = new TextBox
            {
                Text = initialOpts.TargetDir,
                Location = new Point(24, 118),
                Size = new Size(402, 26),
                BackColor = Color.FromArgb(20, 29, 43),
                ForeColor = Color.White,
                BorderStyle = BorderStyle.FixedSingle
            };

            btnBrowse = new Button
            {
                Text = "Examinar...",
                Location = new Point(434, 116),
                Size = new Size(88, 28),
                FlatStyle = FlatStyle.Flat,
                BackColor = Color.FromArgb(30, 41, 59),
                ForeColor = Color.White,
                Cursor = Cursors.Hand
            };
            btnBrowse.FlatAppearance.BorderColor = Color.FromArgb(51, 65, 85);
            btnBrowse.Click += OnBrowseClick;

            chkDesktop = new CheckBox
            {
                Text = "Crear acceso directo en el Escritorio (ApexPad)",
                Checked = initialOpts.CreateDesktopShortcut,
                Location = new Point(24, 160),
                Size = new Size(492, 24),
                ForeColor = Color.FromArgb(226, 232, 240)
            };

            chkStartMenu = new CheckBox
            {
                Text = "Registrar en Menú Inicio y Búsqueda de Windows (obligatorio)",
                Checked = true,
                AutoCheck = false,
                Location = new Point(24, 188),
                Size = new Size(492, 24),
                ForeColor = Color.FromArgb(226, 232, 240)
            };

            chkStartup = new CheckBox
            {
                Text = "Iniciar con Windows minimizado en la bandeja del sistema",
                Checked = initialOpts.RunAtStartup,
                Location = new Point(24, 216),
                Size = new Size(492, 24),
                ForeColor = Color.FromArgb(226, 232, 240)
            };

            chkLaunch = new CheckBox
            {
                Text = "Iniciar ApexPad al finalizar la instalación",
                Checked = initialOpts.LaunchAfterInstall,
                Location = new Point(24, 244),
                Size = new Size(492, 24),
                ForeColor = Color.FromArgb(226, 232, 240)
            };

            progressBar = new ProgressBar
            {
                Location = new Point(24, 286),
                Size = new Size(498, 18),
                Minimum = 0,
                Maximum = 100,
                Value = 0
            };

            lblStatus = new Label
            {
                Text = "Reemplazará ApexPad existente en esta carpeta conservando tus perfiles.",
                ForeColor = Color.FromArgb(148, 163, 184),
                Location = new Point(24, 312),
                Size = new Size(498, 22)
            };

            btnInstall = new Button
            {
                Text = "Instalar",
                Location = new Point(322, 346),
                Size = new Size(100, 32),
                FlatStyle = FlatStyle.Flat,
                BackColor = Color.FromArgb(8, 145, 178),
                ForeColor = Color.White,
                Font = new Font("Segoe UI", 9.5f, FontStyle.Bold),
                Cursor = Cursors.Hand
            };
            btnInstall.FlatAppearance.BorderSize = 0;
            btnInstall.Click += OnInstallClick;

            btnCancel = new Button
            {
                Text = "Cancelar",
                Location = new Point(430, 346),
                Size = new Size(92, 32),
                FlatStyle = FlatStyle.Flat,
                BackColor = Color.FromArgb(30, 41, 59),
                ForeColor = Color.White,
                Cursor = Cursors.Hand
            };
            btnCancel.FlatAppearance.BorderColor = Color.FromArgb(51, 65, 85);
            btnCancel.Click += delegate { Close(); };

            Controls.AddRange(new Control[]
            {
                accentBar, lblTitle, lblSubtitle, lblDest, txtPath, btnBrowse,
                chkDesktop, chkStartMenu, chkStartup, chkLaunch,
                progressBar, lblStatus, btnInstall, btnCancel
            });

            AcceptButton = btnInstall;
            CancelButton = btnCancel;
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            try
            {
                int dark = 1;
                if (DwmSetWindowAttribute(Handle, 20, ref dark, sizeof(int)) != 0)
                {
                    DwmSetWindowAttribute(Handle, 19, ref dark, sizeof(int));
                }
            }
            catch
            {
                // Ignorar en versiones antiguas de Windows sin soporte DWM Dark Mode.
            }
        }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            if (isInstalling)
            {
                e.Cancel = true;
                return;
            }
            base.OnFormClosing(e);
        }

        private void OnBrowseClick(object sender, EventArgs e)
        {
            using (var dlg = new FolderBrowserDialog())
            {
                dlg.Description = "Selecciona la carpeta donde deseas instalar ApexPad:";
                dlg.SelectedPath = txtPath.Text;
                if (dlg.ShowDialog(this) == DialogResult.OK && !string.IsNullOrWhiteSpace(dlg.SelectedPath))
                {
                    string selected = dlg.SelectedPath.Trim();
                    if (!selected.EndsWith(InstallerEngine.FolderName, StringComparison.OrdinalIgnoreCase))
                    {
                        selected = Path.Combine(selected, InstallerEngine.FolderName);
                    }
                    txtPath.Text = selected;
                }
            }
        }

        private void OnInstallClick(object sender, EventArgs e)
        {
            string targetDir = txtPath.Text.Trim();
            if (string.IsNullOrEmpty(targetDir))
            {
                MessageBox.Show(this, "Debes indicar una carpeta de destino.",
                    InstallerEngine.DisplayAppName, MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return;
            }

            isInstalling = true;
            SetInputsEnabled(false);

            var opts = new InstallOptions
            {
                TargetDir = targetDir,
                CreateDesktopShortcut = chkDesktop.Checked,
                RunAtStartup = chkStartup.Checked,
                LaunchAfterInstall = chkLaunch.Checked,
                Silent = false
            };

            var worker = new Thread(delegate()
            {
                try
                {
                    InstallerEngine.Execute(opts, UpdateProgress);
                    BeginInvoke((MethodInvoker)delegate
                    {
                        isInstalling = false;
                        if (!opts.LaunchAfterInstall)
                        {
                            MessageBox.Show(
                                this,
                                string.Format("{0} v{1} ({2}) se instaló correctamente en:\n{3}",
                                    InstallerEngine.DisplayAppName, InstallerEngine.AppVersion,
                                    InstallerEngine.ArchLabel, opts.TargetDir),
                                InstallerEngine.DisplayAppName,
                                MessageBoxButtons.OK,
                                MessageBoxIcon.Information);
                        }
                        Close();
                    });
                }
                catch (Exception ex)
                {
                    BeginInvoke((MethodInvoker)delegate
                    {
                        isInstalling = false;
                        SetInputsEnabled(true);
                        lblStatus.Text = "Error durante la instalación.";
                        MessageBox.Show(this, "No se pudo completar la instalación:\n" + ex.Message,
                            InstallerEngine.DisplayAppName, MessageBoxButtons.OK, MessageBoxIcon.Error);
                    });
                }
            });
            worker.IsBackground = true;
            worker.SetApartmentState(ApartmentState.STA);
            worker.Start();
        }

        private void SetInputsEnabled(bool enabled)
        {
            btnInstall.Enabled = enabled;
            btnBrowse.Enabled = enabled;
            btnCancel.Enabled = enabled;
            txtPath.Enabled = enabled;
            chkDesktop.Enabled = enabled;
            chkStartup.Enabled = enabled;
            chkLaunch.Enabled = enabled;
        }

        private void UpdateProgress(int percent, string message)
        {
            if (InvokeRequired)
            {
                BeginInvoke((MethodInvoker)delegate { UpdateProgress(percent, message); });
                return;
            }
            if (percent < 0) percent = 0;
            if (percent > 100) percent = 100;
            progressBar.Value = percent;
            lblStatus.Text = message;
        }
    }
}
'@

$tempWork = Join-Path $DistDir "_rust_installer_tmp"
$stagingDir = Join-Path $tempWork "stage-x64"
$zipName = "ApexPad-Rust-v$Version-win-x64.zip"
$zipPath = Join-Path $DistDir $zipName
$setupName = "ApexPad-Rust-Setup-v$Version-x64.exe"
$setupPath = Join-Path $DistDir $setupName

if (Test-Path $tempWork) {
    Remove-Item -Path $tempWork -Recurse -Force
}
New-Item -ItemType Directory -Path $stagingDir -Force | Out-Null

try {
    Copy-Item -Path $releaseExe -Destination (Join-Path $stagingDir "ApexPad.exe") -Force

    foreach ($docFile in @("LICENSE.txt", "NOTICE.txt", "contributors.txt")) {
        $srcDoc = Join-Path $repoRoot $docFile
        if (Test-Path $srcDoc) {
            Copy-Item -Path $srcDoc -Destination (Join-Path $stagingDir $docFile) -Force
        }
    }

    if (Test-Path $zipPath) {
        Remove-Item -Path $zipPath -Force
    }
    Write-Host " -> Comprimiendo $zipName..." -ForegroundColor Cyan
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $stagingDir,
        $zipPath,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $false
    )

    $csPath = Join-Path $tempWork "InstallerRust-x64.cs"
    $csContent = $installerSourceTemplate.Replace("__VERSION__", $Version)
    [System.IO.File]::WriteAllText($csPath, $csContent, (New-Object System.Text.UTF8Encoding($true)))

    if (Test-Path $setupPath) {
        Remove-Item -Path $setupPath -Force
    }

    Write-Host " -> Compilando $setupName..." -ForegroundColor Green
    & $cscPath `
        /nologo `
        /utf8output `
        /codepage:65001 `
        /target:winexe `
        /optimize+ `
        /platform:x64 `
        "/win32icon:$IconPath" `
        "/out:$setupPath" `
        "/res:$zipPath,ApexPad.payload.zip" `
        /r:System.dll `
        /r:System.Core.dll `
        /r:System.Drawing.dll `
        /r:System.Windows.Forms.dll `
        /r:System.IO.Compression.dll `
        /r:System.IO.Compression.FileSystem.dll `
        $csPath

    if ($LASTEXITCODE -ne 0 -or -not (Test-Path $setupPath)) {
        throw "Fallo la compilación del instalador Rust x64 (ExitCode=$LASTEXITCODE)."
    }

    # Generar manifiesto SHA-256 de los artefactos producidos.
    $shaLines = @()
    foreach ($artifact in @($zipPath, $setupPath)) {
        $hash = (Get-FileHash -Path $artifact -Algorithm SHA256).Hash
        $shaLines += "$hash  $(Split-Path -Leaf $artifact)"
    }
    $shaPath = Join-Path $DistDir "SHA256SUMS.txt"
    [System.IO.File]::WriteAllLines($shaPath, $shaLines, (New-Object System.Text.UTF8Encoding($false)))

    if (-not $NoDesktopCopy) {
        $desktopDir = [Environment]::GetFolderPath('DesktopDirectory')
        $desktopSetup = Join-Path $desktopDir $setupName
        Copy-Item -Path $setupPath -Destination $desktopSetup -Force
        Write-Host " -> Instalador copiado al Escritorio: $desktopSetup" -ForegroundColor Yellow
    }
}
finally {
    if (Test-Path $tempWork) {
        Remove-Item -Path $tempWork -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Write-Host "`nPaquetes generados en $DistDir :" -ForegroundColor Green
Get-ChildItem -Path $DistDir -File | Where-Object { $_.Name -like "ApexPad-Rust*" -or $_.Name -eq "SHA256SUMS.txt" } |
    Select-Object Name, @{Name="MB"; Expression={[math]::Round($_.Length / 1MB, 2)}}, LastWriteTime |
    Format-Table -AutoSize
