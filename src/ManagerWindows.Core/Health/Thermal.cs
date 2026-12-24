using ManagerWindows.Core.Monitoring;

namespace ManagerWindows.Core.Health;

/// <summary>Nhiệt độ một card đồ hoạ (°C); null = card không báo cảm biến đó.</summary>
public sealed record GpuTemp(string Name, double? CoreC, double? HotSpotC, double? MemoryC)
{
    /// <summary>Số đại diện để so ngưỡng: nhân GPU (hot spot thường cao hơn 10–20 °C nên không dùng).</summary>
    public double? MainC => CoreC ?? HotSpotC;
}

/// <summary>
/// Nhiệt độ đọc được lúc <see cref="AtUtc"/>. CpuSource: "sensor" (cảm biến trong CPU, chính xác) |
/// "acpi" (vùng nhiệt ACPI của bo mạch, chỉ gần đúng) | null (không đọc được).
/// </summary>
public sealed record ThermalSnapshot(double? CpuC, double? CpuMaxCoreC, string? CpuSource, IReadOnlyList<GpuTemp> Gpus, DateTime AtUtc)
{
    public static readonly ThermalSnapshot Empty = new(null, null, null, [], DateTime.MinValue);
}

/// <summary>Một app (gộp các tiến trình cùng tên) đang dùng CPU/GPU, để chỉ ra cái gì làm nóng máy.</summary>
public sealed record HeatSource(string Name, int Processes, double CpuPercent, double GpuPercent)
{
    public double Load => CpuPercent + GpuPercent;
}

public static class Thermal
{
    /// <summary>
    /// Chọn nhiệt độ CPU đại diện từ các cảm biến của LibreHardwareMonitor:
    /// Intel "CPU Package", AMD "Core (Tctl/Tdie)", rồi "Core Max", cuối cùng là cảm biến nóng nhất.
    /// Bỏ số vô lý (≤ 0 hoặc ≥ 125 °C: cảm biến chưa sẵn sàng / lỗi đọc).
    /// </summary>
    public static double? PickCpu(IEnumerable<(string Name, double Value)> sensors)
    {
        var valid = sensors.Where(s => s.Value is > 0 and < 125).ToList();
        if (valid.Count == 0) return null;
        foreach (var preferred in new[] { "CPU Package", "Core (Tctl/Tdie)", "Core (Tctl)", "Core (Tdie)", "Core Max" })
            if (valid.FirstOrDefault(s => s.Name.Equals(preferred, StringComparison.OrdinalIgnoreCase)) is { Name: not null } hit)
                return hit.Value;
        // Bỏ "Distance to TjMax" (khoảng cách tới ngưỡng, không phải nhiệt độ).
        var temps = valid.Where(s => !s.Name.Contains("Distance", StringComparison.OrdinalIgnoreCase)).ToList();
        return temps.Count == 0 ? null : temps.Max(s => s.Value);
    }

    /// <summary>Nhân nóng nhất (Intel "Core #n", "Core Max"); null nếu không có.</summary>
    public static double? MaxCore(IEnumerable<(string Name, double Value)> sensors)
    {
        var cores = sensors.Where(s => s.Value is > 0 and < 125
                                       && s.Name.StartsWith("Core", StringComparison.OrdinalIgnoreCase)
                                       && !s.Name.Contains("Distance", StringComparison.OrdinalIgnoreCase)
                                       && !s.Name.Contains("Average", StringComparison.OrdinalIgnoreCase)).ToList();
        return cores.Count == 0 ? null : cores.Max(s => s.Value);
    }

    /// <summary>
    /// Ngưỡng CPU: laptop/desktop hiện nay chạy 85–95 °C khi tải nặng vẫn trong giới hạn, nhưng kéo dài thì nóng máy
    /// và tự hạ xung; từ 95 °C là sát ngưỡng tự ngắt (TjMax ~100 °C).
    /// </summary>
    public static string CpuLevel(double c) => c >= 95 ? HealthLevel.Critical : c >= 85 ? HealthLevel.Warn : HealthLevel.Ok;

    /// <summary>Ngưỡng GPU (nhân): NVIDIA/AMD hạ xung quanh 83–90 °C.</summary>
    public static string GpuLevel(double c) => c >= 90 ? HealthLevel.Critical : c >= 83 ? HealthLevel.Warn : HealthLevel.Ok;

    /// <summary>
    /// App ngốn CPU/GPU nhất: gộp tiến trình cùng tên, % CPU so với toàn máy, % GPU lấy engine bận nhất của từng tiến trình
    /// (như Task Manager) rồi lấy tiến trình cao nhất trong nhóm. Bỏ "Idle" và app gần như không dùng gì.
    /// </summary>
    public static List<HeatSource> TopHeatSources(IEnumerable<ProcessSample> processes, IReadOnlyDictionary<int, double> gpuByPid, int count, double minLoad = 1)
    {
        return processes
            .Where(p => p.Pid > 0 && !p.Name.Equals("Idle", StringComparison.OrdinalIgnoreCase))
            .GroupBy(p => p.Name, StringComparer.OrdinalIgnoreCase)
            .Select(g => new HeatSource(
                g.First().Name,
                g.Count(),
                Math.Min(100, g.Sum(p => p.CpuPercent)),
                Math.Min(100, g.Select(p => gpuByPid.GetValueOrDefault(p.Pid)).DefaultIfEmpty(0).Max())))
            .Where(h => h.Load >= minLoad)
            .OrderByDescending(h => h.Load)
            .Take(count)
            .ToList();
    }
}
