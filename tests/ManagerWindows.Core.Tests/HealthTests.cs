using ManagerWindows.Core.Health;

namespace ManagerWindows.Core.Tests;

public class HealthTests
{
    private static readonly PerformanceSnapshot GoodPerf =
        new(10, 16L << 30, 10L << 30, TimeSpan.FromHours(5), 200, 5, 50, 200L << 30);

    private static DiskReport Disk(string health = "Healthy", string media = "SSD", bool system = true, DiskReliability? r = null) =>
        new("0", "Samsung 980", media, "NVMe", 512L << 30, health, "C:", system, r);

    private static HealthInput Input(BatteryReport? b = null, DiskReport[]? disks = null, SystemEventCounts? e = null, PerformanceSnapshot? p = null) =>
        new(b ?? BatteryReport.None, disks ?? [Disk()], e ?? new SystemEventCounts(30, 0, 0, 0, 0, true), p ?? GoodPerf);

    [Fact]
    public void Healthy_machine_scores_100_and_good()
    {
        var r = HealthEvaluator.Evaluate(Input());
        Assert.Equal(100, r.Score);
        Assert.Equal("good", r.Grade);
        Assert.DoesNotContain(r.Findings, f => f.Level is HealthLevel.Critical or HealthLevel.Warn);
    }

    [Theory]
    [InlineData(50000, 45000, 90, HealthLevel.Ok)]
    [InlineData(50000, 30000, 60, HealthLevel.Warn)]
    [InlineData(50000, 20000, 40, HealthLevel.Critical)]
    public void Battery_wear_levels(long design, long full, int pct, string level)
    {
        var b = new BatteryReport(true, "BAT", "Li-ion", 80, true, false, design, full, 300, null);
        Assert.Equal(pct, (int)Math.Round(b.HealthPercent!.Value));
        var f = Assert.Single(HealthEvaluator.Evaluate(Input(b)).Findings, x => x.Category == HealthEvaluator.Battery);
        Assert.Equal(level, f.Level);
        Assert.Equal(pct.ToString(), f.Args["pct"]);
    }

    [Fact]
    public void Battery_without_capacity_data_is_not_judged()
    {
        var b = new BatteryReport(true, null, null, 50, false, false, null, null, null, 120);
        Assert.Null(b.HealthPercent);
        Assert.DoesNotContain(HealthEvaluator.Evaluate(Input(b)).Findings, x => x.Category == HealthEvaluator.Battery);
        // Dung lượng đầy lớn hơn thiết kế (pin mới) không vượt 100%.
        Assert.Equal(100, new BatteryReport(true, null, null, null, null, null, 40000, 42000, null, null).HealthPercent);
    }

    [Fact]
    public void Failing_disk_is_critical_and_blocks_good_grade()
    {
        var r = HealthEvaluator.Evaluate(Input(disks: [Disk("Unhealthy")]));
        Assert.Equal(HealthLevel.Critical, r.Findings[0].Level);
        Assert.Equal("Health_F_DiskUnhealthy", r.Findings[0].Key);
        Assert.NotEqual("good", r.Grade);
    }

    [Fact]
    public void Smart_wear_temperature_and_errors()
    {
        var hot = new DiskReliability("0", 78, 80, 92, 12000, 3, 0);
        var keys = HealthEvaluator.Evaluate(Input(disks: [Disk(r: hot)])).Findings.Select(f => f.Key).ToList();
        Assert.Contains("Health_F_DiskWorn", keys);
        Assert.Contains("Health_F_DiskHot", keys);
        Assert.Contains("Health_F_DiskErrors", keys);

        // 55 °C bình thường với SSD nhưng nóng với HDD.
        var warm = new DiskReliability("0", 55, null, null, null, 0, 0);
        Assert.DoesNotContain(HealthEvaluator.Evaluate(Input(disks: [Disk(r: warm)])).Findings, f => f.Key.StartsWith("Health_F_DiskW"));
        Assert.Contains(HealthEvaluator.Evaluate(Input(disks: [Disk(media: "HDD", r: warm)])).Findings, f => f.Key == "Health_F_DiskWarm");
    }

    [Fact]
    public void Event_log_counts()
    {
        var r = HealthEvaluator.Evaluate(Input(e: new SystemEventCounts(30, 3, 2, 1, 0, true)));
        Assert.Contains(r.Findings, f => f.Key == "Health_F_Bsod" && f.Level == HealthLevel.Critical);
        Assert.DoesNotContain(r.Findings, f => f.Key == "Health_F_Shutdowns"); // 1–2 lần là bình thường
        Assert.Contains(r.Findings, f => f.Key == "Health_F_Whea");

        // Không đọc được nhật ký thì không trừ điểm.
        Assert.Equal(100, HealthEvaluator.Evaluate(Input(e: SystemEventCounts.Unknown)).Score);
    }

    [Fact]
    public void Performance_findings_point_to_tabs()
    {
        var p = new PerformanceSnapshot(30, 4L << 30, 200L << 20, TimeSpan.FromDays(12), 300, 20, 8, 10L << 30);
        var r = HealthEvaluator.Evaluate(Input(disks: [Disk(media: "HDD")], p: p));
        var keys = r.Findings.Select(f => f.Key).ToList();
        Assert.Contains("Health_F_CFull", keys);
        Assert.Contains("Health_F_RamSmall", keys);
        Assert.Contains("Health_F_RamHigh", keys);
        Assert.Contains("Health_F_Uptime", keys);
        Assert.Contains("Health_F_Startup", keys);
        Assert.Contains("Health_F_SystemHdd", keys);
        Assert.Equal("cleanup", r.Findings.First(f => f.Key == "Health_F_CFull").Tab);
        // Nặng nhất lên đầu.
        Assert.Equal(HealthLevel.Critical, r.Findings[0].Level);
        Assert.InRange(r.Score, 0, 99);
    }

    [Theory]
    [InlineData(120, "slow")]
    [InlineData(520, "sata")]
    [InlineData(3200, "fast")]
    public void Disk_speed_rating(double mbps, string rating) => Assert.Equal(rating, HealthEvaluator.RateDiskSpeed(mbps));
}
