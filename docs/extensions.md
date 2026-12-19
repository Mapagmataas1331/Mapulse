# Extensions

An extension is a separate program that Mapulse starts while the extension is
turned on. It talks to Mapulse over its **stdin / stdout**: one message per
line, UTF-8, fields separated by a tab. Fields never contain tabs or newlines
(replace them with spaces). Unknown messages are ignored on both sides, so
either side can add messages later. Protocol version 2 is backwards-compatible
with version 1 extensions.

Official extensions live in this repository (`extensions/<name>`, workspace
members) and are released with the app.

## Lifetime and cost

- Mapulse starts the program with its folder as the working directory, no
  console window, stdin and stdout piped, stderr discarded.
- `visible 0` means the Mapulse window is hidden: stop polling and only wait
  for messages (or your own hotkey). `visible 1`: poll again.
- When stdin reaches end-of-file, exit. Mapulse closes stdin (and then kills
  the process) when the extension is turned off, updated, uninstalled, or when
  Mapulse exits or crashes.
- A process that exits on its own is started again after 15 seconds.

## Mapulse to extension

| Message | Meaning |
|---|---|
| `hello\t2` | protocol version (backwards-compatible with version 1) |
| `set\t<key>\t<value>` | a saved setting, sent at start and whenever the user changes it |
| `visible\t0` / `visible\t1` | the window was hidden / shown |
| `ready` | start-up settings are all sent: declare fields and send a first view |
| `action\t<id>` | a tile button or an action field was clicked |
| `select\t<id>\t<index>\t<value>` | an inline tile selector was clicked; `index` is the 0-based new option index and `value` is its value |
| `reading\t<sensor_id>\t<value>\t<unit>` | a subscribed core sensor reading, pushed on each sample tick |

## Extension to Mapulse

| Message | Meaning |
|---|---|
| `hello\t<ver>\t<name>\t<version>` | first line (`ver` is `1` or `2`) |
| `fields` | forget all declared settings fields |
| `field\t<key>\t<type>\t<label>\t<value>\t<options>\t<help>` | a settings field (replaces one with the same key) |
| `val\t<key>\t<name>\t<unit>\t<number>` | a reading |
| `begin` ... `end` | a tile view; replaces the previous view on `end` |
| `toast\t<text>` | a short message shown in Mapulse |
| `alert\t<level>\t<title>\t<message>` | raise or clear a tile alert (`info`, `warn`, `crit` or `clear`) |
| `sub\t<pattern>` | subscribe to core Mapulse sensor readings (exact id, `@role.key`, or glob with `*` / `?`) |
| `unsub\t<pattern>` | remove a sensor subscription (`unsub\t*` or empty clears all) |

Field types: `text`, `choice` (options `value=Label|value=Label`), `bool`
(`1` / `0`), `action` (a button in Settings; clicking sends
`action\t<key>`). Values of text, choice and bool fields are saved in
Mapulse's config under `[extensions.<id>.settings]` and sent back with `set`.
The extension never stores secrets in that file.

Reading units: `bps` (bytes per second), `s` (seconds), `pct`, `bytes`, or
any other text shown as the unit. Readings appear in the sensor list as
`ext.<id>.<key>` and can be used in Sensor and List tiles.

### Tile view (`begin` ... `end`)

| Message | Shown as |
|---|---|
| `head\t<tone>\t<text>` | status line with a dot; tone `ok`, `warn`, `bad` or `idle` |
| `line\t<text>\t<dim text>` | a line; a line that starts with a digit and has no dim text is drawn large |
| `ring\t<label>\t<frac>\t<value>\t<tone>` | compact radial gauge (`frac` in `0.0..=1.0`); empty `value` displays percentage |
| `bar\t<label>\t<frac>\t<value>\t<tone>` | horizontal progress bar (`frac` in `0.0..=1.0`) with optional label and value |
| `graph\t<key>\t<key>...` | readings plotted together |
| `row\t<label>\t<value>\t<hint>` | two rows per line; hint `down` / `up` colours the label |
| `select\t<id>\t<selected>\t<opt1>|<opt2>|...` | inline clickable selector pill; options use `Label` or `value=Label`, `selected` is 0-based |
| `button\t<id>\t<label>\t<style>` | a button row at the bottom; style `primary`, `danger`, `normal` or `off` (not clickable) |

Colour tones for `bar` and `ring`: `ok`, `warn`, `hot`, `bad`/`crit`,
`idle`, `accent`, `cool`, `cold`, `down`, `up`, or a `#RRGGBB` hex colour
(empty defaults to the accent colour).

