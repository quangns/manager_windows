using System.Collections.ObjectModel;
using System.Text;
using System.Windows;
using CommunityToolkit.Mvvm.ComponentModel;
using CommunityToolkit.Mvvm.Input;
using ManagerWindows.App.Controls;
using ManagerWindows.App.Services;
using ManagerWindows.Core.Monitoring;

namespace ManagerWindows.App.ViewModels;

/// <summary>Một lần máy quá tải / nóng / đơ / tắt đột ngột.</summary>
public sealed record IncidentView(LoadIncident Incident, string Time, string Text, string Culprits, string Action, string Level);

public sealed record LoadAppRow(string Name, string DisplayName, double Cpu, string CpuText, double PeakCpu, string PeakCpuText,
    double Gpu, string GpuText, long Ram, string RamText, int Threads, string ThreadsText);

/// <summary>Tab Lịch sử tải: biểu đồ CPU/RAM, các lần máy quá tải và app dùng nhiều nhất trong khoảng hoặc tại một thời điểm.</summary>
public sealed partial class LoadHistoryViewModel : ViewModelBase
{
    private const int MaxPoints = 600;

    private List<LoadSample> _samples = [];

    public Action<string>? NavigateRequested { get; set; }

    public ObservableCollection<IncidentView> Incidents { get; } = new();
    public ObservableCollection<LoadAppRow> Apps { get; } = new();

    public List<Option<int>> Periods { get; } =
    [
        new(1, Loc.Instance["Load_Period1h"]),
        new(6, Loc.Instance["Load_Period6h"]),
        new(24, Loc.Instance["Load_Period24h"]),
        new(168, Loc.Instance["Period_7d"]),
    ];

    [ObservableProperty] private int _periodHours = 24;
    [ObservableProperty] private LoadChartData? _chart;
    [ObservableProperty] [NotifyPropertyChangedFor(nameof(HasSelection))] private DateTime? _selectedAt;
    [ObservableProperty] private string _appsTitle = "";
    [ObservableProperty] private bool _hasSamples;
    [ObservableProperty] private bool _noIncidents;
    [ObservableProperty] private bool _recording;
    [ObservableProperty] private bool _autoThrottle;

    public bool HasSelection => SelectedAt != null;

    public LoadHistoryViewModel()
    {
        (_recording, _autoThrottle) = (Host.Config.LoadHistory.Enabled, Host.Config.LoadHistory.AutoThrottle);
    }

    partial void OnPeriodHoursChanged(int value) => _ = RefreshCommand.ExecuteAsync(null);
    partial void OnSelectedAtChanged(DateTime? value) => ShowApps();
    partial void OnRecordingChanged(bool value) => SaveOptions();
    partial void OnAutoThrottleChanged(bool value) => SaveOptions();

    private void SaveOptions()
    {
        (Host.Config.LoadHistory.Enabled, Host.Config.LoadHistory.AutoThrottle) = (Recording, AutoThrottle);
        Host.SaveConfig();
        Status = Loc.Instance["Saved"];
    }

    [RelayCommand]
    private Task RefreshAsync() => RunBusyAsync(async () =>
    {
        var to = DateTime.UtcNow;
        var from = to.AddHours(-PeriodHours);
        var (samples, incidents, chart) = await Task.Run(() =>
        {
            var s = Host.LoadHistory.Samples(from, to);
            var i = Host.LoadHistory.Incidents(from);
            var bands = i.Select(x => new LoadBand(x.StartUtc, x.EndUtc ?? to)).ToList();
            return (s, i, new LoadChartData(from, to, Points(s, from, to), bands));
        });
        _samples = samples;
        HasSamples = samples.Count > 0;
        Incidents.Clear();
        foreach (var i in incidents) Incidents.Add(View(i));
        NoIncidents = incidents.Count == 0;
        Chart = chart;
        if (SelectedAt == null) ShowApps();
        else SelectedAt = null;
        Status = "";
    });

    /// <summary>Gộp về tối đa <see cref="MaxPoints"/> điểm; mỗi ô lấy lần ghi có CPU cao nhất để không mất đỉnh.</summary>
    private static List<LoadPoint> Points(List<LoadSample> samples, DateTime from, DateTime to)
    {
        var bucket = Math.Max(1, (to - from).Ticks / MaxPoints);
        return samples.GroupBy(s => (s.AtUtc - from).Ticks / bucket)
            .Select(g => g.MaxBy(s => s.Cpu)!)
            .Select(s => new LoadPoint(s.AtUtc, s.Cpu, s.Ram, Tooltip(s))).ToList();
    }

