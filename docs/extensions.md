# Extensions

An extension is a separate program that Mapulse starts while the extension is
turned on. It talks to Mapulse over its **stdin / stdout**: one message per
line, UTF-8, fields separated by a tab. Fields never contain tabs or newlines
(replace them with spaces). Unknown messages are ignored on both sides, so
either side can add messages later.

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
| `hello\t1` | protocol version 1 |
| `set\t<key>\t<value>` | a saved setting, sent at start and whenever the user changes it |
| `visible\t0` / `visible\t1` | the window was hidden / shown |
| `ready` | start-up settings are all sent: declare fields and send a first view |
| `action\t<id>` | a tile button or an action field was clicked |

## Extension to Mapulse

| Message | Meaning |
|---|---|
| `hello\t1\t<name>\t<version>` | first line |
| `fields` | forget all declared settings fields |
| `field\t<key>\t<type>\t<label>\t<value>\t<options>\t<help>` | a settings field (replaces one with the same key) |
| `val\t<key>\t<name>\t<unit>\t<number>` | a reading |
| `begin` ... `end` | a tile view; replaces the previous view on `end` |
| `toast\t<text>` | a short message shown in Mapulse |

Field types: `text`, `choice` (options `value=Label|value=Label`), `bool`
(`1` / `0`), `action` (a button in Settings; clicking sends
`action\t<key>`). Values of text, choice and bool fields are saved in
Mapulse's config under `[extensions.<id>.settings]` and sent back with `set`.
The extension never stores secrets in that file.

Reading units: `bps` (bytes per second), `s` (seconds), `pct`, `bytes`, or
any other text shown as the unit. Readings appear in the sensor list as
`ext.<id>.<key>` and can be used in Sensor and List tiles.

Inside `begin` ... `end`:

| Message | Shown as |
|---|---|
| `head\t<tone>\t<text>` | status line with a dot; tone `ok`, `warn`, `bad` or `idle` |
| `line\t<text>\t<dim text>` | a line; a line that starts with a digit and has no dim text is drawn large |
| `graph\t<key>\t<key>...` | readings plotted together, with the peak |
| `row\t<label>\t<value>\t<hint>` | two rows per line; hint `down` / `up` colours the label |
| `button\t<id>\t<label>\t<style>` | a button row at the bottom; style `primary`, `danger`, `normal` or `off` (not clickable) |

Tile buttons stay clickable while the window is click-through.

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
