# check.ps1 — 静态门禁一键检查（改动交付前跑它；构建部署用 build.ps1）
#
# 为什么需要这个脚本：门禁本身不会自己保持绿色。`cargo fmt` 门禁红了一段时间才被
# 发现（2026-09-25 才恢复），根因就是「没有一条命令会让人顺手跑一遍」。
#
# **步骤表与判据在 `gates.ps1`（唯一实现）**，本脚本只解析开关、跑一遍、把失败步骤数
# 当退出码。build.ps1 也 dot-source 同一个文件——两边覆盖的步骤因此不可能漂移。
#
# 用法：
#   pwsh ./check.ps1              # 全部步骤（看 gates.ps1 的 $GateSteps / $GateNeedsGateway）
#   pwsh ./check.ps1 -Fast        # 只跑 fmt + clippy（几十秒，边写边查）
#   pwsh ./check.ps1 -Backend     # 只跑 Rust 侧三步
#   pwsh ./check.ps1 -Frontend    # 只跑前端步骤
#   pwsh ./check.ps1 -Changed     # **只跑本轮改动会影响到的那几步**（内层循环用；判据见 gates.ps1）
#   pwsh ./check.ps1 -Plan        # 只打印「这轮会跑哪几步」+ 计划 JSON，不执行
#   pwsh ./check.ps1 -Changed -Shard 1/3   # 分片执行（CI 并行；三片合起来等于一次全量）
#   pwsh ./check.ps1 -E2E         # 追加「真实网关端到端」（需 127.0.0.1:3099 在线）
#   pwsh ./check.ps1 -SkipAudit   # 跳过供应链漏洞扫描（离线机器用；见 gates.ps1 注释）
#
# 选择模式（-Fast / -Backend / -Frontend / -Changed）**互斥**，同时给会当场报错。
# -Changed 的安全阀：任一改动文件不属于任何步骤的读取面 → 退回全量并点名那些文件；
# 工作区没有改动 → 什么也不跑（并明确说「这不等于全绿」）。
#
# 退出码 = 失败步骤数（0 = 全绿），CI/agent 都按它判定。
param(
    [switch]$Fast,
    [switch]$Backend,
    [switch]$Frontend,
    [switch]$E2E,
    [switch]$SkipAudit,
    [switch]$Changed,
    [string]$Base = 'HEAD',
    [string]$Shard = '',
    [switch]$Plan
)

$ErrorActionPreference = 'Stop'
$Root = $PSScriptRoot

# 步骤表 / 判据 / 汇总的唯一实现。dot-source 不执行任何步骤（见该文件头部）。
. (Join-Path $Root 'gates.ps1')

# 全量门禁会在本机跑 clippy + cargo test（满载编译）。要「完全不在本地编译」，用
# `pwsh ./build.ps1 -WithGates`（云端 3 分片并行，与编译同时跑）。这里只提示，不阻止。
# `-Plan` 不执行任何步骤，不该被这条提示干扰；`-Frontend` / `-Fast` 不编 Rust。
if (-not $Fast -and -not $Frontend -and -not $Plan) {
    Write-Host '  提示：全量门禁会在本机编译 Rust（clippy + cargo test）。云端跑用：pwsh ./build.ps1 -WithGates' -ForegroundColor DarkGray
}

$results = Invoke-Gates -Fast:$Fast -Backend:$Backend -Frontend:$Frontend -E2E:$E2E -SkipAudit:$SkipAudit `
    -Changed:$Changed -Base $Base -Shard $Shard -Plan:$Plan
$failed = Get-GateFailureCount $results

# 全绿就落一张收据：`check.ps1; build.ps1` 是本仓的标准自迭代命令，build.ps1 开工还要跑
# 同一份步骤表。收据绑工作区指纹，改动过就失效，因此不会变成「一次绿、永久免检」。
# 只在**失败 0 项**时写：部分通过（-Fast 那 2 项）也会写，但覆盖不全，build.ps1 不会采纳。
#
# **-Changed / -Plan 一律不落收据**：它们跑的是子集（或什么都没跑），而收据是
# 「这份工作区全量绿过」的凭据。落一张覆盖 1 项的收据不会骗过 build.ps1（它核对
# Required 名单），但它在 `.tmp/gates-receipt.json` 里读起来就是「刚绿过」——
# 一个只在特定条件下才成立的凭据，迟早被当成通行证。
if ($failed -eq 0 -and -not $Changed -and -not $Plan) {
    $receipt = Save-GateReceipt -Results $results
    if ($null -ne $receipt) {
        Write-Host ("  门禁收据已落盘：指纹 {0}（{1} 个输入文件，覆盖 {2} 项）—— build.ps1 在工作区未再改动时直接复用。" -f `
            $receipt.fingerprint, $receipt.files, @($receipt.covered).Count) -ForegroundColor DarkGray
    }
} elseif ($Changed -or $Plan) {
    Write-Host '  （-Changed / -Plan 不落门禁收据：子集通过不能当作「全量绿过」）' -ForegroundColor DarkGray
}
exit $failed
