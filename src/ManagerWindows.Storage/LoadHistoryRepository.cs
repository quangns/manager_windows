using System.IO.Compression;
using System.Text.Json;
using Dapper;
using ManagerWindows.Core.Monitoring;
using static ManagerWindows.Storage.Database;

namespace ManagerWindows.Storage;

/// <summary>Lịch sử tải máy, các lần quá tải/treo và phiên chạy của app (để biết app có thoát bình thường không).</summary>
public sealed class LoadHistoryRepository(Database db)
{
    private const string SampleColumns = "at_utc, cpu, gpu, ram, disk, cpu_temp, gpu_temp, processes, threads, apps";

    /// <param name="keep">false: chỉ cần trong 1 giờ gần nhất (xem <see cref="Purge"/>).</param>
    public void AddSample(LoadSample s, bool keep)
    {
        using var c = db.Open();
        c.Execute($"INSERT INTO load_samples(keep, {SampleColumns}) VALUES (@keep, @at, @Cpu, @Gpu, @Ram, @Disk, @CpuTemp, @GpuTemp, @Processes, @Threads, @apps)",
            new { keep, at = ToUnix(s.AtUtc), s.Cpu, s.Gpu, s.Ram, s.Disk, s.CpuTemp, s.GpuTemp, s.Processes, s.Threads, apps = Pack(s.Apps) });
    }

    /// <summary>Các lần ghi trong khoảng [from, to], cũ nhất trước.</summary>
    public List<LoadSample> Samples(DateTime fromUtc, DateTime toUtc)
    {
        using var c = db.Open();
        return Read(c.Query<SampleRow>($"SELECT {SampleColumns} FROM load_samples WHERE at_utc >= @a AND at_utc <= @b ORDER BY at_utc, id",
            new { a = ToUnix(fromUtc), b = ToUnix(toUtc) }));
    }

    public LoadSample? LastSample()
    {
        using var c = db.Open();
        return Read(c.Query<SampleRow>($"SELECT {SampleColumns} FROM load_samples ORDER BY id DESC LIMIT 1")).FirstOrDefault();
    }

    /// <summary>Thêm mới (Id = 0, gán Id sau khi thêm) hoặc cập nhật.</summary>
    public void Save(LoadIncident i)
    {
        using var c = db.Open();
        var p = new
        {
            i.Id, problem = i.Problem.ToString(), start = ToUnix(i.StartUtc), end = i.EndUtc is { } e ? ToUnix(e) : (long?)null, i.Peak,
            culprits = JsonSerializer.Serialize(i.Culprits), throttled = JsonSerializer.Serialize(i.Throttled),
        };
        if (i.Id == 0)
            i.Id = c.ExecuteScalar<long>("""
                INSERT INTO load_incidents(problem, start_utc, end_utc, peak, culprits, throttled)
                VALUES (@problem, @start, @end, @Peak, @culprits, @throttled) RETURNING id
                """, p);
        else
            c.Execute("UPDATE load_incidents SET end_utc = @end, peak = @Peak, culprits = @culprits, throttled = @throttled WHERE id = @Id", p);
    }

    /// <summary>Các sự cố từ thời điểm này, mới nhất trước.</summary>
    public List<LoadIncident> Incidents(DateTime fromUtc)
    {
        using var c = db.Open();
        return c.Query<IncidentRow>("""
                SELECT id, problem, start_utc, end_utc, peak, culprits, throttled FROM load_incidents
                WHERE COALESCE(end_utc, start_utc) >= @a ORDER BY start_utc DESC, id DESC
                """, new { a = ToUnix(fromUtc) })
            .Select(r => new LoadIncident
            {
                Id = r.id, Problem = Enum.Parse<LoadProblem>(r.problem), StartUtc = FromUnix(r.start_utc),
                EndUtc = r.end_utc is { } e ? FromUnix(e) : null, Peak = r.peak,
                Culprits = JsonSerializer.Deserialize<List<LoadApp>>(r.culprits) ?? [],
                Throttled = JsonSerializer.Deserialize<List<string>>(r.throttled) ?? [],
            })
            .ToList();
    }

