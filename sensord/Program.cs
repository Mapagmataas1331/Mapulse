// mapulse-sensord: LibreHardwareMonitor bridge for Mapulse.
//
// Protocol (UTF-8, '\n' terminated lines) on \\.\pipe\<name>:
//   client -> "U"   update all hardware and send readings
//   client -> "Q"   quit
//   server -> "<type>\t<id>\t<group>\t<name>\t<value>[\t<unit>]" ... then "."
//   types: t temp(°C) f fan(rpm) l load(%) c clock(MHz) p power(W) v volt i amp
//          d data(bytes) r rate(B/s) x control(%) o other(+unit)
//   header lines: "#\t<key>\t<value>\t-\t0"
// The process does no work between requests and exits with its parent.

using System.Diagnostics;
using System.Globalization;
using System.IO.Pipes;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using LibreHardwareMonitor.Hardware;
using Microsoft.Win32;

static class Program
{
    static Computer? computer;
    static string error = "";

    static int Main(string[] args)
    {
        string pipe = "mapulse-sensord";
        int parent = 0;
        bool gpu = false;
        string? clientSid = null;
        for (int i = 0; i < args.Length; i++)
        {
            switch (args[i])
            {
                case "--pipe": pipe = args[++i]; break;
                case "--parent": parent = int.Parse(args[++i], CultureInfo.InvariantCulture); break;
                case "--client-sid": clientSid = args[++i]; break;
                case "--gpu": gpu = true; break;
            }
        }

        if (parent > 0)
        {
            var t = new Thread(() =>
            {
                try { Process.GetProcessById(parent).WaitForExit(); } catch { }
                Environment.Exit(0);
            }) { IsBackground = true, Name = "parent-watch" };
            t.Start();
        }

        try
        {
            computer = new Computer
            {
                IsCpuEnabled = true,
                IsMotherboardEnabled = true,
                IsControllerEnabled = true,
                IsStorageEnabled = true,
                IsMemoryEnabled = true,
                IsPsuEnabled = true,
                IsBatteryEnabled = true,
                IsGpuEnabled = gpu,
                IsNetworkEnabled = false,
            };
            computer.Open();
        }
        catch (Exception e)
        {
            error = Clean(e.Message);
        }

        var sec = new PipeSecurity();
        var me = WindowsIdentity.GetCurrent().User;
        if (me != null) sec.AddAccessRule(new PipeAccessRule(me, PipeAccessRights.FullControl, AccessControlType.Allow));
        if (!string.IsNullOrEmpty(clientSid))
        {
            try { sec.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(clientSid), PipeAccessRights.ReadWrite, AccessControlType.Allow)); }
            catch { }
        }

        var utf8 = new UTF8Encoding(false);
        var sb = new StringBuilder(16 * 1024);
        while (true)
        {
            using var server = NamedPipeServerStreamAcl.Create(pipe, PipeDirection.InOut, 1,
                PipeTransmissionMode.Byte, PipeOptions.None, 4096, 64 * 1024, sec);
            server.WaitForConnection();
            using var reader = new StreamReader(server, utf8, false, 256, leaveOpen: true);
            string? line;
            try
            {
                while ((line = reader.ReadLine()) != null)
                {
                    if (line == "Q") { computer?.Close(); return 0; }
                    if (line != "U") continue;
                    sb.Clear();
                    Collect(sb);
                    sb.Append(".\n");
                    var bytes = utf8.GetBytes(sb.ToString());
                    server.Write(bytes, 0, bytes.Length);
                    server.Flush();
                }
            }
            catch (IOException) { /* client went away; wait for the next one */ }
            if (parent == 0) { /* standalone/debug: keep serving */ }
        }
    }

    static string Clean(string s) => s.Replace('\t', ' ').Replace('\n', ' ').Replace('\r', ' ');

    static bool PawnIoInstalled()
    {
        try
        {
            using var k = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Services\PawnIO");
            return k != null;
        }
        catch { return false; }
    }

    static void Collect(StringBuilder sb)
    {
        sb.Append("#\tpawnio\t").Append(PawnIoInstalled() ? '1' : '0').Append("\t-\t0\n");
        if (error.Length > 0) sb.Append("#\terror\t").Append(error).Append("\t-\t0\n");
        if (computer == null) return;
        foreach (var hw in computer.Hardware)
        {
            Emit(sb, hw);
        }
    }

    static void Emit(StringBuilder sb, IHardware hw)
    {
        try { hw.Update(); } catch { return; }
        string group = Clean(hw.Name);
        foreach (var s in hw.Sensors)
        {
            if (s.Value is not float v || float.IsNaN(v) || float.IsInfinity(v)) continue;
            char t; string unit = "";
            switch (s.SensorType)
            {
                case SensorType.Temperature: t = 't'; break;
                case SensorType.Fan: t = 'f'; break;
                case SensorType.Load: t = 'l'; break;
                case SensorType.Level: t = 'l'; break;
                case SensorType.Clock: t = 'c'; break;
                case SensorType.Power: t = 'p'; break;
                case SensorType.Voltage: t = 'v'; break;
                case SensorType.Current: t = 'i'; break;
                case SensorType.Data: t = 'd'; v *= 1024f * 1024f * 1024f; break;
                case SensorType.SmallData: t = 'd'; v *= 1024f * 1024f; break;
                case SensorType.Throughput: t = 'r'; break;
                case SensorType.Control: t = 'x'; break;
                case SensorType.Frequency: t = 'o'; unit = "Hz"; break;
                case SensorType.Flow: t = 'o'; unit = "L/h"; break;
                case SensorType.TimeSpan: t = 'o'; unit = "s"; break;
                case SensorType.Energy: t = 'o'; unit = "mWh"; break;
                default: t = 'o'; break;
            }
            sb.Append(t).Append('\t')
              .Append(s.Identifier.ToString()).Append('\t')
              .Append(group).Append('\t')
              .Append(Clean(s.Name)).Append('\t')
              .Append(v.ToString("R", CultureInfo.InvariantCulture));
            if (t == 'o') sb.Append('\t').Append(unit);
            sb.Append('\n');
        }
        foreach (var sub in hw.SubHardware) Emit(sb, sub);
    }
}
