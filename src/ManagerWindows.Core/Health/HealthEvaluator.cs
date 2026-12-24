using System.Globalization;

namespace ManagerWindows.Core.Health;

/// <summary>
/// Chấm điểm sức khỏe máy từ số liệu thật: pin chai, ổ cứng báo lỗi/mòn/nóng, màn hình xanh, tắt máy đột ngột,
/// lỗi phần cứng, ổ C đầy, RAM, thời gian chạy liên tục, số app khởi động cùng Windows.
/// Điểm bắt đầu từ 100, mỗi vấn đề trừ một số điểm; không có số liệu thì không trừ (không đoán).
/// </summary>
public static class HealthEvaluator
{
    public const string Battery = "battery";
    public const string Disk = "disk";
    public const string Stability = "stability";
    public const string Performance = "performance";
    public const string Temperature = "temperature";

    public static HealthResult Evaluate(HealthInput input)
    {
        var f = new List<HealthFinding>();
        EvaluateBattery(input.Battery, f);
        foreach (var d in input.Disks) EvaluateDisk(d, f);
        EvaluateEvents(input.Events, f);
        EvaluatePerformance(input.Performance, input.Disks, f);
        if (input.Thermal != null) EvaluateThermal(input.Thermal, f);

        var score = Math.Clamp(100 - f.Sum(x => x.Penalty), 0, 100);
        // Còn vấn đề nghiêm trọng thì không xếp "tốt" dù điểm cao.
        var hasCritical = f.Any(x => x.Level == HealthLevel.Critical);
        var grade = score >= 85 && !hasCritical ? "good" : score >= 60 ? "fair" : "poor";
        var ordered = f.OrderBy(x => Rank(x.Level)).ThenByDescending(x => x.Penalty).ToList();
        return new HealthResult(score, grade, ordered);
    }

    private static int Rank(string level) => level switch
    {
        HealthLevel.Critical => 0,
        HealthLevel.Warn => 1,
        HealthLevel.Info => 2,
        _ => 3,
    };

    private static Dictionary<string, string> A(params (string K, object V)[] args) =>
        args.ToDictionary(a => a.K, a => Convert.ToString(a.V, CultureInfo.InvariantCulture) ?? "");

    internal static void EvaluateBattery(BatteryReport b, List<HealthFinding> f)
    {
        if (!b.Present) return;
        if (b.HealthPercent is { } h)
        {
            var pct = (int)Math.Round(h);
            if (h < 50) f.Add(new(Battery, HealthLevel.Critical, "Health_F_BatteryBad", A(("pct", pct)), 15));
            else if (h < 70) f.Add(new(Battery, HealthLevel.Warn, "Health_F_BatteryWorn", A(("pct", pct)), 8));
            else f.Add(new(Battery, HealthLevel.Ok, "Health_F_BatteryOk", A(("pct", pct)), 0));
        }
        if (b.CycleCount is > 800)
            f.Add(new(Battery, HealthLevel.Warn, "Health_F_BatteryCycles", A(("cycles", b.CycleCount.Value)), 3));
    }

    internal static void EvaluateDisk(DiskReport d, List<HealthFinding> f)
    {
        var name = d.Name;
        switch (d.Health)
        {
            case "Unhealthy":
                f.Add(new(Disk, HealthLevel.Critical, "Health_F_DiskUnhealthy", A(("disk", name)), 30));
                break;
            case "Warning":
                f.Add(new(Disk, HealthLevel.Critical, "Health_F_DiskWarning", A(("disk", name)), 20));
                break;
        }

        if (d.Reliability is not { } r) return;
        if (r.WearPercent is { } wear)
        {
            if (wear >= 90) f.Add(new(Disk, HealthLevel.Critical, "Health_F_DiskWorn", A(("disk", name), ("pct", wear)), 20));
            else if (wear >= 70) f.Add(new(Disk, HealthLevel.Warn, "Health_F_DiskWearing", A(("disk", name), ("pct", wear)), 8));
        }
        if (r.TemperatureC is { } t and > 0)
        {
            // HDD chịu nhiệt kém hơn SSD/NVMe.
            var (hot, veryHot) = d.MediaType == "HDD" ? (50, 60) : (65, 75);
            if (t >= veryHot) f.Add(new(Disk, HealthLevel.Critical, "Health_F_DiskHot", A(("disk", name), ("temp", t)), 10));
            else if (t >= hot) f.Add(new(Disk, HealthLevel.Warn, "Health_F_DiskWarm", A(("disk", name), ("temp", t)), 4));
        }
        var errors = (r.ReadErrorsUncorrected ?? 0) + (r.WriteErrorsUncorrected ?? 0);
        if (errors > 0)
            f.Add(new(Disk, HealthLevel.Warn, "Health_F_DiskErrors", A(("disk", name), ("count", errors)), 10));
    }

