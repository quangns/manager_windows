using System.Diagnostics;
using System.Diagnostics.Eventing.Reader;
using System.Management;
using System.Runtime.InteropServices;
using System.Runtime.Versioning;
using ManagerWindows.Core.Health;
using Microsoft.Win32;
using static ManagerWindows.Platform.NativeMethods;

namespace ManagerWindows.Platform;

/// <summary>Cấu hình máy: hãng, CPU, RAM, card đồ hoạ, bo mạch chủ, BIOS, Windows.</summary>
public sealed record MachineConfig(
    string? Manufacturer,
    string? Model,
    string? SerialNumber,
    string? Cpu,
    int Cores,
    int Threads,
    int MaxClockMHz,
    long RamBytes,
    string? RamDetail,
    int RamSlotsUsed,
    int RamSlotsTotal,
    IReadOnlyList<string> Gpus,
    IReadOnlyList<string> Displays,
    string? Motherboard,
    string? Bios,
    string? Os,
    string? OsVersion,
    DateTime? OsInstallDate,
    DateTime? BootTime);

/// <summary>
/// Đọc thông tin phần cứng qua WMI / nhật ký Windows / registry. Mỗi phần đọc riêng, lỗi phần nào trả rỗng phần đó.
/// Chỉ đọc, không thay đổi gì trên máy.
/// </summary>
[SupportedOSPlatform("windows")]
public static class HardwareInfo
{
    private const string Cimv2 = @"root\cimv2";
    private const string Wmi = @"root\WMI";
    private const string Storage = @"root\Microsoft\Windows\Storage";

    private static List<ManagementBaseObject> Query(string scope, string wql)
    {
        var result = new List<ManagementBaseObject>();
        try
        {
            var options = new System.Management.EnumerationOptions { Timeout = TimeSpan.FromSeconds(15), ReturnImmediately = true, Rewindable = false };
            using var searcher = new ManagementObjectSearcher(new ManagementScope(scope), new ObjectQuery(wql), options);
            foreach (var o in searcher.Get()) result.Add(o);
        }
        catch (Exception ex) when (ex is ManagementException or COMException or UnauthorizedAccessException or System.TimeoutException)
        {
        }
        return result;
    }

    private static string? Str(ManagementBaseObject o, string name)
    {
        try { return (o[name]?.ToString())?.Trim() is { Length: > 0 } s ? s : null; }
        catch (ManagementException) { return null; }
    }

    private static long? Long(ManagementBaseObject o, string name)
    {
        try { return o[name] is { } v ? Convert.ToInt64(v) : null; }
        catch (Exception ex) when (ex is ManagementException or FormatException or InvalidCastException or OverflowException) { return null; }
    }

    private static bool? Bool(ManagementBaseObject o, string name)
    {
        try { return o[name] as bool?; }
        catch (ManagementException) { return null; }
    }

    private static DateTime? Date(ManagementBaseObject o, string name)
    {
        try { return Str(o, name) is { } s ? ManagementDateTimeConverter.ToDateTime(s) : null; }
        catch (Exception ex) when (ex is ManagementException or ArgumentException or FormatException) { return null; }
    }

    // ---------------- Cấu hình ----------------

