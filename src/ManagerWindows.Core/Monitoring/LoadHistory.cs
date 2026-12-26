using ManagerWindows.Core.Priority;

namespace ManagerWindows.Core.Monitoring;

public sealed class LoadHistoryOptions
{
    /// <summary>Ghi lại tải máy và app dùng nhiều nhất mỗi 10 giây để tra lại sau khi máy nóng/treo.</summary>
    public bool Enabled { get; set; } = true;
    /// <summary>Khi CPU quá tải hoặc máy quá nóng: tạm hạ ưu tiên app chạy nền gây ra, hết quá tải thì trả lại.</summary>
    public bool AutoThrottle { get; set; } = true;
    public int RetentionDays { get; set; } = 7;
    public double CpuPercent { get; set; } = 90;
    public double RamPercent { get; set; } = 92;
    public double CpuTempC { get; set; } = 90;
    public double GpuTempC { get; set; } = 87;
    /// <summary>Một tiến trình có nhiều luồng hơn ngần này gần như chắc chắn bị lỗi rò rỉ luồng (bình thường vài chục đến vài trăm).</summary>
    public int ThreadsPerProcess { get; set; } = 3000;
    /// <summary>Vượt ngưỡng liên tục bao lâu mới coi là sự cố.</summary>
    public int SustainSeconds { get; set; } = 30;
    /// <summary>Xuống dưới ngưỡng liên tục bao lâu thì coi là đã hết.</summary>
    public int RecoverSeconds { get; set; } = 60;
}

/// <summary>Một app (gộp tiến trình cùng tên) trong một lần ghi. MaxThreads: số luồng của tiến trình nhiều luồng nhất.</summary>
public sealed record LoadApp(string Name, string Display, int Processes, double Cpu, double Gpu, long Ram, int Threads,
    int MaxThreads, double Io);

/// <summary>Tải toàn máy tại một thời điểm, kèm các app dùng nhiều nhất. Nhiệt độ null = không đọc được cảm biến.</summary>
public sealed record LoadSample(DateTime AtUtc, double Cpu, double? Gpu, double Ram, double Disk, double? CpuTemp, double? GpuTemp,
    int Processes, int Threads, IReadOnlyList<LoadApp> Apps);

/// <summary>
/// Stall: máy đơ (app không được chạy) rồi tự hồi. Crash: máy tắt đột ngột (treo phải tắt nguồn, màn hình xanh, mất điện).
/// Tên được lưu trong DB: không đổi.
/// </summary>
public enum LoadProblem { Cpu, Ram, Heat, Threads, Stall, Crash }

/// <summary>Một lần máy quá tải/nóng/treo và các app dùng nhiều nhất ngay trước và trong lúc đó.</summary>
public sealed class LoadIncident
{
    public long Id { get; set; }
    public LoadProblem Problem { get; init; }
    public DateTime StartUtc { get; init; }
    /// <summary>null = đang diễn ra.</summary>
    public DateTime? EndUtc { get; set; }
    /// <summary>%, °C, số luồng, hoặc số giây bị đơ — tuỳ <see cref="Problem"/>. Crash: % CPU lần ghi cuối.</summary>
    public double Peak { get; set; }
    public IReadOnlyList<LoadApp> Culprits { get; set; } = [];
    /// <summary>Tên hiển thị các app đã bị tạm hạ ưu tiên.</summary>
    public IReadOnlyList<string> Throttled { get; set; } = [];
}

/// <summary>Một app gộp trong cả khoảng thời gian: CPU/GPU trung bình, CPU cao nhất, RAM và luồng cao nhất.</summary>
public sealed record LoadAppSummary(LoadApp App, double PeakCpu);

