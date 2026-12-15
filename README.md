<p align="center">
  <img src="assets/mapulse-256.png" alt="Mapulse" width="112">
</p>

<h1 align="center">Mapulse</h1>

<p align="center">
  <b>Your PC's pulse, in tiles.</b> Temps, fans, load, power and your UPS, in a tiny white-on-black widget for Windows and Linux, and as a screensaver.
</p>

<p align="center">
  <a href="https://github.com/Mapagmataas1331/Mapulse/releases/latest/download/Mapulse-windows-x64.zip">
    <img src="https://img.shields.io/badge/Download-Windows%2010%20%2F%2011-34d399?style=for-the-badge&logo=windows&logoColor=white" alt="Download for Windows">
  </a>
  <a href="https://github.com/Mapagmataas1331/Mapulse/releases/latest/download/mapulse-linux-x86_64.tar.gz">
    <img src="https://img.shields.io/badge/Download-Linux%20x86__64-22d3ee?style=for-the-badge&logo=linux&logoColor=white" alt="Download for Linux">
  </a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2024-a78bfa?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024">
  <img src="https://img.shields.io/badge/RAM-~9%20MB-22d3ee?style=flat-square" alt="About 9 MB RAM">
  <img src="https://img.shields.io/badge/hidden-0%25%20CPU-34d399?style=flat-square" alt="0% CPU when hidden">
  <img src="https://img.shields.io/github/v/release/Mapagmataas1331/Mapulse?style=flat-square&color=fbbf24&label=version" alt="Latest version">
</p>

<p align="center">
  <sub>
    Zip from the <a href="https://github.com/Mapagmataas1331/Mapulse/releases/latest">latest release</a> · website <a href="https://pulse.ma.cyou">pulse.ma.cyou</a>.
    Unsigned builds may show SmartScreen: More info, then Run anyway.
  </sub>
</p>

<p align="center">
  <img src="docs/screenshots/dashboard.png" alt="Mapulse Dashboard preset: CPU, GPU, memory, fans, network, disks, temperatures, clock and system tiles" width="760">
</p>

A lighter alternative to Wallpaper Engine's system-info widgets. Mapulse is made of tiles you move, resize, add and remove;
the layout scales with the window, the background can be fully transparent, and the fan icons spin at the fan's real
speed. It lives in the tray and **does no work at all while it's hidden or minimized**.

```text
Windows counters + NVIDIA NVML + driver sensors (or HWiNFO)  →  one small sampler  →  tiles that redraw only what changed
```

## Screens

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/overclocker.png" alt="Overclocker preset: CPU and GPU detail, memory and total power estimate">
      <br><sub>Overclocker: clocks, Vcore, power vs limit, limiters</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/ups.png" alt="UPS preset: input, output, load, battery, temperature and runtime estimate">
      <br><sub>UPS: mains, load, battery and runtime</sub>
    </td>
  </tr>
  <tr>
    <td align="center">
      <img src="docs/screenshots/cooling.png" alt="Fans and cooling preset: big animated fans and a temperature list">
      <br><sub>Fans &amp; cooling: icons spin at the real rpm</sub>
    </td>
    <td align="center">
      <img src="docs/screenshots/presets.png" alt="Settings window on the Presets page with six preset cards">
      <br><sub>Settings: one-click presets</sub>
    </td>
  </tr>
  <tr>
    <td align="center">
      <img src="docs/screenshots/edit.png" alt="Edit mode: every tile has edit and remove buttons and a resize corner">
      <br><sub>Edit mode: drag, resize, add, remove, undo</sub>
    </td>
    <td align="center">
      <img src="docs/screenshots/widget.png" alt="Minimal widget preset: a small see-through strip with CPU, GPU and memory">
      <br><sub>Minimal widget: a see-through strip</sub>
    </td>
  </tr>
</table>

## Why Mapulse

