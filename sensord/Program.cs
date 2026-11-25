// mapulse-sensord: LibreHardwareMonitor bridge for Mapulse.
//
// Modes
//   --service              run as the "MapulseSensord" Windows service (LocalSystem,
//                          demand-start). Mapulse starts it without a UAC prompt; it
//                          serves \\.\pipe\mapulse-sensord and stops itself ~15 s after
//                          the last client disconnects. Recommended by the PawnIO author
//                          over exposing the driver to normal users.
//   --setup                (elevated, one UAC prompt) install the PawnIO driver if it is
//                          missing, copy this exe to %ProgramFiles%\Mapulse and register
//                          the service so interactive users may start it.
//   --uninstall            (elevated) stop + delete the service and its folder.
//   --pipe N --parent P    child mode, used when Mapulse itself already runs elevated.
//
// Protocol (UTF-8, '\n' terminated lines):
//   client -> "U"   update all hardware and send readings
//   client -> "G"   also read GPUs (only when Mapulse has no NVML)   -> "."
//   client -> "Q"   close this connection (child mode: quit)
//   server -> "<type>\t<id>\t<group>\t<name>\t<value>[\t<unit>]" ... then "."
//   types: t temp(°C) f fan(rpm) l load(%) c clock(MHz) p power(W) v volt i amp
//          d data(bytes) r rate(B/s) x control(%) o other(+unit)
//   header lines: "#\t<key>\t<value>\t-\t0"   keys: version, pawnio, error
// Between requests the process is blocked in ReadFile: 0 % CPU.

using System.Diagnostics;
using System.Globalization;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using LibreHardwareMonitor.Hardware;
using Microsoft.Win32;

static unsafe class Program
{
    public const int Proto = 3;
    public const string ServiceName = "MapulseSensord";
    public const string ServicePipe = "mapulse-sensord";

    // PawnIO is "all rights reserved" freeware without a redistribution grant, so we
    // don't ship it: the official signed installer is used from next to this exe if
    // present, otherwise downloaded from the official release and checked by SHA-256.
    const string PawnIoUrl = "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe";
    const string PawnIoSha256 = "1F519A22E47187F70A1379A48CA604981C4FCF694F4E65B734AAA74A9FBA3032";

    static Computer? computer;
    static string error = "";
    static readonly object hwLock = new();
    static bool gpuEnabled;
    static int updates;

    [DllImport("kernel32.dll")] static extern bool K32EmptyWorkingSet(IntPtr process);
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();