public static class LoadHistory
{
    /// <summary>Các app đáng ghi lại: dùng nhiều nhất theo từng loại tài nguyên (gộp trùng).</summary>
    public static List<LoadApp> TopApps(IReadOnlyList<AppGroup> groups, IReadOnlyDictionary<int, double> gpuByPid,
        Func<AppGroup, string> describe)
    {
        var all = groups.Select(g => (Group: g, Gpu: g.Pids.Select(p => gpuByPid.GetValueOrDefault(p)).DefaultIfEmpty(0).Max())).ToList();
        return all.Where(x => x.Group.CpuPercent >= 0.5).OrderByDescending(x => x.Group.CpuPercent).Take(6)
            .Concat(all.OrderByDescending(x => x.Group.WorkingSetBytes).Take(5))
            .Concat(all.OrderByDescending(x => x.Group.Threads).Take(3))
            .Concat(all.OrderByDescending(x => x.Group.MaxThreads).Take(2))
            .Concat(all.Where(x => x.Gpu >= 1).OrderByDescending(x => x.Gpu).Take(3))
            .Concat(all.Where(x => x.Group.IoBytesPerSec >= 1 << 20).OrderByDescending(x => x.Group.IoBytesPerSec).Take(3))
            .DistinctBy(x => x.Group.Name, StringComparer.OrdinalIgnoreCase)
            .Select(x => new LoadApp(x.Group.Name, describe(x.Group), x.Group.Count, Math.Round(x.Group.CpuPercent, 1),
                Math.Round(x.Gpu, 1), x.Group.WorkingSetBytes, x.Group.Threads, x.Group.MaxThreads, Math.Round(x.Group.IoBytesPerSec)))
            .ToList();
    }

    /// <summary>
    /// Gộp theo app trên nhiều lần ghi, trung bình có trọng số thời gian: lúc quá tải ghi dày (10 giây), lúc rảnh ghi thưa (1 phút).
    /// App vắng mặt trong một lần ghi (không thuộc nhóm dùng nhiều) tính là 0% lúc đó.
    /// </summary>
    public static List<LoadAppSummary> Summarize(IReadOnlyList<LoadSample> samples)
    {
        if (samples.Count == 0) return [];
        var total = 0.0;
        var acc = new Dictionary<string, (LoadApp Last, double Cpu, double Gpu, double Io, double Peak, long Ram, int Threads, int MaxThreads, int Count)>(
            StringComparer.OrdinalIgnoreCase);
        for (var i = 0; i < samples.Count; i++)
        {
            var seconds = i + 1 < samples.Count ? (samples[i + 1].AtUtc - samples[i].AtUtc).TotalSeconds : 10;
            var w = Math.Clamp(seconds, 1, 60); // máy tắt/ngủ giữa hai lần ghi: không kéo dài số liệu cũ
            total += w;
            foreach (var a in samples[i].Apps)
            {
                acc.TryGetValue(a.Name, out var x);
                acc[a.Name] = (a, x.Cpu + a.Cpu * w, x.Gpu + a.Gpu * w, x.Io + a.Io * w, Math.Max(x.Peak, a.Cpu), Math.Max(x.Ram, a.Ram),
                    Math.Max(x.Threads, a.Threads), Math.Max(x.MaxThreads, a.MaxThreads), Math.Max(x.Count, a.Processes));
            }
        }
        return acc.Values.Select(x => new LoadAppSummary(
                new LoadApp(x.Last.Name, x.Last.Display, x.Count, x.Cpu / total, x.Gpu / total, x.Ram, x.Threads, x.MaxThreads, x.Io / total),
                x.Peak))
            .OrderByDescending(s => s.App.Cpu).ToList();
    }

