using System.Security.Principal;
using System.Text.Json;
using ManagerWindows.Core.Health;
using ManagerWindows.Ipc;
using ManagerWindows.Platform;

namespace ManagerWindows.App.Services;

/// <summary>
/// Theo dõi nhiệt độ CPU/GPU cho tab Sức khỏe máy và mini monitor. Chỉ chạy khi có nơi đang xem (<see cref="Acquire"/>),
/// đọc ở luồng nền mỗi 2 giây; nơi dùng lấy số mới nhất ở <see cref="Current"/>.
/// Nguồn, theo thứ tự: cảm biến trong app (GPU luôn được; CPU khi app chạy quyền admin và đã cài PawnIO)
/// → dịch vụ nền (quyền SYSTEM) cho CPU → vùng nhiệt ACPI (gần đúng).
/// </summary>
public sealed class ThermalMonitor
{
    public static ThermalMonitor Instance { get; } = new();

    private readonly Lock _gate = new();
    private int _users;
    private CancellationTokenSource? _cts;
    private DateTime _serviceRetryUtc = DateTime.MinValue;

    /// <summary>Số đọc gần nhất (gán nguyên khối nên đọc từ luồng nào cũng được).</summary>
    public ThermalSnapshot Current { get; private set; } = ThermalSnapshot.Empty;

    /// <summary>Không có cảm biến CPU: true nếu nguyên nhân có thể là chưa cài PawnIO.</summary>
    public bool CpuNeedsPawnIo { get; private set; }

    private ThermalMonitor() => SensorReader.Log = ex => Log.Error("Sensors", ex);

    /// <summary>Bắt đầu theo dõi; Dispose kết quả khi thôi xem. Nhiều nơi cùng xem thì chỉ chạy một vòng đọc.</summary>
    public IDisposable Acquire()
    {
        lock (_gate)
        {
            if (_users++ == 0)
            {
                _cts = new CancellationTokenSource();
                var ct = _cts.Token;
                _ = Task.Run(() => LoopAsync(ct), ct);
            }
        }
        return new Release(this);
    }

    private sealed class Release(ThermalMonitor owner) : IDisposable
    {
        private int _done;

        public void Dispose()
        {
            if (Interlocked.Exchange(ref _done, 1) == 1) return;
            lock (owner._gate)
                if (--owner._users == 0)
                {
                    owner._cts?.Cancel();
                    owner._cts = null;
                }
        }
    }

    private async Task LoopAsync(CancellationToken ct)
    {
        var elevated = new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator);
        // Không admin thì thư viện không đọc được CPU: chỉ bật GPU để khỏi thử driver vô ích.
        using var reader = new SensorReader(cpu: elevated, gpu: true);
        using var timer = new PeriodicTimer(TimeSpan.FromSeconds(2));
        do
        {
            try { Current = await ReadOnceAsync(reader, ct); }
            catch (OperationCanceledException) { break; }
            catch (Exception ex) { Log.Error(nameof(ThermalMonitor), ex); }
        }
        while (await WaitAsync(timer, ct));
    }

    private static async Task<bool> WaitAsync(PeriodicTimer timer, CancellationToken ct)
    {
        try { return await timer.WaitForNextTickAsync(ct); }
        catch (OperationCanceledException) { return false; }
    }

    private async Task<ThermalSnapshot> ReadOnceAsync(SensorReader reader, CancellationToken ct)
    {
        var local = reader.Read();
        if (local.CpuC != null)
        {
            CpuNeedsPawnIo = false;
            return local;
        }

        // Dịch vụ nền: bản portable / service cũ không có thì thử lại sau 1 phút cho đỡ tốn.
        if (DateTime.UtcNow >= _serviceRetryUtc)
        {
            var reply = await AppHost.Current.Service.SendAsync(IpcCommands.GetTemperatures, ct: ct);
            var remote = reply is { Ok: true, Data: { } d } ? d.Deserialize<ThermalSnapshot>(IpcConstants.Json) : null;
            if (remote?.CpuC != null)
            {
                CpuNeedsPawnIo = false;
                return local with { CpuC = remote.CpuC, CpuMaxCoreC = remote.CpuMaxCoreC, CpuSource = "sensor" };
            }
            if (remote == null) _serviceRetryUtc = DateTime.UtcNow.AddMinutes(1);
        }

        CpuNeedsPawnIo = !SensorReader.PawnIoInstalled();
        var acpi = SensorReader.AcpiCpuTemperature();
        return acpi == null ? local : local with { CpuC = acpi, CpuSource = "acpi" };
    }
}
