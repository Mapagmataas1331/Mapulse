// Mapulse lock screen stats for GNOME Shell 45+.
// While the session is locked: a small panel in the lock screen's bottom-left
// corner, refreshed every REFRESH_S seconds from /proc and /sys. While
// unlocked: no timer, no reads, no actor.
import GLib from 'gi://GLib';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const REFRESH_S = 3;
const dec = new TextDecoder();

function read(path) {
    try {
        const [ok, bytes] = GLib.file_get_contents(path);
        return ok ? dec.decode(bytes) : null;
    } catch {
        return null;
    }
}

// the CPU package temperature: coretemp / k10temp / zenpower / cpu_thermal
function findCpuTemp() {
    const want = ['coretemp', 'k10temp', 'zenpower', 'cpu_thermal', 'applesmc'];
    for (let i = 0; i < 32; i++) {
        const dir = `/sys/class/hwmon/hwmon${i}`;
        const name = read(`${dir}/name`);
        if (name === null)
            continue;
        if (want.includes(name.trim()) && read(`${dir}/temp1_input`) !== null)
            return `${dir}/temp1_input`;
    }
    return read('/sys/class/thermal/thermal_zone0/temp') !== null
        ? '/sys/class/thermal/thermal_zone0/temp' : null;
}

function fmtUptime(s) {
    const d = Math.floor(s / 86400), h = Math.floor(s % 86400 / 3600), m = Math.floor(s % 3600 / 60);
    return d > 0 ? `${d}d ${h}h` : `${h}h ${m}m`;
}

export default class MapulseLock extends Extension {
    enable() {
        this._prev = null;
        this._temp = findCpuTemp();
        this._modeId = Main.sessionMode.connect('updated', () => this._sync());
        this._sync();
    }

    disable() {
        if (this._modeId)
            Main.sessionMode.disconnect(this._modeId);
        this._modeId = 0;
        this._hide();
    }

    _sync() {
        if (Main.sessionMode.isLocked)
            this._show();
        else
            this._hide();
    }

    _show() {
        if (this._box)
            return;
        this._box = new St.BoxLayout({
            vertical: true,
            style: 'padding: 14px 18px; border-radius: 14px; background-color: rgba(10,10,14,0.55); spacing: 4px;',
            reactive: false,
        });
        const title = new St.Label({text: 'MAPULSE', style: 'font-size: 11px; color: rgba(255,255,255,0.55); letter-spacing: 1px;'});
        this._label = new St.Label({text: '', style: 'font-size: 15px; color: white; font-feature-settings: "tnum";'});
        this._box.add_child(title);
        this._box.add_child(this._label);
        Main.layoutManager.screenShieldGroup.add_child(this._box);
        const place = () => {
            const m = Main.layoutManager.primaryMonitor;
            if (!m || !this._box)
                return;
            this._box.set_position(m.x + 32, m.y + m.height - this._box.height - 32);
        };
        this._box.connect('notify::height', place);
        this._update();
        place();
        this._timer = GLib.timeout_add_seconds(GLib.PRIORITY_LOW, REFRESH_S, () => {
            this._update();
            return GLib.SOURCE_CONTINUE;
        });
    }

    _hide() {
        if (this._timer)
            GLib.source_remove(this._timer);
        this._timer = 0;
        this._box?.destroy();
        this._box = null;
        this._label = null;
        this._prev = null;
    }

    _update() {
        const lines = [];
        const stat = read('/proc/stat');
        if (stat) {
            const f = stat.split('\n', 1)[0].trim().split(/\s+/).slice(1).map(Number);
            const idle = f[3] + (f[4] || 0), total = f.reduce((a, b) => a + b, 0);
            if (this._prev) {
                const dt = total - this._prev[1];
                const load = dt > 0 ? 100 * (1 - (idle - this._prev[0]) / dt) : 0;
                let s = `CPU  ${load.toFixed(0)}%`;
                const t = this._temp ? read(this._temp) : null;
                if (t)
                    s += `  ·  ${(Number(t) / 1000).toFixed(0)}°C`;
                lines.push(s);
            }
            this._prev = [idle, total];
        }
        const mem = read('/proc/meminfo');
        if (mem) {
            const kb = k => Number((mem.match(new RegExp(`^${k}:\\s+(\\d+)`, 'm')) || [0, 0])[1]);
            const total = kb('MemTotal'), avail = kb('MemAvailable');
            if (total > 0)
                lines.push(`RAM  ${((total - avail) / 1048576).toFixed(1)} / ${(total / 1048576).toFixed(0)} GB`);
        }
        const la = read('/proc/loadavg');
        if (la)
            lines.push(`Load  ${la.split(' ', 3).join('  ')}`);
        const up = read('/proc/uptime');
        if (up)
            lines.push(`Up  ${fmtUptime(Number(up.split(' ')[0]))}`);
        if (this._label)
            this._label.text = lines.join('\n');
    }
}