- **Featherweight.** About 9 MB of RAM and ~0.4 % of one CPU thread while visible; **0 % CPU and ~4.5 MB** while hidden. No GPU driver is loaded into the process.
- **Every sensor your PC has.** CPU, GPU, motherboard, drive and memory temperatures, every fan and pump, clocks, voltages, power, load, network and disks.
- **Works on any modern PC.** No HWiNFO needed. One UAC prompt sets up driver sensors once; after that, no prompts.
- **Fans you can read at a glance.** Icons spin at rpm / 30 (600 rpm = one turn every 3 s). Water pumps are detected and get an impeller icon.
- **Your layout.** Move, resize, add and remove tiles; everything scales with the window. Transparent background, borderless, always on top, pinned to the desktop, or click-through so clicks reach the desktop and apps below (hold Ctrl+Alt over it to use it). On Windows the taskbar button can be turned off so it lives only in the tray.
- **Status colours that mean something.** Cold, good, warm, hot and critical, with your own thresholds. Optional alert mode fades calm tiles and brings problems forward.
- **OLED-safe.** Pixel shift, idle dimming, fading labels and pure black.
- **UPS monitoring.** Megatec/Voltronic USB units without a driver, anything else through NUT.

## Presets

Pick one on first run, in **Settings → Presets**, or from the tray menu. Your own setup is kept as *Custom*, and the last switch can be undone.

| Preset | For |
|---|---|
| **Dashboard** | Everything at a glance in a normal window. |
| **Minimal widget** | A small see-through strip: load and temps only, updates every 2 s. |
| **Gamer overlay** | Narrow, always on top; calm tiles fade, problems light up. |
| **OLED desktop** | Pinned to the desktop, pure black, pixel shift and idle dimming. |
| **Fans & cooling** | Big fan and temperature tiles; fans, pumps and heat raise alerts. |
| **Overclocker** | Compact and dense: clocks, Vcore, power vs limit, GPU limiters, RAM speed, total power. |
| **UPS** | Your UPS next to the PC's power draw and a clock. |

### Your own presets

Under the built-in ones, **Save current setup** keeps your layout, style and modes as a named preset, shown with a preview card like the built-in ones. Click a card to apply it, or rename or delete it. To share one, use **Share → Copy share code** (a short text for a chat) or **Save as file** (a `.mapulse-preset` file). Others add it with **Paste code**, **Import file**, or by dropping the file on the Settings window (Windows). Presets are plain TOML files in the `presets` folder next to `config.toml`. Common sensors are stored by role (CPU temperature, GPU load and so on), so a shared preset picks the matching sensors on another PC; a sensor that PC doesn't have is simply left out. Imported presets are checked and limited to the values Settings allows. On Linux, sharing a code uses `wl-clipboard`, `xclip` or `xsel`, and the file dialog uses `zenity` or `kdialog` when installed.

## Sensors

Mapulse picks the cheapest source for each reading and switches by itself when one appears or goes away.

| Source | What it gives | Needs |
|---|---|---|
| **Windows counters** (one PDH query) | CPU and per-thread load, clocks, RAM, disks, volumes, network, thermal zones, AMD/Intel GPU load and VRAM | nothing |
| **NVIDIA NVML** | GPU temperature, load, VRAM, clocks, power and limit, fan duty and rpm | NVIDIA driver |
| **Driver sensors** (Mapulse Sensor Service, LibreHardwareMonitor) | CPU package and core temps, power and Vcore, motherboard temps, every fan and pump, voltages, DIMM and drive temps, AIO controllers | PawnIO driver, set up with one UAC prompt |
| **HWiNFO** (optional) | Everything HWiNFO sees, at near-zero cost | HWiNFO running with *Shared Memory Support* on |

**PawnIO and the sensor service.** CPU and motherboard sensors need kernel access. The first time they're needed, Mapulse shows one UAC prompt: it installs the signed **PawnIO** driver (downloaded from its official GitHub release and checked against a fixed SHA-256; it isn't bundled because its licence doesn't allow redistribution) and registers the **Mapulse Sensor Service**. From then on Mapulse just starts the service: no prompts. The service only answers read requests over a local pipe and **stops itself 15 s after Mapulse closes**. *Settings → Sensors* can repair, update or remove it. Offline? Put `PawnIO_setup.exe` next to `mapulse.exe`.