    public static MachineConfig ReadConfig()
    {
        var cs = Query(Cimv2, "SELECT Manufacturer, Model, TotalPhysicalMemory FROM Win32_ComputerSystem").FirstOrDefault();
        var bios = Query(Cimv2, "SELECT Manufacturer, SMBIOSBIOSVersion, ReleaseDate, SerialNumber FROM Win32_BIOS").FirstOrDefault();
        var board = Query(Cimv2, "SELECT Manufacturer, Product FROM Win32_BaseBoard").FirstOrDefault();
        var os = Query(Cimv2, "SELECT Caption, Version, BuildNumber, OSArchitecture, InstallDate, LastBootUpTime FROM Win32_OperatingSystem").FirstOrDefault();
        var cpus = Query(Cimv2, "SELECT Name, NumberOfCores, NumberOfLogicalProcessors, MaxClockSpeed FROM Win32_Processor");
        var mem = Query(Cimv2, "SELECT Capacity, Speed, ConfiguredClockSpeed, SMBIOSMemoryType, Manufacturer FROM Win32_PhysicalMemory");
        var slots = Query(Cimv2, "SELECT MemoryDevices FROM Win32_PhysicalMemoryArray").Sum(a => (int)(Long(a, "MemoryDevices") ?? 0));
        var gpus = Query(Cimv2, "SELECT Name, AdapterRAM, CurrentHorizontalResolution, CurrentVerticalResolution, CurrentRefreshRate FROM Win32_VideoController");

        var ramBytes = mem.Sum(m => Long(m, "Capacity") ?? 0);
        if (ramBytes == 0 && cs != null) ramBytes = Long(cs, "TotalPhysicalMemory") ?? 0;

        var gpuNames = new List<string>();
        var displays = new List<string>();
        var vram = GpuMemoryFromRegistry();
        foreach (var g in gpus)
        {
            var name = Str(g, "Name");
            if (name == null) continue;
            var bytes = vram.TryGetValue(name, out var v) ? v : Long(g, "AdapterRAM") ?? 0;
            // Card onboard dùng chung RAM: AdapterRAM nhỏ, không có ý nghĩa thì không ghi.
            gpuNames.Add(bytes >= 256L * 1024 * 1024 ? $"{name} ({FormatGb(bytes)})" : name);
            if (Long(g, "CurrentHorizontalResolution") is > 0 and var w && Long(g, "CurrentVerticalResolution") is > 0 and var h)
                displays.Add(Long(g, "CurrentRefreshRate") is > 1 and var hz ? $"{w} × {h} @ {hz} Hz" : $"{w} × {h}");
        }

        var cpu = cpus.FirstOrDefault();
        var osName = os == null ? null : $"{Str(os, "Caption")} {Str(os, "OSArchitecture")}".Trim();
        var osVersion = os == null ? null : DisplayVersion() is { } dv ? $"{dv} (build {Str(os, "BuildNumber")}.{Ubr()})" : Str(os, "Version");

        return new MachineConfig(
            cs == null ? null : Str(cs, "Manufacturer"),
            cs == null ? null : Str(cs, "Model"),
            bios == null ? null : Str(bios, "SerialNumber"),
            cpu == null ? null : Str(cpu, "Name"),
            cpus.Sum(c => (int)(Long(c, "NumberOfCores") ?? 0)),
            cpus.Sum(c => (int)(Long(c, "NumberOfLogicalProcessors") ?? 0)),
            cpu == null ? 0 : (int)(Long(cpu, "MaxClockSpeed") ?? 0),
            ramBytes,
            RamDetail(mem),
            mem.Count,
            Math.Max(slots, mem.Count),
            gpuNames,
            displays,
            board == null ? null : $"{Str(board, "Manufacturer")} {Str(board, "Product")}".Trim(),
            bios == null ? null : $"{Str(bios, "Manufacturer")} {Str(bios, "SMBIOSBIOSVersion")}".Trim()
                                  + (Date(bios, "ReleaseDate") is { } rd ? $" ({rd:dd/MM/yyyy})" : ""),
            osName,
            osVersion,
            os == null ? null : Date(os, "InstallDate"),
            os == null ? null : Date(os, "LastBootUpTime"));
    }

    private static string FormatGb(long bytes) => $"{Math.Round(bytes / (1024.0 * 1024 * 1024), 1):0.#} GB";

    /// <summary>"2 × 8 GB DDR4 3200 MHz".</summary>
    private static string? RamDetail(List<ManagementBaseObject> mem)
    {
        if (mem.Count == 0) return null;
        var groups = mem.GroupBy(m => Long(m, "Capacity") ?? 0).OrderByDescending(g => g.Key)
            .Select(g => $"{g.Count()} × {FormatGb(g.Key)}");
        var first = mem[0];
        var type = (Long(first, "SMBIOSMemoryType") ?? 0) switch
        {
            20 => "DDR",
            21 => "DDR2",
            24 => "DDR3",
            26 => "DDR4",
            27 => "LPDDR",
            28 => "LPDDR2",
            29 => "LPDDR3",
            30 => "LPDDR4",
            34 => "DDR5",
            35 => "LPDDR5",
            _ => null,
        };
        var speed = Long(first, "ConfiguredClockSpeed") is > 0 and var c ? c : Long(first, "Speed") ?? 0;
        return string.Join(" + ", groups) + (type != null ? " " + type : "") + (speed > 0 ? $" {speed} MHz" : "");
    }

