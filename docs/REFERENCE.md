# Mapulse: full reference

Everything Mapulse does, every setting and the internals. The short version is the [README](../README.md).

A tiny, efficient hardware monitor for Windows: a lighter alternative to Wallpaper Engine's system-info widgets.
White-on-black, (semi-)transparent, made of tiles you can move and resize, with animated fans. It lives in the tray and
**does no work at all while it's hidden or minimized**.

![Mapulse](../assets/mapulse-256.png)

## Features (v0.8)

- **Tiles**: CPU, GPU, Memory, Network, Disks, Fans, Temperatures, Single sensor (ring, graph or number), Sensor list, Clock, System, plus the denser *CPU detail*, *GPU detail* and *Power* tiles used by the Overclocker preset.
  Move them, resize them, add or remove them, rename them, and choose which sensors they show. The layout snaps to a grid.
- **Every sensor available** from the active sources (see below), all browsable in *Settings → All sensors* ("+ tile" on any of them).
- **Look**: white on black, vivid status colors (cold → good → warm → hot → critical, thresholds configurable),
  ring gauges, per-thread load bars, gradient sparklines.
- **Smooth**: bars, rings and numbers glide to each new reading (ease-out, 350 ms by default, *Settings → Behavior*)
  instead of jumping. Frames are only drawn while a glide is in flight.
- **Fans spin at their real speed**, slowed down 30× so you can see it, and strictly proportional:
  600 rpm → 1 turn every 3 s, 1200 rpm → 1 every 1.5 s, 1800 rpm → 1 per second. 0 rpm = standing still. Speed changes
  spin up and down smoothly. Duty-only fans (no tachometer) treat 100 % as 2000 rpm. Above ~3500 rpm (at 30 fps) the
  icon is capped so it never appears to spin backwards.