    /// <summary>App đáng nghi nhất cho một loại sự cố, nặng nhất lên đầu.</summary>
    public static List<LoadApp> Culprits(LoadProblem problem, IReadOnlyList<LoadSample> samples, int count = 4)
    {
        var apps = Summarize(samples).Select(s => s.App);
        return (problem switch
        {
            LoadProblem.Ram => apps.OrderByDescending(a => a.Ram),
            LoadProblem.Threads => apps.OrderByDescending(a => a.MaxThreads),
            // App gần như không dùng gì thì không nêu tên (quá tải do driver/ngắt phần cứng sẽ ra danh sách rỗng).
            LoadProblem.Heat => apps.Where(a => a.Cpu + a.Gpu >= 1).OrderByDescending(a => a.Cpu + a.Gpu),
            LoadProblem.Cpu => apps.Where(a => a.Cpu >= 1).OrderByDescending(a => a.Cpu),
            // Treo/tắt đột ngột chưa biết do đâu: RAM gần đầy thì nghi app giữ RAM, không thì app dùng CPU/GPU.
            _ => samples.Count > 0 && samples[^1].Ram >= 90
                ? apps.OrderByDescending(a => a.Ram)
                : apps.OrderByDescending(a => a.Cpu + a.Gpu),
        }).Take(count).ToList();
    }

    /// <summary>
    /// App ghi mỗi vài giây mà bị ngắt quãng lâu (không tính lúc máy ngủ) trong khi máy đang quá tải → máy đã bị đơ.
    /// Ngắt quãng mà không quá tải thì bỏ qua (vd. Modern Standby cũng tạm dừng app).
    /// </summary>
    public static bool IsStall(double awakeGapSeconds, LoadSample before, LoadSample after) =>
        awakeGapSeconds >= 40 && (Strained(before) || Strained(after));

    private static bool Strained(LoadSample s) => s.Cpu >= 85 || s.Ram >= 90 || s.Disk >= 90;
}

public enum IncidentChange { Opened, Updated, Closed }

/// <summary>Theo dõi từng loại quá tải: vượt ngưỡng đủ lâu thì mở sự cố, xuống dưới ngưỡng đủ lâu thì đóng.</summary>
public sealed class LoadIncidentTracker
{
    /// <summary>Lấy thêm số liệu ngần này trước lúc vượt ngưỡng để thấy app nào đẩy tải lên.</summary>
    private static readonly TimeSpan LeadIn = TimeSpan.FromMinutes(2);
    private static readonly TimeSpan Break = TimeSpan.FromMinutes(2);
    private static readonly LoadProblem[] Watched = [LoadProblem.Cpu, LoadProblem.Ram, LoadProblem.Heat, LoadProblem.Threads];

    private sealed class State
    {
        public DateTime? OverSince;
        public DateTime LastOver;
        public double Peak;
        public LoadIncident? Incident;
    }

    private readonly Dictionary<LoadProblem, State> _states = Watched.ToDictionary(p => p, _ => new State());
    private readonly List<LoadSample> _recent = [];

    /// <summary>Các lần ghi trong 5 phút gần nhất.</summary>
    public IReadOnlyList<LoadSample> Recent => _recent;
    public IEnumerable<LoadIncident> Open => _states.Values.Where(s => s.Incident != null).Select(s => s.Incident!);

    public List<(LoadIncident Incident, IncidentChange Change)> Update(LoadSample s, LoadHistoryOptions opt)
    {
        var changes = new List<(LoadIncident, IncidentChange)>();
        // Máy vừa ngủ/tắt app: số liệu trước đó không còn liền mạch.
        if (_recent.Count > 0 && s.AtUtc - _recent[^1].AtUtc is var gap && (gap > Break || gap < TimeSpan.Zero)) changes.AddRange(CloseAll());
        _recent.Add(s);
        _recent.RemoveAll(x => s.AtUtc - x.AtUtc > TimeSpan.FromMinutes(5));

        foreach (var problem in Watched)
        {
            var st = _states[problem];
            var (over, value) = Measure(problem, s, opt);
            if (over)
            {
                st.OverSince ??= s.AtUtc;
                st.LastOver = s.AtUtc;
                var higher = value > st.Peak;
                if (higher) st.Peak = value;
                if (st.Incident == null)
                {
                    if ((s.AtUtc - st.OverSince.Value).TotalSeconds < opt.SustainSeconds) continue;
                    st.Incident = new LoadIncident
                    {
                        Problem = problem, StartUtc = st.OverSince.Value, Peak = st.Peak, Culprits = CulpritsSince(problem, st.OverSince.Value),
                    };
                    changes.Add((st.Incident, IncidentChange.Opened));
                }
                else if (higher)
                {
                    st.Incident.Peak = st.Peak;
                    st.Incident.Culprits = CulpritsSince(problem, st.Incident.StartUtc);
                    changes.Add((st.Incident, IncidentChange.Updated));
                }
            }
            else if (st.Incident == null)
            {
                (st.OverSince, st.Peak) = (null, 0);
            }
            else if ((s.AtUtc - st.LastOver).TotalSeconds >= opt.RecoverSeconds)
            {
                changes.Add((Close(st), IncidentChange.Closed));
            }
        }
        return changes;
    }

