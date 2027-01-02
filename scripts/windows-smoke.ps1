#Requires -Version 5.1
<#
  Thử hai gói trong dist\ trên Windows thật (GitHub Actions chạy cho mỗi pull request, xem .github/workflows/windows.yml):
  cài, mở lần lượt mọi tab và chụp ảnh, đo RAM/CPU, đóng cửa sổ, gỡ cài đặt, rồi chạy bản portable.
  CẢNH BÁO: script cài rồi gỡ app kèm toàn bộ dữ liệu của app. Chỉ chạy trên máy dùng để thử.
#>
param([string]$Dist = 'dist', [string]$Out = 'smoke')
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$work = Join-Path $env:TEMP 'mw-smoke'
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
$installed = Join-Path $env:ProgramFiles 'ManagerWindows'
$data = Join-Path $env:LOCALAPPDATA 'ManagerWindows'
$serviceData = Join-Path $env:ProgramData 'ManagerWindows'
$tabs = 'dashboard', 'health', 'cleanup', 'suggestions', 'diskusage', 'relocation', 'usage', 'processes', 'loadhistory', 'hibernation', 'priority', 'tools', 'settings'

function Check([bool]$ok, [string]$what) {
    if (-not $ok) { throw "KHÔNG ĐẠT: $what" }
    Write-Host "Đạt: $what"
}
function Report([string]$title, [string]$text) { Write-Host "::notice title=$title::$text" }
function Wait-Until([scriptblock]$test, [int]$seconds) {
    for ($i = 0; $i -lt $seconds * 4; $i++) { if (& $test) { return $true }; Start-Sleep -Milliseconds 250 }
    return $false
}
function App-Processes { @(Get-CimInstance Win32_Process -Filter "Name='ManagerWindows.App.exe'") }
function Window-Process { App-Processes | Where-Object CommandLine -Like '*--ui*' }
function Agent-Process { App-Processes | Where-Object CommandLine -NotLike '*--ui*' }
function Screenshot([string]$name) {
    $b = [Windows.Forms.SystemInformation]::VirtualScreen
    $img = New-Object Drawing.Bitmap $b.Width, $b.Height
    $g = [Drawing.Graphics]::FromImage($img)
    $g.CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
    $img.Save((Join-Path $Out "$name.png"))
    $g.Dispose(); $img.Dispose()
}
function Memory($process) {
    $p = Get-Process -Id $process.ProcessId
    '{0:N1} MB RAM riêng, {1:N1} MB working set' -f ($p.PrivateMemorySize64 / 1MB), ($p.WorkingSet64 / 1MB)
}
Add-Type -Namespace MW -Name Native -MemberDefinition @'
[StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern void mouse_event(uint flags, int x, int y, uint data, UIntPtr extra);
[DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr h, uint cmd);
[DllImport("user32.dll")] public static extern IntPtr GetLastActivePopup(IntPtr h);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
[DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
[DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int size);
'@
# Bấm "Dọn mục đã chọn" ở tab Dọn dẹp cho hộp thoại hiện ra, đo thời gian chờ và CPU trong lúc hộp thoại mở, rồi đóng lại.
# App phải đang ở tab cleanup. Trả về @{ms; cpu} (cpu: % một nhân).
function Measure-Dialog([int]$id, [string]$shot) {
    $p = Get-Process -Id $id
    $h = $p.MainWindowHandle
    [void][MW.Native]::SetForegroundWindow($h)
    $r = New-Object MW.Native+RECT; $c = New-Object MW.Native+RECT
    [void][MW.Native]::GetWindowRect($h, [ref]$r); [void][MW.Native]::GetClientRect($h, [ref]$c)
    $side = (($r.Right - $r.Left) - $c.Right) / 2
    [void][MW.Native]::SetCursorPos($r.Right - $side - 65, $r.Bottom - $side - $c.Bottom + 49)
    Start-Sleep -Milliseconds 500
    $watch = [Diagnostics.Stopwatch]::StartNew()
    [MW.Native]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); [MW.Native]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
    do { Start-Sleep -Milliseconds 20; $d = [MW.Native]::GetLastActivePopup($h) } until (($d -ne $h -and [MW.Native]::IsWindowVisible($d)) -or $watch.ElapsedMilliseconds -gt 60000)
    $ms = $watch.ElapsedMilliseconds
    Start-Sleep -Milliseconds 300
    Screenshot $shot
    $p.Refresh(); $before = $p.TotalProcessorTime.TotalMilliseconds
    Start-Sleep -Seconds 5
    $p.Refresh(); $cpu = ($p.TotalProcessorTime.TotalMilliseconds - $before) / 50
    if ($d -ne $h) { [void][MW.Native]::PostMessage($d, 0x111, [IntPtr]7, [IntPtr]::Zero); [void][MW.Native]::PostMessage($d, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
    Start-Sleep -Seconds 1
    @{ ms = $ms; cpu = [Math]::Round($cpu) }
}
# Cửa sổ vừa mở phải nằm gọn trong vùng làm việc, không thò xuống dưới taskbar.
function Check-Inside([int]$id, [string]$what) {
    $r = New-Object MW.Native+RECT
    [void][MW.Native]::DwmGetWindowAttribute((Get-Process -Id $id).MainWindowHandle, 9, [ref]$r, 16)
    $w = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    Report $what "cửa sổ $($r.Left),$($r.Top) - $($r.Right),$($r.Bottom); vùng làm việc $($w.Right)x$($w.Bottom)"
    $r.Top -ge $w.Top -and $r.Bottom -le $w.Bottom
}
function Show-Logs([string]$dir) {
    foreach ($f in Get-ChildItem (Join-Path $dir 'logs') -Filter *.log -ErrorAction SilentlyContinue) {
        Write-Host "--- $($f.FullName)"
        $text = Get-Content $f.FullName -Encoding UTF8
        $text | Write-Host
        $text | Where-Object { $_ -match '\[ERROR\]' } | ForEach-Object { Write-Host "::warning title=Lỗi trong log::$_" }
        Check (-not ($text -match '\[PANIC\]')) "$($f.Name) không có lỗi làm sập app"
    }
}

try { Set-DisplayResolution -Width 1920 -Height 1080 -Force } catch { Write-Host 'Giữ nguyên độ phân giải màn hình.' }

# ---------- TẠM: đo v1.2.1 để so sánh ----------
Invoke-WebRequest 'https://github.com/quangns/manager_windows/releases/download/v1.2.1/ManagerWindows-1.2.1-win-x64-portable.zip' -OutFile "$env:TEMP\old.zip"
Expand-Archive "$env:TEMP\old.zip" "$work\old"
$old = Start-Process "$work\old\ManagerWindows-Portable\ManagerWindows.App.exe" -ArgumentList '--ui', '--tab', 'cleanup' -PassThru
Start-Sleep -Seconds 6
[void](Check-Inside $old.Id 'v1.2.1: vị trí cửa sổ')
$dialog = Measure-Dialog $old.Id 'dialog-old'
Report 'v1.2.1: hộp thoại xác nhận' "hiện sau $($dialog.ms) ms, CPU lúc đang mở: $($dialog.cpu)% một nhân"
Stop-Process -Id $old.Id -Force

# ---------- Bản cài đặt ----------
Expand-Archive (Get-Item "$Dist/*-win-x64.zip").FullName "$work\installer"
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$work\installer\ManagerWindows\lib\install.ps1"
Check ($LASTEXITCODE -eq 0) 'install.ps1 chạy xong'
Check ((Get-Service ManagerWindowsService).Status -eq 'Running') 'dịch vụ nền đang chạy'
Write-Host (& compact.exe /q "/s:$installed" | Out-String)

# Đo phân mảnh qua dịch vụ nền, như khi app chạy bằng quyền thường.
$pipe = New-Object IO.Pipes.NamedPipeClientStream '.', 'ManagerWindows.Service.v1', 'InOut', 'None', 'Identification'
$pipe.Connect(5000)
$writer = New-Object IO.StreamWriter $pipe; $writer.AutoFlush = $true
$writer.Write('{"command":"analyze-fragmentation","payload":{"drive":"C"}}' + "`n")
$answer = (New-Object IO.StreamReader $pipe).ReadLine()
$pipe.Dispose()
Report 'Phân mảnh ổ C qua dịch vụ nền' $answer
$fragmentation = ($answer | ConvertFrom-Json).data
Check ($fragmentation.code -eq 0 -and $fragmentation.files -gt 1000) 'dịch vụ nền đo được độ phân mảnh'

$exe = Join-Path $installed 'ManagerWindows.App.exe'
if (-not (Wait-Until { Agent-Process } 10)) { Start-Process $exe }
Check (Wait-Until { Window-Process } 20) 'cửa sổ mở sau khi cài'
$agent = (Agent-Process | Select-Object -First 1).ProcessId
Start-Sleep -Seconds 1
Check (Check-Inside (Window-Process).ProcessId 'Vị trí cửa sổ') 'cửa sổ không che taskbar'
Start-Sleep -Seconds 5
Report 'RAM vừa mở' "cửa sổ: $(Memory (Window-Process)); chạy ngầm: $(Memory (Agent-Process))"
foreach ($tab in $tabs) {
    Start-Process $exe -ArgumentList '--tab', $tab
    Start-Sleep -Seconds 4
    Screenshot "tab-$tab"
    Check ([bool](Window-Process)) "tab $tab"
}
Start-Process $exe -ArgumentList '--tab', 'cleanup'
Start-Sleep -Seconds 3
$dialog = Measure-Dialog (Window-Process).ProcessId 'dialog'
Report 'Hộp thoại xác nhận' "hiện sau $($dialog.ms) ms, CPU lúc đang mở: $($dialog.cpu)% một nhân"
Check ($dialog.ms -lt 2000 -and $dialog.cpu -lt 20) 'hộp thoại hiện ngay và không ngốn CPU'
Report 'RAM sau khi xem đủ 13 tab' "cửa sổ: $(Memory (Window-Process)); chạy ngầm: $(Memory (Agent-Process))"

[void](Get-Process -Id (Window-Process).ProcessId).CloseMainWindow()
Check (Wait-Until { -not (Window-Process) } 20) 'đóng cửa sổ thì tiến trình giao diện thoát hẳn'
Check ((Agent-Process).ProcessId -eq $agent) 'phần chạy ngầm vẫn chạy'
Start-Sleep -Seconds 20
$cpu = (Get-Process -Id $agent).CPU
Start-Sleep -Seconds 60
$p = Get-Process -Id $agent
$service = Get-Process ManagerWindows.Service
Report 'Khi chỉ chạy ngầm' ("app: $(Memory (Agent-Process)), CPU {0:N2}% một nhân; dịch vụ: {1:N1} MB RAM riêng, {2:N1} MB working set" -f (($p.CPU - $cpu) / 0.6), ($service.PrivateMemorySize64 / 1MB), ($service.WorkingSet64 / 1MB))

# Chụp màn hình bằng phím tắt Ctrl+Alt+A rồi Esc: chỉ kiểm tra app không sập.
[Windows.Forms.SendKeys]::SendWait('^%a')
Start-Sleep -Seconds 2
Screenshot 'capture'
[Windows.Forms.SendKeys]::SendWait('{ESC}')
Start-Sleep -Seconds 1
Check ((Agent-Process).ProcessId -eq $agent) 'phần chạy ngầm vẫn chạy sau khi chụp màn hình'

Check (Test-Path (Join-Path $data 'data.db')) 'bản cài đặt lưu dữ liệu trong LocalAppData'
Show-Logs $data
Show-Logs $serviceData

& powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$installed\lib\uninstall.ps1" -RemoveData
Check ($LASTEXITCODE -eq 0) 'uninstall.ps1 chạy xong'
Check (-not (Get-Service ManagerWindowsService -ErrorAction SilentlyContinue)) 'đã gỡ dịch vụ'
foreach ($dir in $installed, $data, $serviceData) { Check (-not (Test-Path $dir)) "đã xoá $dir" }
Check (-not (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name ManagerWindows -ErrorAction SilentlyContinue)) 'đã gỡ tự chạy cùng Windows'

# ---------- Bản portable ----------
Expand-Archive (Get-Item "$Dist/*-portable.zip").FullName "$work\portable"
$folder = "$work\portable\ManagerWindows-Portable"
Start-Process "$folder\ManagerWindows.App.exe"
Check (Wait-Until { Window-Process } 20) 'bản portable mở được cửa sổ'
Start-Sleep -Seconds 5
Screenshot 'portable'
Check (Test-Path "$folder\data\data.db") 'bản portable lưu dữ liệu cạnh exe'
Check (-not (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name ManagerWindows -ErrorAction SilentlyContinue)) 'bản portable không tự đăng ký chạy cùng Windows'
# Bản portable đo phân mảnh bằng cách mở lại chính nó với quyền Admin: thử phần chạy sau khi đã được cấp quyền.
'{"drive":"C"}' | Set-Content "$work\ask.json" -Encoding ascii
$helper = Start-Process "$folder\ManagerWindows.App.exe" -ArgumentList '--fragmentation', "$work\ask.json", "$work\answer.json" -PassThru -Wait
Check ($helper.ExitCode -eq 0) 'bản portable chạy phần đo phân mảnh rồi tự thoát'
$fragmentation = (Get-Content "$work\answer.json" -Raw | ConvertFrom-Json).Ok
Check ($fragmentation.code -eq 0 -and $fragmentation.files -gt 1000) 'bản portable đo được độ phân mảnh'
[void][Threading.EventWaitHandle]::OpenExisting('Local\ManagerWindows.App.Exit').Set()
Check (Wait-Until { (App-Processes).Count -eq 0 } 15) 'bản portable tự thoát khi được yêu cầu'
Show-Logs "$folder\data"
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
