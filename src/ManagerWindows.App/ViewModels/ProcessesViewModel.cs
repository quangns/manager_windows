using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Diagnostics;
using System.Windows;
using System.Windows.Data;
using System.Windows.Threading;
using CommunityToolkit.Mvvm.ComponentModel;
using CommunityToolkit.Mvvm.Input;
using ManagerWindows.App.Services;
using ManagerWindows.App.Views;
using ManagerWindows.Core.Monitoring;
using ManagerWindows.Core.Priority;
using ManagerWindows.Ipc;
using ManagerWindows.Platform;

namespace ManagerWindows.App.ViewModels;

/// <summary>Một app trong bảng Tiến trình, cập nhật tại chỗ mỗi lần lấy mẫu để giữ vị trí cuộn và dòng đang chọn.</summary>
public sealed partial class ProcessRow : ObservableObject
{
    public ProcessRow(string name) => Name = name;

    public string Name { get; }
    public IReadOnlyList<int> Pids { get; set; } = [];
    public bool IsProtected => ProtectedProcesses.IsProtected(Name);
    public bool CanAct => !IsProtected;
    /// <summary>Windows Explorer được khởi động lại (sửa taskbar/File Explorer bị đơ) dù không cho End task.</summary>
    public bool CanRestart => (!IsProtected || Name.Equals("explorer", StringComparison.OrdinalIgnoreCase))
                              && !Name.Equals("ManagerWindows.App", StringComparison.OrdinalIgnoreCase);

    [ObservableProperty] private string _displayName = "";
    [ObservableProperty] private ProcessKind _kind;
    [ObservableProperty] private string _kindText = "";
    [ObservableProperty] private int _count;
    [ObservableProperty] private double _cpu;
    [ObservableProperty] private string _cpuText = "";
    /// <summary>Độ dài thanh CPU (0–1) so với app dùng CPU nhiều nhất lúc này.</summary>
    [ObservableProperty] private double _cpuRatio;
    [ObservableProperty] private long _ram;
    [ObservableProperty] private string _ramText = "";
    [ObservableProperty] private double _ramRatio;
    /// <summary>Byte đọc + ghi mỗi giây (gồm I/O mạng/thiết bị, như cột I/O của Task Manager).</summary>
    [ObservableProperty] private double _io;
    [ObservableProperty] private string _ioText = "";
    [ObservableProperty] private double _ioRatio;
    /// <summary>Đang ngốn CPU hoặc bị nêu tên trong chẩn đoán lag: hiện cả khi là tiến trình hệ thống.</summary>
    [ObservableProperty] private bool _hot;
}

/// <summary>Một dòng chẩn đoán lag: tài nguyên quá tải + app dùng nhiều nhất.</summary>
public sealed record LagLine(string Text, string Level);

/// <summary>Bộ lọc loại: mặc định ẩn tiến trình hệ thống (trừ tiến trình đang ngốn CPU), hiện hết khi chọn "Tất cả".</summary>
public enum ProcessFilter { UserApps, App, Background, All }

