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
    /// <summary>Số nơi đang hiện nhiệt độ cho người dùng xem (không tính lịch sử tải chạy nền).</summary>
    private int _viewers;
    private string? _lastError;
    private CancellationTokenSource? _cts;
    private DateTime _serviceRetryUtc = DateTime.MinValue;

    /// <summary>Số đọc gần nhất (gán nguyên khối nên đọc từ luồng nào cũng được).</summary>
    public ThermalSnapshot Current { get; private set; } = ThermalSnapshot.Empty;

    /// <summary>Không có cảm biến CPU: true nếu nguyên nhân có thể là chưa cài PawnIO.</summary>
    public bool CpuNeedsPawnIo { get; private set; }

    private ThermalMonitor() => SensorReader.Log = ex => Log.Error("Sensors", ex);

    /// <summary>Bắt đầu theo dõi; Dispose kết quả khi thôi xem. Nhiều nơi cùng xem thì chỉ chạy một vòng đọc.</summary>
    /// <param name="background">Chỉ để ghi lịch sử: đọc mỗi 10 giây và bỏ vùng nhiệt ACPI (mỗi lần hỏi là một truy vấn WMI tốn CPU).</param>
    public IDisposable Acquire(bool background = false)
    {
        lock (_gate)
        {
            if (!background) _viewers++;
            if (_users++ == 0)
            {
                _cts = new CancellationTokenSource();
                var ct = _cts.Token;
                _ = Task.Run(() => LoopAsync(ct), ct);
            }
        }
        return new Release(this, background);
    }

    private sealed class Release(ThermalMonitor owner, bool background) : IDisposable
    {
        private int _done;

        public void Dispose()
        {
            if (Interlocked.Exchange(ref _done, 1) == 1) return;
            lock (owner._gate)
            {
                if (!background) owner._viewers--;
                if (--owner._users > 0) return;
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
            // Không ai đang xem: đọc thưa (nơi xem vừa mở thì nhịp 2 giây kế tiếp sẽ đọc ngay).
            if (Volatile.Read(ref _viewers) == 0 && (DateTime.UtcNow - Current.AtUtc).TotalSeconds < 9) continue;
            try { Current = await ReadOnceAsync(reader, ct); }
            catch (OperationCanceledException) { break; }
            catch (Exception ex)
            {
                // Lỗi lặp lại mỗi 2 giây: chỉ ghi lần đầu để log không phình.
                if (_lastError != ex.Message) Log.Error(nameof(ThermalMonitor), ex);
                _lastError = ex.Message;
            }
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
        if (Volatile.Read(ref _viewers) == 0) return local;
        var acpi = SensorReader.AcpiCpuTemperature();
        return acpi == null ? local : local with { CpuC = acpi, CpuSource = "acpi" };
    }
}
