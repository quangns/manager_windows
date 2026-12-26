using ManagerWindows.Core.Monitoring;
using ManagerWindows.Core.Priority;
using ManagerWindows.Storage;

namespace ManagerWindows.Core.Tests;

public class LoadHistoryTests
{
    private static readonly DateTime T0 = new(2026, 12, 25, 12, 0, 0, DateTimeKind.Utc);
    private static readonly LoadHistoryOptions Opt = new();

    private static LoadApp App(string name, double cpu = 0, long ramMb = 100, int maxThreads = 20, double gpu = 0) =>
        new(name, name, 1, cpu, gpu, ramMb << 20, maxThreads, maxThreads, 0);

    private static LoadSample S(int seconds, double cpu = 10, double ram = 50, double? temp = null, double disk = 0, params LoadApp[] apps) =>
        new(T0.AddSeconds(seconds), cpu, null, ram, disk, temp, null, 200, 3000, apps);

    [Fact]
    public void Cpu_overload_opens_after_sustain_and_names_the_culprit()
    {
        var t = new LoadIncidentTracker();
        Assert.Empty(t.Update(S(0, 20, apps: App("chrome", 15)), Opt));
        Assert.Empty(t.Update(S(10, 97, apps: [App("miner", 80), App("chrome", 10)]), Opt));
        Assert.Empty(t.Update(S(20, 97, apps: [App("miner", 80), App("chrome", 10)]), Opt));
        Assert.Empty(t.Update(S(30, 97, apps: [App("miner", 80), App("chrome", 10)]), Opt));
        var (i, change) = Assert.Single(t.Update(S(40, 97, apps: [App("miner", 80), App("chrome", 10)]), Opt));

        Assert.Equal(IncidentChange.Opened, change);
        Assert.Equal((LoadProblem.Cpu, T0.AddSeconds(10), 97d), (i.Problem, i.StartUtc, i.Peak));
        Assert.Equal("miner", i.Culprits[0].Name);
        Assert.Null(i.EndUtc);
    }

    [Fact]
    public void Short_spike_is_not_an_incident()
    {
        var t = new LoadIncidentTracker();
        foreach (var s in new[] { 0, 10, 20, 30, 40, 50 }) Assert.Empty(t.Update(S(s, s % 20 == 0 ? 99 : 30), Opt));
    }

    [Fact]
    public void Incident_survives_short_dips_and_closes_after_recovery()
    {
        var t = new LoadIncidentTracker();
        for (var s = 0; s <= 30; s += 10) t.Update(S(s, 95), Opt);
        Assert.Single(t.Open);
        Assert.Empty(t.Update(S(40, 50), Opt));
        Assert.Equal(IncidentChange.Updated, Assert.Single(t.Update(S(50, 99), Opt)).Change); // đỉnh mới
        for (var s = 60; s < 110; s += 10) Assert.Empty(t.Update(S(s, 20), Opt));
        var (i, change) = Assert.Single(t.Update(S(110, 20), Opt));
        Assert.Equal((IncidentChange.Closed, T0.AddSeconds(50), 99d), (change, i.EndUtc!.Value, i.Peak));
        Assert.Empty(t.Open);
    }

    [Fact]
    public void Heat_ram_and_threads_are_tracked_separately()
    {
        var t = new LoadIncidentTracker();
        var changes = new List<(LoadIncident Incident, IncidentChange Change)>();
        for (var s = 0; s <= 30; s += 10)
            changes.AddRange(t.Update(S(s, 60, 95, 93, 0, App("game", 55), App("leaky", 1, 9000), App("buggy", 1, 50, 8000)), Opt));
        Assert.Equal(["Heat:game", "Ram:leaky", "Threads:buggy"],
            changes.Select(c => $"{c.Incident.Problem}:{c.Incident.Culprits[0].Name}").Order());
        Assert.Equal(93, changes.Single(c => c.Incident.Problem == LoadProblem.Heat).Incident.Peak);
    }

    [Fact]
    public void Sleep_closes_the_incident_at_its_last_overloaded_sample()
    {
        var t = new LoadIncidentTracker();
        for (var s = 0; s <= 30; s += 10) t.Update(S(s, 95), Opt);
        var (i, change) = Assert.Single(t.Update(S(8 * 3600, 95), Opt));
        Assert.Equal((IncidentChange.Closed, T0.AddSeconds(30)), (change, i.EndUtc!.Value));
        Assert.Empty(t.Open); // sau khi thức phải vượt ngưỡng đủ lâu mới tính lại
    }

    [Fact]
    public void Stall_needs_a_long_gap_and_an_overloaded_machine()
    {
        Assert.True(LoadHistory.IsStall(60, S(0, ram: 95), S(60)));
        Assert.True(LoadHistory.IsStall(60, S(0), S(60, disk: 100)));
        Assert.False(LoadHistory.IsStall(60, S(0), S(60))); // Modern Standby
        Assert.False(LoadHistory.IsStall(15, S(0, 99), S(15, 99)));
    }

    [Fact]
    public void Summary_is_weighted_by_time_and_counts_absence_as_zero()
    {
        // 60 giây ở 10%, rồi hai lần ghi dày 10 giây ở 80% và vắng mặt.
        var sum = LoadHistory.Summarize([S(0, apps: App("a", 10)), S(60, apps: App("a", 80, 500)), S(70, apps: App("b", 5))]);
        var a = sum.Single(x => x.App.Name == "a");
        Assert.Equal((10 * 60 + 80 * 10) / 80.0, a.App.Cpu, 3);
        Assert.Equal((80d, 500L << 20), (a.PeakCpu, a.App.Ram));
    }