Tile buttons and inline selectors stay clickable while the window is
click-through.

### Alerts

Send `alert\t<level>\t<title>\t<message>` outside `begin` ... `end`:

```text
alert	warn	High coolant temp	44 C
alert	crit	Pump stopped	0 RPM
alert	clear
```

- `warn` and `crit` highlight the tile using Mapulse's alert-opacity and glow
  styling, show a tinted alert strip inside the tile, and emit an alert event
  for Mapulse's notification system.
- `info` shows an informational strip without triggering warning/critical glow.
- Repeating the exact same alert does not re-fire notification events until the
  alert changes or is cleared with `alert\tclear`.

### Core sensor subscriptions

Bridge and exporter extensions (such as in-game OSDs, USB mini-displays, or
Home Assistant / MQTT / Prometheus exporters) can subscribe to Mapulse's live
hardware sensors instead of polling hardware themselves:

```text
sub	@cpu.temp
sub	nvml/*
```

On each sample tick, Mapulse writes matching readings to the extension's stdin:

```text
reading	@cpu.temp	62.5	C
reading	nvml/0/temp	58	C
reading	nvml/0/load	41	pct
```

- Role subscriptions (`@cpu.temp`, `@gpu.load`, `@ram.used`, etc.) are echoed
  with their `@role.key` so extensions stay portable across backends and OSes.
- Exact IDs and globs (`*` and `?`) are matched against fresh sensor IDs; an
  extension's own `ext.<id>.*` readings are skipped to avoid echo loops.
- When no extension has active subscriptions, Mapulse does no subscription work
  on sample ticks.
- Send `unsub\t<pattern>` to remove one pattern, or `unsub\t*` to unsubscribe
  from everything.

### Example v2 tile view

```text
begin
head	ok	Cooling Profile
ring	Pump	0.72	2150	cool
ring	Case	0.45		ok
bar	Coolant	0.62	34.5 C	warn
select	profile	1	silent=Silent|bal=Balanced|perf=Performance
button	refresh	Sync	normal
end
```

## The official list

Each release publishes `extensions.toml`:

```toml
[[extension]]
id = "openvpn"              # a-z, 0-9 and -, at most 32 characters
name = "OpenVPN"
description = "..."
version = "0.1.0"

[[extension.files]]
target = "windows-x86_64"   # or linux-x86_64, linux-aarch64
url = "https://github.com/Mapagmataas1331/Mapulse/releases/download/v0.12.0/mapulse-ext-openvpn.exe"
sha256 = "<64 hex characters>"
size = 353792
```

Mapulse only accepts downloads from this repository's releases, checks size and
SHA-256, and installs the program as `<config dir>/extensions/<id>/<id>.exe`
(`<id>` on Linux) with an `installed.toml` next to it.

For development, set `MAPULSE_EXT_INDEX` to a local file (or URL) with the same
format; its `url` entries may then be local paths. Settings shows a notice while
it is set.

## OpenVPN extension

`extensions/openvpn`, Windows only for now. It drives OpenVPN Connect through
its command line: `--list-profiles`, `--import-profile`,
`--connect-shortcut=<profile id>` and `--disconnect-shortcut`. Logins stay in
OpenVPN Connect. The state comes from the end of OpenVPN Connect's log (re-read
only when it changes) and the speeds from the tunnel adapter's counters. The
optional hotkey is registered by the extension itself, so it works while
Mapulse is hidden or click-through.

## Cooling extension

`extensions/cooling`, Windows and Linux (Protocol v2). Bridges **FanControl**
on Windows and **CoolerControl** (`coolercontrold` local REST API) on Linux:

- **Windows (FanControl):** auto-discovers FanControl (or uses a custom folder
  or executable path from Settings), lists saved `.json` profiles from its
  `Configurations` folder, switches profiles with `FanControl.exe -c <file> -m`,
  and subscribes to Mapulse's core fan, pump, and temperature sensors for live
  gauges.
- **Linux (CoolerControl):** talks to `coolercontrold` over local HTTP (default
  `http://127.0.0.1:11987`, configurable in Settings) to list and switch
  cooling modes (`/modes`, `/modes-active`) and display live fan/pump RPM,
  duty, and coolant temperature from `/status`.
- Shows radial gauges (`ring`) for top fans and pumps, a progress `bar` for
  coolant temperature or peak duty, an inline profile/mode `select` pill, and
  optional critical alerts if a previously spinning fan or pump drops to 0 RPM
  or coolant temperature climbs too high.

## WireGuard & Tailscale extension