    static int Main(string[] args)
    {
        string? pipe = null;
        int parent = 0;
        string? clientSid = null;
        string mode = "child";
        for (int i = 0; i < args.Length; i++)
        {
            switch (args[i])
            {
                case "--pipe": pipe = args[++i]; break;
                case "--parent": parent = int.Parse(args[++i], CultureInfo.InvariantCulture); break;
                case "--client-sid": clientSid = args[++i]; break;
                case "--gpu": gpuEnabled = true; break;
                case "--service": mode = "service"; break;
                case "--setup": mode = "setup"; break;
                case "--uninstall": mode = "uninstall"; break;
            }
        }
        switch (mode)
        {
            case "service": return Svc.Run();
            case "setup": return Setup.Install();
            case "uninstall": return Setup.Uninstall();
        }
        if (pipe == null || parent == 0) return 87;

        new Thread(() =>
        {
            try { Process.GetProcessById(parent).WaitForExit(); } catch { }
            Environment.Exit(0);
        }) { IsBackground = true, Name = "parent-watch" }.Start();

        OpenComputer();
        var sec = new PipeSecurity();
        var me = WindowsIdentity.GetCurrent().User;
        if (me != null) sec.AddAccessRule(new PipeAccessRule(me, PipeAccessRights.FullControl, AccessControlType.Allow));
        if (!string.IsNullOrEmpty(clientSid))
        {
            try { sec.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(clientSid), PipeAccessRights.ReadWrite, AccessControlType.Allow)); }
            catch { }
        }
        while (true)
        {
            using var server = NamedPipeServerStreamAcl.Create(pipe, PipeDirection.InOut, 1,
                PipeTransmissionMode.Byte, PipeOptions.None, 4096, 64 * 1024, sec);
            server.WaitForConnection();
            if (Serve(server)) { lock (hwLock) computer?.Close(); return 0; }
        }
    }

    public static void OpenComputer()
    {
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
                IsGpuEnabled = gpuEnabled,
                IsNetworkEnabled = false,
            };
            computer.Open();
        }
        catch (Exception e)
        {
            error = Clean(e.Message);
        }
    }

    /// Handle one client until it disconnects. Returns true if it asked us to quit.
    public static bool Serve(PipeStream server)
    {
        var utf8 = new UTF8Encoding(false);
        var sb = new StringBuilder(16 * 1024);
        try
        {
            using var reader = new StreamReader(server, utf8, false, 256, leaveOpen: true);
            string? line;
            while ((line = reader.ReadLine()) != null)
            {
                if (line == "Q") return true;
                sb.Clear();
                if (line == "G")
                {
                    lock (hwLock)
                    {
                        if (computer != null && !computer.IsGpuEnabled) { try { computer.IsGpuEnabled = true; } catch { } }
                    }
                }
                else if (line == "U")
                {
                    lock (hwLock) Collect(sb);
                    // LHM's one-time hardware detection touches many MB that
                    // later updates never use again: give them back once.
                    if (++updates == 2) { GC.Collect(); K32EmptyWorkingSet(GetCurrentProcess()); }
                }
                else continue;
                sb.Append(".\n");
                var bytes = utf8.GetBytes(sb.ToString());
                server.Write(bytes, 0, bytes.Length);
                server.Flush();
            }
        }
        catch (IOException) { /* client went away */ }
        catch (ObjectDisposedException) { }
        return false;
    }

    public static string Clean(string s) => s.Replace('\t', ' ').Replace('\n', ' ').Replace('\r', ' ');

    public static bool PawnIoInstalled()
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
        sb.Append("#\tversion\t").Append(Proto).Append("\t-\t0\n");
        sb.Append("#\tpawnio\t").Append(PawnIoInstalled() ? '1' : '0').Append("\t-\t0\n");
        if (error.Length > 0) sb.Append("#\terror\t").Append(error).Append("\t-\t0\n");
        if (computer == null) return;
        foreach (var hw in computer.Hardware) Emit(sb, hw);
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

    // ------------------------------------------------------------------ setup

    static class Setup
    {
        static string Dir => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Mapulse");
        static string LogPath => Path.Combine(Dir, "setup.log");

        static void Log(string s)
        {
            try
            {
                Directory.CreateDirectory(Dir);
                File.AppendAllText(LogPath, DateTime.Now.ToString("s", CultureInfo.InvariantCulture) + "  " + s + Environment.NewLine);
            }
            catch { }
        }

        // exit codes understood by mapulse.exe
        const int Ok = 0, RebootNeeded = 3010, NotAdmin = 5, DownloadFailed = 20, HashMismatch = 21,
                  PawnIoFailed = 22, CopyFailed = 23, ServiceFailed = 24;

        public static int Install()
        {
            if (!new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator)) return NotAdmin;
            Log("setup: start (helper " + Environment.ProcessPath + ")");
            int result = Ok;

            // 1. PawnIO driver (CPU MSRs, Super I/O for board temps + fans)
            if (!PawnIoInstalled())
            {
                int r = InstallPawnIo();
                if (r != Ok && r != RebootNeeded) return r;
                result = r;
            }
            else Log("PawnIO already installed");

            // 2. stop an older copy of the service so its exe can be replaced
            StopService();

            // 3. copy the helper somewhere only admins can write (a service running as
            //    SYSTEM must never execute a user-writable file)
            string target = Path.Combine(Dir, "mapulse-sensord.exe");
            try
            {
                Directory.CreateDirectory(Dir);
                string self = Environment.ProcessPath!;
                if (!string.Equals(Path.GetFullPath(self), Path.GetFullPath(target), StringComparison.OrdinalIgnoreCase))
                {
                    for (int i = 0; ; i++)
                    {
                        try { File.Copy(self, target, true); break; }
                        catch (IOException) when (i < 20) { Thread.Sleep(250); }
                    }
                }
            }
            catch (Exception e) { Log("copy failed: " + e.Message); return CopyFailed; }

            // 4. register (or update) the demand-start service
            string bin = "\"" + target + "\" --service";
            bool exists = Sc("query " + ServiceName) == 0;
            int rc = exists
                ? Sc($"config {ServiceName} binPath= \"{bin.Replace("\"", "\\\"")}\" start= demand obj= LocalSystem DisplayName= \"Mapulse Sensor Service\"")
                : Sc($"create {ServiceName} binPath= \"{bin.Replace("\"", "\\\"")}\" type= own start= demand obj= LocalSystem DisplayName= \"Mapulse Sensor Service\"");
            if (rc != 0) { Log("sc create/config failed: " + rc); return ServiceFailed; }
            Sc($"description {ServiceName} \"Reads CPU/motherboard temperatures, fans and voltages for Mapulse. Started on demand by Mapulse, stops by itself when Mapulse closes.\"");
            // SYSTEM + Administrators: full; interactive users: query + start (not stop/config)
            rc = Sc($"sdset {ServiceName} D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWRPLOCRRC;;;IU)");
            if (rc != 0) { Log("sc sdset failed: " + rc); return ServiceFailed; }
            Sc($"failure {ServiceName} reset= 86400 actions= restart/5000//");
            Log("setup: done (" + result + ")");
            return result;
        }

        public static int Uninstall()
        {
            if (!new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator)) return NotAdmin;
            StopService();
            Sc("delete " + ServiceName);
            try { File.Delete(Path.Combine(Dir, "mapulse-sensord.exe")); } catch { }
            try { File.Delete(Path.Combine(Dir, "PawnIO_setup.exe")); } catch { }
            try { File.Delete(LogPath); } catch { }
            try { Directory.Delete(Dir); } catch { }
            // PawnIO itself stays: other tools (FanControl, LHM, ...) may use it, and it
            // can be removed from Settings > Apps like any program.
            return Ok;
        }

        static void StopService()
        {
            if (Sc("query " + ServiceName) != 0) return;
            Sc("stop " + ServiceName);
            for (int i = 0; i < 40; i++)
            {
                var o = ScOut("query " + ServiceName);
                if (o.Contains("STOPPED") || o.Length == 0) break;
                Thread.Sleep(250);
            }
        }

        static int InstallPawnIo()
        {
            string local = Path.Combine(AppContext.BaseDirectory, "PawnIO_setup.exe");
            string staged = Path.Combine(Dir, "PawnIO_setup.exe"); // admin-only folder: no swap between check and run
            try
            {
                Directory.CreateDirectory(Dir);
                if (File.Exists(local) && Sha256(local) == PawnIoSha256)
                {
                    File.Copy(local, staged, true);
                    Log("PawnIO: using bundled installer");
                }
                else
                {
                    Log("PawnIO: downloading " + PawnIoUrl);
                    using var http = new HttpClient { Timeout = TimeSpan.FromMinutes(3) };
                    http.DefaultRequestHeaders.UserAgent.ParseAdd("Mapulse-sensord/" + Proto);
                    var bytes = http.GetByteArrayAsync(PawnIoUrl).GetAwaiter().GetResult();
                    File.WriteAllBytes(staged, bytes);
                }
            }
            catch (Exception e) { Log("PawnIO download failed: " + e.Message); return DownloadFailed; }
            if (Sha256(staged) != PawnIoSha256)
            {
                Log("PawnIO installer hash mismatch");
                try { File.Delete(staged); } catch { }
                return HashMismatch;
            }
            try
            {
                using var p = Process.Start(new ProcessStartInfo(staged, "-install -silent") { UseShellExecute = false, CreateNoWindow = true })!;
                p.WaitForExit();
                Log("PawnIO installer exit code " + p.ExitCode);
                try { File.Delete(staged); } catch { }
                if (p.ExitCode == 0) return Ok;
                if (p.ExitCode == 3010) return RebootNeeded;
                return PawnIoFailed;
            }
            catch (Exception e) { Log("PawnIO installer failed: " + e.Message); return PawnIoFailed; }
        }

        static string Sha256(string path)
        {
            using var f = File.OpenRead(path);
            return Convert.ToHexString(SHA256.HashData(f));
        }

        static string Sys(string exe) => Path.Combine(Environment.SystemDirectory, exe);

        static int Sc(string args)
        {
            try
            {
                using var p = Process.Start(new ProcessStartInfo(Sys("sc.exe"), args)
                { UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true })!;
                p.StandardOutput.ReadToEnd();
                p.WaitForExit();
                return p.ExitCode;
            }
            catch { return -1; }
        }

        static string ScOut(string args)
        {
            try
            {
                using var p = Process.Start(new ProcessStartInfo(Sys("sc.exe"), args)
                { UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true })!;
                string o = p.StandardOutput.ReadToEnd();
                p.WaitForExit();
                return o;
            }
            catch { return ""; }
        }
    }

    // ---------------------------------------------------------------- service
    // Minimal SCM plumbing via P/Invoke (no extra packages; trimming/AOT safe).

    static class Svc
    {
        [StructLayout(LayoutKind.Sequential)]
        struct SERVICE_TABLE_ENTRY { public char* name; public delegate* unmanaged<int, char**, void> proc; }

        [StructLayout(LayoutKind.Sequential)]
        struct SERVICE_STATUS { public int type, state, accepted, exitCode, specificExit, checkpoint, waitHint; }

        [DllImport("advapi32.dll", SetLastError = true)]
        static extern int StartServiceCtrlDispatcherW(SERVICE_TABLE_ENTRY* table);
        [DllImport("advapi32.dll", SetLastError = true)]
        static extern nint RegisterServiceCtrlHandlerExW(char* name, delegate* unmanaged<int, int, nint, nint, int> handler, nint ctx);
        [DllImport("advapi32.dll", SetLastError = true)]
        static extern int SetServiceStatus(nint h, SERVICE_STATUS* st);

        const int OWN_PROCESS = 0x10, STOPPED = 1, START_PENDING = 2, RUNNING = 4;
        const int ACCEPT_STOP = 1, ACCEPT_SHUTDOWN = 4;
        static nint handle;
        static readonly char[] name = (ServiceName + "\0").ToCharArray();
        static int clients;
        static readonly object gate = new();
        static DateTime lastActivity = DateTime.UtcNow;

        public static int Run()
        {
            fixed (char* n = name)
            {
                var table = stackalloc SERVICE_TABLE_ENTRY[2];
                table[0].name = n;
                table[0].proc = &ServiceMain;
                table[1] = default;
                return StartServiceCtrlDispatcherW(table) != 0 ? 0 : Marshal.GetLastPInvokeError();
            }
        }

        static void Report(int state, int exit = 0)
        {
            var st = new SERVICE_STATUS
            {
                type = OWN_PROCESS,
                state = state,
                accepted = state == RUNNING ? ACCEPT_STOP | ACCEPT_SHUTDOWN : 0,
                exitCode = exit,
                waitHint = state == START_PENDING ? 10000 : 0,
            };
            SetServiceStatus(handle, &st);
        }

        [UnmanagedCallersOnly]
        static int Handler(int control, int type, nint data, nint ctx)
        {
            if (control == 1 || control == 5) // STOP, SHUTDOWN
            {
                Report(STOPPED);
                Environment.Exit(0);
            }
            return 0;
        }

        [UnmanagedCallersOnly]
        static void ServiceMain(int argc, char** argv)
        {
            fixed (char* n = name) handle = RegisterServiceCtrlHandlerExW(n, &Handler, 0);
            Report(START_PENDING);
            OpenComputer();
            Report(RUNNING);
            new Thread(IdleWatch) { IsBackground = true, Name = "idle-watch" }.Start();
            Listen();
        }

        static PipeSecurity Security()
        {
            var sec = new PipeSecurity();
            // no remote access at all
            sec.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.NetworkSid, null), PipeAccessRights.FullControl, AccessControlType.Deny));
            sec.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.LocalSystemSid, null), PipeAccessRights.FullControl, AccessControlType.Allow));
            sec.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null), PipeAccessRights.FullControl, AccessControlType.Allow));
            sec.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.InteractiveSid, null), PipeAccessRights.ReadWrite, AccessControlType.Allow));
            return sec;
        }

        static void Listen()
        {
            var sec = Security();
            while (true)
            {
                NamedPipeServerStream server;
                try
                {
                    server = NamedPipeServerStreamAcl.Create(ServicePipe, PipeDirection.InOut, 4,
                        PipeTransmissionMode.Byte, PipeOptions.None, 4096, 64 * 1024, sec);
                }
                catch (IOException) { Thread.Sleep(500); continue; } // all instances busy
                server.WaitForConnection();
                lock (gate) { clients++; lastActivity = DateTime.UtcNow; }
                new Thread(() =>
                {
                    try { Serve(server); } finally
                    {
                        server.Dispose();
                        lock (gate) { clients--; lastActivity = DateTime.UtcNow; }
                    }
                }) { IsBackground = true, Name = "client" }.Start();
            }
        }

        /// Stop the service once nobody has been connected for 15 s.
        static void IdleWatch()
        {
            while (true)
            {
                Thread.Sleep(5000);
                lock (gate)
                {
                    if (clients == 0 && (DateTime.UtcNow - lastActivity).TotalSeconds > 15)
                    {
                        lock (hwLock) { try { computer?.Close(); } catch { } }
                        Report(STOPPED);
                        Environment.Exit(0);
                    }
                }
            }
        }
    }
}