    [Fact]
    public void Top_apps_cover_each_resource_without_duplicates()
    {
        var groups = Enumerable.Range(1, 20).Select(i => new AppGroup($"idle{i}", null, ProcessKind.Background, 1, 0, 1 << 20, [i], 0, 5, 5))
            .Append(new AppGroup("cpu", null, ProcessKind.App, 2, 70, 1 << 20, [100, 101], 0, 10, 6))
            .Append(new AppGroup("ram", null, ProcessKind.App, 1, 0, 8L << 30, [102], 0, 10, 10))
            .Append(new AppGroup("leak", null, ProcessKind.System, 1, 0, 1 << 20, [103], 0, 9000, 9000))
            .Append(new AppGroup("gpu", null, ProcessKind.App, 1, 0, 1 << 20, [104], 0, 1, 1)).ToList();
        var top = LoadHistory.TopApps(groups, new Dictionary<int, double> { [104] = 88 }, g => g.Name.ToUpperInvariant());
        Assert.Equal(top.Count, top.Select(a => a.Name).Distinct().Count());
        foreach (var n in new[] { "cpu", "ram", "leak", "gpu" }) Assert.Contains(top, a => a.Name == n);
        Assert.Equal("CPU", top[0].Display);
        Assert.True(top.Count <= 22);
    }

    [Fact]
    public void Guard_picks_only_heavy_background_user_apps()
    {
        AppGroup G(string n, double cpu, ProcessKind k = ProcessKind.Background) => new(n, null, k, 1, cpu, 0, [1]);
        var picked = OverloadGuard.Pick(
            [G("miner", 60), G("editor", 50, ProcessKind.App), G("Zalo", 40), G("svc", 40, ProcessKind.System), G("MsMpEng", 40), G("small", 5), G("hiddenapp", 20, ProcessKind.App)],
            "EDITOR", new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "zalo" });
        Assert.Equal(["miner", "hiddenapp"], picked.Select(g => g.Name));
    }

    [Fact]
    public void Overloading_app_is_lowered_even_when_top_used_or_feature_off_but_never_while_in_use()
    {
        ProcessSnapshot P(int pid, string n, bool fg = false) => new(pid, n, PriorityLevel.Normal, fg, 0, 0);
        var over = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "chrome" };
        foreach (var enabled in new[] { true, false })
        {
            var d = PriorityPolicy.Decide([P(1, "chrome"), P(2, "OneDrive")], ["chrome"], new PriorityOptions { Enabled = enabled }, false, over);
            var c = d.Single(x => x.Name == "chrome");
            Assert.Equal((PriorityLevel.BelowNormal, true, "overload"), (c.Target, c.EcoQoS, c.Reason));
            Assert.Equal(enabled, d.Any(x => x.Name == "OneDrive"));
        }
        // Cửa sổ của app đang được dùng: tiến trình con cùng tên cũng không bị hạ.
        Assert.DoesNotContain(PriorityPolicy.Decide([P(1, "chrome", true), P(3, "chrome")], [], new PriorityOptions(), false, over),
            x => x.Reason == "overload");
    }

    [Fact]
    public void Repository_round_trip_purge_and_unclean_run()
    {
        using var tmp = new TempDir();
        var path = Path.Combine(tmp.Path, "data.db");
        var repo = new LoadHistoryRepository(new Database(path));
        Assert.True(repo.StartRun(T0).PreviousClosed);
        repo.AddSample(S(0, 12, apps: App("a", 5)), keep: true);
        repo.AddSample(S(10, 13), keep: false);
        repo.AddSample(S(7200, 99, 95, 91.5, 40, App("b", 90, 2000, 40, 7)), keep: false);

        var i = new LoadIncident { Problem = LoadProblem.Heat, StartUtc = T0, Peak = 93, Culprits = [App("b", 90)], Throttled = ["B"] };
        repo.Save(i);
        Assert.NotEqual(0, i.Id);
        i.Peak = 96;
        repo.Save(i);
        var read = Assert.Single(repo.Incidents(T0));
        Assert.Equal((96d, null, "b", "B"), (read.Peak, read.EndUtc, read.Culprits[0].Name, read.Throttled[0]));

        var last = repo.LastSample()!;
        Assert.Equal((99d, 91.5, null, "b", 7d), (last.Cpu, last.CpuTemp, last.GpuTemp, last.Apps[0].Name, last.Apps[0].Gpu));

        // Mở lại mà phiên trước chưa đóng: máy/app đã bị tắt đột ngột.
        var reopened = new LoadHistoryRepository(new Database(path));
        var (run, closed) = reopened.StartRun(T0.AddHours(3));
        Assert.False(closed);
        reopened.CloseOpenIncidents(last.AtUtc);
        Assert.Equal(last.AtUtc, reopened.Incidents(T0).Single().EndUtc);
        reopened.StopRun(run, T0.AddHours(4));
        Assert.True(reopened.StartRun(T0.AddHours(5)).PreviousClosed);

        reopened.Purge(T0.AddDays(-7), T0.AddHours(1)); // bỏ lần ghi dày đã cũ
        Assert.Equal([12d, 99d], reopened.Samples(T0, T0.AddDays(1)).Select(x => x.Cpu));
        reopened.Purge(T0.AddDays(1), T0.AddDays(1));
        Assert.Empty(reopened.Samples(T0, T0.AddDays(1)));
        Assert.Empty(reopened.Incidents(T0));
    }
}