    /// <summary>Sự cố còn mở từ phiên trước (app bị tắt giữa chừng): đóng tại lần ghi cuối.</summary>
    public void CloseOpenIncidents(DateTime atUtc)
    {
        using var c = db.Open();
        c.Execute("UPDATE load_incidents SET end_utc = MAX(start_utc, @t) WHERE end_utc IS NULL", new { t = ToUnix(atUtc) });
    }

    /// <summary>Mở phiên ghi mới. Trả false nếu phiên trước không được đóng (app/máy bị tắt đột ngột).</summary>
    public (long RunId, bool PreviousClosed) StartRun(DateTime utc)
    {
        using var c = db.Open();
        var unclosed = c.ExecuteScalar<long>("SELECT COUNT(*) FROM load_runs WHERE stopped_utc IS NULL");
        c.Execute("DELETE FROM load_runs"); // chỉ cần nhớ phiên gần nhất
        return (c.ExecuteScalar<long>("INSERT INTO load_runs(started_utc) VALUES (@t) RETURNING id", new { t = ToUnix(utc) }), unclosed == 0);
    }

    public void StopRun(long runId, DateTime utc)
    {
        using var c = db.Open();
        c.Execute("UPDATE load_runs SET stopped_utc = @t WHERE id = @runId", new { t = ToUnix(utc), runId });
    }

    /// <summary>Xoá số liệu quá hạn; số liệu ghi dày lúc máy bình thường chỉ giữ tới <paramref name="detailUtc"/>.</summary>
    public void Purge(DateTime olderThanUtc, DateTime detailUtc)
    {
        using var c = db.Open();
        c.Execute("""
            DELETE FROM load_samples WHERE at_utc < @old OR (keep = 0 AND at_utc < @detail);
            DELETE FROM load_incidents WHERE end_utc < @old;
            """, new { old = ToUnix(olderThanUtc), detail = ToUnix(detailUtc) });
    }

    private static List<LoadSample> Read(IEnumerable<SampleRow> rows) =>
        rows.Select(r => new LoadSample(FromUnix(r.at_utc), r.cpu, r.gpu, r.ram, r.disk, r.cpu_temp, r.gpu_temp, (int)r.processes, (int)r.threads,
            Unpack(r.apps))).ToList();

    /// <summary>Danh sách app chiếm gần hết dung lượng lịch sử và lặp lại nhiều nên nén trước khi ghi.</summary>
    private static byte[] Pack(IReadOnlyList<LoadApp> apps)
    {
        using var ms = new MemoryStream();
        using (var z = new BrotliStream(ms, new BrotliCompressionOptions { Quality = 5 })) JsonSerializer.Serialize(z, apps);
        return ms.ToArray();
    }

    private static List<LoadApp> Unpack(byte[] data)
    {
        using var z = new BrotliStream(new MemoryStream(data), CompressionMode.Decompress);
        return JsonSerializer.Deserialize<List<LoadApp>>(z) ?? [];
    }

    // Tên thuộc tính trùng tên cột để Dapper gán thẳng.
#pragma warning disable IDE1006
    private sealed class SampleRow
    {
        public long at_utc { get; set; }
        public double cpu { get; set; }
        public double? gpu { get; set; }
        public double ram { get; set; }
        public double disk { get; set; }
        public double? cpu_temp { get; set; }
        public double? gpu_temp { get; set; }
        public long processes { get; set; }
        public long threads { get; set; }
        public byte[] apps { get; set; } = [];
    }

    private sealed class IncidentRow
    {
        public long id { get; set; }
        public string problem { get; set; } = "";
        public long start_utc { get; set; }
        public long? end_utc { get; set; }
        public double peak { get; set; }
        public string culprits { get; set; } = "[]";
        public string throttled { get; set; } = "[]";
    }
#pragma warning restore IDE1006
}