## UPS

A separate **UPS** preset and **Settings → UPS** page.

- **USB, no driver.** Megatec/Voltronic units (Systeme Electric Smart-Save SMT and similar) are read through USB string descriptors, the way the vendor's own app does it. Other UPS software is left alone.
- **Readings:** input and output voltage, last glitch voltage, load, frequency, battery voltage and %, UPS temperature, and status (on battery, battery low, fault, test, beeper).
- **Estimates, labelled as such:** load in W and VA, and runtime.
- **Alerts** on power loss, low battery, fault, temperature and load.
- **Controls, always confirmed:** beeper on/off and a 10-second battery test. **Shutdown can't be sent at all**: only an allow-list of read and those two commands exists in the code.
- **CSV log** (`%APPDATA%\Mapulse\ups-log.csv`): one row a minute, even while hidden, with markers you can add to compare temperatures before and after a change.
- **Other brands** (APC, SNMP cards and more) through a read-only **NUT** client.

<p align="center">
  <img src="docs/screenshots/ups-settings.png" alt="Settings, UPS page: source, device, firmware, ratings and live readings" width="760">
</p>

## Extensions

Extensions add tiles for other apps. None are installed by default: open **Settings > Extensions** to see the official ones, install one, turn it on or off, change its settings, update or uninstall it. Each download is checked against the SHA-256 published with the release before it is installed.

An extension is a small separate program. It runs only while it is turned on, pauses while Mapulse is hidden, and closes with Mapulse. Its buttons stay clickable while the window is click-through.

**OpenVPN** (Windows, works with OpenVPN Connect): connection status, server, connected time, download and upload speed with a graph and peak, and a Connect / Disconnect button. Pick or import profiles in its settings, and set an optional hotkey that connects or disconnects even while Mapulse is hidden. Saved logins stay in OpenVPN Connect.

Writing an extension: see [docs/extensions.md](docs/extensions.md).

## Light on your PC

Measured on the developer's PC (i7-9700KF + RTX 5070 Ti, Windows 11), 1 s refresh:

| | Visible | Hidden or in the tray |
|---|---|---|
| CPU | ~0.4 % of one CPU thread | **0 %** |
| RAM (working set) | ~9 MB | ~4.5 MB |
| Sensor reads | once a second (your choice) | **none** |
| Frames | only when a value or a fan changes | **none** |

How: no game loop (it repaints only on new data, a short glide or a spinning fan), a CPU rasterizer that redraws only the
damaged pixels instead of an OpenGL context (OpenGL alone cost ~110 MB), one Windows counter query per tick,
allocation-free polling, and a sampler that blocks while the window is hidden. The UPS and update checks add nothing
measurable.

## Install (Windows 10 / 11, x64)