    internal static void EvaluateEvents(SystemEventCounts e, List<HealthFinding> f)
    {
        if (!e.Readable) return;
        if (e.BlueScreens > 0)
            f.Add(new(Stability, e.BlueScreens >= 3 ? HealthLevel.Critical : HealthLevel.Warn, "Health_F_Bsod",
                A(("count", e.BlueScreens), ("days", e.Days)), e.BlueScreens >= 3 ? 20 : 10));
        // Một vài lần mất điện / giữ nút nguồn là bình thường.
        if (e.UnexpectedShutdowns > 2)
            f.Add(new(Stability, HealthLevel.Warn, "Health_F_Shutdowns", A(("count", e.UnexpectedShutdowns), ("days", e.Days)), 5));
        if (e.HardwareErrors > 0)
            f.Add(new(Stability, HealthLevel.Warn, "Health_F_Whea", A(("count", e.HardwareErrors), ("days", e.Days)), 10));
        if (e.DiskErrors > 0)
            f.Add(new(Stability, HealthLevel.Warn, "Health_F_DiskEvents", A(("count", e.DiskErrors), ("days", e.Days)), 10));
    }

    internal static void EvaluatePerformance(PerformanceSnapshot p, IReadOnlyList<DiskReport> disks, List<HealthFinding> f)
    {
        if (p.SystemDriveFreeBytes > 0 || p.SystemDriveFreePercent > 0)
        {
            var pct = (int)Math.Round(p.SystemDriveFreePercent);
            if (p.SystemDriveFreePercent < 10)
                f.Add(new(Performance, HealthLevel.Critical, "Health_F_CFull", A(("pct", pct)), 10, "cleanup"));
            else if (p.SystemDriveFreePercent < 15)
                f.Add(new(Performance, HealthLevel.Warn, "Health_F_CLow", A(("pct", pct)), 5, "cleanup"));
        }

        var gb = p.RamTotalBytes / (1024.0 * 1024 * 1024);
        if (p.RamTotalBytes > 0 && gb < 7.5)
            f.Add(new(Performance, HealthLevel.Info, "Health_F_RamSmall", A(("gb", (int)Math.Round(gb))), 5));
        if (p.RamUsedPercent >= 90)
            f.Add(new(Performance, HealthLevel.Warn, "Health_F_RamHigh", A(("pct", (int)Math.Round(p.RamUsedPercent))), 5, "processes"));

        if (p.Uptime.TotalDays >= 7)
            f.Add(new(Performance, HealthLevel.Info, "Health_F_Uptime", A(("days", (int)p.Uptime.TotalDays)), 3));
        if (p.StartupApps > 15)
            f.Add(new(Performance, HealthLevel.Info, "Health_F_Startup", A(("count", p.StartupApps)), 3));

        if (disks.FirstOrDefault(d => d.IsSystem) is { MediaType: "HDD" })
            f.Add(new(Performance, HealthLevel.Info, "Health_F_SystemHdd", A(), 5));
    }

    internal static void EvaluateThermal(ThermalSnapshot t, List<HealthFinding> f)
    {
        // ACPI chỉ gần đúng (có máy báo cố định 27,8 °C) nên không chấm điểm theo nó.
        if (t.CpuC is { } cpu && t.CpuSource == "sensor")
        {
            var level = Thermal.CpuLevel(cpu);
            if (level != HealthLevel.Ok)
                f.Add(new(Temperature, level, level == HealthLevel.Critical ? "Health_F_CpuHot" : "Health_F_CpuWarm",
                    A(("temp", (int)Math.Round(cpu))), level == HealthLevel.Critical ? 10 : 4));
        }
        foreach (var g in t.Gpus)
        {
            if (g.MainC is not { } c) continue;
            var level = Thermal.GpuLevel(c);
            if (level != HealthLevel.Ok)
                f.Add(new(Temperature, level, level == HealthLevel.Critical ? "Health_F_GpuHot" : "Health_F_GpuWarm",
                    A(("gpu", g.Name), ("temp", (int)Math.Round(c))), level == HealthLevel.Critical ? 10 : 4));
        }
    }

    /// <summary>Đánh giá tốc độ đọc tuần tự (MB/s): slow (kiểu HDD) | sata (SSD SATA) | fast (NVMe).</summary>
    public static string RateDiskSpeed(double readMBps) => readMBps switch
    {
        < 200 => "slow",
        < 1000 => "sata",
        _ => "fast",
    };
}