public sealed partial class ProcessesViewModel : ViewModelBase
{
    private readonly ProcessMonitorSampler _sampler = new();
    private readonly CpuMeter _cpuMeter = new();
    private readonly DiskMeter _diskMeter = new();
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromSeconds(2) };
    private readonly Dictionary<string, ProcessRow> _rows = new(StringComparer.OrdinalIgnoreCase);
    private readonly int _session = Process.GetCurrentProcess().SessionId;
    private readonly string _windowsDir = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
    private bool _sampling;

    public ObservableCollection<ProcessRow> Rows { get; } = new();
    public ObservableCollection<LagLine> LagCauses { get; } = new();
    public ListCollectionView View { get; }

    public List<Option<ProcessFilter>> Kinds { get; } =
    [
        new(ProcessFilter.UserApps, Loc.Instance["Proc_FilterUserApps"]),
        new(ProcessFilter.App, Loc.Instance["Proc_Kind_App"]),
        new(ProcessFilter.Background, Loc.Instance["Proc_Kind_Background"]),
        new(ProcessFilter.All, Loc.Instance["Proc_KindAll"]),
    ];

    [ObservableProperty] private ProcessFilter _kindFilter = ProcessFilter.UserApps;
    [ObservableProperty] private string _search = "";
    [ObservableProperty] private double _cpuTotal;
    [ObservableProperty] private string _cpuTotalText = "";
    [ObservableProperty] private double _ramUsedRatio;
    [ObservableProperty] private string _ramText = "";
    [ObservableProperty] private string _processCount = "";
    [ObservableProperty] private string _backgroundCount = "";
    [ObservableProperty] private double _diskBusy;
    [ObservableProperty] private string _diskBusyText = "";
    [ObservableProperty] private string _diskDetail = "";
    [ObservableProperty] private bool _hasLag;
    /// <summary>App đã đóng hết cửa sổ mà vẫn chạy ngầm giữ RAM (vd. Chrome): hiện thông báo kèm nút dừng.</summary>
    [ObservableProperty] private bool _hasClosedApps;
    [ObservableProperty] private string _closedAppsText = "";
    private List<LeftoverGroup> _closedApps = [];
    private DateTime _closedCheckedUtc = DateTime.MinValue;

    // Cài đặt cảnh báo app chạy ngầm
    [ObservableProperty] private bool _alertsEnabled;
    /// <summary>Tự dừng app chạy ngầm lâu không hoạt động / đã đóng cửa sổ mà vẫn chạy (lưu ngay khi tick).</summary>
    [ObservableProperty] private bool _autoStopIdle;
    [ObservableProperty] private bool _autoStopClosed;
    [ObservableProperty] private int _alertCpu;
    [ObservableProperty] private int _alertRamMb;
    [ObservableProperty] private int _alertSeconds;
    [ObservableProperty] private string _ignoredText;

    public ProcessesViewModel()
    {
        View = (ListCollectionView)CollectionViewSource.GetDefaultView(Rows);
        View.Filter = o => o is ProcessRow r
            && Matches(r)
            && (Search.Length == 0
                || r.DisplayName.Contains(Search, StringComparison.OrdinalIgnoreCase)
                || r.Name.Contains(Search, StringComparison.OrdinalIgnoreCase));
        View.SortDescriptions.Add(new SortDescription(nameof(ProcessRow.Cpu), ListSortDirection.Descending));
        // Sắp xếp lại khi số liệu đổi (CPU/RAM thay đổi mỗi 2 giây).
        View.IsLiveSorting = true;
        foreach (var p in new[] { nameof(ProcessRow.Cpu), nameof(ProcessRow.Ram), nameof(ProcessRow.Io), nameof(ProcessRow.Count), nameof(ProcessRow.DisplayName) })
            View.LiveSortingProperties.Add(p);
        View.IsLiveFiltering = true;
        View.LiveFilteringProperties.Add(nameof(ProcessRow.Kind));
        View.LiveFilteringProperties.Add(nameof(ProcessRow.Hot));

        var m = Host.Config.Monitor;
        (_alertsEnabled, _alertCpu, _alertRamMb, _alertSeconds) = (m.AlertsEnabled, m.CpuPercent, m.RamMb, m.SustainSeconds);
        (_autoStopIdle, _autoStopClosed) = (Host.Config.Leftovers.AutoStopIdle, Host.Config.Leftovers.AutoStopClosed);
        _ignoredText = TextList.Join(m.Ignored);

        _timer.Tick += async (_, _) =>
        {
            await SampleAsync();
            if (WindowVisible()) await CheckClosedAppsAsync();
        };
    }

    private bool Matches(ProcessRow r) => KindFilter switch
    {
        ProcessFilter.App => r.Kind == ProcessKind.App,
        ProcessFilter.Background => r.Kind == ProcessKind.Background,
        ProcessFilter.All => true,
        // Mặc định: ẩn tiến trình hệ thống, trừ khi nó đang ngốn CPU — nếu không, banner "máy chậm vì..."
        // nêu tên một tiến trình mà bảng không có để kiểm tra hay End task.
        _ => r.Kind != ProcessKind.System || r.Hot,
    };

    partial void OnKindFilterChanged(ProcessFilter value) => View.Refresh();
    partial void OnSearchChanged(string value) => View.Refresh();

    /// <summary>Bắt đầu lấy mẫu khi mở tab; dừng khi rời tab để không tốn CPU.</summary>
    public void Start(ProcessFilter? filter = null)
    {
        if (filter is { } f) KindFilter = f;
        _ = SampleAsync();
        _timer.Start();
    }

    public void Stop() => _timer.Stop();

    public void Detach() => _diskMeter.Dispose();

    partial void OnAutoStopIdleChanged(bool value) => SaveAutoStop();
    partial void OnAutoStopClosedChanged(bool value) => SaveAutoStop();

    private void SaveAutoStop()
    {
        var o = Host.Config.Leftovers;
        (o.AutoStopIdle, o.AutoStopClosed) = (AutoStopIdle, AutoStopClosed);
        Host.SaveConfig();
        Status = AutoStopIdle || AutoStopClosed ? Loc.Instance["Left_AutoStopOn"] : Loc.Instance["Saved"];
    }

    /// <summary>Mỗi 30 giây (khi đang xem tab) tìm app đã đóng cửa sổ mà vẫn chạy ngầm.</summary>
    private async Task CheckClosedAppsAsync(bool force = false)
    {
        if (!force && DateTime.UtcNow - _closedCheckedUtc < TimeSpan.FromSeconds(30)) return;
        _closedCheckedUtc = DateTime.UtcNow;
        var groups = await Task.Run(() => LeftoversViewModel.Scan(Host).Where(g => g.Reasons.HasFlag(LeftoverReason.WindowClosed)).ToList());
        _closedApps = groups;
        HasClosedApps = groups.Count > 0;
        ClosedAppsText = groups.Count == 0 ? "" : Loc.F("Proc_ClosedApps",
            ("apps", string.Join(", ", groups.Take(4).Select(g => $"{RunningApps.Describe(g.Name, g.Path)} ({g.Pids.Count})"))),
            ("ram", Fmt.Bytes(groups.Sum(g => g.WorkingSetBytes))));
    }

    /// <summary>Dừng mọi tiến trình của các app đã đóng cửa sổ mà vẫn chạy ngầm (có hỏi lại).</summary>
    [RelayCommand]
    private Task StopClosedAppsAsync() => RunBusyAsync(async () =>
    {
        await CheckClosedAppsAsync(force: true);
        var apps = _closedApps;
        if (apps.Count == 0) { Status = Loc.Instance["Left_NoneFound"]; return; }
        var names = string.Join("\n• ", apps.Select(g => $"{RunningApps.Describe(g.Name, g.Path)} ({g.Pids.Count})").Prepend(""));
        if (!Confirm(Loc.F("Left_ConfirmStop", ("apps", names)))) { Status = ""; return; }
        int ok = 0, failed = 0;
        foreach (var pid in apps.SelectMany(g => g.Pids))
        {
            var done = await Task.Run(() =>
            {
                try
                {
                    using var p = Process.GetProcessById(pid);
                    p.Kill();
                    return true;
                }
                catch (ArgumentException) { return true; } // đã tự thoát
                catch (Exception) { return false; }
            });
            if (!done) done = (await Host.Service.SendAsync(IpcCommands.KillProcess, new KillProcessRequest(pid))).Ok;
            if (done) ok++; else failed++;
        }
        Log.Info("processes", $"dừng app đã đóng cửa sổ: {string.Join(",", apps.Select(a => a.Name))} — {ok} ok, {failed} lỗi");
        var freed = apps.Sum(g => g.WorkingSetBytes);
        Status = Loc.F(failed == 0 ? "Left_Stopped" : "Left_StoppedPartial", ("count", ok), ("failed", failed), ("ram", Fmt.Bytes(freed)));
        await CheckClosedAppsAsync(force: true);
        await SampleAsync();
    });

    private static bool WindowVisible() =>
        Application.Current.Windows.OfType<MainWindow>().Any(w => w.IsVisible && w.WindowState != WindowState.Minimized);

    private async Task SampleAsync()
    {
        if (_sampling || !WindowVisible()) return;
        _sampling = true;
        try
        {
            var (groups, cpu, mem, disk) = await Task.Run(() =>
            {
                var g = ProcessGrouping.Group(_sampler.Sample(), _session, _windowsDir);
                return (g, _cpuMeter.Sample(), SystemInfo.Memory(), _diskMeter.Sample());
            });
            Apply(groups);
            CpuTotal = cpu;
            CpuTotalText = $"{cpu:0}%";
            var used = mem.TotalBytes - mem.AvailBytes;
            RamUsedRatio = mem.TotalBytes == 0 ? 0 : (double)used / mem.TotalBytes;
            DiskBusy = disk.BusyPercent;
            DiskBusyText = $"{disk.BusyPercent:0}%";
            DiskDetail = Loc.F("Proc_DiskDetail", ("disk", disk.BusiestDisk ?? "—"), ("speed", Rate(disk.BytesPerSec)));
            UpdateLag(groups, cpu, disk, RamUsedRatio * 100);
            RamText = Loc.F("Proc_RamUsed", ("used", Fmt.Bytes((long)used)), ("total", Fmt.Bytes((long)mem.TotalBytes)));
            ProcessCount = groups.Sum(x => x.Count).ToString("N0");
            BackgroundCount = groups.Count(x => x.Kind == ProcessKind.Background).ToString("N0");
        }
        catch (Exception ex) { Log.Error("processes", ex); }
        finally { _sampling = false; }
    }

    private static string Rate(double bytesPerSec) =>
        bytesPerSec < 1024 ? "0 KB/s" : Fmt.Bytes((long)bytesPerSec) + "/s";

    /// <summary>Đoán nguyên nhân lag: tài nguyên quá tải và app dùng nó nhiều nhất.</summary>
    private void UpdateLag(List<AppGroup> groups, double cpu, DiskSample disk, double ramPercent)
    {
        var causes = LagDiagnosis.Analyze(cpu, disk.BusyPercent, ramPercent, groups, diskDetail: disk.BusiestDisk);
        LagCauses.Clear();
        foreach (var c in causes)
        {
            var apps = string.Join(", ", c.TopApps.Select(a =>
            {
                var name = RunningApps.Describe(a.Name, a.Path);
                var value = c.Resource switch
                {
                    LagResource.Disk => Rate(a.IoBytesPerSec),
                    LagResource.Cpu => $"{a.CpuPercent:0}% CPU",
                    _ => Fmt.Bytes(a.WorkingSetBytes),
                };
                return $"{name} ({value})";
            }));
            var text = Loc.F("Lag_" + c.Resource, ("percent", c.Percent.ToString("0")), ("disk", c.Detail ?? ""),
                ("apps", apps.Length == 0 ? Loc.Instance["Lag_NoApp"] : apps));
            if (c.UnattributedPercent > 0)
                text += " " + Loc.F("Lag_CpuUnattributed", ("percent", c.UnattributedPercent.ToString("0")));
            LagCauses.Add(new LagLine(text, c.Percent >= 95 ? "critical" : "warn"));
            // App được nêu tên phải có trong bảng để kiểm tra / End task.
            foreach (var a in c.TopApps)
                if (_rows.TryGetValue(a.Name, out var row)) row.Hot = true;
        }
        HasLag = LagCauses.Count > 0;
    }

    private void Apply(List<AppGroup> groups)
    {
        var maxCpu = Math.Max(groups.Select(g => g.CpuPercent).DefaultIfEmpty(0).Max(), 1);
        var maxRam = Math.Max(groups.Select(g => g.WorkingSetBytes).DefaultIfEmpty(0).Max(), 1);
        var maxIo = Math.Max(groups.Select(g => g.IoBytesPerSec).DefaultIfEmpty(0).Max(), 1);
        var alive = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var g in groups)
        {
            alive.Add(g.Name);
            if (!_rows.TryGetValue(g.Name, out var row))
            {
                row = new ProcessRow(g.Name) { DisplayName = RunningApps.Describe(g.Name, g.Path) };
                _rows[g.Name] = row;
                Rows.Add(row);
            }
            row.Pids = g.Pids;
            row.Kind = g.Kind;
            row.KindText = Loc.Instance["Proc_Kind_" + g.Kind];
            row.Count = g.Count;
            row.Cpu = Math.Round(g.CpuPercent, 1);
            row.CpuText = g.CpuPercent < 0.1 ? "0%" : $"{g.CpuPercent:0.#}%";
            row.CpuRatio = g.CpuPercent / maxCpu;
            row.Ram = g.WorkingSetBytes;
            row.RamText = Fmt.Bytes(g.WorkingSetBytes);
            row.RamRatio = (double)g.WorkingSetBytes / maxRam;
            row.Io = Math.Round(g.IoBytesPerSec);
            row.IoText = Rate(g.IoBytesPerSec);
            row.IoRatio = g.IoBytesPerSec / maxIo;
            row.Hot = HotProcess.Update(row.Hot, g.CpuPercent);
        }
        foreach (var gone in _rows.Keys.Where(k => !alive.Contains(k)).ToList())
        {
            Rows.Remove(_rows[gone]);
            _rows.Remove(gone);
        }
    }

    /// <summary>End task: đóng mọi tiến trình của app. Không cho đóng tiến trình hệ thống quan trọng.</summary>
    [RelayCommand]
    private Task EndTaskAsync(ProcessRow? row) => RunBusyAsync(async () =>
    {
        if (row == null) return;
        if (!row.CanAct || row.Name.Equals("ManagerWindows.App", StringComparison.OrdinalIgnoreCase))
        {
            Status = Loc.F("Proc_Protected", ("app", row.DisplayName));
            return;
        }
        if (!Confirm(Loc.F("Proc_ConfirmEnd", ("app", row.DisplayName), ("count", row.Count))))
        {
            Status = "";
            return;
        }

        int closed = 0, failed = 0;
        foreach (var pid in row.Pids.ToList())
        {
            var ok = await Task.Run(() =>
            {
                try
                {
                    using var p = Process.GetProcessById(pid);
                    p.Kill();
                    return true;
                }
                catch (ArgumentException) { return true; } // đã thoát
                catch (Exception) { return false; }        // không đủ quyền: nhờ dịch vụ nền
            });
            if (!ok) ok = (await Host.Service.SendAsync(IpcCommands.KillProcess, new KillProcessRequest(pid))).Ok;
            if (ok) closed++; else failed++;
        }
        Status = failed == 0
            ? Loc.F("Proc_Ended", ("app", row.DisplayName), ("count", closed))
            : Loc.F("Proc_EndPartial", ("app", row.DisplayName), ("count", closed), ("failed", failed));
        Log.Info("processes", $"end task {row.Name}: {closed} ok, {failed} failed");
        await SampleAsync();
    });

    /// <summary>Mở cửa sổ kiểm tra tiến trình sót (mồ côi, treo, chạy ngầm lâu không hoạt động).</summary>
    [RelayCommand]
    private async Task OpenLeftoversAsync()
    {
        var vm = new LeftoversViewModel();
        var window = new LeftoversWindow
        {
            DataContext = vm,
            Owner = Application.Current.Windows.OfType<MainWindow>().FirstOrDefault(w => w.IsVisible),
        };
        _ = vm.ScanCommand.ExecuteAsync(null);
        window.ShowDialog();
        await CheckClosedAppsAsync(force: true);
        await SampleAsync();
    }

    /// <summary>Khởi động lại app: đóng nhẹ, quá 10 giây mới buộc dừng, rồi mở lại bằng lệnh khởi động cũ.</summary>
    [RelayCommand]
    private Task RestartAppAsync(ProcessRow? row) => RunBusyAsync(async () =>
    {
        if (row == null || !row.CanRestart) return;
        if (!Confirm(Loc.F("Restart_Confirm", ("app", row.DisplayName))))
        {
            Status = "";
            return;
        }
        Status = Loc.F("Restart_Working", ("app", row.DisplayName));
        Host.Hibernation.Wake(row.Name, "restart"); // app đang ngủ không xử lý được lệnh đóng
        var r = await AppRestarter.RestartAsync(row.Name, row.Pids.ToList(), Host.Service);
        Status = r.Error != null
            ? Loc.F("Restart_Failed", ("app", row.DisplayName), ("error", r.Error))
            : Loc.F(r.Killed > 0 ? "Restart_DoneForced" : "Restart_Done", ("app", row.DisplayName), ("count", r.Killed));
        await SampleAsync();
    });

    /// <summary>Giải phóng RAM một app: ép trả working set. App sẽ nạp lại phần cần khi dùng tiếp.</summary>
    [RelayCommand]
    private Task TrimAppAsync(ProcessRow? row) => RunBusyAsync(async () =>
    {
        if (row == null || !row.CanAct) return;
        var before = row.Ram;
        var pids = row.Pids.ToList();
        var (ok, failed) = await Task.Run(() =>
        {
            int o = 0, f = 0;
            foreach (var pid in pids) if (MemoryApi.TrimWorkingSet(pid)) o++; else f++;
            return (o, f);
        });
        await Task.Delay(500);
        await SampleAsync();
        var freed = Math.Max(0, before - row.Ram);
        Status = Loc.F(failed == 0 ? "Proc_TrimmedApp" : "Proc_TrimmedAppPartial",
            ("app", row.DisplayName), ("size", Fmt.Bytes(freed)), ("failed", failed));
    });

    /// <summary>
    /// Giải phóng RAM toàn máy: trim mọi app trong phiên (dịch vụ nền làm được cả app chạy quyền admin)
    /// và xả bộ nhớ đệm standby. Báo RAM trống trước/sau.
    /// </summary>
    [RelayCommand]
    private Task FreeMemoryAsync() => RunBusyAsync(async () =>
    {
        var before = SystemInfo.Memory().AvailBytes;
        var svc = await Host.Service.SendAsync(IpcCommands.TrimMemory);
        if (!svc.Ok)
        {
            // Không có dịch vụ nền (bản portable): tự trim các app của người dùng đủ quyền.
            await Task.Run(() => MemoryApi.TrimAll(p => p.SessionId == _session && !ProtectedProcesses.IsProtected(p.ProcessName)));
        }
        await Task.Delay(1000);
        var after = SystemInfo.Memory().AvailBytes;
        var freed = after > before ? (long)(after - before) : 0;
        var purged = svc.Ok && svc.Data is { } d
            && System.Text.Json.JsonSerializer.Deserialize<TrimMemoryResult>(d, IpcConstants.Json)?.StandbyPurged == true;
        Status = Loc.F("Proc_Freed", ("size", Fmt.Bytes(freed)), ("before", Fmt.Bytes((long)before)), ("after", Fmt.Bytes((long)after)))
                 + " " + Loc.Instance[purged ? "Proc_StandbyPurged" : "Proc_StandbySkipped"];
        await SampleAsync();
    });

    [RelayCommand]
    private void OpenLocation(ProcessRow? row)
    {
        if (row == null || row.Pids.Count == 0) return;
        var path = SystemInfo.ProcessPath(row.Pids[0]);
        if (path != null) Process.Start(new ProcessStartInfo("explorer.exe", $"/select,\"{path}\"") { UseShellExecute = false });
    }

    /// <summary>Thêm app vào danh sách bỏ qua cảnh báo chạy ngầm.</summary>
    [RelayCommand]
    private void IgnoreAlerts(ProcessRow? row)
    {
        if (row == null) return;
        var m = Host.Config.Monitor;
        if (!m.Ignored.Contains(row.Name, StringComparer.OrdinalIgnoreCase))
        {
            m.Ignored = [.. m.Ignored, row.Name];
            Host.SaveConfig();
        }
        IgnoredText = TextList.Join(m.Ignored);
        Status = Loc.F("Proc_Ignored", ("app", row.DisplayName));
    }

    /// <summary>Chuột phải → không bao giờ cho app này ngủ đông.</summary>
    [RelayCommand]
    private void NeverHibernate(ProcessRow? row)
    {
        if (row == null) return;
        Status = Host.Hibernation.Exclude(row.Name) switch
        {
            ExcludeResult.Added => Loc.F("Hib_Excluded", ("app", row.DisplayName)),
            ExcludeResult.AlreadyListed => Loc.F("Hib_AlreadyExcluded", ("app", row.DisplayName)),
            _ => Loc.F("Proc_CannotNeverHibernate", ("app", row.DisplayName)),
        };
    }

    [RelayCommand]
    private void SaveAlerts()
    {
        var m = Host.Config.Monitor;
        m.AlertsEnabled = AlertsEnabled;
        m.CpuPercent = Math.Clamp(AlertCpu, 1, 100);
        m.RamMb = Math.Max(100, AlertRamMb);
        m.SustainSeconds = Math.Clamp(AlertSeconds, 10, 3600);
        m.Ignored = TextList.Split(IgnoredText).Select(n => n.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) ? n[..^4] : n).ToList();
        Host.SaveConfig();
        Status = Loc.Instance["Saved"];
    }
}