    /// <summary>Đóng mọi sự cố đang mở (app thoát, tắt tính năng, máy vừa ngủ) và quên số liệu cũ.</summary>
    public List<(LoadIncident Incident, IncidentChange Change)> CloseAll()
    {
        var closed = _states.Values.Where(s => s.Incident != null).Select(s => (Close(s), IncidentChange.Closed)).ToList();
        foreach (var s in _states.Values) (s.OverSince, s.Peak) = (null, 0);
        _recent.Clear();
        return closed;
    }

    private static LoadIncident Close(State st)
    {
        var i = st.Incident!;
        i.EndUtc = st.LastOver;
        (st.Incident, st.OverSince, st.Peak) = (null, null, 0);
        return i;
    }

    private List<LoadApp> CulpritsSince(LoadProblem problem, DateTime start) =>
        LoadHistory.Culprits(problem, _recent.Where(x => x.AtUtc >= start - LeadIn).ToList());

    private static (bool Over, double Value) Measure(LoadProblem p, LoadSample s, LoadHistoryOptions o)
    {
        switch (p)
        {
            case LoadProblem.Cpu: return (s.Cpu >= o.CpuPercent, s.Cpu);
            case LoadProblem.Ram: return (s.Ram >= o.RamPercent, s.Ram);
            case LoadProblem.Heat:
                var cpuHot = s.CpuTemp >= o.CpuTempC;
                var gpuHot = s.GpuTemp >= o.GpuTempC;
                return (cpuHot || gpuHot, Math.Max(cpuHot ? s.CpuTemp!.Value : 0, gpuHot ? s.GpuTemp!.Value : 0));
            case LoadProblem.Threads:
                var max = s.Apps.Select(a => a.MaxThreads).DefaultIfEmpty(0).Max();
                return (max >= o.ThreadsPerProcess, max);
            default: return (false, 0);
        }
    }
}

/// <summary>
/// Chọn app được tạm hạ ưu tiên khi CPU quá tải / máy quá nóng. Chỉ app nền của người dùng đang thật sự ngốn CPU;
/// không đụng cửa sổ đang dùng, app hệ thống, app đang phát âm thanh và app người dùng muốn giữ. Không bao giờ tự tắt app.
/// </summary>
public static class OverloadGuard
{
    public const double MinCpuPercent = 10;

    /// <param name="foreground">Tên tiến trình của cửa sổ đang dùng.</param>
    /// <param name="keep">App không được đụng: danh sách "không bao giờ ngủ", app ghim ưu tiên, app đang phát âm thanh.</param>
    public static List<AppGroup> Pick(IEnumerable<AppGroup> groups, string? foreground, IReadOnlySet<string> keep) =>
        groups.Where(g => g.CpuPercent >= MinCpuPercent
                          && g.Kind != ProcessKind.System
                          && !ProtectedProcesses.IsProtected(g.Name)
                          && !g.Name.Equals(foreground, StringComparison.OrdinalIgnoreCase)
                          && !keep.Contains(g.Name))
            .OrderByDescending(g => g.CpuPercent).ToList();
}
