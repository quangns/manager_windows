namespace ManagerWindows.Core.Health;

/// <summary>Pin laptop. Dung lượng tính bằng mWh (theo WMI root\WMI); null = máy không cho đọc.</summary>
public sealed record BatteryReport(
    bool Present,
    string? Name,
    string? Chemistry,
    int? ChargePercent,
    bool? OnAc,
    bool? Charging,
    long? DesignCapacityMWh,
    long? FullChargeCapacityMWh,
    int? CycleCount,
    int? EstimatedMinutes)
{
    public static readonly BatteryReport None = new(false, null, null, null, null, null, null, null, null, null);

    /// <summary>% dung lượng còn lại so với lúc mới (độ chai ngược lại). Null nếu không đủ số liệu hoặc số liệu vô lý.</summary>
    public double? HealthPercent =>
        DesignCapacityMWh is > 0 && FullChargeCapacityMWh is > 0
            ? Math.Min(100, FullChargeCapacityMWh.Value * 100.0 / DesignCapacityMWh.Value)
            : null;
}

/// <summary>Chỉ số độ bền ổ (SMART qua MSFT_StorageReliabilityCounter). Đọc được cần quyền admin.</summary>
public sealed record DiskReliability(
    string DeviceId,
    int? TemperatureC,
    int? TemperatureMaxC,
    int? WearPercent,
    long? PowerOnHours,
    long? ReadErrorsUncorrected,
    long? WriteErrorsUncorrected);

/// <summary>Một ổ vật lý. MediaType: SSD | HDD | Unknown. Health: Healthy | Warning | Unhealthy | Unknown.</summary>
public sealed record DiskReport(
    string DeviceId,
    string Name,
    string MediaType,
    string BusType,
    long SizeBytes,
    string Health,
    string Volumes,
    bool IsSystem,
    DiskReliability? Reliability);

/// <summary>Sự kiện bất thường trong nhật ký Windows (System) trong <see cref="Days"/> ngày gần nhất.</summary>
public sealed record SystemEventCounts(int Days, int BlueScreens, int UnexpectedShutdowns, int HardwareErrors, int DiskErrors, bool Readable)
{
    public static readonly SystemEventCounts Unknown = new(30, 0, 0, 0, 0, false);
}

/// <summary>Tình trạng tải hiện tại của máy.</summary>
public sealed record PerformanceSnapshot(
    double CpuPercent,
    long RamTotalBytes,
    long RamAvailableBytes,
    TimeSpan Uptime,
    int ProcessCount,
    int StartupApps,
    double SystemDriveFreePercent,
    long SystemDriveFreeBytes)
{
    public double RamUsedPercent => RamTotalBytes > 0 ? 100.0 * (RamTotalBytes - RamAvailableBytes) / RamTotalBytes : 0;
}

/// <summary>Đầu vào để chấm điểm sức khỏe máy.</summary>
public sealed record HealthInput(
    BatteryReport Battery,
    IReadOnlyList<DiskReport> Disks,
    SystemEventCounts Events,
    PerformanceSnapshot Performance,
    ThermalSnapshot? Thermal = null);

/// <summary>Mức của một nhận xét: critical | warn | info | ok.</summary>
public static class HealthLevel
{
    public const string Critical = "critical";
    public const string Warn = "warn";
    public const string Info = "info";
    public const string Ok = "ok";
}

/// <summary>
/// Một nhận xét. Key là khoá chuỗi giao diện (Health_F_*), Args điền vào chuỗi; Tab là tab nên mở để xử lý (có thể null).
/// Penalty là số điểm bị trừ.
/// </summary>
public sealed record HealthFinding(string Category, string Level, string Key, IReadOnlyDictionary<string, string> Args, int Penalty, string? Tab = null);

/// <summary>Kết quả: điểm 0–100, xếp loại good | fair | poor, danh sách nhận xét nặng nhất trước.</summary>
public sealed record HealthResult(int Score, string Grade, IReadOnlyList<HealthFinding> Findings);