    /// <summary>VRAM thật (AdapterRAM của WMI là số 32-bit nên tối đa 4 GB): đọc HardwareInformation.qwMemorySize.</summary>
    private static Dictionary<string, long> GpuMemoryFromRegistry()
    {
        var result = new Dictionary<string, long>(StringComparer.OrdinalIgnoreCase);
        try
        {
            using var cls = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}");
            if (cls == null) return result;
            foreach (var sub in cls.GetSubKeyNames().Where(n => n.Length == 4 && n.All(char.IsDigit)))
            {
                try
                {
                    using var k = cls.OpenSubKey(sub);
                    if (k?.GetValue("DriverDesc") is not string desc) continue;
                    long size = k.GetValue("HardwareInformation.qwMemorySize") switch
                    {
                        long l => l,
                        byte[] b when b.Length >= 8 => BitConverter.ToInt64(b, 0),
                        byte[] b when b.Length >= 4 => BitConverter.ToUInt32(b, 0),
                        _ => 0,
                    };
                    if (size > 0) result[desc] = size;
                }
                catch (System.Security.SecurityException) { }
            }
        }
        catch (System.Security.SecurityException) { }
        return result;
    }

    private static string? DisplayVersion()
    {
        using var k = Registry.LocalMachine.OpenSubKey(@"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
        return k?.GetValue("DisplayVersion") as string ?? k?.GetValue("ReleaseId") as string;
    }

    private static int Ubr()
    {
        using var k = Registry.LocalMachine.OpenSubKey(@"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
        return k?.GetValue("UBR") is int i ? i : 0;
    }

    // ---------------- Pin ----------------

    public static BatteryReport ReadBattery()
    {
        var hasStatus = GetSystemPowerStatus(out var ps);
        // BatteryFlag 128 = không có pin, 255 = không rõ.
        var w32 = Query(Cimv2, "SELECT Name, Chemistry, EstimatedChargeRemaining, EstimatedRunTime FROM Win32_Battery").FirstOrDefault();
        if (w32 == null && (!hasStatus || ps.BatteryFlag == 128 || ps.BatteryFlag == 255)) return BatteryReport.None;

        long? design = SumOrNull(Query(Wmi, "SELECT DesignedCapacity FROM BatteryStaticData"), "DesignedCapacity");
        long? full = SumOrNull(Query(Wmi, "SELECT FullChargedCapacity FROM BatteryFullChargedCapacity"), "FullChargedCapacity");
        var cycles = Query(Wmi, "SELECT CycleCount FROM BatteryCycleCount").Select(o => Long(o, "CycleCount")).FirstOrDefault(c => c > 0);
        var status = Query(Wmi, "SELECT PowerOnline, Charging FROM BatteryStatus").FirstOrDefault();

        int? charge = hasStatus && ps.BatteryLifePercent <= 100 ? ps.BatteryLifePercent
            : w32 != null ? (int?)Long(w32, "EstimatedChargeRemaining") : null;
        bool? onAc = hasStatus && ps.ACLineStatus <= 1 ? ps.ACLineStatus == 1 : null;
        bool? charging = status != null && Bool(status, "Charging") is { } c ? c : hasStatus && ps.BatteryFlag != 255 ? (ps.BatteryFlag & 8) != 0 : null;
        int? minutes = hasStatus && ps.BatteryLifeTime != uint.MaxValue && onAc != true ? (int)(ps.BatteryLifeTime / 60) : null;

        var chemistry = w32 == null ? null : (Long(w32, "Chemistry") ?? 0) switch
        {
            3 => "Lead Acid",
            4 => "NiCd",
            5 => "NiMH",
            6 => "Li-ion",
            7 => "Zinc air",
            8 => "Li-polymer",
            _ => null,
        };
        return new BatteryReport(true, w32 == null ? null : Str(w32, "Name"), chemistry, charge, onAc, charging,
            design, full, cycles is > 0 ? (int)cycles.Value : null, minutes);
    }

    private static long? SumOrNull(List<ManagementBaseObject> list, string prop)
    {
        var values = list.Select(o => Long(o, prop)).Where(v => v is > 0).ToList();
        return values.Count == 0 ? null : values.Sum(v => v!.Value);
    }

    // ---------------- Ổ cứng ----------------

    /// <summary>Danh sách ổ vật lý (Storage WMI, không cần admin). Reliability chỉ có khi đọc được (thường cần admin).</summary>
    public static List<DiskReport> ReadDisks(bool withReliability)
    {
        var systemLetter = (Path.GetPathRoot(Environment.SystemDirectory) ?? "C:\\")[0];
        var letters = new Dictionary<string, List<char>>();
        foreach (var p in Query(Storage, "SELECT DiskNumber, DriveLetter FROM MSFT_Partition"))
        {
            var letter = p["DriveLetter"] is char ch ? ch : Long(p, "DriveLetter") is > 0 and var code ? (char)code : '\0';
            if (letter is < 'A' or > 'Z') continue;
            var key = (Long(p, "DiskNumber") ?? -1).ToString();
            if (!letters.TryGetValue(key, out var l)) letters[key] = l = [];
            l.Add(letter);
        }

        var reliability = withReliability ? ReadReliability().ToDictionary(r => r.DeviceId) : new();
        var result = new List<DiskReport>();
        foreach (var d in Query(Storage, "SELECT DeviceId, FriendlyName, Model, MediaType, BusType, Size, HealthStatus, SpindleSpeed FROM MSFT_PhysicalDisk"))
        {
            var id = Str(d, "DeviceId") ?? "";
            var media = (Long(d, "MediaType") ?? 0) switch
            {
                3 => "HDD",
                4 => "SSD",
                _ => Long(d, "SpindleSpeed") is 0 ? "SSD" : "Unknown",
            };
            var bus = (Long(d, "BusType") ?? 0) switch
            {
                1 => "SCSI",
                3 => "ATA",
                6 => "Fibre Channel",
                7 => "USB",
                8 => "RAID",
                10 => "SAS",
                11 => "SATA",
                12 => "SD",
                13 => "MMC",
                17 => "NVMe",
                _ => "",
            };
            var health = (Long(d, "HealthStatus") ?? -1) switch
            {
                0 => "Healthy",
                1 => "Warning",
                2 => "Unhealthy",
                _ => "Unknown",
            };
            var vols = letters.TryGetValue(id, out var l) ? l.OrderBy(c => c).ToList() : [];
            result.Add(new DiskReport(id, Str(d, "FriendlyName") ?? Str(d, "Model") ?? $"Disk {id}", media, bus, Long(d, "Size") ?? 0,
                health, string.Join(" ", vols.Select(c => c + ":")), vols.Contains(systemLetter),
                reliability.GetValueOrDefault(id)));
        }
        return result.OrderBy(r => int.TryParse(r.DeviceId, out var n) ? n : 99).ToList();
    }

    /// <summary>Nhiệt độ, độ mòn, số giờ chạy, lỗi đọc/ghi (SMART). Cần quyền admin; không đủ quyền thì trả rỗng.</summary>
    public static List<DiskReliability> ReadReliability()
    {
        var result = new List<DiskReliability>();
        foreach (var r in Query(Storage, "SELECT DeviceId, Temperature, TemperatureMax, Wear, PowerOnHours, ReadErrorsUncorrected, WriteErrorsUncorrected FROM MSFT_StorageReliabilityCounter"))
        {
            var id = Str(r, "DeviceId");
            if (id == null) continue;
            int? temp = Long(r, "Temperature") is > 0 and < 150 and var t ? (int)t : null;
            int? tmax = Long(r, "TemperatureMax") is > 0 and < 150 and var tm ? (int)tm : null;
            int? wear = Long(r, "Wear") is >= 0 and <= 100 and var w ? (int)w : null;
            result.Add(new DiskReliability(id, temp, tmax, wear, Long(r, "PowerOnHours") is > 0 and var h ? h : null,
                Long(r, "ReadErrorsUncorrected"), Long(r, "WriteErrorsUncorrected")));
        }
        return result;
    }

    // ---------------- Nhật ký Windows ----------------

    /// <summary>Đếm màn hình xanh, tắt máy đột ngột, lỗi phần cứng (WHEA), lỗi ổ đĩa trong nhật ký System.</summary>
    public static SystemEventCounts ReadEvents(int days = 30)
    {
        var ms = (long)TimeSpan.FromDays(days).TotalMilliseconds;
        var time = $"TimeCreated[timediff(@SystemTime) <= {ms}]";
        try
        {
            var bsod = Count($"*[System[Provider[@Name='Microsoft-Windows-WER-SystemErrorReporting'] and EventID=1001 and {time}]]");
            var shutdown = Count($"*[System[Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41 and {time}]]");
            // Chỉ lỗi (Level 1–2); cảnh báo WHEA đã tự sửa (PCIe corrected) rất hay gặp và vô hại.
            var whea = Count($"*[System[Provider[@Name='Microsoft-Windows-WHEA-Logger'] and (Level=1 or Level=2) and {time}]]");
            // disk 7 = bad block, 51 = lỗi khi ghi trang; Ntfs 55 = hỏng cấu trúc hệ thống file.
            var disk = Count($"*[System[Provider[@Name='disk'] and (EventID=7 or EventID=51) and {time}]]")
                       + Count($"*[System[Provider[@Name='Microsoft-Windows-Ntfs' or @Name='Ntfs'] and EventID=55 and {time}]]");
            return new SystemEventCounts(days, bsod, shutdown, whea, disk, true);
        }
        catch (Exception ex) when (ex is EventLogException or UnauthorizedAccessException)
        {
            return SystemEventCounts.Unknown with { Days = days };
        }
    }

    /// <summary>
    /// Từ sau thời điểm này Windows có ghi nhận lần tắt máy không bình thường không (Kernel-Power 41: treo phải tắt nguồn,
    /// màn hình xanh, mất điện). Sự kiện được ghi ở lần khởi động kế tiếp. Không đọc được nhật ký thì trả false.
    /// </summary>
    public static bool UnexpectedShutdownSince(DateTime utc)
    {
        var from = DateTime.SpecifyKind(utc, DateTimeKind.Utc).ToString("yyyy-MM-dd'T'HH:mm:ss.fff'Z'", System.Globalization.CultureInfo.InvariantCulture);
        try
        {
            return Count($"*[System[Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41 and TimeCreated[@SystemTime>'{from}']]]") > 0;
        }
        catch (Exception ex) when (ex is EventLogException or UnauthorizedAccessException)
        {
            return false;
        }
    }

    private static int Count(string xpath)
    {
        using var reader = new EventLogReader(new EventLogQuery("System", PathType.LogName, xpath));
        var n = 0;
        while (n < 999)
        {
            using var e = reader.ReadEvent();
            if (e == null) break;
            n++;
        }
        return n;
    }

    // ---------------- Hiệu năng ----------------

    public static PerformanceSnapshot ReadPerformance(double cpuPercent)
    {
        var (_, total, avail) = SystemInfo.Memory();
        var root = Path.GetPathRoot(Environment.SystemDirectory) ?? "C:\\";
        double freePct = 0;
        long free = 0;
        try
        {
            var d = new DriveInfo(root);
            free = d.TotalFreeSpace;
            freePct = d.TotalSize > 0 ? 100.0 * d.TotalFreeSpace / d.TotalSize : 0;
        }
        catch (IOException) { }
        int processes;
        var all = Process.GetProcesses();
        processes = all.Length;
        foreach (var p in all) p.Dispose();
        return new PerformanceSnapshot(cpuPercent, (long)total, (long)avail, TimeSpan.FromMilliseconds(Environment.TickCount64),
            processes, CountStartupApps(), freePct, free);
    }

    /// <summary>Số app tự chạy cùng Windows (khoá Run + thư mục Startup), bỏ các mục đã tắt trong Task Manager.</summary>
    public static int CountStartupApps()
    {
        const string approved = @"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\";
        var count = 0;
        (RegistryKey Hive, string Run, string Approved)[] runKeys =
        [
            (Registry.CurrentUser, @"Software\Microsoft\Windows\CurrentVersion\Run", approved + "Run"),
            (Registry.LocalMachine, @"Software\Microsoft\Windows\CurrentVersion\Run", approved + "Run"),
            (Registry.LocalMachine, @"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", approved + "Run32"),
        ];
        foreach (var (hive, run, appr) in runKeys)
        {
            try
            {
                using var k = hive.OpenSubKey(run);
                if (k == null) continue;
                using var a = hive.OpenSubKey(appr);
                count += k.GetValueNames().Count(n => n.Length > 0 && !Disabled(a, n));
            }
            catch (System.Security.SecurityException) { }
        }
        foreach (var (folder, hive) in new[]
                 {
                     (Environment.GetFolderPath(Environment.SpecialFolder.Startup), Registry.CurrentUser),
                     (Environment.GetFolderPath(Environment.SpecialFolder.CommonStartup), Registry.LocalMachine),
                 })
        {
            try
            {
                if (!Directory.Exists(folder)) continue;
                using var a = hive.OpenSubKey(approved + "StartupFolder");
                count += Directory.EnumerateFiles(folder)
                    .Select(Path.GetFileName)
                    .Count(n => n != null && !n.Equals("desktop.ini", StringComparison.OrdinalIgnoreCase) && !Disabled(a, n));
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or System.Security.SecurityException) { }
        }
        return count;
    }

    /// <summary>StartupApproved: byte đầu lẻ (03, 07…) là đã tắt.</summary>
    private static bool Disabled(RegistryKey? approved, string name) =>
        approved?.GetValue(name) is byte[] { Length: > 0 } b && (b[0] & 1) == 1;
}