`extensions/wireguard-tailscale`, Windows and Linux. Auto-detects the
`tailscale` CLI and WireGuard tools (`wg` / `wg-quick` on Linux,
`wg.exe` / `wireguard.exe` and tunnel services on Windows). Shows live
connection status, peer count, WireGuard handshake freshness, and RX/TX
throughput bars and history graphs (`ext.wireguard-tailscale.down`,
`up`, `connected`, `peers`). Supports inline switching of backend mode,
Tailscale exit nodes, and WireGuard tunnels, connect / disconnect actions, and
optional warning alerts on unexpected disconnects.

## Audio extension

`extensions/audio`, Windows and Linux. Controls master output volume and mute
directly from a tile (with a live volume bar, `-` / `Mute` / `+` buttons, and
a `volume` sensor reading in `%`), plus optional inline selectors for switching
the default output device (enabled by default) and input device (disabled by
default).

- **Windows:** uses Core Audio (`IMMDeviceEnumerator`, `IAudioEndpointVolume`,
  and `IPolicyConfig`) natively with no external tools.
- **Linux:** uses PipeWire `wpctl` when available, falling back to PulseAudio
  `pactl`.
- **Settings:** `Volume step` (`1%`, `2%`, `5%`, `10%`; default `5%`),
  `Switch output device` (default on), and `Switch input device` (default off).

## Containers extension

`extensions/containers`, Windows and Linux (Protocol v2). Monitors and controls
local Docker and Podman containers through their CLI tools with zero external
dependencies.

- **Runtime auto-detection:** detects `docker` and `podman` automatically (or
  locks to a chosen runtime in Settings) and degrades cleanly to an idle state
  when no daemon is running.
- **Live gauges & controls:** displays running / total counts, an inline
  container selector, live CPU and memory progress bars, contextual Start /
  Stop and Restart buttons, and exported sensor readings
  (`ext.containers.running`, `total`, `cpu_pct`, `mem_pct`).
- **Health & exit alerts:** optionally raises a warning tile alert if a
  previously running container exits unexpectedly, enters a restart loop, or
  reports an unhealthy status, and clears automatically on recovery or manual
  stop.
- **Settings:** `Runtime` (`Auto`, `Docker`, `Podman`), `Refresh interval`
  (`2 s`, `5 s`, `10 s`, `30 s`; default `5 s`), and `Alert on exit or
  unhealthy` (default on).

## Telemetry Exporter extension

`extensions/exporter`, Windows and Linux. Subscribes to Mapulse's live core
sensors via Protocol v2 (`sub`) and exports them continuously in the background
even while the Mapulse window is hidden:

- **Prometheus `/metrics` (enabled by default):** built-in HTTP server
  (default `127.0.0.1:9192`) serving standard Prometheus text exposition format
  on `GET /metrics` (`mapulse_sensor{id="...",unit="..."}`,
  `mapulse_sensors_total`, `mapulse_scrapes_total`, `mapulse_up`) and
  `GET /health`.
- **MQTT 3.1.1 & Home Assistant Discovery (optional):** publishes readings to
  `<prefix>/<device>/<sensor>` on a configurable interval and, when Home
  Assistant Discovery is enabled, publishes retained discovery payloads to
  `homeassistant/sensor/<device>_<sensor>/config` with inferred device classes
  and units. Set the `MAPULSE_MQTT_PASS` environment variable when connecting
  to a broker that requires a password.
- **Settings:** `Prometheus /metrics`, `Prometheus bind`,
  `MQTT / Home Assistant`, `MQTT broker`, `MQTT topic prefix`,
  `Device name`, `MQTT username`, `MQTT interval (s)`,
  `HA MQTT Discovery`, and `Sensor filter` (glob or comma-separated
  patterns, default `*`).

## In-Game OSD extension

`extensions/osd`, Windows and Linux (Protocol v2). Subscribes to Mapulse's live
core hardware sensors via `sub` and streams formatted telemetry to an in-game
overlay even while the Mapulse window is hidden:

- **Windows (RTSS):** opens RivaTuner Statistics Server's existing
  `RTSSSharedMemoryV2` mapping, validates its header and bounds, claims a
  dedicated slot owned by `Mapulse` (configurable), writes formatted text into
  `szOSD` / `szOSDEx`, and bumps `dwOSDFrame`. Releases and clears the slot
  automatically on disable, Clear OSD, or exit so no stale text is left on
  screen.
- **Linux (MangoHud):** writes live formatted telemetry atomically to
  `$XDG_RUNTIME_DIR/mapulse-osd.txt` (falling back to `/tmp/mapulse-osd.txt`),
  manages a standalone `~/.config/MangoHud/mapulse.conf` snippet without
  touching `MangoHud.conf`, and removes the runtime file on disable or exit.
