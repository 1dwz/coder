# 构建产物磁盘回收：删「过期」的增量编译会话目录，不碰当前构建。
#
# ## 为什么需要（2026-11-16 实测）
#
# `incremental = true` 之后，`target/*/incremental/` 下每个 (crate, profile, 编译参数组合)
# 都留一个会话目录，**cargo 自己从不回收**。实测本机 3 天积累到：
#     target/debug/incremental    4.34 GB / 56 个顶层目录（最老 11-13）
#     target/release/incremental  0.66 GB /  2 个顶层目录
# 这些目录属于「构建缓存」而非运行期状态，删掉只影响下一次构建是冷还是热。
#
# ## 安全边界（三条，缺一不可）
#
# 1. **只删 `incremental/` 下的顶层会话目录**。不碰 `deps/`（已编译产物，删了等于全量重编）、
#    不碰 `.fingerprint/`（cargo 判 Fresh 的依据，删了会触发全部重编）、不碰 `build/`。
# 2. **只删「N 小时内没被动过」的目录**（默认 6h）。当前正在用的会话目录 mtime 是新的；
#    按时间挑是唯一不依赖 cargo 内部格式的判据（目录名里的 hash 不可靠解释）。
# 3. **不删 `target/release/coder.exe` 与 `dist/`**。前者是构建产物本体，
#    后者是部署分发点（看门狗从那里取）。
#
# ## 反向对照（必须实测才算验证过，见 AGENTS.md「验证纪律」）
#
#   · 正向：清理后 `cargo test -p app --lib --no-run` 仍走增量（改一行 ~15s，而非 ~70s）。
#     实测 2026-11-16：4.34 GB → 1.39 GB 后，改一行构建 17.3s。
#   · 反向：把这些目录清空（`-All`）后，下一次构建必须是全量（~70s+）——
#     若仍很快，说明本脚本删的东西根本没被用，判据失效。
#
# ## 用法
#
#   pwsh ./tools/prune-target.ps1              # 只报告，不删（默认 dry-run）
#   pwsh ./tools/prune-target.ps1 -Apply       # 真删（默认 6 小时阈值）
#   pwsh ./tools/prune-target.ps1 -Apply -Hours 24
#   pwsh ./tools/prune-target.ps1 -Apply -All  # 清空全部增量会话（下一次全量重编）

