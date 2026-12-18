using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Runtime.Versioning;
using Microsoft.Win32.SafeHandles;

namespace ManagerWindows.Platform;

/// <summary>
/// Đo tốc độ đọc/ghi tuần tự của một ổ: ghi một file tạm rồi đọc lại, bỏ qua bộ nhớ đệm của Windows
/// (FILE_FLAG_NO_BUFFERING + WRITE_THROUGH) để ra tốc độ thật của ổ. File tự xoá khi đóng (DELETE_ON_CLOSE).
/// </summary>
[SupportedOSPlatform("windows")]
public static class DiskSpeedTest
{
    private const uint GENERIC_READ = 0x80000000, GENERIC_WRITE = 0x40000000;
    private const uint CREATE_ALWAYS = 2;
    private const uint FILE_ATTRIBUTE_TEMPORARY = 0x100;
    private const uint FILE_FLAG_NO_BUFFERING = 0x20000000, FILE_FLAG_WRITE_THROUGH = 0x80000000, FILE_FLAG_DELETE_ON_CLOSE = 0x04000000;
    private const int Block = 4 * 1024 * 1024;

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr security, uint creation, uint flags, IntPtr template);

    /// <summary>Thư mục ghi file thử: ổ hệ thống dùng thư mục Temp của user (gốc C:\ cần quyền admin), ổ khác dùng gốc ổ.</summary>
    public static string TestFolder(string driveRoot)
    {
        var systemRoot = Path.GetPathRoot(Environment.SystemDirectory) ?? "C:\\";
        return string.Equals(Path.GetPathRoot(driveRoot), systemRoot, StringComparison.OrdinalIgnoreCase) ? Path.GetTempPath() : driveRoot;
    }

    /// <summary>Trả về (MB/s ghi, MB/s đọc). progress nhận 0..1.</summary>
    public static unsafe (double WriteMBps, double ReadMBps) Run(string driveRoot, int sizeMb, IProgress<double>? progress, CancellationToken ct)
    {
        var path = Path.Combine(TestFolder(driveRoot), $"ManagerWindows-speedtest-{Environment.ProcessId}.tmp");
        var blocks = Math.Max(1, sizeMb * 1024 * 1024 / Block);
        using var handle = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, 0, IntPtr.Zero, CREATE_ALWAYS,
            FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH | FILE_FLAG_DELETE_ON_CLOSE, IntPtr.Zero);
        if (handle.IsInvalid) throw new IOException(new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error()).Message);

        // NO_BUFFERING đòi bộ đệm căn theo sector: cấp phát căn 4096 byte.
        var mem = NativeMemory.AlignedAlloc(Block, 4096);
        try
        {
            var span = new Span<byte>(mem, Block);
            // Dữ liệu ngẫu nhiên để bộ điều khiển SSD không nén được, ra số lạc quan giả.
            Random.Shared.NextBytes(span);

            var sw = Stopwatch.StartNew();
            for (var i = 0; i < blocks; i++)
            {
                ct.ThrowIfCancellationRequested();
                RandomAccess.Write(handle, span, (long)i * Block);
                progress?.Report(0.5 * (i + 1) / blocks);
            }
            var write = sw.Elapsed.TotalSeconds;

            sw.Restart();
            for (var i = 0; i < blocks; i++)
            {
                ct.ThrowIfCancellationRequested();
                RandomAccess.Read(handle, span, (long)i * Block);
                progress?.Report(0.5 + 0.5 * (i + 1) / blocks);
            }
            var read = sw.Elapsed.TotalSeconds;

            var mb = (double)blocks * Block / (1024 * 1024);
            return (mb / Math.Max(write, 1e-6), mb / Math.Max(read, 1e-6));
        }
        finally
        {
            NativeMemory.AlignedFree(mem);
        }
    }
}
