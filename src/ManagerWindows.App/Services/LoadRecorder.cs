using System.Diagnostics;
using ManagerWindows.App.ViewModels;
using ManagerWindows.Core.Monitoring;
using ManagerWindows.Core.Priority;
using ManagerWindows.Platform;

namespace ManagerWindows.App.Services;

/// <summary>
/// "Hộp đen" của máy: mỗi 10 giây ghi tải CPU/GPU/RAM/ổ đĩa/nhiệt độ và các app dùng nhiều nhất xuống đĩa ngay,
/// để sau khi máy nóng, đơ hoặc treo phải tắt nguồn vẫn xem lại được app nào chiếm tài nguyên trước đó.
/// Khi CPU quá tải / máy quá nóng: báo ở khay và đưa app nền gây ra vào <see cref="Overloading"/>
/// cho <see cref="PriorityController"/> tạm hạ ưu tiên; hết quá tải thì tự trả lại.
/// </summary>
public sealed class LoadRecorder(AppHost host) : BackgroundLoop
{
    private const int IntervalSeconds = 10;
    private static readonly IReadOnlySet<string> None = new HashSet<string>();

    private readonly CpuMeter _cpu = new();
    private readonly LoadIncidentTracker _tracker = new();
    private readonly Dictionary<LoadProblem, DateTime> _notified = [];
    private readonly int _session = Process.GetCurrentProcess().SessionId;
    private readonly string _windowsDir = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
    private DiskMeter? _disk;
    private GpuMeter? _gpu;
    private long _runId;
    private bool _primed;
    private double _lastAwake;
    private LoadSample? _last;
    private DateTime _lastKept = DateTime.MinValue, _lastPurge = DateTime.MinValue;
    private IDisposable? _thermal;
    private DateTime _thermalNeeded = DateTime.MinValue;

    /// <summary>Tên app nền đang bị tạm hạ ưu tiên (gán nguyên khối nên đọc từ luồng nào cũng được).</summary>
    public IReadOnlySet<string> Overloading { get; private set; } = None;

    protected override TimeSpan Interval => TimeSpan.FromSeconds(IntervalSeconds);

    protected override void Tick(CancellationToken ct)
    {
        var opt = host.Config.LoadHistory;
        var now = DateTime.UtcNow;
        if (!opt.Enabled)
        {
            if (_runId != 0) CloseRun(now);
            return;
        }
        if (_runId == 0) OpenRun(now);

        var awake = SystemInfo.AwakeSeconds();
        var awakeGap = awake - _lastAwake;
        _lastAwake = awake;

        var groups = ProcessGrouping.Group(host.Processes.Get(), _session, _windowsDir);
        var cpu = _cpu.Sample();
        var disk = (_disk ??= new DiskMeter()).Sample();
        var (gpu, gpuByPid) = (_gpu ??= new GpuMeter()).SampleWithProcesses();
        if (!_primed) { _primed = true; return; } // lần đo đầu chưa có mốc để tính %

        var (cpuTemp, gpuTemp) = Temperatures(cpu, gpu, now);
        var sample = new LoadSample(now, Math.Round(cpu, 1), gpu is { } g ? Math.Round(g, 1) : null, Math.Round(100 - SystemInfo.Memory().FreePercent, 1),
            Math.Round(disk.BusyPercent, 1), cpuTemp, gpuTemp, groups.Sum(x => x.Count), groups.Sum(x => x.Threads),
            LoadHistory.TopApps(groups, gpuByPid, x => RunningApps.Describe(x.Name, x.Path)));

        if (_last is { } before && LoadHistory.IsStall(awakeGap, before, sample)) RecordStall(before, now, awakeGap);
        _last = sample;

        var changes = _tracker.Update(sample, opt);
        // Lúc quá tải giữ mọi lần ghi; lúc bình thường giữ lâu dài mỗi phút một lần.
        var keep = _tracker.Open.Any() || sample.Cpu >= opt.CpuPercent || sample.Ram >= opt.RamPercent || now - _lastKept >= TimeSpan.FromSeconds(55);
        if (keep) _lastKept = now;
        host.LoadHistory.AddSample(sample, keep);

        Throttle(groups, opt);
        foreach (var (incident, change) in changes)
        {
            host.LoadHistory.Save(incident);
            if (change == IncidentChange.Opened) Notify(incident);
        }

        if (now - _lastPurge >= TimeSpan.FromMinutes(30))
        {
            _lastPurge = now;
            Log.DeleteOld();
            host.LoadHistory.Purge(now.AddDays(-Math.Clamp(opt.RetentionDays, 1, 90)), now.AddHours(-1));
        }
    }

