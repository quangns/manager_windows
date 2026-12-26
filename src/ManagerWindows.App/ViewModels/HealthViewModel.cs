using System.Collections.ObjectModel;
using System.Globalization;
using System.Text;
using System.Windows;
using System.Windows.Threading;
using CommunityToolkit.Mvvm.ComponentModel;
using CommunityToolkit.Mvvm.Input;
using ManagerWindows.App.Services;
using ManagerWindows.Core.Health;
using ManagerWindows.Ipc;
using ManagerWindows.Platform;

namespace ManagerWindows.App.ViewModels;

/// <summary>Một dòng "nhãn: giá trị" trong thẻ thông tin.</summary>
public sealed record InfoRow(string Label, string Value);

/// <summary>Một ổ vật lý. Level: ok | warn | critical | info (không rõ).</summary>
public sealed record DiskHealthView(string Name, string Subtitle, string HealthText, string Level, string Details);

/// <summary>Một dòng nhiệt độ (CPU hoặc một card đồ hoạ). Level: ok | warn | critical | info (gần đúng / không rõ).</summary>
public sealed record TempView(string Label, string Name, string Text, string Level, string Detail);

/// <summary>Một app đang ngốn CPU/GPU (ứng viên làm nóng máy).</summary>
public sealed record HeatView(string Name, string CpuText, double CpuRatio, string GpuText, double GpuRatio, string Level);

