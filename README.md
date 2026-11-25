# Mapulse

A tiny, efficient hardware monitor for Windows: a lighter alternative to Wallpaper Engine's system-info widgets.
White-on-black, (semi-)transparent, made of tiles you can move and resize, with animated fans. It lives in the tray and
**does no work at all while it's hidden or minimized**.

![Mapulse](assets/mapulse-256.png)

## Features (v0.1)

- **Tiles**: CPU, GPU, Memory, Network, Disks, Fans, Temperatures, Single sensor (ring, graph or number), Sensor list, Clock, System.
  Move them, resize them, add or remove them, rename them, and choose which sensors they show. The layout snaps to a grid.
- **Every sensor available** from the active sources (see below), all browsable in *Settings → All sensors* ("+ tile" on any of them).
- **Look**: white on black, vivid status colors (cold → good → warm → hot → critical, thresholds configurable),
  ring gauges, per-thread load bars, gradient sparklines, and fans whose spin speed follows their RPM.
- **Window**: normal app window, or borderless (drag anywhere, resize from the edges), window/tile background opacity
  from 0 (fully transparent) to 1, always-on-top, "pin to desktop" (stays below other windows), click-through lock,
  optional taskbar entry, UI scale.
- **Tray**: left-click toggles the window. The menu has Show/hide, Edit layout, Settings, Always on top, Click-through, and Quit.
  The close button hides to the tray (configurable). Optional *start hidden* and *start with Windows*.
- **Persistence**: everything is saved to `%APPDATA%\Mapulse\config.toml` (human-editable).

## Run

```powershell
.\build.ps1          # builds dist\mapulse.exe + dist\mapulse-sensord.exe
.\dist\mapulse.exe   # or: mapulse.exe --tray   (start hidden in the tray)
```

Requirements to build: Rust (stable, MSVC) and .NET SDK 8+ (only for the optional sensor helper).
`.\build.ps1 -NoHelper` builds just the Rust app.

Usage:
- **Right-click** anywhere for the menu: edit layout, settings, on-top, borderless, background opacity, hide, quit.
- **Edit layout**: drag a tile to move it, drag its bottom-right corner to resize, use ⚙ (or double-click) to configure it,
  and ✖ to remove it. "➕ Add tile" is in the bottom toolbar.
- Scroll the mouse wheel over Temperatures or List tiles to page through long lists.

## Sensor sources

| Source | What it gives | Cost | Needs |
|---|---|---|---|
| Windows counters (PDH, one query) | CPU total and per-thread load, effective clock, RAM and commit, per-disk read/write/active, volume space, network up/down, ACPI thermal zones, generic GPU 3D load and VRAM (AMD/Intel) | ~0.1 ms per tick | nothing |
| NVIDIA NVML (`nvml.dll`, loaded dynamically) | GPU temp, load, memory controller, VRAM, clocks, power and limit, fan duty and RPM, encoder/decoder | very low | NVIDIA driver |
| HWiNFO shared memory (auto-detected) | everything HWiNFO sees (CPU/board/drive temps, fans, voltages, …) | near zero (memcpy) | HWiNFO running with *Shared Memory Support* on |
| `mapulse-sensord.exe` (LibreHardwareMonitorLib 0.9.6) | CPU package/core temps and power, Super I/O board temps, fans and voltages, SMART drive temps, AIO/PSU controllers, AMD/Intel GPU sensors | ~1–10 ms per tick inside the helper | admin rights + the **PawnIO** driver for CPU/board sensors |

When HWiNFO's shared memory is available it is used instead of NVML and the helper (no duplicates, cheapest path), and
Mapulse switches automatically when HWiNFO starts or stops.

**Admin sensors** (Settings → Sensor sources):
- *Off*: never start the helper.
- *Only if already admin* (default): start it only if Mapulse itself runs elevated, so there's never a prompt.
- *Ask for admin*: start the helper with a UAC prompt. Only the helper runs elevated; the UI stays a normal-user process.

LibreHardwareMonitor 0.9.6 reads CPU MSRs and Super I/O chips through the signed **PawnIO** driver, which has to be
installed once (installer: https://pawnio.eu). Without PawnIO the helper still runs, but CPU and
motherboard temperatures stay empty. Mapulse shows this in the tile tooltip and in Settings.

## Architecture

```
src/
  main.rs            entry, single instance, window options
  app.rs             visibility state machine, tile canvas, edit mode, settings + tile editor
  tiles.rs           painting of each tile kind (painter only, no layout widgets)
  widgets.rs         ring gauge, bars, gradient sparkline, animated fan
  theme.rs           palette, status gradients, value formatting, fonts (Segoe UI + Bahnschrift)
  layout.rs          Tile model (grid cells), default layout
  config.rs          TOML settings in %APPDATA%\Mapulse
  tray.rs            tray icon + menu (tray-icon/muda)
  win.rs             Win32 helpers: show/hide, registry, elevation, autostart, working-set trim
  sensors/
    mod.rs           Store (values + 120-sample history), Batch, Roles, sampler thread
    native.rs        PDH + GlobalMemoryStatusEx + GetDiskFreeSpaceEx
    nvml.rs          NVIDIA
    hwinfo.rs        HWiNFO SM2 reader
    lhm.rs           helper process client (named pipe)
    sysinfo.rs       static info (CPU name, GPU names via DXGI, OS)
sensord/             C# helper hosting LibreHardwareMonitorLib
```

Why it's cheap:
- **Event-driven, not a game loop.** egui/eframe only repaints when the sampler publishes new data (default 1×/s)
  or while a fan is actually spinning (capped at the configured animation fps, 30 by default, 0 = off).
- **Hidden = zero.** The sampler thread blocks on a condvar whenever the window is hidden, minimized or tray-only.
  No sensor reads, no frames, no timers. The helper process is blocked in `ReadFile` because it only works on request.
  On hide Mapulse also trims its working set so the RAM goes back to Windows.
- **One PDH query** refreshes every Windows counter in a single call, with English counter names, so it works on any
  Windows language.
- **Allocation-free polling**: backends write into a reused batch, and that batch is merged into the store under a short lock.
- **Roles** (`cpu.temp`, `gpu.load`, …) decouple tiles from sources, so the same layout works on Intel/AMD/NVIDIA,
  and with or without HWiNFO or the helper.
- GUI: eframe/egui with the **glow** (OpenGL) backend. Of the egui backends it is the only one with reliable
  per-pixel transparency on Windows, it starts fast, and it pairs naturally with on-demand repaint.
  The trade-off is RAM: the GPU vendor's OpenGL driver lives in-process (on NVIDIA that's ~60–100 MB of the total).

## Debug switches (environment variables)

- `MAPULSE_SNAPSHOT=<file>`: dump one rendered frame (raw RGBA with a "W H" header line) ~4 s after showing.
- `MAPULSE_DUMP=<file>`: write all sources and sensors as text once.
- `MAPULSE_HELPER_NO_ELEVATE=1`: start the helper without UAC (only for protocol testing; it gets no driver data).
- `MAPULSE_DEBUG_SPIN=1`: animate every fan, to measure animation cost.