    /// <summary>
    /// Chỉ đọc cảm biến khi máy đang làm việc nặng: hỏi nhiệt độ liên tục sẽ đánh thức card rời của laptop, tự nó làm nóng máy.
    /// Nhiệt độ ACPI (gần đúng) không dùng.
    /// </summary>
    private (double? Cpu, double? Gpu) Temperatures(double cpu, double? gpu, DateTime now)
    {
        if (cpu >= 40 || gpu >= 40 || _tracker.Open.Any()) _thermalNeeded = now;
        if (now - _thermalNeeded < TimeSpan.FromMinutes(2)) _thermal ??= ThermalMonitor.Instance.Acquire(background: true);
        else ReleaseThermal();
        var t = ThermalMonitor.Instance.Current;
        if ((now - t.AtUtc).TotalSeconds > 20) return (null, null);
        return (t.CpuSource == "sensor" ? t.CpuC : null, t.Gpus.Max(x => x.MainC));
    }

    private void ReleaseThermal()
    {
        _thermal?.Dispose();
        _thermal = null;
    }

    /// <summary>Cập nhật danh sách app nền cần hạ. App đã bị hạ thì giữ tới khi hết sự cố để không hạ rồi nâng liên tục.</summary>
    private void Throttle(List<AppGroup> groups, LoadHistoryOptions opt)
    {
        var incidents = _tracker.Open.Where(i => i.Problem is LoadProblem.Cpu or LoadProblem.Heat).ToList();
        if (!opt.AutoThrottle || incidents.Count == 0)
        {
            if (Overloading.Count > 0) Log.Info("load", $"hết quá tải, trả lại ưu tiên: {string.Join(", ", Overloading)}");
            Overloading = None;
            return;
        }
        var keep = LeftoversViewModel.NeverStop(host);
        keep.UnionWith(host.Config.Priority.Pinned);
        var audio = AudioSessions.ActivePids();
        keep.UnionWith(groups.Where(g => g.Pids.Any(audio.Contains)).Select(g => g.Name));
        var fg = SystemInfo.ForegroundProcess().Pid;
        var foreground = groups.FirstOrDefault(g => g.Pids.Contains(fg))?.Name;
        var added = OverloadGuard.Pick(groups, foreground, keep).Where(g => !Overloading.Contains(g.Name)).ToList();
        if (added.Count == 0) return;
        Overloading = new HashSet<string>(Overloading.Concat(added.Select(g => g.Name)), StringComparer.OrdinalIgnoreCase);
        var names = added.Select(g => RunningApps.Describe(g.Name, g.Path)).ToList();
        Log.Info("load", $"quá tải, tạm hạ ưu tiên: {string.Join(", ", added.Select(g => $"{g.Name} {g.CpuPercent:0}%"))}");
        foreach (var i in incidents)
        {
            i.Throttled = i.Throttled.Union(names).ToList();
            host.LoadHistory.Save(i);
        }
    }

    private void RecordStall(LoadSample before, DateTime now, double seconds)
    {
        var recent = _tracker.Recent.Where(s => s.AtUtc >= before.AtUtc.AddMinutes(-2)).ToList();
        var incident = new LoadIncident
        {
            Problem = LoadProblem.Stall, StartUtc = before.AtUtc, EndUtc = now, Peak = Math.Round(seconds),
            Culprits = LoadHistory.Culprits(LoadProblem.Stall, recent.Count > 0 ? recent : [before]),
        };
        host.LoadHistory.Save(incident);
        Notify(incident);
    }

