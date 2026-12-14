# 一次跑完「不进门禁的六套验证」，并给一张回执。
#
# 为什么需要它：`.coder/rules/长期维护规程.md` 一（6）列的六套验证**都不在 `check.ps1` 里**
# （它们要么打真实网关、要么要真二进制 + mock、要么要真浏览器），全靠人记得手动跑——
# 而「人记得」正是它们会烂掉的原因（2026-12 实测：三套同时红着，且红在多轮里没人发现）。
# 本脚本只做一件事：把六条命令按顺序跑一遍、汇总读数、失败时退出码非 0。
# 它**不是门禁**：不进 `gates.ps1`，也不该进 `check.ps1`（那会让提交前必跑的路径依赖网络与浏览器）。
#
# 用法：
#   pwsh ./tools/verify-all.ps1                # 跑全部
#   pwsh ./tools/verify-all.ps1 -Only probe,e2e
#   pwsh ./tools/verify-all.ps1 -SkipBrowser   # 无 GUI 环境（当前没有要浏览器的套件，开关保留兼容）
#
# 真浏览器的视觉验收不在本脚本里（它不是断言）：
#   node tools/cdp-shot.mjs <url> <out.png> [w] [h] [waitMs] [execJs]（详见 `.coder/memory/前端总览.md`）
#
# 前提：服务在跑（默认 http://127.0.0.1:7610，可用 -Base 覆盖；e2e 自起实例，不需要）。
# 退出码：0 全过；1 有失败；2 前置不满足（服务没起来）。
param(
    [string]$Base = 'http://127.0.0.1:7610',
    [string[]]$Only = @(),
    [switch]$SkipBrowser
)

$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# 只跑某几套时，`-Only a,b` 在不同调用方式下可能被当成**一个字符串**"a,b"（宿主 argv 直传时）。
# 不归一化就会变成「筛出来 0 套但退出码 0」——一次静默的空跑，比报错难查得多。
$Only = @(
    $Only |
        ForEach-Object { "$_" -split ',' } |
        ForEach-Object { $_.Trim() } |
        Where-Object { $_ -ne '' }
)
$known = @('probe', 'e2e', 'ignored', 'theme', 'ui', 'dom')
$unknown = @($Only | Where-Object { $known -notcontains $_ })
if ($unknown.Count -gt 0) {
    Write-Host "未知的 -Only 项：$($unknown -join ', ')（可选：$($known -join ', ')）" -ForegroundColor Red
    exit 2
}

function Want([string]$name) {
    if ($Only.Count -eq 0) { return $true }
    return $Only -contains $name
}

# 前置：三套要打运行中的服务。
$needService = @('probe', 'theme', 'ui', 'dom')
$wantService = $needService | Where-Object { Want $_ }
if ($wantService.Count -gt 0) {
    $ok = $false
    try {
        $null = Invoke-RestMethod -Uri "$Base/api/health" -TimeoutSec 10
        $ok = $true
    } catch {
        Write-Host "服务不可达：$Base —— 这几套验证要打运行中的服务（先确认它起来）：$($wantService -join ', ')" -ForegroundColor Red
        exit 2
    }
    if (-not $ok) { exit 2 }
}

$results = New-Object System.Collections.ArrayList

function Run([string]$name, [string]$desc, [scriptblock]$body) {
    Write-Host ""
    Write-Host "==> $desc" -ForegroundColor Cyan
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $out = & $body 2>&1 | Out-String
    $sw.Stop()
    $code = $LASTEXITCODE
    if ($null -eq $code) { $code = 0 }
    # 只留最后几行：完整输出已经在上面流式打印过（`-NoNewWindow` 的效果），
    # 回执里再贴一遍没有信息量，反而把人要读的东西埋掉。
    $tail = ($out -split "`r?`n" | Where-Object { $_.Trim() -ne '' } | Select-Object -Last 3) -join ' | '
    $null = $results.Add([pscustomobject]@{
            name = $name
            desc = $desc
            code = $code
            ms   = [int]$sw.Elapsed.TotalMilliseconds
            tail = $tail
        })
    if ($code -eq 0) {
        Write-Host "  PASS ($([int]$sw.Elapsed.TotalMilliseconds) ms)" -ForegroundColor Green
    } else {
        Write-Host "  FAIL (退出码 $code)" -ForegroundColor Red
    }
}

if (Want 'probe') {
    Run 'probe' '① API 契约（六组：排队 / 补入 / 回退 / 提问 / 粘贴 / 目标）' {
        pwsh ./tools/api-contract-probe.ps1 -Base $Base
    }
}
if (Want 'e2e') {
    Run 'e2e' '② 真 exe + llm-mock 端到端（自起实例，不碰运行中的服务）' {
        node tools/e2e/coder-e2e.mjs
    }
}
if (Want 'ignored') {
    Run 'ignored' '③ 真实网关用例（cargo test -- --ignored）' {
        cargo test -p app --lib -- --ignored
    }
}
if (-not $SkipBrowser) {
    # 2026-12 前端整份重写时，旧的三个真浏览器断言套件（主题入口 / UI 层级 / 界面契约）
    # 随它们断言的 UI 一起消失：#set-theme / .app__theme* / .app__model /
    # frontend/gates/dom-check.mjs 都已不存在。留着只会给下一轮制造噪声。
    # 真浏览器视觉验收改用 tools/cdp-shot.mjs（见 .coder/memory/前端总览.md）。
    Write-Host '  （无真浏览器断言套件；视觉验收用 tools/cdp-shot.mjs）' -ForegroundColor DarkGray
}

Write-Host ""
Write-Host "================ 验证回执 ================" -ForegroundColor Cyan
foreach ($r in $results) {
    $flag = if ($r.code -eq 0) { '✓' } else { '✗' }
    Write-Host ("  {0} {1,-8} {2,7} ms  {3}" -f $flag, $r.name, $r.ms, $r.desc)
    if ($r.code -ne 0 -and $r.tail) { Write-Host "      最后输出：$($r.tail)" -ForegroundColor DarkYellow }
}
$failed = @($results | Where-Object { $_.code -ne 0 })
Write-Host ("  共 {0} 套，失败 {1} 套" -f $results.Count, $failed.Count)
if ($results.Count -eq 0) {
    # 一套都没跑 = 参数筛空了或分支写错：不能用「0 失败」冒充「全过」。
    Write-Host '  没有任何验证被实际执行（检查 -Only / -SkipBrowser 组合）' -ForegroundColor Red
    exit 2
}
if ($failed.Count -gt 0) {
    Write-Host "  红了先判断「是行为坏了还是判据过期」再动（规则：长期维护规程 一（6））" -ForegroundColor Yellow
    exit 1
}
exit 0
