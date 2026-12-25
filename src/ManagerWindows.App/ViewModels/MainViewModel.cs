using CommunityToolkit.Mvvm.ComponentModel;

namespace ManagerWindows.App.ViewModels;

/// <summary>Các tab của cửa sổ chính.</summary>
public sealed partial class MainViewModel : ObservableObject
{
    public static readonly string[] Tabs = ["dashboard", "health", "cleanup", "suggestions", "diskusage", "relocation", "usage", "processes", "loadhistory", "hibernation", "priority", "tools", "settings"];

    public DashboardViewModel Dashboard { get; } = new();
    public HealthViewModel Health { get; } = new();
    public CleanupViewModel Cleanup { get; } = new();
    public SuggestionsViewModel Suggestions { get; } = new();
    public DiskUsageViewModel DiskUsage { get; } = new();
    public RelocationViewModel Relocation { get; } = new();
    public UsageViewModel Usage { get; } = new();
    public ProcessesViewModel Processes { get; } = new();
    public LoadHistoryViewModel LoadHistory { get; } = new();
    public HibernationViewModel Hibernation { get; } = new();
    public PriorityViewModel Priority { get; } = new();
    public ToolsViewModel Tools { get; } = new();
    public SettingsViewModel Settings { get; } = new();

    [ObservableProperty] private int _selectedTab;

    /// <summary>"v0.2.1 · Bản portable" / "v0.2.1 · Bản cài đặt" ở sidebar, để biết đang mở bản nào.</summary>
    public string EditionText => Services.Edition.Label;

    public MainViewModel()
    {
        Dashboard.NavigateRequested = Navigate;
        Health.NavigateRequested = Navigate;
        LoadHistory.NavigateRequested = Navigate;
    }

    public void Navigate(string? tab)
    {
        var i = tab == null ? -1 : Array.IndexOf(Tabs, tab);
        if (i < 0) return;
        // Mở lại đúng tab đang chọn thì không có sự kiện đổi tab: vẫn phải tải lại dữ liệu.
        if (i == SelectedTab) OnTabShown(i);
        else SelectedTab = i;
    }

    partial void OnSelectedTabChanged(int value) => OnTabShown(value);

    /// <summary>Cửa sổ bị ẩn/thu nhỏ: dừng mọi vòng cập nhật giao diện để app không tốn CPU khi không ai xem.</summary>
    public void Pause()
    {
        Processes.Stop();
        Hibernation.Stop();
        Health.Stop();
        Priority.Stop();
    }

    /// <summary>Cửa sổ hiện lại: chạy tiếp phần cập nhật của tab đang mở.</summary>
    public void Resume() => StartLive(SelectedTab);

    /// <summary>Đang có thao tác chạy dở (quét, chuyển data, dọn…): chưa được giải phóng cửa sổ.</summary>
    public bool Busy => new ViewModelBase[] { Dashboard, Health, Cleanup, Suggestions, DiskUsage, Relocation, Usage, Processes, LoadHistory, Hibernation, Priority, Tools, Settings }
        .Any(v => v.Busy) || Health.SpeedRunning;

    /// <summary>Bỏ hẳn: dừng cập nhật và gỡ sự kiện của các dịch vụ sống lâu hơn cửa sổ, nếu không bộ nhớ không được thu hồi.</summary>
    public void Release()
    {
        Pause();
        Processes.Detach();
        Health.Detach();
        Hibernation.Detach();
        Priority.Detach();
        Tools.Detach();
    }

    private void StartLive(int value)
    {
        // Bảng tiến trình chỉ lấy mẫu khi đang mở tab.
        if (Tabs[value] == "processes") Processes.Start();
        else Processes.Stop();
        if (Tabs[value] == "hibernation") Hibernation.Start();
        else Hibernation.Stop();
        if (Tabs[value] == "health") Health.Start();
        else Health.Stop();
        if (Tabs[value] == "priority") Priority.Start();
        else Priority.Stop();
    }

    private void OnTabShown(int value)
    {
        StartLive(value);

        // Tải dữ liệu khi mở tab để không làm chậm lúc khởi động.
        switch (Tabs[value])
        {
            case "dashboard": _ = Dashboard.RefreshCommand.ExecuteAsync(null); break;
            case "diskusage": DiskUsage.LoadDrives(); break;
            case "relocation": Relocation.LoadRecords(); break;
            case "usage": _ = Usage.RefreshCommand.ExecuteAsync(null); break;
            case "loadhistory": _ = LoadHistory.RefreshCommand.ExecuteAsync(null); break;
            case "priority": _ = Priority.LoadAppsCommand.ExecuteAsync(null); break;
            case "tools": Tools.Start(); break;
        }
    }
}