1. [Download `Mapulse-windows-x64.zip`](https://github.com/Mapagmataas1331/Mapulse/releases/latest/download/Mapulse-windows-x64.zip) from the latest release.
2. Unzip it anywhere you can write to (for example `%LOCALAPPDATA%\Mapulse`), keeping `mapulse.exe` and `mapulse-sensord.exe` together.
3. Run `mapulse.exe`, pick a preset, and accept the one-time sensor prompt if you want CPU and motherboard sensors.

Start with Windows and start hidden are in **Settings → Behavior**; `mapulse.exe --tray` starts in the tray. Left-click
the tray icon to show or hide; `Ctrl+Alt+M` does it from anywhere.

### Updates

Mapulse checks for a new version at startup and then at most once a day, **only while its window is visible**, never
while hidden. When one is out you get a short notice; **Settings → About** (or *Check for updates…* in the tray menu)
shows it. Nothing is downloaded until you confirm. Mapulse then downloads the new files, checks their SHA-256, swaps
them in and restarts. Turn automatic checks off in **Settings → About**. Details in [docs/RELEASING.md](docs/RELEASING.md).

### Screensaver (Windows)

Turn on **Settings → Behavior → Screensaver → Use as Windows screensaver**. Mapulse copies itself to
`%APPDATA%\Mapulse\mapulse.scr` and makes it your screensaver for your user only (no admin). From then on Windows'
own **Screen Saver Settings** list it as *Mapulse*, with a live preview; the button next to the toggle opens that dialog.
The stats show full screen after the wait you pick; any key, click or mouse move closes them. Turning the toggle off
puts your previous screensaver settings back.

Why a toggle and not just the list: Windows' Screen Saver Settings only lists `.scr` files in `C:\Windows\System32`
(and `SysWOW64` / `C:\Windows`), which needs admin, plus whichever screensaver is currently selected. The toggle makes
Mapulse the selected one, so it shows up without admin. The zip also has `mapulse.scr`: right-click → *Install* does
the same. The tray app is unchanged while the screensaver isn't showing.

### Lock screen

- **GNOME (Linux):** the release includes a small GNOME Shell extension, `gnome-shell/mapulse-lock@ma.cyou`, that puts
  CPU load and temperature, memory, load average and uptime in the corner of the lock screen. It reads `/proc` and
  `/sys` every 3 seconds **only while the screen is locked** and has no timer at all otherwise. Install:
  `cp -r gnome-shell/mapulse-lock@ma.cyou ~/.local/share/gnome-shell/extensions/`, log out and back in (Wayland), then
  `gnome-extensions enable mapulse-lock@ma.cyou`.
- **Windows:** not available. Third-party lock-screen widgets on Windows 11 come only from Windows Widgets providers,
  which must ship as a packaged (MSIX) Windows App SDK app with a COM widget provider; the lock-screen image APIs need
  package identity too. That would add a signed package, an installer and a background COM server to a 5 MB portable
  exe, so Mapulse uses the screensaver instead.

## Linux

<p align="center">
  <img src="docs/screenshots/linux-screensaver.png" alt="Mapulse idle stats screen on a 2016 MacBook Pro running Arch Linux with GNOME" width="760">
</p>

One binary for x86_64 or aarch64 that runs on any distro with glibc 2.28 or newer (2018+), on GNOME, KDE, wlroots
compositors or X11. Nothing to install: Wayland, X11, NVIDIA NVML and fonts are loaded at run time when present.

```sh
tar xzf mapulse-linux-x86_64.tar.gz && cd mapulse-linux-x86_64
./mapulse                         # dashboard window, tray, Settings and layout editor
./mapulse --tray                  # start hidden in the tray
./mapulse --install-screensaver   # idle stats screen (a systemd user service)
./mapulse --sensors               # everything Mapulse found on this machine
```

The window behaves as on Windows: close hides to the tray, Quit exits, and **while hidden Mapulse reads no sensors
and draws nothing**. The tray is a StatusNotifierItem in the top bar (same menu as Windows: show/hide, Edit layout,
Settings, presets, always on top, click-through, quit). It needs a StatusNotifier host; on GNOME that is the
AppIndicator / KStatusNotifierItem extension. Without one the window still runs, with no tray icon.
If Mapulse is in a folder you can write to, such as `~/.local/bin`, it can update itself from Settings → About; a
package-managed install is left alone.

Sensors are found, not configured: every hwmon chip (CPU, chipset, Apple SMC, NVMe, drivetemp, batteries…), thermal
zones as a fallback, AMD GPUs (load, VRAM, power, clock), Intel GPU clocks, NVIDIA through NVML, disks, mounted
volumes, network and well-known services (systemd units). The default tiles are picked from what exists.

**Idle stats screen.** After `[saver] idle_s` seconds without input (GNOME's idle monitor, `ext-idle-notify-v1` on
other Wayland compositors, or the X11 screensaver extension), the stats cover the screen; any input closes them, and a
locked session is never covered. Hidden, it reads no sensors and draws nothing (0% CPU, about 8–10 MB). Shown on a
2016 MacBook Pro at 2560×1600: about 1.5% of one core. Turn it off with `./mapulse --remove-screensaver`, or set
`[saver] enabled = false`.

**Disk temperatures over USB: off, and not recommended.** Mapulse can read a disk's SMART temperature with
`sudo -n smartctl`, but **for USB disks this is opt-in per disk and risky**: smartctl always sends an ATA IDENTIFY
through the USB-SATA bridge, and some bridges drop off the bus when that collides with normal I/O. On the developer's
server a Kingston XS1000 disconnected mid-poll, which unmounted its btrfs volume and stopped the services using it.
Internal NVMe and SATA disks already show their temperature without smartctl (kernel hwmon / `drivetemp`). If you
still want it for a bridge you trust, add a sudoers rule for exactly that command and list the disk with
`allow_usb = true`:

```toml
[[linux.smart]]
dev = "/dev/disk/by-id/usb-YOUR_DISK"
name = "data"
type = "sat"
allow_usb = true   # at your own risk, see above
```

## Files Mapulse creates

| Place | Path | What |
|---|---|---|
| App | wherever you unzipped it | `mapulse.exe`, `mapulse-sensord.exe` |
| Settings | `%APPDATA%\Mapulse\config.toml` | Everything you set, human-editable |
| Updates | `%APPDATA%\Mapulse\update.toml` | Last check time, auto on/off, skipped version |
| UPS log | `%APPDATA%\Mapulse\ups-log.csv` | One row a minute while a UPS is found |
| Sensor service | `C:\Program Files\Mapulse\` | Service copy of the helper (only after sensor setup) |
| Extensions | `%APPDATA%\Mapulse\extensions\<id>\` | Only the extensions you install |
| Screensaver | `%APPDATA%\Mapulse\mapulse.scr` | Only while *Use as Windows screensaver* is on |
| Linux | `~/.config/mapulse/config.toml`, `~/.config/systemd/user/mapulse-saver.service` | Settings; the idle-screen service (only after `--install-screensaver`) |

---

## For developers

Rust (edition 2024): **egui** for widgets, drawn by Mapulse's own CPU rasterizer into a GDI DIB, **winit** window,
**Win32** tray, PDH, NVML and HID. The sensor helper in `sensord/` is C# on **LibreHardwareMonitorLib**, compiled with
Native AOT into one self-contained exe, so users need no .NET.

```text
src/                 the app (window, tiles, settings, sensors, UPS, updater)
src/sensors/         PDH, NVML, HWiNFO, sensor-service client
src/ups/             Megatec over USB HID, NUT client, CSV log
src/update.rs        update check and self-update
sensord/             C# helper hosting LibreHardwareMonitorLib (service, setup, child modes)
assets/              icon, logo, manifest
docs/                screenshots, full feature reference, release notes
.github/workflows/   CI (fmt, clippy, test) and Release
```

```powershell
.\build.ps1             # dist\mapulse.exe + dist\mapulse-sensord.exe
.\build.ps1 -NoHelper   # just the Rust app
cargo run --release
```

Needs Rust stable (MSVC). The helper also needs the .NET 8+ SDK and the MSVC C++ build tools. CI runs `cargo fmt`,
`cargo clippy -D warnings` and `cargo test` on every push. **Releasing:** bump `version` in `Cargo.toml` and push to
`main`; see [docs/RELEASING.md](docs/RELEASING.md).

The complete feature list, every setting, debug switches and the architecture are in [docs/REFERENCE.md](docs/REFERENCE.md).

## License

Mapulse is not open source. You may use the official build; you may not redistribute or sell it. See `LICENSE`.
Third-party notices (LibreHardwareMonitorLib, Rust crates, PawnIO, NVML) are in `THIRD_PARTY.md`.
