using System.Management;
using System.Runtime.InteropServices;
using System.Runtime.Versioning;
using LibreHardwareMonitor.Hardware;
using ManagerWindows.Core.Health;
using Microsoft.Win32;

namespace ManagerWindows.Platform;

/// <summary>
/// Đọc nhiệt độ CPU / GPU bằng LibreHardwareMonitor.
/// - GPU (NVIDIA qua NVAPI, AMD qua ADL, Intel Arc): đọc được với quyền thường.
/// - CPU: cần quyền admin VÀ driver PawnIO đã cài (driver ký số, thay cho WinRing0 bị Windows Defender chặn).
///   Thiếu một trong hai thì CPU trả null; app dùng tạm vùng nhiệt ACPI (<see cref="AcpiCpuTemperature"/>).
/// Không an toàn đa luồng: gọi <see cref="Read"/> từ một luồng (hoặc có khoá).
/// </summary>
[SupportedOSPlatform("windows")]
public sealed class SensorReader : IDisposable
{
    private readonly bool _cpu, _gpu;
    private Computer? _computer;
    private bool _failed;

    public SensorReader(bool cpu = true, bool gpu = true) => (_cpu, _gpu) = (cpu, gpu);

    private Computer? Open()
    {
        if (_computer != null || _failed) return _computer;
        try
        {
            var c = new Computer { IsCpuEnabled = _cpu, IsGpuEnabled = _gpu };
            c.Open();
            _computer = c;
        }
        catch (Exception ex)
        {
            // Thư viện gọi driver / API hãng: lỗi gì cũng không được làm sập app, chỉ là không có nhiệt độ.
            Log?.Invoke(ex);
            _failed = true;
        }
        return _computer;
    }

    /// <summary>Ghi lỗi (do nơi dùng gán, ví dụ log của app/service).</summary>
    public static Action<Exception>? Log { get; set; }

    public ThermalSnapshot Read()
    {
        var computer = Open();
        if (computer == null) return ThermalSnapshot.Empty with { AtUtc = DateTime.UtcNow };
        var cpuSensors = new List<(string, double)>();
        var gpus = new List<GpuTemp>();
        try
        {
            foreach (var hw in computer.Hardware)
            {
                hw.Update();
                foreach (var sub in hw.SubHardware) sub.Update();
                var temps = hw.Sensors.Concat(hw.SubHardware.SelectMany(s => s.Sensors))
                    .Where(s => s.SensorType == SensorType.Temperature && s.Value is { } v && !float.IsNaN(v))
                    .Select(s => (s.Name, (double)s.Value!.Value))
                    .ToList();
                switch (hw.HardwareType)
                {
                    case HardwareType.Cpu:
                        cpuSensors.AddRange(temps);
                        break;
                    case HardwareType.GpuNvidia or HardwareType.GpuAmd or HardwareType.GpuIntel:
                        double? Find(params string[] names) =>
                            temps.Where(t => names.Any(n => t.Item1.Equals(n, StringComparison.OrdinalIgnoreCase)) && t.Item2 is > 0 and < 125)
                                .Select(t => (double?)t.Item2).FirstOrDefault();
                        var g = new GpuTemp(hw.Name, Find("GPU Core"), Find("GPU Hot Spot", "GPU Hotspot"), Find("GPU Memory Junction", "GPU Memory"));
                        if (g.CoreC != null || g.HotSpotC != null) gpus.Add(g);
                        break;
                }
            }
        }
        catch (Exception ex)
        {
            Log?.Invoke(ex);
        }
        var cpu = Thermal.PickCpu(cpuSensors);
        return new ThermalSnapshot(cpu, cpu == null ? null : Thermal.MaxCore(cpuSensors), cpu == null ? null : "sensor", gpus, DateTime.UtcNow);
    }

    public void Dispose()
    {
        try { _computer?.Close(); }
        catch (Exception ex) { Log?.Invoke(ex); }
        _computer = null;
    }

    /// <summary>Driver PawnIO đã cài chưa (cần để đọc nhiệt độ CPU).</summary>
    public static bool PawnIoInstalled()
    {
        try
        {
            using var k = Registry.LocalMachine.OpenSubKey(@"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO");
            return k != null;
        }
        catch (System.Security.SecurityException) { return false; }
    }

    /// <summary>
    /// Vùng nhiệt ACPI (bộ đếm hiệu năng Thermal Zone Information, không cần admin). Trên laptop thường gần với nhiệt CPU,
    /// trên máy bàn có khi là số cố định vô nghĩa — chỉ dùng khi không có cảm biến CPU, và ghi rõ là "gần đúng".
    /// </summary>
    public static double? AcpiCpuTemperature()
    {
        try
        {
            using var searcher = new ManagementObjectSearcher(@"root\cimv2",
                "SELECT HighPrecisionTemperature, Temperature FROM Win32_PerfFormattedData_Counters_ThermalZoneInformation");
            double? max = null;
            foreach (var o in searcher.Get())
                using (o)
                {
                    // HighPrecisionTemperature: phần mười độ Kelvin; Temperature: độ Kelvin.
                    double? c = o["HighPrecisionTemperature"] is { } hp && Convert.ToDouble(hp) > 0 ? Convert.ToDouble(hp) / 10 - 273.15
                        : o["Temperature"] is { } t && Convert.ToDouble(t) > 0 ? Convert.ToDouble(t) - 273.15 : null;
                    // 27,85 °C (301 K) là giá trị mặc định của nhiều BIOS khi không có cảm biến thật.
                    if (c is > 15 and < 120 && Math.Abs(c.Value - 27.85) > 0.2) max = Math.Max(max ?? 0, c.Value);
                }
            return max;
        }
        catch (Exception ex) when (ex is ManagementException or COMException or UnauthorizedAccessException or FormatException or InvalidCastException)
        {
            return null;
        }
    }
}
