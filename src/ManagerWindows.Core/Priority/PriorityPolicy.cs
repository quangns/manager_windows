namespace ManagerWindows.Core.Priority;

public enum PriorityLevel { Idle = 0, BelowNormal = 1, Normal = 2, AboveNormal = 3, High = 4 }

/// <summary>Lựa chọn của người dùng cho một app trong danh sách chọn.</summary>
public enum AppChoice { Normal, Priority, Background }

public sealed class PriorityOptions
{
    public bool Enabled { get; set; } = true;
    /// <summary>Tự ưu tiên N app dùng nhiều nhất trong 7 ngày (theo thống kê sử dụng).</summary>
    public int TopUsedCount { get; set; } = 3;
    /// <summary>App người dùng chỉ định luôn được ưu tiên (tên process, không có .exe).</summary>
    public List<string> Pinned { get; set; } = new();
    /// <summary>App nền ngốn tài nguyên sẽ bị hạ ưu tiên.</summary>
    public List<string> Background { get; set; } =
        ["OneDrive", "Dropbox", "GoogleDriveFS", "MicrosoftEdgeUpdate", "GoogleUpdate", "msedgewebview2",
         "SearchIndexer", "TiWorker", "CompatTelRunner", "Teams", "ms-teams"];
    /// <summary>Cho phép mức High cho app ghim. Mặc định chỉ dùng AboveNormal.</summary>
    public bool AllowHigh { get; set; }
    /// <summary>Hạ ưu tiên các app nền khi đang mở file Excel nặng.</summary>
    public AppChoice GetChoice(string processName)
    {
        if (Pinned.Contains(processName, StringComparer.OrdinalIgnoreCase)) return AppChoice.Priority;
        if (Background.Contains(processName, StringComparer.OrdinalIgnoreCase)) return AppChoice.Background;
        return AppChoice.Normal;
    }

    /// <summary>
    /// Đặt lựa chọn cho một app. Gán danh sách MỚI thay vì sửa tại chỗ vì vòng điều phối chạy ở luồng nền
    /// đang đọc danh sách cũ.
    /// </summary>
    public void SetChoice(string processName, AppChoice choice)
    {
        var name = processName.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) ? processName[..^4] : processName;
        var pinned = Pinned.Where(n => !n.Equals(name, StringComparison.OrdinalIgnoreCase)).ToList();
        var background = Background.Where(n => !n.Equals(name, StringComparison.OrdinalIgnoreCase)).ToList();
        if (choice == AppChoice.Priority) pinned.Add(name);
        if (choice == AppChoice.Background) background.Add(name);
        Pinned = pinned;
        Background = background;
    }

    public List<string> ThrottleWhenExcelHeavy { get; set; } =
        ["chrome", "msedge", "firefox", "browser", "Zalo", "Telegram", "OneDrive", "Teams", "ms-teams"];
}

/// <param name="EcoQoS">Tiến trình đang bật EcoQoS (tự bật, hoặc do app này bật khi hạ ưu tiên).</param>
public sealed record ProcessSnapshot(
    int Pid,
    string Name,
    PriorityLevel? Current,
    bool IsForeground,
    double CpuPercent,
    long WorkingSetBytes,
    bool EcoQoS = false)
{
    /// <summary>
    /// Tiến trình đang ở chế độ nền: ưu tiên dưới Normal hoặc bật EcoQoS. Chrome, Cốc Cốc, Edge, Brave tự đặt như vậy
    /// cho tab nền (Idle + EcoQoS) và tab nhìn thấy nhưng không dùng (Normal + EcoQoS).
    /// </summary>
    public bool IsBackgrounded => Current is < PriorityLevel.Normal || EcoQoS;
}

public sealed record PriorityDecision(int Pid, string Name, PriorityLevel Target, bool EcoQoS, string Reason);

public static class ProtectedProcesses
{
    /// <summary>Không bao giờ đổi ưu tiên: tiến trình hệ thống và phần mềm bảo mật.</summary>
    private static readonly HashSet<string> Names = new(StringComparer.OrdinalIgnoreCase)
    {
        "System", "Idle", "Registry", "smss", "csrss", "wininit", "winlogon", "services", "lsass", "lsaiso",
        "svchost", "dwm", "fontdrvhost", "Memory Compression", "MsMpEng", "NisSrv", "SecurityHealthService",
        "audiodg", "conhost", "sihost", "ctfmon", "explorer", "ManagerWindows.App", "ManagerWindows.Service",
    };

