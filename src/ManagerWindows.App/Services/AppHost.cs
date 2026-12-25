using ManagerWindows.Core.Abstractions;
using ManagerWindows.Core.Cleaning;
using ManagerWindows.Core.Config;
using ManagerWindows.Core.Relocation;
using ManagerWindows.Ipc;
using ManagerWindows.Platform;
using ManagerWindows.Storage;

namespace ManagerWindows.App.Services;

/// <summary>Nơi khởi tạo và giữ mọi thành phần dùng chung của app (chạy trong phiên người dùng).</summary>
public sealed class AppHost
{
    public static AppHost Current { get; private set; } = null!;

    public string DataDir { get; }
    /// <summary>Thư mục dữ liệu mặc định (giữ file trỏ data-location.json khi người dùng đổi nơi lưu).</summary>
    public string DefaultDataDir { get; }
    /// <summary>Bản portable (xem <see cref="Edition"/>): dữ liệu lưu trong thư mục data cạnh exe.</summary>
    public bool IsPortable { get; }
    public ConfigStore ConfigStore { get; }
    public AppConfig Config { get; private set; }
    public Database Db { get; }
    public CleanupRunRepository Runs { get; }
    public RelocationRepository Relocations { get; }
    public UsageRepository Usage { get; }
    public LoadHistoryRepository LoadHistory { get; }
    public List<CleanupRule> Rules { get; }
    public List<AppProfile> Profiles { get; }
    public IpcClient Service { get; } = new();

    public ProcessScanner Processes { get; } = new();
    public UsageTracker UsageTracker { get; }
    public CleanupScheduler Scheduler { get; }
    public PriorityController Priority { get; }
    public RelocationService Relocation { get; }
    public BackgroundWatcher BackgroundWatcher { get; }
    public LoadRecorder LoadRecorder { get; }
    public LeftoverWatcher LeftoverWatcher { get; }
    public HibernationService Hibernation { get; }

    /// <summary>Hiện thông báo ở khay hệ thống (tiêu đề, nội dung, tab cần mở khi bấm vào).</summary>
    public event Action<string, string, string?>? Notify;
    public event Action? ConfigSaved;

    public AppHost()
    {
        Current = this;
        (DefaultDataDir, IsPortable) = ResolveDataDir();
        // Người dùng có thể đã đổi nơi lưu dữ liệu (Cài đặt > Dữ liệu): đọc file trỏ ở thư mục mặc định.
        var (dir, cleanup) = DataLocation.Resolve(DefaultDataDir);
        DataDir = dir;
        Directory.CreateDirectory(DataDir);
        Log.Dir = Path.Combine(DataDir, "logs");
        if (cleanup != null && !DataLocation.SamePath(cleanup, DataDir))
        {
            // Lần chạy đầu sau khi chuyển: app cũ đã thoát nên xoá được dữ liệu ở thư mục cũ.
            DataLocation.Cleanup(cleanup);
            DataLocation.ClearCleanup(DefaultDataDir);
            Log.Info("data", $"đã chuyển dữ liệu sang {DataDir}, dọn {cleanup}");
        }
        ConfigStore = new ConfigStore(Path.Combine(DataDir, "config.json"));
        var firstRun = !File.Exists(ConfigStore.Path);
        Config = ConfigStore.Load();
        // Bản portable không tự ghi khoá Run khi chưa được người dùng bật.
        if (firstRun && IsPortable) Config.StartWithWindows = false;
        Db = new Database(Path.Combine(DataDir, "data.db"));
        Runs = new CleanupRunRepository(Db);
        Relocations = new RelocationRepository(Db);
        Usage = new UsageRepository(Db);
        LoadHistory = new LoadHistoryRepository(Db);

        using (var rules = OpenRules("cleanup-rules.json")) Rules = RuleLoader.Parse(rules);
        using (var profiles = OpenRules("app-profiles.json")) Profiles = AppProfile.Parse(profiles);

        UsageTracker = new UsageTracker(this);
        Scheduler = new CleanupScheduler(this);
        Priority = new PriorityController(this);
        Relocation = new RelocationService(this);
        BackgroundWatcher = new BackgroundWatcher(this);
        LoadRecorder = new LoadRecorder(this);
        LeftoverWatcher = new LeftoverWatcher(this);
        Hibernation = new HibernationService(this);
    }

    /// <summary>
    /// File luật: ưu tiên thư mục rules cạnh exe (người dùng sửa được); bản portable một file thì dùng bản nhúng trong exe.
    /// </summary>
    private static Stream OpenRules(string fileName)
    {
        var path = Path.Combine(AppContext.BaseDirectory, "rules", fileName);
        if (File.Exists(path)) return File.OpenRead(path);
        return typeof(AppHost).Assembly.GetManifestResourceStream("rules/" + fileName)
               ?? throw new FileNotFoundException("Thiếu file luật", fileName);
    }