- **Fans & pumps** (*Settings → Fans & pumps*, or "Fan names, roles & pumps…" in a Fans tile's editor): rename any
  fan, give it a role (CPU fan, case fan, GPU fan, pump, radiator fan, custom), pick its icon (fan, pump impeller,
  radiator), hide it, choose which Fans tiles show it, and choose the fan shown in the CPU tile. Saved under `[fans]`
  in `config.toml`. Many fans switch the Fans tile to a compact two-column list.
- **Water pumps** are detected by header name (`PUMP`, `AIO_PUMP`, `W_PUMP`, "Pump Fan", …) and on AIO / loop
  controllers that LibreHardwareMonitor supports (NZXT Kraken, Corsair Hydro/iCUE, Aqua Computer D5 Next, …; their
  other fans become radiator fans). A header that runs at a steady 1500–5000 rpm is *suggested* as a pump with a
  one-click "Mark as pump"; any fan can be marked by hand. Pumps get an animated impeller with coolant flow (speed ∝ rpm),
  a cyan colour while running, and turn red "STOPPED" at 0 rpm. The pump also shows in the CPU tile.
- **Alert highlighting** (*Settings → Alerts*, off by default): calm tiles fade into the background
  (configurable opacity), and a tile whose readings are out of range or unstable comes forward: more opaque, tinted
  and glowing in its status colour, pulsing while critical. Fades are smooth. Triggers, each with an adjustable
  threshold: temperature warm → hot (the colour thresholds), a temperature climbing fast (default 8 °C in 5 s), CPU /
  GPU load, memory use, fan rpm high, pump low, **pump stopped** or a CPU fan that stopped (always critical), and
  volumes low on free space. GPU hotspot is judged 12 °C more leniently than the edge temperature.
- **OLED burn-in protection** (*Settings → Burn-in*, off by default):
  - **pixel shift**: the whole layout moves along a small 8-point orbit (3 px, every 60 s);
  - **idle dimming** to 45 % after 2 min without mouse or keyboard over the window;
  - tile titles and row labels **fade out** after 5 min idle (values stay);
  - **pure black** window and tile backgrounds with no tile borders, so unused pixels are fully off.

  Moving the mouse over the window wakes everything up. All times and levels can be changed.
- **Presets** – six ready-made setups, each with its own layout, window style, modes and update rate:
  *Dashboard* (everything, normal window), *Minimal widget* (small transparent strip, CPU / GPU / memory, 2 s
  updates), *Gamer overlay* (narrow, always on top, alert highlighting), *OLED desktop* (pinned to the desktop,
  pure black, burn-in protection), *Fans & cooling* (big fan and temperature tiles, alerts) and *Overclocker*
  (compact and dense: CPU / GPU / RAM load, clocks, Vcore, per-part power and a labelled total *estimate*,
  voltages, temps, GPU power vs limit and the active clock limiters). Pick one on first run
  (a picker with previews), in *Settings → Presets* or from the tray menu (*Preset*). Your own setup is kept as
  *Custom* and can be restored, and the last switch can be undone. Presets keep personal settings (UI scale, fan
  names, sensor sources, thresholds, hotkey). Changing anything after picking a preset makes it your Custom setup.
- **Settings** open in their own normal window (900×640 by default, resizable, remembers its position and size),
  separate from the monitor window, with a sidebar (Presets, Appearance, Layout, Sensors, Fans & pumps, Alerts,
  Burn-in, Behavior, About), search, grouped cards, switches and labelled sliders. The window, its egui context,
  fonts and pixel buffer only exist while it is open; opening it again (tray, right-click menu) brings it to the front.
  On first run it opens on Presets with a welcome note.
- **Tile layouts** (*Settings → Layout*): built-in Default / Compact / Strip layouts and your own named layouts
  (save, apply, delete). *Copy layout* puts the layout on the clipboard as text; *Paste layout* loads one.
- **Editing comfort** (v0.6):
  - Undo / redo for every layout change (`Ctrl+Z` / `Ctrl+Y`, also an *Undo* button in the edit bar and the
    right-click menu); removing a tile asks first ("Don't ask again" available, re-enable in *Behavior*) and shows
    an undo toast afterwards.
  - Edit-mode keyboard: click selects a tile, arrows move it, `Shift`+arrows resize, `Del` removes, `Ctrl+D`
    duplicates, `Enter` opens the tile editor, `Esc` deselects / leaves edit mode. `Ctrl+E` toggles edit mode,
    `Ctrl+,` opens Settings. Double-click any tile to configure it; *Duplicate* in the right-click menu and editor.
  - Settings: a reset arrow next to every slider that is off its default, in-place "Sure?" confirmation for
    deleting a saved layout, resetting the layout, removing the sensor service and resetting all settings,
    "All changes saved" status in the sidebar, `Ctrl+F` search, tooltips, and a shortcut list on *About*.
  - An empty layout shows *Add tile / Default layout / Presets* instead of a blank window.
- **Tiles polish** (v0.6): fans are laid out in a balanced grid (4 = 2×2, 5 = 3+2, never one lone fan on the last
  row) with a clear gap between rows; CPU / GPU rows size their label column from the longest label (shrinking the
  ring before truncating) and draw fan icons right after their label; disk shows READ / WRITE / BUSY as three even
  columns, network DOWN / UP the same way.
- **Leaner visible frames** (v0.7): system fonts are mapped (shared, not copied into the heap), glyph sizes are
  snapped and drawn without subpixel variants so the font atlas stays small, a spinning fan only requests as many
  frames as its blades need, and a sampler tick no longer forces a second paint. Hidden or minimized still means
  zero work.
- **Per-tile background**: a tile can have its own background opacity (tile editor → Background → own).
- **Global hotkey**: `Ctrl+Alt+M` shows / hides Mapulse from anywhere (*Settings → Behavior*, any
  Ctrl/Alt/Shift/Win + letter, digit, F-key or Space; empty = off). It is handled in the message loop, so it costs
  nothing while hidden.
- **Min / max**: the Single sensor tile shows min / max (tooltip, and in Number style on the tile), *Settings → All
  sensors* lists them, and right-click → *Reset min / max* starts them over.
- **Tray tooltip** shows CPU / GPU load and temperature and RAM use while the window is visible (hidden = sensors
  paused, the tooltip says so).
- **Monitor safety**: if the saved window position is no longer on any monitor (a screen was unplugged), Windows
  places the window instead of opening it off-screen.
- **Window**: normal app window, or borderless (drag anywhere, resize from the edges), window and tile background opacity
  from 0 (fully transparent) to 1, and a separate tile border opacity, always-on-top, "pin to desktop" (stays below other windows), click-through lock,
  optional taskbar entry, UI scale.
- **Tray**: left-click toggles the window. The menu has Show/hide, Edit layout, Settings, Always on top, Click-through, and Quit.
  The close button hides to the tray (configurable). Optional *start hidden* and *start with Windows*.
- **Persistence**: everything is saved to `%APPDATA%\Mapulse\config.toml` (human-editable).

## UPS monitoring (v0.8)

A separate **UPS** preset and *Settings → UPS* page. Primary target is the Systeme Electric Smart-Save SMT
(SMTSE1500T, 1500 VA / 1200 W, 24 V battery, USB HID VID 0x0001 / PID 0x0000, product `MEC0003`).

- **No driver needed**: Megatec/Voltronic `Q1` commands are carried in USB string descriptors
  (`HidD_GetIndexedString`, 102-byte buffer, handle opened with no access rights and full sharing), the same way
  Systeme's upsSmartView does it. Parachute / ViewPower and other UPS software are left alone.
- **Readings**: input / output voltage, last input glitch voltage, load %, frequency, battery voltage, UPS temperature,
  status bits (on battery, battery low, AVR, fault, test running, shutdown pending, beeper), battery % (`BL`, index
  0xf3, verified on the real unit: `BL100`), ratings (`F`) and firmware (`I`).
- **Estimates, labelled as such**: load in W (% x rated W) *and* VA (% x rated VA), because the UPS doesn't say which
  one its % means; the rated-current basis (% x output V x 5.2 A) is shown too. A load-basis choice and a calibration
  factor (wall-meter W / estimated W) live in Settings. Battery % falls back to a lead-acid voltage curve when the UPS
  doesn't report it; runtime comes from battery Wh (default 2 x 12 V 9 Ah = 216 Wh), charge and load.
- **Alerts**: on battery, battery low, fault, shutdown pending, UPS temperature and load thresholds.
- **Controls, confirmed only**: beeper on/off (reads bit 0, sends the toggle only if it differs, reads it back) and
  the 10-second battery test (refused on battery; the test bit is followed to a pass / fail / no-result outcome).
  **Safety is structural**: every index Mapulse can touch is a variant of a closed enum (`ups::megatec::Cmd`: 0x03,
  0x0c, 0x0d, 0xf3, 0x07, 0x04) and no function accepts a raw index. Shutdown, cancel and deep-test commands can't
  be expressed. Index 0xf4 answered with an empty reply on the real unit, so it isn't used.
- **CSV log** (`%APPDATA%\Mapulse\ups-log.csv`): one row per minute with an optional room-temperature sensor, plus
  event markers ("fan swapped", "filter added"). *Load log and compare* shows UPS temperature over room temperature
  per 10 % load bin, before vs after a marker.
- **Efficiency**: its own small thread. While a UPS tile (or the UPS page) is visible it reads every 3 s (Q1 + BL).
  While hidden, with *Keep logging while hidden* on (the default) and a UPS present, it does one Q1 read per minute
  and draws nothing. With no UPS found, or logging off, a hidden Mapulse does no UPS work at all.
- **Other UPS brands**: a read-only **NUT client** (`LIST VAR` over TCP 3493; no `INSTCMD` / `SET`) covers anything
  NUT supports, including APC and SNMP units through their NUT drivers. Native SNMP (UPS-MIB, RFC 1628) and APC
  HID power-device sources are planned as more `ups::Source` implementations.
- **Fan**: the SMTSE1500T has **one fan** (rear) plus an **unused spare fan connector** (front). Neither is visible
  over USB: no Megatec command reads or sets fan speed, and the fan is 2-wire with no tachometer. One observation:
  the fan measured 17 V at medium speed while the empty connector measured 25 V, so the UPS already varies the fan
  voltage itself in hardware. Mapulse doesn't control it; the temperature log is how you can judge a fan swap.

## Run

```powershell
.\build.ps1          # builds dist\mapulse.exe + dist\mapulse-sensord.exe
.\dist\mapulse.exe   # or: mapulse.exe --tray   (start hidden in the tray)
```

Requirements to build: Rust (stable, MSVC), and for the sensor helper the .NET SDK 8+ plus the MSVC C++ build tools
(the helper is compiled with Native AOT into one self-contained exe, so **users need no .NET runtime**).
`.\build.ps1 -NoHelper` builds just the Rust app.

Usage:
- **Right-click** anywhere for the menu: edit layout, settings, on-top, borderless, background opacity, hide, quit.
- **Edit layout**: drag a tile to move it, drag its bottom-right corner to resize, use the pencil button (or double-click)
  to configure it, and × to remove it. *Add tile*, *Reset layout* and the grid size (cols × rows) are in the bottom toolbar.
- Scroll the mouse wheel over Temperatures or List tiles to page through long lists.

## Screensaver and Linux (v0.10)

`src/saver/` is the stats screen shared by the Linux app and both screensavers: a winit window, the CPU renderer and
softbuffer (GDI on Windows, shared memory on Wayland / X11). Everything of the window (pixels, glyph atlas, compositor
buffers) is created when it shows and dropped when it hides; the sensor sampler runs only while it shows. By default the
stats screen is a still picture redrawn once per sample (`[saver] animate = false`: no fan spin or easing).

Windows, `mapulse.scr` (the same program): `/s` full screen on the primary monitor (others go black), `/p <hwnd>` the
preview in Screen Saver Settings, `/c` opens Settings. Installing writes only `SCRNSAVE.EXE`, `ScreenSaveActive` and
`ScreenSaveTimeOut` under `HKCU\Control Panel\Desktop`; the previous values are kept in `HKCU\Software\Mapulse\ScreenSaverBefore`
and restored on removal (`src/scr.rs`). String resource 1 (`assets/app.rc`) is the name the Screen Saver Settings list
shows. That dialog lists only `.scr` files in the Windows / System32 / SysWOW64 folders plus the selected one, so a
per-user install is listed once it is selected.

GNOME lock screen: `extras/gnome-shell/mapulse-lock@ma.cyou` (GNOME 45+), active only in the `unlock-dialog` session
mode, reading `/proc` and `/sys` every 3 s while locked.

Linux (`src/linux/`, `src/sensors/linux.rs`): `mapulse` (window), `--screensaver` (idle stats screen; idle comes from
GNOME Mutter's IdleMonitor over D-Bus, `ext-idle-notify-v1`, or X11 MIT-SCREEN-SAVER), `--preview`, `--sensors`,
`--render FILE.png [WxH] [SCALE]`, `--install-screensaver` / `--remove-screensaver` (systemd user unit), `--version`.
Release builds: `cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.28` (and aarch64).

```toml
[saver]
idle_s = 300        # seconds without input
tiles = []          # empty = the window's tiles
refresh_ms = 2000
enabled = true
animate = false

[linux]
services = []       # systemd units; empty = well-known ones that exist
[[linux.smart]]     # SMART temperature via `sudo -n smartctl` (needs a sudoers rule);
                    # USB disks are skipped unless allow_usb = true: the IDENTIFY smartctl
                    # sends can knock a USB bridge off the bus
dev = "/dev/disk/by-id/..."
name = "data"
type = "sat"
```

## Sensor sources

| Source | What it gives | Cost | Needs |
|---|---|---|---|
| Windows counters (PDH, one query) | CPU total and per-thread load, effective clock, RAM and commit, per-disk read/write/active, volume space, network up/down, ACPI thermal zones, generic GPU 3D load and VRAM (AMD/Intel) | ~0.1 ms per tick | nothing |
| NVIDIA NVML (`nvml.dll`, loaded dynamically) | GPU temp, load, memory controller, VRAM, clocks, power and limit, fan duty and RPM, encoder/decoder | very low | NVIDIA driver |
| HWiNFO shared memory (auto-detected) | everything HWiNFO sees (CPU/board/drive temps, fans, voltages, …) | near zero (memcpy) | HWiNFO running with *Shared Memory Support* on |
| Driver sensors: `mapulse-sensord.exe` (LibreHardwareMonitorLib 0.9.6) | CPU package/core temps, clocks and power, Super I/O board temps, all fans and voltages, DIMM temps, SMART drive temps, AIO/PSU controllers, AMD/Intel GPU sensors | ~20 ms per tick inside the service | the **PawnIO** driver + the Mapulse Sensor Service (set up automatically, see below) |

When HWiNFO's shared memory is available it is used instead of NVML and the driver sensors (no duplicates, cheapest
path), and Mapulse switches automatically when HWiNFO starts or stops. HWiNFO is never required.

### Driver sensors: one-time setup, then no prompts

CPU and motherboard sensors need kernel access. Mapulse handles it like this:

1. The first time they're needed (no HWiNFO, service not installed), Mapulse shows **one** UAC prompt and runs
   `mapulse-sensord.exe --setup`, which
   - installs **PawnIO** (the signed driver LibreHardwareMonitor uses) if it's missing. PawnIO is freeware without a
     redistribution licence, so it is not bundled: the official installer is downloaded from
     `github.com/namazso/PawnIO.Setup` (v2.2.0), its SHA-256 is verified, and it's run with `-install -silent`.
     A `PawnIO_setup.exe` placed next to `mapulse.exe` is used instead if its hash matches (offline installs).
   - copies the helper to `%ProgramFiles%\Mapulse` (admin-only folder) and registers the **Mapulse Sensor Service**:
     demand-start, LocalSystem, interactive users may *start* it (not stop or reconfigure it).
2. From then on Mapulse just starts the service (no prompt) and talks to it over `\\.\pipe\mapulse-sensord`
   (local only; the client checks the pipe really belongs to the service). The service does nothing between requests
   and **stops itself 15 s after Mapulse disconnects**.
3. If the prompt is cancelled, Mapulse won't ask again on its own; *Settings → Sensor sources → Set up sensors* runs it.
   That page also has *Repair / update* and *Remove sensor service* (PawnIO stays installed, like any driver other tools
   may share; remove it from Windows Settings → Apps if you want).
4. When a newer Mapulse ships a newer helper, the old service reports its protocol version and Mapulse offers the update
   (same single prompt).

If Mapulse itself runs elevated it uses the helper directly as a child process, without the service.
Running the driver access in a small SYSTEM service and exposing only read-only readings is what the PawnIO author
recommends instead of giving normal users access to the driver.

## Architecture

```
src/
  main.rs            entry, single instance, window options
  app/settings.rs    Settings window content (sidebar pages, preset cards, styled switches); the shell owns
                     its native window, egui context and renderer while it is open
  looks.rs           the ready-made presets, Custom snapshot, apply / match
  app/edit.rs        layout undo / redo, undo toast, remove confirmation, duplicate / nudge, edit-mode keys
  app.rs             visibility state machine, tile canvas, edit mode, OLED / alert effects, settings + tile editor
  alerts.rs          per-tile alert level and colour (alert highlighting)
  ups/               UPS thread + Source trait; megatec.rs (allowlisted Q1 over HID strings), hid.rs,
                     nut.rs (read-only NUT client), log.rs (CSV, markers, before/after); tiles/ups.rs
  tiles.rs           painting of each tile kind (painter only, no layout widgets)
  tiles/oc.rs        Overclocker tiles: CPU detail, GPU detail, Power estimate
  shell.rs           window + event loop (winit), egui input/output, frame scheduling, GDI DIB present
  render.rs          CPU rasterizer for egui meshes with damage tracking
  fans.rs            fan/pump roles, names, icons, pump detection
  widgets.rs         ring gauge, bars, gradient sparkline, animated fan / pump / radiator
  theme.rs           palette, status gradients, value formatting, fonts (Segoe UI + Bahnschrift)
  layout.rs          Tile model (grid cells), default and built-in layouts
  config.rs          TOML settings in %APPDATA%\Mapulse
  tray.rs            tray icon + menu (tray-icon/muda)
  win.rs             Win32 helpers: show/hide, hotkey, monitors, registry, elevation, autostart, working-set trim
  sensors/
    mod.rs           Store (values + 120-sample history), Batch, Roles, sampler thread
    native.rs        PDH + GlobalMemoryStatusEx + GetDiskFreeSpaceEx
    nvml.rs          NVIDIA
    hwinfo.rs        HWiNFO SM2 reader
    lhm.rs           driver-sensor client: service start, pipe, one-time elevated setup
    sim.rs           simulated pump sensors (testing)
    sysinfo.rs       static info (CPU name, GPU names via DXGI, OS)
sensord/             C# helper hosting LibreHardwareMonitorLib (service / setup / child modes, Native AOT)
```

Why it's cheap:
- **Event-driven, not a game loop.** Mapulse only repaints when the sampler publishes new data (default 1×/s),
  during the short glide after each sample, or while a fan is actually spinning (capped at the configured animation
  fps, 30 by default, 0 = off).
- **Hidden = zero.** The sampler thread blocks on a condvar whenever the window is hidden, minimized or tray-only.
  No sensor reads, no frames, no timers. The sensor service is blocked in `ReadFile` because it only works on request.
  On hide Mapulse also trims its working set so the RAM goes back to Windows.
- **One PDH query** refreshes every Windows counter in a single call, with English counter names, so it works on any
  Windows language.
- **Allocation-free polling**: backends write into a reused batch, and that batch is merged into the store under a short lock.
- **Roles** (`cpu.temp`, `gpu.load`, …) decouple tiles from sources, so the same layout works on Intel/AMD/NVIDIA,
  and with or without HWiNFO or the helper.
- **No GPU driver in the process.** egui's meshes are rasterized on the CPU into a GDI DIB section and blitted
  (premultiplied alpha, gamma-space blending like egui_glow, so it looks the same). Using OpenGL pulled the vendor's
  driver into the process: ~110 MB private / ~115 MB working set on NVIDIA. The software path started at ~8 MB working set; v0.9 uses about 9 MB while visible and 4.5 MB in the tray (measured on the developer's PC).
  Per-pixel transparency still works: DWM honours the DIB's alpha because the window has blur-behind enabled.
- **Damage tracking.** Every mesh is hashed in chunks of 24 triangles; only screen areas whose chunks changed are
  cleared, re-rasterized and blitted. A spinning fan redraws a few thousand pixels, not the window.
- After the sensor backends start (NVML's init touches ~20 MB once), the working set is trimmed once.
- The sensor service (from this version on) also trims its working set once, after LibreHardwareMonitor's hardware
  detection. An already installed service keeps working; the new build is installed the next time setup runs
  (*Repair / update sensor service*). Mapulse does not force a UAC prompt for it.

Measured on the dev PC (i7-9700KF, RTX 5070 Ti, Windows 11, 760×500 window, 3 spinning fans, 1 s refresh, 30 fps):

| | v0.2 (OpenGL) | v0.3 (software) |
|---|---|---|
| Working set, visible | 115 MB | 11–13 MB |
| Private working set (Task Manager "Memory"), visible | 77 MB | 8 MB |
| Private bytes | 110 MB | 38 MB (mostly NVML, not resident) |
| CPU, visible | 3–4.9 % of one core | 4.6–4.8 % of one core (≈0.6 % of the CPU) |
| CPU / RAM, minimized or tray | 0 % / 0.5 MB pws | 0 % / 0.6–1.5 MB pws |
v0.9, measured on the same PC: about **9 MB** working set while visible (8.8 MB on the UPS preset), **4.5 MB** in the tray, and about **0.4 % of one CPU thread** while visible (0 % while hidden).

## Debug switches (environment variables)

- `MAPULSE_SNAPSHOT=<file>`: dump one rendered frame (raw RGBA with a "W H" header line) ~4 s after showing.
- `MAPULSE_DUMP=<file>`: write all sources and sensors as text once.
- `MAPULSE_NO_SETUP=1`: never show the automatic sensor-setup prompt.
- `MAPULSE_DEBUG_SPIN=1`: animate every fan, to measure animation cost.
- `MAPULSE_SIM_PUMP=1`: add simulated pump sensors (developer only); `=stopped` simulates a failed pump.
- `MAPULSE_EDIT=1`: start in layout edit mode (screenshots).
- `MAPULSE_SNAPSHOT_DELAY=<s>`: seconds before the snapshot (default 4).
- `MAPULSE_OPEN_SETTINGS=1|<page>`: open Settings (at a page: `presets`, `appearance`, `layout`, `sensors`, `fans`,
  `alerts`, `burnin`, `behavior`, `about`).
- `MAPULSE_LOOK=<id>`: start with a preset (`dashboard`, `widget`, `gamer`, `oled`, `cooling`), nothing is saved.
- `MAPULSE_PICKER=1`: open Settings with the first-run welcome note.
- `MAPULSE_SNAPSHOT_SETTINGS=<file>`: dump the Settings window once (same format and delay as `MAPULSE_SNAPSHOT`).
- `MAPULSE_SIZE=WxH`, `MAPULSE_BORDERLESS=1`: window size / borderless for this run (nothing is saved).
- `MAPULSE_CONFIG=<file>`: use another config file.
- `MAPULSE_IDLE=<s>`: start as if the user had been idle this long (OLED dimming screenshots).
- `MAPULSE_PROFILE=<file>` (+ `MAPULSE_PROFILE_ALL=1`): log startup memory and per-frame ui/tessellate/raster/blit times.