    public static bool IsProtected(string name) => Names.Contains(name);
}

/// <summary>
/// Quyết định ưu tiên cho từng process. Chỉ trả về những process cần đổi so với hiện tại.
/// Nguyên tắc: không bao giờ Realtime, High phải bật riêng, không đụng process được bảo vệ,
/// app nền đang được dùng (cửa sổ trước) thì không hạ.
/// </summary>
public static class PriorityPolicy
{
    /// <param name="overloading">App nền đang làm máy quá tải/quá nóng (xem LoadRecorder): tạm hạ, kể cả khi thuộc nhóm dùng nhiều.</param>
    public static List<PriorityDecision> Decide(
        IEnumerable<ProcessSnapshot> processes,
        IReadOnlyCollection<string> topUsed,
        PriorityOptions opt,
        bool excelHeavy,
        IReadOnlySet<string>? overloading = null)
    {
        var result = new List<PriorityDecision>();
        overloading ??= new HashSet<string>();
        if (!opt.Enabled && overloading.Count == 0) return result;

        var cmp = StringComparer.OrdinalIgnoreCase;
        var all = processes as IReadOnlyCollection<ProcessSnapshot> ?? processes.ToList();
        // Trình duyệt: chỉ tiến trình chính giữ cửa sổ, nhưng các tiến trình con cùng tên cũng đang phục vụ cửa sổ đó.
        var inUse = new HashSet<string>(all.Where(p => p.IsForeground).Select(p => p.Name), cmp);
        var pinned = new HashSet<string>(opt.Pinned, cmp);
        var top = new HashSet<string>(topUsed.Take(Math.Max(0, opt.TopUsedCount)), cmp);
        var background = new HashSet<string>(opt.Background, cmp);
        var excelThrottle = new HashSet<string>(opt.ThrottleWhenExcelHeavy, cmp);

        foreach (var p in all)
        {
            if (ProtectedProcesses.IsProtected(p.Name) || p.Current == null) continue;

            PriorityLevel target;
            bool eco;
            string reason;
            if (overloading.Contains(p.Name) && !inUse.Contains(p.Name))
            {
                (target, eco, reason) = (PriorityLevel.BelowNormal, true, "overload");
            }
            else if (!opt.Enabled) continue; // tắt "Ưu tiên CPU" thì chỉ còn xử lý quá tải
            else if (excelHeavy && cmp.Equals(p.Name, "EXCEL"))
            {
                (target, eco, reason) = (opt.AllowHigh ? PriorityLevel.High : PriorityLevel.AboveNormal, false, "excel-heavy");
            }
            else if (pinned.Contains(p.Name))
            {
                (target, eco, reason) = (opt.AllowHigh ? PriorityLevel.High : PriorityLevel.AboveNormal, false, "pinned");
            }
            else if (excelHeavy && !p.IsForeground && excelThrottle.Contains(p.Name))
            {
                // Đang mở file Excel nặng: nhường tài nguyên cho Excel, kể cả app thuộc nhóm dùng nhiều.
                (target, eco, reason) = (PriorityLevel.BelowNormal, true, "excel-heavy-throttle");
            }
            else if (top.Contains(p.Name))
            {
                (target, eco, reason) = (PriorityLevel.AboveNormal, false, "top-used");
            }
            else if (!p.IsForeground && background.Contains(p.Name))
            {
                (target, eco, reason) = (PriorityLevel.BelowNormal, true, "background");
            }
            else continue;

            // Không bao giờ kéo lên tiến trình đang ở chế độ nền. Trình duyệt tự hạ từng tab nền xuống Idle + EcoQoS;
            // nâng cả nhóm "chrome" lên AboveNormal (và trước đây còn tắt EcoQoS) mỗi 5 giây khiến mọi tab nền chạy
            // hết tốc lực, chen CPU với nhau → máy bật lâu, mở nhiều tab là CPU lên 100%.
            // Trường hợp app này đã tự hạ (Excel nặng) thì PriorityApplier trả lại mức cũ trước, lượt sau mới nâng.
            if (target > p.Current && p.IsBackgrounded) continue;

            if (target > PriorityLevel.High) target = PriorityLevel.High;
            if (!opt.AllowHigh && target > PriorityLevel.AboveNormal) target = PriorityLevel.AboveNormal;
            result.Add(new PriorityDecision(p.Pid, p.Name, target, eco, reason));
        }
        return result;
    }
}