    private static (string Dir, bool Portable) ResolveDataDir()
    {
        var installed = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "ManagerWindows");
        if (Edition.IsPortable)
        {
            var dir = Path.Combine(AppContext.BaseDirectory, "data");
            try
            {
                // Giải nén vào chỗ không ghi được (Program Files, ổ chỉ đọc) thì dùng thư mục của user.
                Directory.CreateDirectory(dir);
                var probe = Path.Combine(dir, ".write-test");
                File.WriteAllText(probe, "");
                File.Delete(probe);
                return (dir, true);
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                Directory.CreateDirectory(installed);
                return (installed, true);
            }
        }
        Directory.CreateDirectory(installed);
        return (installed, false);
    }

    public RelocationEngine CreateEngine() =>
        new(new JunctionApi(), new WindowsVolumeApi(), new RobocopyCopier(), Relocations, SystemClock.Instance);

    /// <summary>Lưu cấu hình. Lỗi (ổ đầy, file bị khoá…) được ghi log và báo ở khay thay vì làm hỏng thao tác đang làm.</summary>
    public void SaveConfig()
    {
        try
        {
            ConfigStore.Save(Config);
        }
        catch (Exception ex)
        {
            Log.Error("config", ex);
            RaiseNotify(Loc.Instance["Notify_Title"], Loc.F("Config_SaveFailed", ("error", ex.Message)));
            return;
        }
        Autostart.Apply(Config.StartWithWindows);
        ConfigSaved?.Invoke();
    }

    public void RaiseNotify(string title, string message, string? tab = null) => Notify?.Invoke(title, message, tab);

    public void Start()
    {
        Autostart.Apply(Config.StartWithWindows);
        UsageTracker.Start();
        Scheduler.Start();
        Priority.Start();
        BackgroundWatcher.Start();
        LoadRecorder.Start();
        LeftoverWatcher.Start();
        Hibernation.Attach(); // luồng UI: móc sự kiện cửa sổ, đánh thức app còn ngủ từ lần trước
        Hibernation.Start();
        Relocation.StartHealthChecks();
        Task.Run(Edition.DeleteOldExtractions);
    }

    public void Stop()
    {
        UsageTracker.Stop();
        Scheduler.Stop();
        Priority.Stop();
        BackgroundWatcher.Stop();
        LoadRecorder.Stop();
        LeftoverWatcher.Stop();
        Hibernation.Stop(); // đánh thức mọi app đang ngủ
        Relocation.Stop();
    }
}

/// <summary>Tự chạy khi đăng nhập qua HKCU\...\Run (chỉ user hiện tại, không cần admin).</summary>
public static class Autostart
{
    private const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    private const string ValueName = "ManagerWindows";

    /// <summary>
    /// Bật: ghi đường dẫn exe này. Tắt: chỉ xoá khi mục đang trỏ đúng exe này, để bản portable
    /// không xoá mất mục tự chạy của bản cài đặt (và ngược lại).
    /// </summary>
    public static void Apply(bool enabled)
    {
        using var k = Microsoft.Win32.Registry.CurrentUser.CreateSubKey(RunKey);
        var exe = Environment.ProcessPath ?? "";
        if (enabled) k.SetValue(ValueName, $"\"{exe}\" --tray");
        else if (k.GetValue(ValueName) is string current && current.Contains(exe, StringComparison.OrdinalIgnoreCase))
            k.DeleteValue(ValueName);
    }
}

/// <summary>Vòng lặp nền có chu kỳ, bắt mọi lỗi để không làm sập app.</summary>
public abstract class BackgroundLoop
{
    private CancellationTokenSource? _cts;
    private Task? _task;

    protected abstract TimeSpan Interval { get; }
    protected abstract void Tick(CancellationToken ct);
    protected virtual void OnStop() { }

    public void Start()
    {
        _cts = new CancellationTokenSource();
        var ct = _cts.Token;
        _task = Task.Run(async () =>
        {
            using var timer = new PeriodicTimer(Interval);
            do
            {
                try { Tick(ct); }
                catch (OperationCanceledException) { break; }
                catch (Exception ex) { Log.Error(GetType().Name, ex); }
            } while (await timer.WaitForNextTickAsync(ct).ConfigureAwait(false));
        }, ct);
    }

    public void Stop()
    {
        _cts?.Cancel();
        try { _task?.Wait(3000); } catch (AggregateException) { }
        try { OnStop(); } catch (Exception ex) { Log.Error(GetType().Name, ex); }
    }
}

public static class Log
{
    private static readonly object Gate = new();

    public static string Dir { get; set; } =
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "ManagerWindows", "logs");

    public static void Error(string source, Exception ex) => Write("ERROR", source, ex.ToString());
    public static void Info(string source, string message) => Write("INFO", source, message);

    /// <summary>Xoá log cũ hơn số ngày này để thư mục log không phình mãi.</summary>
    public static void DeleteOld(int days = 14)
    {
        try
        {
            foreach (var f in new DirectoryInfo(Dir).EnumerateFiles("app-*.log"))
                if (DateTime.UtcNow - f.LastWriteTimeUtc > TimeSpan.FromDays(days)) f.Delete();
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { }
    }

    private static void Write(string level, string source, string message)
    {
        try
        {
            var dir = Dir;
            Directory.CreateDirectory(dir);
            lock (Gate)
                File.AppendAllText(Path.Combine(dir, $"app-{DateTime.Now:yyyyMMdd}.log"),
                    $"{DateTime.Now:HH:mm:ss} [{level}] {source}: {message}{Environment.NewLine}");
        }
        catch { }
    }
}