/// <summary>Tab "Sức khỏe máy": cấu hình, pin, ổ cứng, độ ổn định, hiệu năng, đo tốc độ ổ.</summary>
public sealed partial class HealthViewModel : ViewModelBase
{
    private readonly CpuMeter _cpuMeter = new();
    private readonly ProcessMonitorSampler _procSampler = new();
    private readonly GpuMeter _gpuMeter = new();
    private IDisposable? _thermal;
    private bool _sampling;
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromSeconds(2) };
    private CancellationTokenSource? _speedCts;
    private HealthResult? _result;
    private bool _loaded;

    public ObservableCollection<ActionItem> Findings { get; } = new();
    public ObservableCollection<InfoRow> ConfigRows { get; } = new();
    public ObservableCollection<InfoRow> BatteryRows { get; } = new();
    public ObservableCollection<InfoRow> StabilityRows { get; } = new();
    public ObservableCollection<InfoRow> PerfRows { get; } = new();
    public ObservableCollection<DiskHealthView> Disks { get; } = new();
    public ObservableCollection<string> SpeedDrives { get; } = new();
    public ObservableCollection<TempView> Temps { get; } = new();
    public ObservableCollection<HeatView> HeatSources { get; } = new();

    /// <summary>Do MainViewModel gán để nút trong danh sách nhận xét mở được tab khác.</summary>
    public Action<string>? NavigateRequested { get; set; }

    [ObservableProperty] private bool _hasData;
    [ObservableProperty] private string _scoreText = "–";
    [ObservableProperty] private double _scoreRatio;
    [ObservableProperty] private string _grade = "";
    [ObservableProperty] private string _gradeText = "";
    [ObservableProperty] private string _summary = "";

    [ObservableProperty] private bool _hasBattery;
    [ObservableProperty] private string _batteryHealthText = "–";
    [ObservableProperty] private double _batteryHealthRatio;
    [ObservableProperty] private string _batteryLevel = "ok";
    [ObservableProperty] private string _batteryNote = "";

    [ObservableProperty] private string _reliabilityNote = "";

    [ObservableProperty] private string _cpuText = "";
    [ObservableProperty] private double _cpuRatio;
    [ObservableProperty] private string _ramText = "";
    [ObservableProperty] private double _ramRatio;

    [ObservableProperty] private string _tempHint = "";
    [ObservableProperty] private bool _showPawnIoLink;
    [ObservableProperty] private string _heatSummary = "";
    [ObservableProperty] private string _heatLevel = "ok";

    [ObservableProperty] private string? _selectedSpeedDrive;
    [ObservableProperty] private bool _speedRunning;
    [ObservableProperty] private double _speedProgress;
    [ObservableProperty] private string _speedWrite = "–";
    [ObservableProperty] private string _speedRead = "–";
    [ObservableProperty] private string _speedRating = "";

    public HealthViewModel()
    {
        _timer.Tick += (_, _) => SampleLive();
    }

    /// <summary>Mở tab: kiểm tra lần đầu, sau đó chỉ cập nhật CPU/RAM trực tiếp.</summary>
    public void Start()
    {
        _cpuMeter.Sample();
        _thermal ??= ThermalMonitor.Instance.Acquire();
        _timer.Start();
        if (!_loaded) _ = RefreshCommand.ExecuteAsync(null);
    }

    public void Detach() => _gpuMeter.Dispose();

    public void Stop()
    {
        _timer.Stop();
        _thermal?.Dispose();
        _thermal = null;
    }

    private void SampleLive()
    {
        ShowTemperatures(ThermalMonitor.Instance.Current);
        _ = SampleHeatSourcesAsync();

        var cpu = _cpuMeter.Sample();
        var (freePct, total, avail) = SystemInfo.Memory();
        CpuRatio = cpu / 100;
        CpuText = $"{cpu:0}%";
        RamRatio = (100 - freePct) / 100;
        RamText = Loc.F("Health_RamUse", ("used", Fmt.Bytes((long)(total - avail))), ("total", Fmt.Bytes((long)total)));
    }

    [RelayCommand]
    private void Navigate(string? tab)
    {
        if (tab != null) NavigateRequested?.Invoke(tab);
    }

    [RelayCommand]
    private Task RefreshAsync() => RunBusyAsync(async () =>
    {
        Status = Loc.Instance["Health_Checking"];
        _cpuMeter.Sample();
        var (config, battery, disks, events) = await Task.Run(() =>
            (HardwareInfo.ReadConfig(), HardwareInfo.ReadBattery(), HardwareInfo.ReadDisks(withReliability: true), HardwareInfo.ReadEvents(30)));

        // Chỉ số SMART cần quyền admin: app thường không đọc được thì nhờ dịch vụ nền (chạy quyền SYSTEM).
        var hasSmart = disks.Any(d => d.Reliability != null);
        if (!hasSmart && disks.Count > 0)
        {
            // Bản portable / service cũ không có lệnh này: trả lỗi thì bỏ qua, không làm hỏng cả lần kiểm tra.
            var reply = await Host.Service.SendAsync(IpcCommands.GetDiskReliability);
            var fromService = reply is { Ok: true, Data: { } data }
                ? System.Text.Json.JsonSerializer.Deserialize<List<DiskReliability>>(data, IpcConstants.Json)
                : null;
            if (fromService is { Count: > 0 })
            {
                var map = fromService.ToDictionary(r => r.DeviceId);
                disks = disks.Select(d => d with { Reliability = map.GetValueOrDefault(d.DeviceId) }).ToList();
                hasSmart = disks.Any(d => d.Reliability != null);
            }
        }

        await Task.Delay(500); // để CpuMeter có khoảng đo
        var cpu = _cpuMeter.Sample();
        var perf = await Task.Run(() => HardwareInfo.ReadPerformance(cpu));
        var thermal = ThermalMonitor.Instance.Current;
        _result = HealthEvaluator.Evaluate(new HealthInput(battery, disks, events, perf,
            thermal.AtUtc > DateTime.UtcNow.AddSeconds(-30) ? thermal : null));

        ShowScore(_result);
        ShowConfig(config);
        ShowBattery(battery);
        ShowDisks(disks, hasSmart);
        ShowStability(events);
        ShowPerformance(perf);
        LoadSpeedDrives();
        SampleLive();
        HasData = true;
        _loaded = true;
        Status = Loc.F("Health_CheckedAt", ("time", DateTime.Now.ToString("HH:mm")));
    });

    private void ShowScore(HealthResult r)
    {
        ScoreText = r.Score.ToString(CultureInfo.InvariantCulture);
        ScoreRatio = r.Score / 100.0;
        Grade = r.Grade;
        GradeText = Loc.Instance["Health_Grade_" + r.Grade];
        var problems = r.Findings.Count(f => f.Level is HealthLevel.Critical or HealthLevel.Warn);
        Summary = problems == 0 ? Loc.Instance["Health_NoProblems"] : Loc.F("Health_Problems", ("count", problems));

        Findings.Clear();
        foreach (var f in r.Findings)
        {
            var glyph = f.Category switch
            {
                HealthEvaluator.Battery => "\uE83F",
                HealthEvaluator.Disk => "\uEDA2",
                HealthEvaluator.Stability => "\uE7BA",
                HealthEvaluator.Temperature => "\uE9CA",
                _ => "\uE9D9",
            };
            Findings.Add(new ActionItem(glyph, Loc.F(f.Key, f.Args), f.Tab == null ? null : Loc.Instance["Act_View"], f.Tab,
                f.Level == HealthLevel.Info ? "info" : f.Level));
        }
        if (Findings.Count == 0) Findings.Add(new ActionItem("\uE73E", Loc.Instance["Health_AllGood"], null, null, "ok"));
    }

    private void ShowTemperatures(ThermalSnapshot t)
    {
        Temps.Clear();
        if (t.AtUtc == DateTime.MinValue)
        {
            TempHint = Loc.Instance["Health_T_Reading"];
            ShowPawnIoLink = false;
            return;
        }
        if (t.CpuC is { } cpu)
        {
            var exact = t.CpuSource == "sensor";
            var detail = exact
                ? t.CpuMaxCoreC is { } core && core > cpu + 1 ? Loc.F("Health_T_HottestCore", ("temp", $"{core:0}")) : ""
                : Loc.Instance["Health_T_Acpi"];
            Temps.Add(new TempView("CPU", "", $"{cpu:0} °C", exact ? Thermal.CpuLevel(cpu) : "info", detail));
        }
        else Temps.Add(new TempView("CPU", "", "–", "info", Loc.Instance["Health_T_NoCpu"]));
        foreach (var g in t.Gpus)
        {
            var main = g.MainC;
            var extra = new List<string>();
            if (g.HotSpotC is { } hs && g.CoreC != null) extra.Add(Loc.F("Health_T_HotSpot", ("temp", $"{hs:0}")));
            if (g.MemoryC is { } mem) extra.Add(Loc.F("Health_T_Memory", ("temp", $"{mem:0}")));
            Temps.Add(new TempView("GPU", g.Name, main is { } m ? $"{m:0} °C" : "–", main is { } mm ? Thermal.GpuLevel(mm) : "info",
                string.Join(" · ", extra)));
        }

        var needsDriver = t.CpuSource != "sensor" && ThermalMonitor.Instance.CpuNeedsPawnIo;
        ShowPawnIoLink = needsDriver;
        TempHint = t.CpuSource == "sensor" ? ""
            : needsDriver ? Loc.Instance["Health_T_NeedPawnIo"]
            : Loc.Instance[Host.IsPortable ? "Health_T_NeedAdminPortable" : "Health_T_NeedService"];
    }

    /// <summary>Tiến trình ngốn CPU/GPU nhất lúc này (đọc ở luồng nền, mỗi lần một lượt).</summary>
    private async Task SampleHeatSourcesAsync()
    {
        if (_sampling) return;
        _sampling = true;
        try
        {
            var top = await Task.Run(() =>
            {
                var procs = _procSampler.Sample();
                var (_, gpu) = _gpuMeter.SampleWithProcesses();
                return Thermal.TopHeatSources(procs, gpu, 6);
            });
            HeatSources.Clear();
            foreach (var h in top)
            {
                var level = h.CpuPercent >= 50 || h.GpuPercent >= 70 ? "critical" : h.CpuPercent >= 20 || h.GpuPercent >= 40 ? "warn" : "ok";
                var name = h.Processes > 1 ? $"{h.Name} ×{h.Processes}" : h.Name;
                HeatSources.Add(new HeatView(name, $"{h.CpuPercent:0}%", h.CpuPercent / 100, $"{h.GpuPercent:0}%", h.GpuPercent / 100, level));
            }

            var t = ThermalMonitor.Instance.Current;
            var hot = (t.CpuSource == "sensor" && t.CpuC is { } c && Thermal.CpuLevel(c) != HealthLevel.Ok)
                      || t.Gpus.Any(g => g.MainC is { } gc && Thermal.GpuLevel(gc) != HealthLevel.Ok);
            var first = top.FirstOrDefault();
            HeatLevel = hot ? "warn" : "ok";
            HeatSummary = first is { Load: >= 15 }
                ? Loc.F(hot ? "Health_Heat_HotCause" : "Health_Heat_Top", ("app", first.Name),
                    ("cpu", $"{first.CpuPercent:0}"), ("gpu", $"{first.GpuPercent:0}"))
                : Loc.Instance[hot ? "Health_Heat_HotNoCause" : "Health_Heat_Idle"];
        }
        catch (Exception ex)
        {
            Log.Error(nameof(HealthViewModel), ex);
        }
        finally { _sampling = false; }
    }

    [RelayCommand]
    private void OpenPawnIo()
    {
        try
        {
            System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("https://github.com/namazso/PawnIO.Setup/releases/latest") { UseShellExecute = true });
        }
        catch (Exception ex) when (ex is System.ComponentModel.Win32Exception or InvalidOperationException) { }
    }

    private void ShowConfig(MachineConfig c)
    {
        ConfigRows.Clear();
        void Add(string key, string? value)
        {
            if (!string.IsNullOrWhiteSpace(value)) ConfigRows.Add(new InfoRow(Loc.Instance[key], value));
        }
        Add("Health_C_Device", $"{c.Manufacturer} {c.Model}".Trim());
        Add("Health_C_Serial", c.SerialNumber is { } s && !s.Contains("O.E.M", StringComparison.OrdinalIgnoreCase) && s != "Default string" ? s : null);
        Add("Health_C_Cpu", c.Cpu == null ? null
            : c.Cpu + "\n" + Loc.F("Health_C_CpuDetail", ("cores", c.Cores), ("threads", c.Threads),
                ("ghz", (c.MaxClockMHz / 1000.0).ToString("0.0#", CultureInfo.CurrentCulture))));
        Add("Health_C_Ram", c.RamBytes <= 0 ? null
            : Fmt.Bytes(c.RamBytes) + (c.RamDetail != null ? "\n" + c.RamDetail : "")
              + (c.RamSlotsTotal > 0 ? "\n" + Loc.F("Health_C_Slots", ("used", c.RamSlotsUsed), ("total", c.RamSlotsTotal)) : ""));
        Add("Health_C_Gpu", c.Gpus.Count == 0 ? null : string.Join("\n", c.Gpus));
        Add("Health_C_Display", c.Displays.Count == 0 ? null : string.Join("\n", c.Displays));
        Add("Health_C_Board", c.Motherboard);
        Add("Health_C_Bios", c.Bios);
        Add("Health_C_Os", c.Os == null ? null : c.Os + (c.OsVersion != null ? "\n" + c.OsVersion : ""));
        Add("Health_C_Installed", c.OsInstallDate?.ToString("dd/MM/yyyy"));
    }

    private void ShowBattery(BatteryReport b)
    {
        BatteryRows.Clear();
        HasBattery = b.Present;
        if (!b.Present)
        {
            BatteryNote = Loc.Instance["Health_B_None"];
            return;
        }
        if (b.HealthPercent is { } h)
        {
            BatteryHealthText = $"{h:0}%";
            BatteryHealthRatio = h / 100;
            BatteryLevel = h < 50 ? "low" : h < 70 ? "warn" : "ok";
            BatteryNote = Loc.F("Health_B_Wear", ("pct", $"{100 - h:0}"));
        }
        else
        {
            BatteryHealthText = "–";
            BatteryHealthRatio = 0;
            BatteryLevel = "ok";
            BatteryNote = Loc.Instance["Health_B_NoCapacity"];
        }

        void Add(string key, string? value)
        {
            if (!string.IsNullOrWhiteSpace(value)) BatteryRows.Add(new InfoRow(Loc.Instance[key], value));
        }
        Add("Health_B_Charge", b.ChargePercent is { } c ? $"{c}%" : null);
        Add("Health_B_State", b.Charging == true ? Loc.Instance["Health_B_Charging"]
            : b.OnAc == true ? Loc.Instance["Health_B_Plugged"]
            : b.OnAc == false ? Loc.Instance["Health_B_OnBattery"] : null);
        Add("Health_B_Remaining", b.EstimatedMinutes is > 0 and var m ? Fmt.Duration(m * 60) : null);
        Add("Health_B_Design", b.DesignCapacityMWh is { } d ? $"{d:N0} mWh" : null);
        Add("Health_B_Full", b.FullChargeCapacityMWh is { } f ? $"{f:N0} mWh" : null);
        Add("Health_B_Cycles", b.CycleCount?.ToString("N0"));
        Add("Health_B_Chemistry", b.Chemistry);
        Add("Health_B_Model", b.Name);
    }

    private void ShowDisks(List<DiskReport> disks, bool hasSmart)
    {
        Disks.Clear();
        foreach (var d in disks)
        {
            var type = d.MediaType == "Unknown" ? d.BusType : $"{d.BusType} {d.MediaType}".Trim();
            var subtitle = string.Join(" · ", new[] { type, d.SizeBytes > 0 ? Fmt.Bytes(d.SizeBytes) : "", d.Volumes }.Where(s => s.Length > 0));
            var level = d.Health switch
            {
                "Healthy" => "ok",
                "Warning" => "warn",
                "Unhealthy" => "critical",
                _ => "info",
            };
            var details = new List<string>();
            if (d.Reliability is { } r)
            {
                if (r.TemperatureC is { } t) details.Add(Loc.F("Health_D_Temp", ("temp", t)));
                if (r.WearPercent is { } w)
                {
                    details.Add(Loc.F("Health_D_Wear", ("pct", w)));
                    if (w >= 90) level = "critical";
                    else if (w >= 70 && level == "ok") level = "warn";
                }
                if (r.PowerOnHours is { } hrs) details.Add(Loc.F("Health_D_Hours", ("hours", hrs.ToString("N0"))));
                var errors = (r.ReadErrorsUncorrected ?? 0) + (r.WriteErrorsUncorrected ?? 0);
                details.Add(errors > 0 ? Loc.F("Health_D_Errors", ("count", errors)) : Loc.Instance["Health_D_NoErrors"]);
            }
            Disks.Add(new DiskHealthView(d.Name, subtitle, Loc.Instance["Health_D_" + d.Health], level, string.Join(" · ", details)));
        }
        ReliabilityNote = hasSmart || disks.Count == 0 ? ""
            : Loc.Instance[Host.IsPortable ? "Health_D_NoSmartPortable" : "Health_D_NoSmart"];
    }

    private void ShowStability(SystemEventCounts e)
    {
        StabilityRows.Clear();
        if (!e.Readable)
        {
            StabilityRows.Add(new InfoRow(Loc.Instance["Health_S_Log"], Loc.Instance["Health_S_Unreadable"]));
            return;
        }
        StabilityRows.Add(new InfoRow(Loc.Instance["Health_S_Bsod"], e.BlueScreens.ToString()));
        StabilityRows.Add(new InfoRow(Loc.Instance["Health_S_Shutdown"], e.UnexpectedShutdowns.ToString()));
        StabilityRows.Add(new InfoRow(Loc.Instance["Health_S_Whea"], e.HardwareErrors.ToString()));
        StabilityRows.Add(new InfoRow(Loc.Instance["Health_S_Disk"], e.DiskErrors.ToString()));
    }

    private void ShowPerformance(PerformanceSnapshot p)
    {
        PerfRows.Clear();
        PerfRows.Add(new InfoRow(Loc.Instance["Health_P_Uptime"], Fmt.Age(p.Uptime)));
        PerfRows.Add(new InfoRow(Loc.Instance["Health_P_Processes"], p.ProcessCount.ToString()));
        PerfRows.Add(new InfoRow(Loc.Instance["Health_P_Startup"], p.StartupApps.ToString()));
        PerfRows.Add(new InfoRow(Loc.Instance["Health_P_CFree"], $"{Fmt.Bytes(p.SystemDriveFreeBytes)} ({p.SystemDriveFreePercent:0}%)"));
    }

    private void LoadSpeedDrives()
    {
        var current = SelectedSpeedDrive;
        SpeedDrives.Clear();
        foreach (var d in DriveInfo.GetDrives().Where(d => d.DriveType is DriveType.Fixed or DriveType.Removable && d.IsReady))
            SpeedDrives.Add(d.Name.TrimEnd('\\'));
        SelectedSpeedDrive = current != null && SpeedDrives.Contains(current) ? current : SpeedDrives.FirstOrDefault();
    }

    [RelayCommand]
    private async Task SpeedTestAsync()
    {
        if (SpeedRunning)
        {
            _speedCts?.Cancel();
            return;
        }
        if (SelectedSpeedDrive is not { } drive) return;
        const int sizeMb = 512;
        try
        {
            var free = new DriveInfo(drive).AvailableFreeSpace;
            if (free < (sizeMb + 1024L) * 1024 * 1024)
            {
                Status = Loc.F("Health_Speed_NoSpace", ("drive", drive));
                return;
            }
        }
        catch (IOException) { }

        _speedCts = new CancellationTokenSource();
        SpeedRunning = true;
        SpeedProgress = 0;
        SpeedWrite = SpeedRead = "…";
        SpeedRating = "";
        Status = Loc.F("Health_Speed_Running", ("drive", drive));
        try
        {
            var progress = new Progress<double>(v => SpeedProgress = v);
            var ct = _speedCts.Token;
            var (write, read) = await Task.Run(() => DiskSpeedTest.Run(drive + "\\", sizeMb, progress, ct), ct);
            SpeedWrite = $"{write:N0} MB/s";
            SpeedRead = $"{read:N0} MB/s";
            SpeedRating = Loc.Instance["Health_Speed_" + HealthEvaluator.RateDiskSpeed(read)];
            Status = Loc.F("Health_Speed_Done", ("drive", drive));
        }
        catch (OperationCanceledException)
        {
            SpeedWrite = SpeedRead = "–";
            Status = Loc.Instance["Health_Speed_Cancelled"];
        }
        catch (Exception ex)
        {
            Log.Error(nameof(HealthViewModel), ex);
            SpeedWrite = SpeedRead = "–";
            Status = Loc.F("Error_Generic", ("error", ex.Message));
        }
        finally
        {
            SpeedRunning = false;
            _speedCts.Dispose();
            _speedCts = null;
        }
    }

    /// <summary>Báo cáo dạng chữ để gửi thợ / bộ phận IT.</summary>
    [RelayCommand]
    private void CopyReport()
    {
        if (!HasData) return;
        var sb = new StringBuilder();
        sb.AppendLine($"Manager Windows — {Loc.Instance["Tab_Health"]} — {DateTime.Now:dd/MM/yyyy HH:mm}");
        sb.AppendLine($"{Loc.Instance["Health_Score"]}: {ScoreText}/100 ({GradeText})");
        foreach (var f in Findings) sb.AppendLine($"  • {f.Text}");
        void Section(string title, IEnumerable<InfoRow> rows)
        {
            sb.AppendLine().AppendLine(title.ToUpper(CultureInfo.CurrentCulture));
            foreach (var r in rows) sb.AppendLine($"  {r.Label}: {r.Value.Replace("\n", "; ")}");
        }
        Section(Loc.Instance["Health_Config"], ConfigRows);
        if (HasBattery) Section(Loc.Instance["Health_Battery"], BatteryRows.Prepend(new InfoRow(Loc.Instance["Health_B_Health"], BatteryHealthText)));
        sb.AppendLine().AppendLine(Loc.Instance["Health_Disks"].ToUpper(CultureInfo.CurrentCulture));
        foreach (var d in Disks)
            sb.AppendLine($"  {d.Name} ({d.Subtitle}): {d.HealthText}{(d.Details.Length > 0 ? " — " + d.Details : "")}");
        Section(Loc.Instance["Health_Temps"], Temps.Select(t => new InfoRow(t.Name.Length > 0 ? $"{t.Label} {t.Name}" : t.Label,
            t.Text + (t.Detail.Length > 0 ? $" ({t.Detail})" : ""))));
        Section(Loc.Instance["Health_Heat"], HeatSources.Select(h => new InfoRow(h.Name, $"CPU {h.CpuText}, GPU {h.GpuText}")));
        Section(Loc.Instance["Health_Stability"], StabilityRows);
        Section(Loc.Instance["Health_Perf"], PerfRows);
        if (SpeedRead != "–" && SpeedRead != "…")
            sb.AppendLine($"  {Loc.Instance["Health_Speed"]} {SelectedSpeedDrive}: {Loc.Instance["Health_Speed_Write"]} {SpeedWrite}, {Loc.Instance["Health_Speed_Read"]} {SpeedRead}");
        try
        {
            Clipboard.SetText(sb.ToString());
            Status = Loc.Instance["Health_Copied"];
        }
        catch (System.Runtime.InteropServices.COMException ex)
        {
            Status = Loc.F("Error_Generic", ("error", ex.Message));
        }
    }
}