    /// <summary>Mở phiên ghi. Phiên trước không đóng và Windows ghi nhận máy tắt đột ngột → lưu lại app đang chạy nặng ngay trước đó.</summary>
    private void OpenRun(DateTime now)
    {
        var (id, previousClosed) = host.LoadHistory.StartRun(now);
        _runId = id;
        (_primed, _last) = (false, null);
        if (host.LoadHistory.LastSample() is not { } last) return;
        host.LoadHistory.CloseOpenIncidents(last.AtUtc);
        if (previousClosed || !HardwareInfo.UnexpectedShutdownSince(last.AtUtc)) return;
        var incident = new LoadIncident
        {
            Problem = LoadProblem.Crash, StartUtc = last.AtUtc, EndUtc = last.AtUtc, Peak = last.Cpu,
            Culprits = LoadHistory.Culprits(LoadProblem.Crash, host.LoadHistory.Samples(last.AtUtc.AddMinutes(-2), last.AtUtc)),
        };
        host.LoadHistory.Save(incident);
        Notify(incident);
    }

    private void CloseRun(DateTime now)
    {
        Overloading = None;
        ReleaseThermal();
        foreach (var (incident, _) in _tracker.CloseAll()) host.LoadHistory.Save(incident);
        host.LoadHistory.StopRun(_runId, now);
        _runId = 0;
    }

    /// <summary>Báo ở khay, mỗi loại tối đa 10 phút một lần. Bấm vào mở tab Lịch sử tải.</summary>
    private void Notify(LoadIncident i)
    {
        var msg = LoadText.Describe(i) + " " + LoadText.Culprits(i, 2);
        if (i.Throttled.Count > 0) msg += " " + Loc.F("Load_ThrottledNotify", ("apps", string.Join(", ", i.Throttled)));
        Log.Info("load", msg);
        var now = DateTime.UtcNow;
        if (_notified.TryGetValue(i.Problem, out var at) && now - at < TimeSpan.FromMinutes(10)) return;
        _notified[i.Problem] = now;
        host.RaiseNotify(Loc.Instance["Notify_Title"], msg, "loadhistory");
    }

    protected override void OnStop()
    {
        if (_runId != 0) CloseRun(DateTime.UtcNow);
        _disk?.Dispose();
        _gpu?.Dispose();
    }
}

/// <summary>Câu mô tả sự cố, dùng chung cho thông báo, tab Lịch sử tải và báo cáo.</summary>
public static class LoadText
{
    public static string Describe(LoadIncident i) => Loc.F("Load_Msg_" + i.Problem,
        ("peak", i.Peak.ToString("N0")), ("time", i.StartUtc.ToLocalTime().ToString("HH:mm dd/MM")));

    public static string Culprits(LoadIncident i, int count)
    {
        var text = i.Culprits.Count == 0 ? "" : Loc.F("Load_Culprits", ("apps", string.Join(", ", i.Culprits.Take(count).Select(a => App(i.Problem, a)))));
        // Các app cộng lại chưa tới 40% phần CPU đang dùng: thủ phạm nằm ngoài các tiến trình.
        if (i.Problem == LoadProblem.Cpu && i.Culprits.Sum(a => a.Cpu) < i.Peak * 0.4) text = (text + " " + Loc.Instance["Load_Unattributed"]).Trim();
        return text;
    }

    private static string App(LoadProblem problem, LoadApp a)
    {
        var parts = new List<string>();
        if (problem == LoadProblem.Threads) parts.Add(Loc.F("Load_ThreadsN", ("n", a.MaxThreads.ToString("N0"))));
        if (problem != LoadProblem.Ram && a.Cpu >= 1) parts.Add($"{a.Cpu:0}% CPU");
        if (problem != LoadProblem.Ram && a.Gpu >= 1) parts.Add($"{a.Gpu:0}% GPU");
        if (parts.Count == 0 || problem is LoadProblem.Stall or LoadProblem.Crash) parts.Add($"{Fmt.Bytes(a.Ram)} RAM");
        return $"{a.Display} ({string.Join(", ", parts)})";
    }
}
