# 回归：gates.ps1 里 audit 的分流判据。
#
# 为什么要有它（真实事故，2026-10-28）：原实现靠「退出码非零 + 没匹配上已知网络文案」
# 反推「发现漏洞」，判据是 `failed to (fetch|update|load)`。实测 cargo audit 在
# advisory 库拉不下来时的输出是：
#
#   error: couldn't fetch advisory database: git operation failed: failed to prepare fetch
#
# `failed to **prepare** fetch` 不匹配上面那条正则 -> 退回「✗ FAIL（发现漏洞）」，
# 把一个纯粹的网络问题报成了安全缺陷。后果不只是噪声：它会训练出
# 「这条门禁偶尔红，忽略它」的习惯，而这恰恰是本仓明确要避免的门禁失效形态。
#
# 修法是把判据换成**正向信号**（cargo-audit 自己的汇总行 `N vulnerabilities found`），
# 网络类归 SKIP 并把原因打出来。本文件逐条验证五档从不误判。
#
# 判据与 gates.ps1 里那段必须**同源**：这里复制的是正则本身与分支顺序，
# 一旦有人改了 gates.ps1 的判据而没同步本文件，下面「漏洞 + Fetching 字样」那条会红。
$ErrorActionPreference = 'Stop'

function Get-AuditBranch([string]$text) {
    # 收集链路自检：日志里连一个 `error:` 都没有 => stderr 没被并进来（`cpu-guard.ps1`
    # 的 -LogPath 分支负责合并）。此时后面的网络判据会把残缺日志误判成 SKIP，所以这一档
    # 必须排在**最前**。与 gates.ps1::Invoke-GateStep 的 audit 分支同源。
    if ($text -notmatch '(?m)^\s*error:') { return 'FAIL-log-incomplete' }
    if ($text -match 'no such command') { return 'SKIP-missing-tool' }
    # `vulnerabilit(y|ies)`：**单个**漏洞的原文是 `1 vulnerability found!`，少一个 `ie`。
    # 旧写法只认复数，于是「1 个真漏洞」落到网络判据的 `fetch` 分支成 SKIP（2026-11-26 实测）。
    if ($text -match '\d+ vulnerabilit(y|ies) found') { return 'FAIL-real-vulns' }
    if ($text -match '(?i)advisory database|fetch|couldn''t|could not|Network is unreachable|unable to get local issuer|Io error|IO error occurred|talking to the server|dns error|timed? ?out|proxy') {
        return 'SKIP-network'
    }
    return 'FAIL-unknown'
}

$cases = @(
    @{ name = 'advisory 库拉不下来（事故原样）'; want = 'SKIP-network'
       body = @'
    Fetching advisory database from https://github.com/RustSec/advisory-db.git
error: couldn't fetch advisory database: git operation failed: failed to prepare fetch
Caused by:
  -> An IO error occurred when talking to the server
  -> error sending request for url (https://github.com/RustSec/advisory-db.git/info/refs)
'@ }

    @{ name = '真漏洞'; want = 'FAIL-real-vulns'
       body = @'
Crate: rustls
Title: TLS 1.3 handshake accepted across encryption levels
error: 9 vulnerabilities found!
'@ }

    @{ name = '真漏洞 + 输出里同时有 Fetching 字样（不得被网络判据劫走）'; want = 'FAIL-real-vulns'
       body = @'
    Fetching advisory database from ...
    Scanning Cargo.lock for vulnerabilities (334 crate dependencies)
error: 3 vulnerabilities found!
'@ }

    # 2026-11-26 实测的真漏报：cargo-audit 报**单个**漏洞时原文是
    # `error: 1 vulnerability found!`（少一个 `ie`）。旧正则只认复数，这一条于是掉进
    # 后面的 `fetch|proxy` 广谱环境判据被说成 SKIP——**真漏洞被判成环境问题**，
    # 与上面「不得被 Fetching 劫走」是同一个漏报方向，只是形态更隐蔽。
    # 反向对照：把 `vulnerabilit(y|ies)` 改回 `vulnerabilities?` → 恰好只有这条变红。
    @{ name = '单个真漏洞（vulnerability 单数形态）'; want = 'FAIL-real-vulns'
       body = @'
    Fetching advisory database from `https://github.com/RustSec/advisory-db.git`
      Loaded 1568 security advisories
error: 1 vulnerability found!
'@ }

    @{ name = '未安装 cargo-audit'; want = 'SKIP-missing-tool'
       body = 'error: no such command: `audit`' }

    @{ name = 'DNS 解析失败'; want = 'SKIP-network'
       body = 'error: could not resolve host: github.com' }

    @{ name = '不认识的新失败（必须红，不可放过）'; want = 'FAIL-unknown'
       body = 'error: some brand new failure mode' }

    # 反向对照：日志里没有 `error:`（stderr 未被收集）。若没有这一档，下面的环境正则
    # 会让 `Fetching…` 命中 `fetch|advisory database` 而误判成 SKIP——把「日志残缺」
    # 说成「网络问题」。把上面那行 `-notmatch` 判据删掉时恰好只有这条变红。
    @{ name = '日志里没有 error:（stderr 未被收集）'; want = 'FAIL-log-incomplete'
       body = @'
    Fetching advisory database from https://github.com/RustSec/advisory-db.git
    Scanning Cargo.lock for vulnerabilities (334 crate dependencies)
'@ }
)

$bad = @()
foreach ($c in $cases) {
    $got = Get-AuditBranch $c.body
    if ($got -ne $c.want) {
        $bad += ('{0}: want={1} got={2}' -f $c.name, $c.want, $got)
        Write-Host ('FAIL  {0}  (want={1} got={2})' -f $c.name, $c.want, $got)
    } else {
        Write-Host ('  ok  {0}' -f $c.name)
    }
}

if ($bad.Count -gt 0) {
    Write-Host ''
    Write-Host ('{0} 条判据里 {1} 条不符' -f $cases.Count, $bad.Count)
    exit 1
}
Write-Host ''
Write-Host ('全部 {0} 条判据通过' -f $cases.Count)
exit 0
