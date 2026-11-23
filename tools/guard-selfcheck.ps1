# cpu-guard 的自检。跑它：pwsh tools/guard-selfcheck.ps1
#
# 为什么这些判据必须存在：
#   限流本身「不生效」是不会报错的——它只表现为「电脑还是卡」。所以必须直接检查
#   进程属性（亲和性掩码 / 优先级），而不是看「有没有调过守护函数」。
#
# 覆盖四件事：
#   ① .cmd 包装（npm/npx）能被启动 —— 实测踩过：Start-Process 'npm' 直接报
#      「%1 不是有效的 Win32 应用程序」，把 5 项前端门禁一次性打红。
#   ② 退出码透传（0 与非 0 都要对）。
#   ③ 输出落盘（audit 的三档分流靠它按内容判定）。
#   ④ 亲和性真的被钉住（不是只调了 API）。
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $root 'cpu-guard.ps1')

$budget = Get-CpuBudget
$fail = @()
Write-Host ("预算: {0}/{1} 核，mask=0x{2:X}" -f $budget.Cores, $budget.Total, $budget.Mask)

# ---- ① .cmd 包装能启动（npm 在 Windows 上就是 npm.cmd）----
$log1 = Join-Path ([System.IO.Path]::GetTempPath()) ("sc1-" + [guid]::NewGuid().ToString('N') + ".log")
try {
    $code = Invoke-CpuLimited -FilePath 'npm' -Arguments @('--version') `
        -WorkingDirectory (Join-Path $root 'frontend') -Mask $budget.Mask -LogPath $log1
    $out = if (Test-Path $log1) { Get-Content $log1 -Raw } else { '' }
    if ($code -ne 0) { $fail += "npm --version 退出码 $code（.cmd 包装没被解析）" }
    if ($out -notmatch '\d+\.\d+') { $fail += "npm --version 没有输出版本号：$out" }
} catch {
    $fail += "npm 启动失败：$($_.Exception.Message)"
} finally {
    Remove-Item $log1 -Force -ErrorAction SilentlyContinue
}

# ---- ② 退出码透传 + ③ 输出落盘（stdout 与 stderr 都要）----
# stderr 那一行不是多余的：audit 的三档分流靠日志内容判定，而 cargo 的错误只写 stderr。
# 少了它，把 cpu-guard 的 -LogPath 分支改回「直接删 stderr」时本自检照样 PASS——
# 这条修复就失去了唯一的回归点（2026-11-21 实测：删回旧行为，仅验 stdout 的版本全绿）。
# 探针写成临时脚本再 -File 调用，不走 -Command：Start-Process -ArgumentList 会削掉
# 内层引号，``[Console]::Error.WriteLine("error: ...")`` 会被解析成无引号的裸词而报
# ParserError（2026-11-21 实测：退出码 1、stderr 变成 PowerShell 的报错文本）。
$log2 = Join-Path ([System.IO.Path]::GetTempPath()) ("sc2-" + [guid]::NewGuid().ToString('N') + ".log")
$probe2 = Join-Path ([System.IO.Path]::GetTempPath()) ("sc2-" + [guid]::NewGuid().ToString('N') + ".ps1")
Set-Content -Path $probe2 -Encoding utf8 -Value @(
    'Write-Output "alpha"'
    'Write-Output "beta"'
    '[Console]::Error.WriteLine("error: err-line")'
    'exit 3'
)
try {
    $code2 = Invoke-CpuLimited -FilePath 'pwsh' `
        -Arguments @('-NoProfile', '-File', $probe2) `
        -WorkingDirectory $root -Mask $budget.Mask -LogPath $log2
} finally {
    Remove-Item $probe2 -Force -ErrorAction SilentlyContinue
}
$body = if (Test-Path $log2) { Get-Content $log2 -Raw } else { '' }
Remove-Item $log2 -Force -ErrorAction SilentlyContinue
if ($code2 -ne 3) { $fail += "退出码应为 3，实际 $code2" }
if ($body -notmatch 'alpha') { $fail += '日志里没有 alpha（输出未落盘）' }
if ($body -notmatch 'beta') { $fail += '日志里没有 beta' }
if ($body -notmatch '(?m)^error: err-line') { $fail += '日志里没有 stderr 的 error: 行（stderr 未并入 -LogPath）' }

# ---- ④ 亲和性真的钉住 ----
$proc = Start-Process -FilePath 'pwsh' -ArgumentList @('-NoProfile', '-Command', 'while ($true) { }') `
    -PassThru -WindowStyle Hidden
try {
    Start-Sleep -Milliseconds 600
    $guard = Start-CpuGuard -RootPid $proc.Id -Mask $budget.Mask
    Start-Sleep -Milliseconds 1200
    $p = Get-Process -Id $proc.Id
    $mask = [int64]$p.ProcessorAffinity
    $cores = ([Convert]::ToString($mask, 2).ToCharArray() | Where-Object { $_ -eq '1' }).Count
    if ($cores -ne $budget.Cores) { $fail += "亲和性应为 $($budget.Cores) 核，实际 $cores（mask=0x$('{0:X}' -f $mask)）" }
    if ($p.PriorityClass -ne [System.Diagnostics.ProcessPriorityClass]::BelowNormal) {
        $fail += "优先级应为 BelowNormal，实际 $($p.PriorityClass)"
    }
    & $guard.Stop
} finally {
    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
}

if ($fail.Count -gt 0) {
    $fail | ForEach-Object { Write-Host "FAIL: $_" -ForegroundColor Red }
    exit 1
}
Write-Host 'PASS: .cmd 包装 / 退出码 / 日志落盘（stdout+stderr）/ 亲和性 四项全部成立' -ForegroundColor Green