param(
    [switch]$Apply,
    [switch]$All,
    [int]$Hours = 6,
    # 供 `build.ps1` 收尾调用：只在**确实有可回收量**时输出一行，否则完全沉默。
    # 为什么需要（而不是直接调用本脚本）：完整输出有 12 行，每次构建都打一遍会
    # 把「部署已生效」那句淹掉，而「什么也没回收」本来就不需要人看。
    [switch]$Quiet
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

function Get-DirSize($path) {
    if (-not (Test-Path $path)) { return 0 }
    (Get-ChildItem $path -Recurse -File -ErrorAction SilentlyContinue |
        Measure-Object -Property Length -Sum).Sum
}

function Format-Size($bytes) {
    if ($bytes -ge 1GB) { return '{0:N2} GB' -f ($bytes / 1GB) }
    if ($bytes -ge 1MB) { return '{0:N1} MB' -f ($bytes / 1MB) }
    return '{0:N0} KB' -f ($bytes / 1KB)
}

$targets = @(
    'target/debug/incremental',
    'target/release/incremental'
) | Where-Object { Test-Path $_ }

if (-not $targets) {
    # 必须**无条件**说明 dry-run：门禁 `pruneTarget.test.mjs` 的③ 把「输出里有 dry-run
    # 这三个字」当成「默认不删」的凭证。原先这一支只说「可能从未构建过」——本机永远走不到
    # （总有增量目录），但在云端 runner 上不跑任何 cargo 步骤的分片里就是这条路径，
    # 实测直接让门禁变红（2026-12-11）。
    if (-not $Quiet) {
        Write-Host '没有找到任何 incremental 目录（可能从未构建过）'
        Write-Host '这是 **dry-run**：没有任何可回收量，也没删任何东西。' -ForegroundColor Yellow
    }
    exit 0
}

$cutoff = (Get-Date).AddHours(-$Hours)
$totalFreed = 0
$totalKept = 0
$doomedCount = 0

foreach ($t in $targets) {
    $entries = Get-ChildItem $t -Directory -ErrorAction SilentlyContinue
    $doomed = if ($All) { $entries } else { $entries | Where-Object { $_.LastWriteTime -lt $cutoff } }
    $kept = $entries | Where-Object { $doomed -notcontains $_ }

    $doomedSize = ($doomed | ForEach-Object { Get-DirSize $_.FullName } | Measure-Object -Sum).Sum
    if (-not $doomedSize) { $doomedSize = 0 }
    $keptSize = ($kept | ForEach-Object { Get-DirSize $_.FullName } | Measure-Object -Sum).Sum
    if (-not $keptSize) { $keptSize = 0 }

    if ($Apply -and $doomed.Count -gt 0) {
        foreach ($d in $doomed) {
            try {
                Remove-Item $d.FullName -Recurse -Force
            } catch {
                Write-Warning "删不掉（可能在用）：$($d.Name) — $($_.Exception.Message)"
            }
        }
        $after = Get-DirSize $t
        if (-not $Quiet) {
            Write-Host ''
            Write-Host "== $t ==" -ForegroundColor Cyan
            Write-Host ("   删除 {0} 个会话目录 → {1}" -f $doomed.Count, (Format-Size $after)) -ForegroundColor Green
        }
    }

    if (-not $Quiet) {
        Write-Host ''
        Write-Host "== $t ==" -ForegroundColor Cyan
        Write-Host ("   共 {0} 个会话目录，当前 {1}" -f $entries.Count, (Format-Size ($doomedSize + $keptSize)))
        Write-Host ("   可回收 {0} 个（{1} 小时未动）= {2}" -f $doomed.Count, $Hours, (Format-Size $doomedSize)) -ForegroundColor Yellow
        Write-Host ("   保留   {0} 个（在用）= {1}" -f $kept.Count, (Format-Size $keptSize)) -ForegroundColor Green
    }

    if (-not $All) { $totalFreed += $doomedSize }
    $doomedCount += $doomed.Count
    $totalKept += $keptSize
}

if ($Quiet) {
    # 摘要模式：只在有可回收量时给一行，供 build.ps1 收尾打印。
    if ($totalFreed -gt 0) {
        Write-Host ("  可回收构建缓存 {0}（{1} 个旧会话目录，{2}h 未动）——" -f `
            (Format-Size $totalFreed), $doomedCount, $Hours) -NoNewline -ForegroundColor DarkGray
        Write-Host 'pwsh ./tools/prune-target.ps1 -Apply' -ForegroundColor DarkGray
    }
    exit 0
}

if ($Apply) {
    Write-Host ''
    Write-Host ("完成。回收 {0}，保留 {1}。" -f (Format-Size $totalFreed), (Format-Size $totalKept)) -ForegroundColor Green
} else {
    Write-Host ''
    Write-Host ("这是 **dry-run**：上面说可回收 {0}，实际没删任何东西。" -f (Format-Size $totalFreed)) -ForegroundColor Yellow
    Write-Host '加 -Apply 真正执行。' -ForegroundColor Yellow
}

# 当前构建是否还有效：给一句可执行的确认命令，而不是让人凭感觉
Write-Host ''
Write-Host '清理是安全的判据（改一行后应仍是增量速度，不是全量重编）：' -ForegroundColor DarkGray
Write-Host '    Add-Content crates/app/src/platform/text.rs "`n// probe"; cargo test -p app --lib --no-run' -ForegroundColor DarkGray
Write-Host '    预期 ~15s（增量）；若 ~70s 说明清掉了在用的缓存' -ForegroundColor DarkGray
