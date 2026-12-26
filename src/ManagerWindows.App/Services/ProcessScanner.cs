using ManagerWindows.Core.Monitoring;
using ManagerWindows.Platform;

namespace ManagerWindows.App.Services;

/// <summary>
/// Một bảng tiến trình dùng chung cho các vòng chạy nền (ưu tiên CPU, cảnh báo, lịch sử tải), thay vì mỗi vòng tự quét
/// cả máy. % CPU tính từ lần quét trước, tức trong khoảng 5–10 giây gần nhất.
/// </summary>
public sealed class ProcessScanner
{
    private readonly ProcessMonitorSampler _sampler = new();
    private readonly Lock _gate = new();
    private IReadOnlyList<ProcessSample> _last = [];
    private DateTime _at = DateTime.MinValue;

    /// <summary>Dùng lại lần quét gần nhất nếu chưa quá 4 giây.</summary>
    public IReadOnlyList<ProcessSample> Get()
    {
        lock (_gate)
        {
            var age = DateTime.UtcNow - _at;
            if (age >= TimeSpan.Zero && age < TimeSpan.FromSeconds(4)) return _last;
            _last = _sampler.Sample();
            _at = DateTime.UtcNow;
            return _last;
        }
    }
}
