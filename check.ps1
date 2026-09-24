# check.ps1 — 静态门禁一键检查（改动交付前跑它；构建部署仍用 build.ps1）
#
# 为什么需要这个脚本：门禁本身不会自己保持绿色。`cargo fmt` 门禁红了一段时间才被
# 发现（2026-09-25 才恢复），根因就是「没有一条命令会让人顺手跑一遍」。
# 一步失败**不中断后续步骤**：一次跑完能看到全部问题，而不是修一个跑一次。
#
# 用法：
#   pwsh ./check.ps1              # 全部步骤（看下面 $All / $NeedsGateway 两张表）
#   pwsh ./check.ps1 -Fast        # 只跑 fmt + clippy（几十秒，边写边查）
#   pwsh ./check.ps1 -Backend     # 只跑 Rust 侧三步
#   pwsh ./check.ps1 -Frontend    # 只跑前端步骤
#   pwsh ./check.ps1 -E2E         # 追加「真实网关端到端」（需 127.0.0.1:3099 在线）
#
# 退出码 = 失败步骤数（0 = 全绿），CI/agent 都按它判定。
param(
    [switch]$Fast,
    [switch]$Backend,
    [switch]$Frontend,
    [switch]$E2E
)

$ErrorActionPreference = 'Stop'
$Root = $PSScriptRoot

# 步骤表：Name 给人看，Cmd/Args 是真正执行的命令，Dir 是执行目录（相对仓库根）。
$All = @(
    @{ Name = 'rustfmt（全仓格式）';     Cmd = 'cargo'; Args = @('fmt', '--all', '--', '--check'); Dir = '' }
    @{ Name = 'clippy（零告警）';        Cmd = 'cargo'; Args = @('clippy', '--workspace', '--all-targets', '--', '-D', 'warnings'); Dir = '' }
    @{ Name = 'Rust 测试（app 二进制）'; Cmd = 'cargo'; Args = @('test', '-p', 'app', '--bins'); Dir = '' }
    @{ Name = '前端契约测试 + 静态检查'; Cmd = 'npm';   Args = @('test'); Dir = 'frontend' }
    # 前端端到端：自带最小 HTTP 服务与一个刻意无人监听的端口，不需要 coder 在跑，
    # 所以留在默认门禁里（它们守护的是「重启窗口 → 失联横幅 → 自动收起」这条真实路径）。
    @{ Name = '前端端到端（横幅生命周期）'; Cmd = 'npm'; Args = @('run', 'test:e2e'); Dir = 'frontend' }
    @{ Name = '前端构建（vite）';        Cmd = 'npm';   Args = @('run', 'build'); Dir = 'frontend' }
)

# 依赖外部服务的用例默认不进门禁：网关离线时它们必红，而「环境没准备好」和「代码坏了」
# 混在同一个退出码里，会让人干脆跳过整个门禁。显式 -E2E 才追加。
$NeedsGateway = @(
    @{ Name = '端到端（真实网关）'; Cmd = 'cargo'; Args = @('test', '-p', 'app', '--bins', '--', '--ignored'); Dir = '' }
)

function Invoke-Step($step) {
    $dir = if ($step.Dir) { Join-Path $Root $step.Dir } else { $Root }
    Write-Host ''
    Write-Host "==> $($step.Name)  [$dir]  $($step.Cmd) $($step.Args -join ' ')" -ForegroundColor Cyan
    Push-Location $dir
    $code = $null
    try {
        # 输出逐行转写，避免把命令的 stdout 混进返回值；$LASTEXITCODE 在**本作用域**里读，
        # 跨作用域读自动变量拿不到值（这是 PowerShell 的常见坑）。
        & $step.Cmd @($step.Args) 2>&1 | ForEach-Object { Write-Host "$_" }
        $code = $LASTEXITCODE
    } catch {
        Write-Host "    执行异常: $($_.Exception.Message)" -ForegroundColor Red
        $code = -1
    } finally {
        Pop-Location
    }
    # $null 一律按失败：PS 5.1 在某些路径下不会设置 ExitCode，「空」不能当成通过。
    if ($null -eq $code) { $code = -1 }
    if ($code -eq 0) {
        Write-Host "    ✓ PASS" -ForegroundColor Green
    } else {
        Write-Host "    ✗ FAIL (exit=$code)" -ForegroundColor Red
    }
    return $code
}

$pool = if ($E2E) { @($All + $NeedsGateway) } else { @($All) }

$selected = @($pool)
if ($Fast) {
    # 只查「不必编译到测试就能发现」的两项：fmt + clippy
    $selected = @($pool | Where-Object { $_.Name -like 'rustfmt*' -or $_.Name -like 'clippy*' })
} elseif ($Backend) {
    $selected = @($pool | Where-Object { $_.Cmd -eq 'cargo' })
} elseif ($Frontend) {
    $selected = @($pool | Where-Object { $_.Cmd -eq 'npm' })
}

$results = @()
foreach ($s in $selected) {
    $code = Invoke-Step $s
    $results += [pscustomobject]@{ Name = $s.Name; Code = $code }
}

$failed = @($results | Where-Object { $_.Code -ne 0 })
Write-Host ''
Write-Host '================ 门禁结果 ================' -ForegroundColor Cyan
foreach ($r in $results) {
    $mark = if ($r.Code -eq 0) { '✓' } else { "✗ exit=$($r.Code)" }
    Write-Host ("  {0,-28} {1}" -f $r.Name, $mark) -ForegroundColor $(if ($r.Code -eq 0) { 'Green' } else { 'Red' })
}
Write-Host "  共 $($results.Count) 项，失败 $($failed.Count) 项"
exit $failed.Count