    private static string Moment(LoadSample s)
    {
        var parts = new List<string> { $"CPU {s.Cpu:0}%", $"RAM {s.Ram:0}%" };
        if (s.Gpu is { } g) parts.Add($"GPU {g:0}%");
        parts.Add(Loc.F("Load_DiskN", ("n", $"{s.Disk:0}")));
        if (s.CpuTemp is { } ct) parts.Add($"CPU {ct:0} °C");
        if (s.GpuTemp is { } gt) parts.Add($"GPU {gt:0} °C");
        parts.Add(Loc.F("Load_ThreadsN", ("n", s.Threads.ToString("N0"))));
        return string.Join(" · ", parts);
    }

    private static string Tooltip(LoadSample s) => $"{s.AtUtc.ToLocalTime():HH:mm:ss dd/MM}\n{Moment(s)}\n"
        + string.Join("\n", s.Apps.OrderByDescending(a => a.Cpu).Take(3).Select(a => $"{a.Display}: {a.Cpu:0.#}% CPU, {Fmt.Bytes(a.Ram)}"));

    private static IncidentView View(LoadIncident i)
    {
        var time = i.StartUtc.ToLocalTime().ToString("HH:mm dd/MM");
        if (i.Problem is not (LoadProblem.Crash or LoadProblem.Stall))
            time += " · " + (i.EndUtc is { } end ? Fmt.Duration((end - i.StartUtc).TotalSeconds) : Loc.Instance["Load_Ongoing"]);
        return new IncidentView(i, time, LoadText.Describe(i), LoadText.Culprits(i, 4),
            i.Throttled.Count == 0 ? "" : Loc.F("Load_Throttled", ("apps", string.Join(", ", i.Throttled))),
            i.Problem is LoadProblem.Crash or LoadProblem.Stall || i.Problem == LoadProblem.Heat && i.Peak >= 95 ? "critical" : "warn");
    }

    /// <summary>Có chọn thời điểm: app lúc đó. Không chọn: trung bình cả khoảng thời gian.</summary>
    private void ShowApps()
    {
        List<LoadAppSummary> apps;
        if (SelectedAt is { } at && _samples.MinBy(s => Math.Abs((s.AtUtc - at).Ticks)) is { } s)
        {
            apps = LoadHistory.Summarize([s]);
            AppsTitle = Loc.F("Load_AppsAt", ("time", s.AtUtc.ToLocalTime().ToString("HH:mm:ss dd/MM")), ("load", Moment(s)));
        }
        else
        {
            apps = LoadHistory.Summarize(_samples);
            AppsTitle = Loc.Instance["Load_AppsPeriod"];
        }
        Apps.Clear();
        foreach (var (a, peak) in apps.Take(30))
            Apps.Add(new LoadAppRow(a.Name, a.Display, a.Cpu, $"{a.Cpu:0.#}%", peak, $"{peak:0.#}%", a.Gpu, a.Gpu < 0.5 ? "–" : $"{a.Gpu:0}%",
                a.Ram, Fmt.Bytes(a.Ram), a.Threads, a.Threads.ToString("N0")));
    }

    /// <summary>Xem các app ngay trước lúc sự cố bắt đầu.</summary>
    [RelayCommand]
    private void ShowIncident(IncidentView? v)
    {
        if (v != null) SelectedAt = v.Incident.StartUtc;
    }

    [RelayCommand]
    private void ClearSelection() => SelectedAt = null;

    [RelayCommand]
    private void OpenProcesses() => NavigateRequested?.Invoke("processes");

    /// <summary>Chép báo cáo dạng chữ để gửi người hỗ trợ.</summary>
    [RelayCommand]
    private void CopyReport()
    {
        var b = new StringBuilder();
        b.AppendLine($"Manager Windows {Edition.Label} — {Loc.Instance["Tab_LoadHistory"]}, {Periods.First(p => p.Value == PeriodHours).Label}");
        b.AppendLine().AppendLine(Loc.Instance["Load_Incidents"]);
        if (Incidents.Count == 0) b.AppendLine("- " + Loc.Instance["Load_NoIncidents"]);
        foreach (var i in Incidents) b.AppendLine($"- {i.Time}: {i.Text} {i.Culprits} {i.Action}".TrimEnd());
        b.AppendLine().AppendLine(AppsTitle);
        foreach (var a in Apps.Take(15))
            b.AppendLine($"- {a.DisplayName} [{a.Name}]: CPU {a.CpuText} (max {a.PeakCpuText}), GPU {a.GpuText}, RAM {a.RamText}, "
                         + Loc.F("Load_ThreadsN", ("n", a.ThreadsText)));
        try
        {
            Clipboard.SetText(b.ToString());
            Status = Loc.Instance["Load_Copied"];
        }
        catch (System.Runtime.InteropServices.COMException ex) // app khác đang giữ clipboard
        {
            Status = Loc.F("Error_Generic", ("error", ex.Message));
        }
    }
}
