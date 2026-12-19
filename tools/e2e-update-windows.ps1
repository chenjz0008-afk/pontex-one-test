# 自动更新真机测试的 Windows 部分（只给 .github/workflows/pontex-update-e2e.yml 用）。
#   -Mode click：用户点了「立即更新」（带进度条安装，装好打开窗口）
#   -Mode quiet：以 --hidden 打开（收在托盘里），不点任何东西，等后台安静更新（无界面安装，装好仍收在托盘里）
# 两种都先开一个媒体 MCP 桥接进程（`pontex-one.exe --pontex-mcp`，像 Agent 里那样一直开着），
# 要求更新前后它都在、都能应答：更新不能结束 Agent 里的媒体 MCP。
param([ValidateSet('click', 'quiet')][string]$Mode)
$ErrorActionPreference = 'Stop'

$exe = Join-Path $env:LOCALAPPDATA 'Programs\PonteX One\pontex-one.exe'
$dir = Split-Path $exe
$log = Join-Path $env:USERPROFILE '.pontex-one\logs\pontex-one.log'

function Say($text) { "[$Mode] $text" | Tee-Object -FilePath out/report.txt -Append }
# 正在跑的版本：软件每次启动都在日志里写「PonteX One <版本> · …」（exe 自己的版本号是上游引擎的，不能用）
function Ver {
  if (Test-Path $log) {
    $m = Select-String -Path $log -Pattern 'PonteX One (\d+\.\d+\.\d+) ·' -Encoding utf8 | Select-Object -Last 1
    if ($m) { $m.Matches[0].Groups[1].Value }
  }
}
function Aside { (Get-ChildItem $dir -Filter 'pontex-one.exe.*.old' -ErrorAction SilentlyContinue).Name -join ', ' }
function Start-Bridge {
  $si = New-Object System.Diagnostics.ProcessStartInfo $exe, '--pontex-mcp'
  $si.UseShellExecute = $false
  $si.RedirectStandardInput = $true
  $si.RedirectStandardOutput = $true
  $si.CreateNoWindow = $true
  [System.Diagnostics.Process]::Start($si)
}
function Ping-Bridge($p, $id) {
  $p.StandardInput.WriteLine("{`"jsonrpc`":`"2.0`",`"id`":$id,`"method`":`"ping`"}")
  $p.StandardInput.Flush()
  $line = $p.StandardOutput.ReadLineAsync()
  if ($line.Wait(10000)) { $line.Result } else { $null }
}
function App { Get-Process pontex-one -ErrorAction SilentlyContinue | Where-Object Id -ne $bridge.Id }
# 看得见的顶层窗口的标题。不能用 MainWindowHandle：单实例插件有一个「技术上可见」的透明 0×0 窗口
# （com.ponte-x.one-siw，用户看不到），MainWindowHandle 会把它当成主窗口。主窗口标题是「PonteX One 经纬即连」。
Add-Type @"
using System; using System.Text; using System.Collections.Generic; using System.Runtime.InteropServices;
public static class PxWin {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  public static string[] Visible(uint pid) {
    var found = new List<string>();
    EnumProc each = (h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p == pid && IsWindowVisible(h)) { var t = new StringBuilder(256); GetWindowText(h, t, 256); found.Add(t.ToString()); }
      return true;
    };
    EnumWindows(each, IntPtr.Zero);
    GC.KeepAlive(each);
    return found.ToArray();
  }
}
"@
function Windows($procs) { @($procs | ForEach-Object { [PxWin]::Visible([uint32]$_.Id) } | Where-Object { $_ }) }
function MainShown($procs) { [bool](Windows $procs | Where-Object { $_ -like 'PonteX One*' }) }

Say "exe there: $(Test-Path $exe); moved-aside before start: [$(Aside)]"
$bridge = Start-Bridge
$before = Ping-Bridge $bridge 1
Say "bridge $($bridge.Id) before: $before"
if (-not $before) { Say 'FAIL: bridge did not answer'; exit 1 }

$env:PONTEX_UPDATE_ENDPOINT = 'http://127.0.0.1:8765/stable.json'
if ($Mode -eq 'click') {
  $env:PONTEX_UPDATE_E2E_INSTALL = '1'
  Start-Process $exe
} else {
  Remove-Item Env:PONTEX_UPDATE_E2E_INSTALL -ErrorAction SilentlyContinue
  Start-Process $exe -ArgumentList '--hidden'
}

# 对照：还没更新时的旧版。安静模式下它以 --hidden 打开，主窗口应该看不见。
Start-Sleep 4
$oldApp = App
$oldShown = MainShown $oldApp
Say "old app visible windows: [$((Windows $oldApp) -join ' | ')]; main window shown: $oldShown"

$ok = $false
for ($i = 0; $i -lt 150; $i++) {
  $v = Ver
  if ("$v" -like "$($env:NEW)*" -and (App)) { Say "updated to $v and running after $($i * 2)s"; $ok = $true; break }
  Start-Sleep 2
}
Start-Sleep 8
$app = App
$shown = MainShown $app
Say "app: pid $(($app | ForEach-Object Id) -join ',') visible windows: [$((Windows $app) -join ' | ')]; main window shown: $shown"
$alive = -not $bridge.HasExited
$after = if ($alive) { Ping-Bridge $bridge 2 } else { $null }
Say "bridge after: alive=$alive reply=$after"
Say "moved-aside after update (held by the bridge): [$(Aside)]"
$quiet = [bool](Select-String -Path $log -Pattern '安静地装上' -Encoding utf8 -Quiet)
Say "quiet-install log line: $quiet"
# 安装监工记下的安装程序退出码（新版启动时写进日志）：要 0；3010 表示有文件被占用、要重启电脑。
$code = Select-String -Path $log -Pattern '安装程序退出码 (\S+)' -Encoding utf8 | Select-Object -Last 1
$code = if ($code) { $code.Matches[0].Groups[1].Value } else { '' }
Say "msiexec exit code: $code"
$rbf = (Get-ChildItem $dir -Recurse -Filter '*.rbf' -ErrorAction SilentlyContinue).Count
Say "in-use replacements (.rbf): $rbf"
New-Item -ItemType Directory -Force "out\$Mode" | Out-Null
Copy-Item "$env:USERPROFILE\.pontex-one\logs\*.log" "out\$Mode\" -ErrorAction SilentlyContinue
Copy-Item (Join-Path $env:TEMP 'PonteX-One-update.log') "out\$Mode\msiexec.log" -ErrorAction SilentlyContinue
Say "final version: $(Ver)"

$failed = $false
if (-not $ok) { Say 'FAIL: not updated'; $failed = $true }
if (-not $alive -or -not $after) { Say 'FAIL: the media MCP bridge did not survive the update'; $failed = $true }
if ($code -ne '0') { Say "FAIL: msiexec exit code '$code' (want 0)"; $failed = $true }
if ($rbf -gt 0) { Say 'FAIL: a file was in use during the install'; $failed = $true }
if ($Mode -eq 'quiet') {
  if (-not $quiet) { Say 'FAIL: no quiet install in the log'; $failed = $true }
  if ($oldShown) { Say 'FAIL: the old version started with --hidden showed its window'; $failed = $true }
  if ($shown) { Say 'FAIL: the main window opened after the quiet update'; $failed = $true }
} else {
  # 正对照：点了更新的，重开后主窗口要看得见（证明上面的检测确实看得到窗口）。
  if (-not $shown) { Say 'FAIL: the main window is not shown after updating by clicking'; $failed = $true }
}
$bridge.StandardInput.Close()
if ($failed) { exit 1 }
Say 'PASS'