- **Presets & custom templates:** inline selector for `Compact`, `Gaming`,
  `Thermals`, and `Custom` layouts (`{@cpu.temp}`, `{@gpu.load}`,
  `{@ram.used}`, etc., with `\n` for line breaks and automatic omission of
  missing sensors), optional RTSS `<C0>`/`<C1>`/`<C2>` color tags, and exported
  readings (`ext.osd.active`, `updates`, `sensors`).
- **Settings:** `Enable OSD`, `Layout preset`, `Refresh interval`
  (`250 ms`, `500 ms`, `1000 ms`, `2000 ms`; default `1000 ms`),
  `RTSS slot owner`, `Custom template`, and `RTSS color tags`.

## Storage Health extension

`extensions/storage-health`, Windows and Linux (Protocol v2). Monitors
NVMe/SATA drive SMART health and OpenZFS pool status with zero external crate
dependencies:

- **SMART monitoring (`smartctl`):** auto-detects `smartctl` on `PATH` (and
  standard install folders on Windows/Linux), discovers drives with
  `smartctl --scan-open --json=c`, and reads read-only health, temperature,
  wear/endurance, spare, error counters, and power-on hours.
- **Linux sysfs fallback:** when `smartctl` is not installed or lacks device
  privileges on Linux, falls back to `/sys/class/nvme`, `/sys/block`, and
  `/sys/class/hwmon` (`drivetemp` / `nvme`) for drive names and
  temperatures.
- **ZFS pool health (`zpool`):** when `zpool` is installed and enabled,
  monitors every pool's capacity, fragmentation, allocated/free space, and
  health state (`ONLINE`, `DEGRADED`, `FAULTED`, `OFFLINE`, `UNAVAIL`).
- **Tile UI, exports & alerts:** provides an inline drive/pool selector, live
  temperature and wear/capacity bars, a manual `Refresh now` button, exported
  sensor readings (`ext.storage-health.drives_total`, `drives_unhealthy`,
  `max_temp_c`, `max_wear_pct`, `selected_temp_c`, `selected_wear_pct`,
  `zpool_unhealthy`), and auto-clearing warning/critical alerts on SMART
  failure, media/sector errors, high temperature, high wear, or degraded/faulted
  ZFS pools.
- **Settings:** `Refresh interval` (`30 s`, `60 s`, `5 min`, `10 min`;
  default `60 s`), `Temp warning (C)` (default `60`), `Wear warning (%)`
  (default `85`), `Monitor ZFS pools` (default on), and `Alert on
  media/sector errors` (default on).

## USB LCD extension

`extensions/usb-lcd`, Windows and Linux. Subscribes to Mapulse's live core
sensors via Protocol v2 (`sub`) and drives a USB mini-LCD or serial display
continuously in the background even while the Mapulse window is hidden:

- **Turing Smart Screen Rev A (3.5" 320x480 / 480x320):** renders live CPU,
  GPU, and RAM cards with progress bars using a built-in 5x7 bitmap font and
  RGB565 framebuffer, sending only changed dirty rectangles over 115200 8N1
  serial. Supports `Dark`, `Amber`, and `Cyan` themes, portrait or landscape
  orientation, adjustable backlight brightness, test frames, and clean screen
  sleep on disable or exit.
- **Generic JSON Serial (`json_line`):** streams one compact newline-delimited
  JSON object per tick (for example
  `{"cpu_temp":61.5,"cpu_load":42.0,"gpu_temp":68.0,"gpu_load":78.0,"ram_pct":51.2,"ts":...}`)
  over 115200 8N1 serial for ESP32, Arduino, RP2040, or custom serial displays.
- **Safe by default:** starts disabled (`Enable USB LCD` off) so Mapulse never
  opens serial ports until you enable it. Auto-discovers `COM*` ports on
  Windows and `/dev/ttyACM*` / `/dev/ttyUSB*` on Linux, with inline port,
  protocol, and theme selectors, brightness bar, `Test frame`, `Clear / Sleep`,
  and `Reconnect` buttons, exported readings (`ext.usb-lcd.connected`,
  `frames`, `brightness_pct`), and disconnect alerts.
- **Settings:** `Enable USB LCD`, `Serial port` (`auto` or explicit port),
  `Protocol` (`Turing Smart Screen Rev A` or `Generic JSON Serial`), `Theme`,
  `Orientation`, `Brightness (%)`, `Refresh interval` (`500 ms`, `1000 ms`,
  `2000 ms`), and `Sleep on exit`.
