# tools/cloud-build.ps1 — 让 GitHub Actions 编 Windows 产物，本机只推送与下载。
#
# 为什么有这个脚本：本机 12 核，`cargo build --release --workspace` 满载时桌面明显卡。
# `build.ps1 -Local` 用 CPU 限流缓解（代价是慢 20%），本脚本直接把满载负载搬去云端。
# 云端产物是**同一个 Windows 二进制**（不是 Linux 交叉产物）：`crates/app` 有
# `cfg(windows)` 专属依赖，只有 windows runner 编得出可部署的 coder.exe。
#
# 一轮的成本结构（这才是脚本存在的意义，不是「能编出东西」）：
#   冷跑：cargo 依赖树 334 crate 全编 → 十几分钟（云端 4 核，与本地 12 核不可比）
#   热跑：rust-cache 命中 → 只编改动的 crate → 分钟级
# 缓存属于**仓库 + ref**：所以固定推 `origin` 的 `main`，不要中途改名或换分支，
# 换了 = 缓存清零，第一轮又变冷跑。
#
# 与 build.ps1 的关系：`build.ps1`（默认）就是调用本脚本的薄封装；
# `build.ps1 -Local` 才是本机编译路径（诊断 / 排查产物差异时用）。
#
# 用法：
#   pwsh ./tools/cloud-build.ps1                  # 推送 → 触发 → 等待 → 下载到 ..\cloudbuild-downloads\coder
#   pwsh ./tools/cloud-build.ps1 -Deploy          # 下完写 dist\coder\coder.exe.new（看门狗接管重启）
#   pwsh ./tools/cloud-build.ps1 -WithGates       # 同时云端跑门禁（独立 workflow，3 分片并行）
#   pwsh ./tools/cloud-build.ps1 -Rerun           # 不改代码重编一次
#   pwsh ./tools/cloud-build.ps1 -DryRun          # 只打印将要做什么
param(
    # 只下载不推送（HEAD 已在远端时仍会 dispatch 一次：push 没变化不会触发 run）
    [switch]$NoPush,
    # 不改代码，直接再编一次
    [switch]$Rerun,
    # 同时触发云端门禁（gates.yml）。门禁与编译是两条独立 workflow，**并行**跑，
    # 两边都绿才下载产物 —— 这就是「多并发」的落点：门禁不阻塞产物。
    [switch]$WithGates,
    # 下载完成后写 dist\coder\coder.exe.new —— **这会触发看门狗替换并重启 coder**，
    # 当前会话会被打断（预期行为，`recover_runs` 会续跑）。默认关闭：只下载不部署。
    [switch]$Deploy,
    # 只打印计划，不执行 git / gh / 文件写入
    [switch]$DryRun,
    # 允许工作树有未提交改动。云端编的是 HEAD，未提交的改动**不在**产物里，
    # 所以默认拒绝——避免「本地看着改了、部署上去却没生效」这种最难查的偏差。
    [switch]$AllowDirty,
    [string]$Workflow = 'build-windows.yml',
    [string]$GatesWorkflow = 'gates.yml',
    [string]$Branch = 'main',
    [string]$Remote = 'origin',
    # 下载根目录；实际落在 <OutRoot>\<short-sha>\
    [string]$OutRoot = '',
    # 等待上限（分钟）。门禁 3 片并行时通常先于编译完成，这个上限看最慢的那条。
    [int]$TimeoutMinutes = 60,
    # 跑完保留最近几次 run（更早的删掉；账户 artifact 池只有 500MB，与 Packages 共享）
    [int]$KeepRuns = 3,
    [switch]$NoPrune
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
if (-not $OutRoot) { $OutRoot = Join-Path (Split-Path -Parent $Root) 'cloudbuild-downloads\coder' }

function Info($msg) { Write-Host $msg -ForegroundColor Cyan }
function Note($msg) { Write-Host "    $msg" -ForegroundColor DarkGray }
function Warn($msg) { Write-Host "    $msg" -ForegroundColor Yellow }

# ---------- 0.5 部署前置：看门狗必须在运行（2026-12-28 运行事故后加的先后顺序） ----------
# 操作者定的顺序：**先保证 hotkey.ahk 在运行，再执行 build.ps1**。替换与重启全靠它；
# 它不在位时 .new 永远没人消费，部署静默不生效，只能人工恢复。所以把这条顺序变成
# 开工硬检查：不在位就立刻中止（不浪费几分钟云端编译），并给恢复命令。
if ($Deploy -and -not $DryRun) {
    $ahk = @(Get-CimInstance Win32_Process -Filter "Name='AutoHotkey64.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -match 'hotkey\.ahk' })
    if ($ahk.Count -eq 0) {
        $runCmd = (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -ErrorAction SilentlyContinue).hotkey
        throw ("看门狗（hotkey.ahk）没在运行——必须先保证它在运行再部署，否则 .new 没人消费、拉不起来。" +
            "恢复：按注册表 Run 键命令拉起一个实例：$runCmd；等 watchdog.log 出现「看门狗启动」后再跑本脚本。")
    }
    Note ("看门狗在位（AutoHotkey64 PID {0}），部署后由它替换并重启" -f (($ahk | ForEach-Object ProcessId) -join ','))
}

# ---------- 0. 环境 ----------
# gh 走 Go 的 TLS，不需要代理；**git 走 schannel，本机直连必炸**
#（`schannel: failed to receive handshake`），所以 git 操作前必须设代理。
foreach ($tool in 'gh', 'git') {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "缺少工具: $tool（gh 见 https://cli.github.com）" }
}
if (-not $env:HTTP_PROXY) { $env:HTTP_PROXY = 'http://127.0.0.1:7897' }
if (-not $env:HTTPS_PROXY) { $env:HTTPS_PROXY = 'http://127.0.0.1:7897' }
# gh 默认「未登录」但 token 其实在 Windows 凭据管理器里，显式注入环境变量。
if (-not $env:GH_TOKEN) {
    $token = (& gh auth token 2>$null | Out-String).Trim()
    if (-not $token) { throw "拿不到 GitHub token：先执行 gh auth login，或设 `$env:GH_TOKEN" }
    $env:GH_TOKEN = $token
}

$repo = (& gh repo view --json nameWithOwner --jq .nameWithOwner).Trim()
$login = (& gh api user --jq .login).Trim()
Info "==> 云端编译（$repo，身份=$login，分支=$Branch$(if ($WithGates) { '，含门禁' }))"

# ---------- 1. 源码状态：云端编的是 HEAD，本地必须一致 ----------
$headSha = (& git -C $Root rev-parse HEAD | Out-String).Trim()
$headShort = (& git -C $Root rev-parse --short HEAD | Out-String).Trim()
$dirty = @(& git -C $Root status --porcelain --untracked-files=no)
Note "HEAD = $headShort（$headSha）"
if ($dirty.Count -gt 0) {
    if (-not $AllowDirty) {
        Warn "工作树有 $($dirty.Count) 个未提交改动："
        $dirty | Select-Object -First 10 | ForEach-Object { Warn "  $_" }
        throw "云端只会编 HEAD 里的代码。要么提交后再跑，要么加 -AllowDirty（产物不含未提交改动）。"
    }
    Warn "工作树有 $($dirty.Count) 个未提交改动，-AllowDirty 允许继续：产物**不含**这些改动。"
}

# ---------- 2. 本地与远端的关系 ----------
& git -C $Root fetch $Remote --quiet
if ($LASTEXITCODE -ne 0) { throw "git fetch 失败（exit=$LASTEXITCODE）：本机 git 走 schannel，直连会报 handshake 失败，确认代理 127.0.0.1:7897 在跑" }
$remoteSha = (& git -C $Root rev-parse --verify --quiet "$Remote/$Branch" | Out-String).Trim()
if (-not $remoteSha) { throw "远端没有分支 $Remote/$Branch：先 git push -u $Remote HEAD:$Branch" }
$ahead = [int]((& git -C $Root rev-list --count "$Remote/$Branch..HEAD" | Out-String).Trim())
$behind = [int]((& git -C $Root rev-list --count "HEAD..$Remote/$Branch" | Out-String).Trim())
Note "$Remote/$Branch = $($remoteSha.Substring(0, 7))，本地领先 $ahead / 落后 $behind"
if ($behind -gt 0) {
    throw "本地落后远端 $behind 个提交：先 git pull --rebase 再跑（否则推送会被拒，或把远端历史覆盖掉）"
}

if ($DryRun) {
    Info "==> -DryRun：将会执行"
    Note "1) $(if ($ahead -gt 0 -and -not $NoPush -and -not $Rerun) { "git push $Remote HEAD:$Branch（领先 $ahead 个提交）" } else { "不推送，直接 dispatch" })"
    Note "2) gh workflow run $Workflow --ref $Branch"
    if ($WithGates) { Note "3) gh workflow run $GatesWorkflow --ref $Branch（与编译并行，3 分片）" }
    Note "4) 并行等待，上限 $TimeoutMinutes 分钟"
    Note "5) gh run download -n coder-windows -D $OutRoot\$headShort"
    Note "6) 校验 build-info.json 的 sha == $headSha，且 coder.exe 内含 CODER_BUILD=$headShort"
    if ($Deploy) { Note "7) 写 dist\coder\coder.exe.new（看门狗会替换并重启 coder）" }
    return
}

# ---------- 3. 找到 / 触发 run（辅助函数） ----------
# 这几个函数必须定义在「推送」之前：推送前要先取 baseline，而 baseline 用的是
# Get-WorkflowRuns。放到后面会在第一次调用时报「术语不被识别」。
function Get-WorkflowRuns([string]$name, [int]$limit = 20) {
    $json = & gh run list --repo $repo --workflow $name --branch $Branch --limit $limit `
        --json databaseId,headSha,status,conclusion,createdAt,event 2>$null
    if (-not $json) { return @() }
    return @($json | ConvertFrom-Json)
}

function Dispatch-Workflow([string]$name) {
    # 推送后 GitHub 需要几秒索引新 workflow 文件；首次加 workflow 时必然 404，
    # 这里重试而不是让人工再敲一遍。
    $tries = 0
    while ($true) {
        $tries++
        & gh workflow run $name --repo $repo --ref $Branch
        if ($LASTEXITCODE -eq 0) { return }
        if ($tries -ge 4) { throw "gh workflow run $name 连续失败 $tries 次（远端 $Branch 上是否已有该文件？）" }
        Warn "dispatch $name 失败，等待 GitHub 索引后重试（$tries/4）…"
        Start-Sleep -Seconds 6
    }
}

function Wait-NewRun([string]$name, [datetime]$deadline, [long[]]$Exclude = @()) {
    while ((Get-Date) -lt $deadline) {
        $r = Get-WorkflowRuns $name |
            Where-Object { $_.headSha -eq $headSha -and ($Exclude -notcontains $_.databaseId) } |
            Select-Object -First 1
        if ($r) { return $r }
        Start-Sleep -Seconds 5
    }
    return $null
}

# ---------- 4. 推送（push 本身触发 build-windows） ----------
# **推送前先记下「已有的 run id」**：同一个 HEAD 可以有多轮 run（重编一次、门禁一次），
# 只按 headSha 找「最新一个」会把上一轮的 run 当成这一轮触发的结果——那个 run 已 success 时
# 会立刻假绿（并接着去下载旧的 artifact），已 failed 时会误报失败。这是验证过的真实缺陷。
$baseline = @{}
foreach ($wf in @($Workflow, $GatesWorkflow)) {
    # run id 是 Int64（实测 48731805349 已超 Int32）：收进 [long[]] 再传，
    # 否则 Wait-NewRun 的参数转换会抛「Value was either too large or too small for an Int32」。
    $baseline[$wf] = [long[]]@(Get-WorkflowRuns $wf | ForEach-Object { [long]$_.databaseId })
}

$pushed = $false
if ($NoPush -or $Rerun) {
    Note "跳过推送（$(if ($Rerun) { '-Rerun' } else { '-NoPush' })）"
} elseif ($ahead -gt 0) {
    Info "==> 推送 $ahead 个提交到 $Remote/$Branch"
    & git -C $Root push $Remote "HEAD:$Branch"
    if ($LASTEXITCODE -ne 0) { throw "git push 失败（exit=$LASTEXITCODE）" }
    $pushed = $true
    $remoteSha = $headSha
} else {
    Note "远端已是 $headShort，无需推送"
}

# ---------- 5. 找 / 触发两个 run ----------
# build：push 触发的那个 run 优先（不重复触发、不浪费额度）。-Rerun / -NoPush 都走 dispatch。
$buildRun = $null
if ($pushed) {
    $buildRun = Wait-NewRun $Workflow (Get-Date).AddSeconds(90) $baseline[$Workflow]
    if ($buildRun) { Note "push 触发的 run 已出现：$($buildRun.databaseId)" }
}
if (-not $buildRun) {
    Info "==> 触发 $Workflow"
    Dispatch-Workflow $Workflow
    $buildRun = Wait-NewRun $Workflow (Get-Date).AddSeconds(120) $baseline[$Workflow]
}
if (-not $buildRun) { throw "找不到本 commit（$headShort）对应的 $Workflow run：去 $repo 的 Actions 页确认 workflow 存在且已启用" }

$runs = [ordered]@{ 'build' = $buildRun.databaseId }

# gates：独立 workflow，与 build 并行。即使 push 已触发 build，门禁也要显式 dispatch
# （push 触发的 run 带不了 input，而且两条 workflow 各有自己的 concurrency group，不互相取消）。
if ($WithGates) {
    Info "==> 触发 $GatesWorkflow（与编译并行）"
    Dispatch-Workflow $GatesWorkflow
    $gateRun = Wait-NewRun $GatesWorkflow (Get-Date).AddSeconds(120) $baseline[$GatesWorkflow]
    if (-not $gateRun) { throw "找不到本 commit 对应的 $GatesWorkflow run" }
    $runs['gates'] = $gateRun.databaseId
}

Info ("==> 等待：{0}（上限 {1} 分钟；进度见 {2}/actions）" -f `
    (($runs.Keys | ForEach-Object { "$_=$($runs[$_])" }) -join '，'), $TimeoutMinutes, $repo)
$started = Get-Date

# 轮询而不是 `gh run watch`：watch 在 pwsh 下是全屏刷新（重定向时是一堆控制序列），
# 多 run 并行时也拼不起来；这里每 20s 打一行真实状态，退出码自己判。
$final = @{}
$lastLine = ''
$deadline = $started.AddMinutes($TimeoutMinutes)
while ((Get-Date) -lt $deadline) {
    $allDone = $true
    $parts = @()
    foreach ($k in $runs.Keys) {
        $d = & gh run view $runs[$k] --repo $repo --json status,conclusion,jobs | ConvertFrom-Json
        $final[$k] = $d
        if ($d.status -ne 'completed') { $allDone = $false }
        $step = @($d.jobs | ForEach-Object { $_.steps } | Where-Object { $_.status -eq 'in_progress' } | Select-Object -First 1)
        $parts += ("{0}={1}" -f $k, $(if ($d.status -eq 'completed') { $d.conclusion } elseif ($step.Count) { "跑 $($step[0].name)" } else { $d.status }))
    }
    $line = ("[{0,4:N0}s] {1}" -f ((Get-Date) - $started).TotalSeconds, ($parts -join ' | '))
    if ($line -ne $lastLine) { Note $line; $lastLine = $line }
    if ($allDone) { break }
    Start-Sleep -Seconds 20
}

$elapsed = ((Get-Date) - $started).TotalSeconds
Info ("==> 结论（本次等待 {0:N0}s）" -f $elapsed)
foreach ($k in $runs.Keys) {
    $c = if ($final[$k]) { $final[$k].conclusion } else { '未完成/超时' }
    Write-Host ("    {0,-6} {1}" -f $k, $c) -ForegroundColor $(if ($c -eq 'success') { 'Green' } else { 'Yellow' })
}

# 分步耗时表：调缓存策略的唯一依据（先量，再优化；不要凭直觉加缓存）。
foreach ($k in $runs.Keys) {
    $stepRows = & gh api "repos/$repo/actions/runs/$($runs[$k])/jobs" --jq '.jobs[].steps[] | "\(.number)\t\(((.completed_at|fromdate)-(.started_at|fromdate)))\t\(.name)"' 2>$null
    if (-not $stepRows) { continue }
    Write-Host ''
    Write-Host "    $k 分步耗时（秒）" -ForegroundColor DarkGray
    foreach ($row in ($stepRows -split "`n" | Where-Object { $_.Trim() })) {
        $p = $row -split "`t"
        if ($p.Count -ge 3) { Write-Host ("    {0,5}s  {1}" -f $p[1], $p[2]) -ForegroundColor DarkGray }
    }
}
Write-Host ''

$failed = @($runs.Keys | Where-Object { -not $final[$_] -or $final[$_].conclusion -ne 'success' })
if ($failed.Count -gt 0) {
    foreach ($k in $failed) {
        Warn "$k 未成功（$(if ($final[$k]) { $final[$k].conclusion } else { '超时未完成' })）："
        $log = & gh run view $runs[$k] --repo $repo --log-failed 2>$null
        if ($log) { ($log -split "`n" | Select-Object -Last 200) | ForEach-Object { Write-Host "    $_" } }
        else { Warn "  （gh 没给出失败日志，直接看 $repo/actions/runs/$($runs[$k])）" }
    }
    throw "云端未通过：$($failed -join ', ')"
}

# ---------- 6. 下载产物 ----------
$dest = Join-Path $OutRoot $headShort
if (Test-Path $dest) { Remove-Item $dest -Recurse -Force }
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Info "==> 下载 artifact 到 $dest"
& gh run download $runs['build'] --repo $repo --name coder-windows --dir $dest
if ($LASTEXITCODE -ne 0) { throw "artifact 下载失败（exit=$LASTEXITCODE）" }

$exe = Join-Path $dest 'coder.exe'
$infoPath = Join-Path $dest 'build-info.json'
if (-not (Test-Path $exe)) { throw "artifact 里没有 coder.exe：$dest" }
if (-not (Test-Path $infoPath)) { throw "artifact 里没有 build-info.json：$dest" }
$info = Get-Content $infoPath -Raw | ConvertFrom-Json

# ---------- 7. 校验：下载到的东西到底是不是本地 HEAD 那一份 ----------
# 三层证据，缺一不可（只比对文件名等于什么都没验）：
#   ① build-info.json 的 sha 必须等于本地 HEAD；
#   ② 云端不应标记 dirty（我们拒绝未提交改动，除非 -AllowDirty）；
#   ③ 二进制里必须真的含这个 short sha —— CODER_BUILD 是 option_env! 编进去的字符串，
#      这是「产物由这份源码编出来」在字节层面的证据，而不是流程上的假设。
$fail = @()
if ($info.sha -ne $headSha) { $fail += "build-info.sha=$($info.sha) 与本地 HEAD=$headSha 不一致" }
if ($info.dirty -and -not $AllowDirty) { $fail += '云端构建标记为 dirty（源码在云端被改过？）' }
$bytes = [System.IO.File]::ReadAllBytes($exe)
$hay = [System.Text.Encoding]::Latin1.GetString($bytes)
# ③ 二进制里必须真的含 CODER_BUILD。**比对对象取 build-info.json 里声明的 short，
# 不是本地的 `git rev-parse --short`**：short 的位数取决于该仓库的对象库（本地 7 位冲突时
# git 给 8 位，云端浅克隆给 7 位）。2026-12-14 真实踩到：本地 `db46798d`、云端烘进
# `db46798`，拿本地那串去搜二进制会误报「未嵌入 CODER_BUILD」，把一个好产物丢掉重编。
$embedded = [string]$info.short
if (-not $embedded) {
    $fail += 'build-info.json 没有 short 字段，无法做字节层校验'
} elseif (-not $headSha.StartsWith($embedded)) {
    $fail += "build-info.short=$embedded 不是本地 HEAD=$headSha 的前缀"
} elseif ($hay.IndexOf($embedded, [StringComparison]::Ordinal) -lt 0) {
    $fail += "coder.exe 里找不到 $embedded（CODER_BUILD 未嵌入该提交？）"
}
if ($fail.Count -gt 0) {
    $fail | ForEach-Object { Warn "✗ $_" }
    throw "产物校验失败：这份 coder.exe 不能证明是本地 HEAD（$headShort）编出来的"
}
$sizeMb = [math]::Round($info.exe_bytes / 1MB, 1)
Write-Host ("    ✓ 校验通过：sha=$($info.short)、未标记 dirty、二进制内含 CODER_BUILD" ) -ForegroundColor Green
Write-Host ("    coder.exe {0} MB，sha256 {1}" -f $sizeMb, $info.exe_sha256) -ForegroundColor DarkGray
Write-Host ("    云端工具链：{0} / node {1}" -f ($info.rustc -replace '^rustc ', ''), $info.node) -ForegroundColor DarkGray

# ---------- 8. 部署（可选） ----------
if ($Deploy) {
    $distDir = Join-Path $Root 'dist\coder'
    $newFile = Join-Path $distDir 'coder.exe.new'
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null
    # 覆盖 .new 之前确认没有别的构建正在写它（build.ps1 -Local 与并发会话都可能写）
    if (Test-Path $newFile) {
        $age = ((Get-Date) - (Get-Item $newFile).LastWriteTime).TotalSeconds
        if ($age -lt 120) { throw "dist\coder\coder.exe.new 刚被写过（${age}s 前），另一个构建可能正在部署；等它完成再跑" }
    }
    Copy-Item $exe $newFile -Force
    Info "==> 已写入 $newFile，等待看门狗替换并重启"
    # 验证时间线落盘：重启会杀掉本脚本的父进程，落盘日志是事后唯一取证
    $logFile = Join-Path $Root '.tmp\cloud-build-deploy.log'
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $logFile) | Out-Null
    $log = { param($m) Add-Content -Path $logFile -Value ("{0:yyyy-MM-dd HH:mm:ss.fff} $m" -f (Get-Date)) }
    & $log "cloud-build 部署开始：$headShort（build run $($runs['build'])）"

    $t0 = Get-Date
    $consumed = $false
    while (((Get-Date) - $t0).TotalSeconds -lt 60) {
        if (-not (Test-Path $newFile)) { $consumed = $true; break }
        Start-Sleep -Milliseconds 300
    }
    if (-not $consumed) {
        & $log 'FAIL: .new 60s 未被消费'
        # 看门狗探活（2026-12-28 运行事故后加）：「.new 没人拿」有两种根因——AHK 进程
        # 不在，或 AHK 在但 hotkey.ahk 的文件监视没触发。把进程读数直接报出来，恢复命令
        # 给全，不让操作者事后猜「流程为什么中断」。
        $ahk = @(Get-CimInstance Win32_Process -Filter "Name='AutoHotkey64.exe'" -ErrorAction SilentlyContinue)
        if ($ahk.Count -eq 0) {
            Warn 'coder.exe.new 60 秒未被消费，且 AutoHotkey64.exe 进程不存在：看门狗没在运行。产物已就位；按注册表 Run 键的命令重启 hotkey.ahk 后会自动接管。'
        } else {
            Warn ("coder.exe.new 60 秒未被消费，但 AutoHotkey64.exe 在运行（PID {0}）：hotkey.ahk 的文件监视可能没触发。重启该 AHK 实例（先停旧 PID 再按注册表 Run 键命令拉起**一个**）可重新挂监视；本次部署尚未生效。" -f (($ahk | ForEach-Object ProcessId) -join ','))
        }
        exit 1
    }
    & $log (".new 已被消费（+{0:N1}s）" -f ((Get-Date) - $t0).TotalSeconds)
    Note (".new 已被消费（{0:N1}s）" -f ((Get-Date) - $t0).TotalSeconds)

    $healthUrl = "http://127.0.0.1:$($env:CODER_PORT ?? '7610')/api/health"
    # **等到报对本 commit 为止**，而不是「端点一旦应答就收工」：旧进程在 .new 被拿走之后
    # 还要存活几秒才退出，第一口应答很可能是它——2026-12-14 实测就这样把已经成功的部署
    # 报成「报 build=0c3a961，可能尚未重启」，每次部署都触发一次假警报。
    $healthy = $null
    $saw = $null
    $buildOf = { param($r) if ($r.build) { "$($r.build)" } else { "$($r.frontend_build)" } }
    while (((Get-Date) - $t0).TotalSeconds -lt 120) {
        try {
            $r = Invoke-RestMethod -Uri $healthUrl -Method GET -TimeoutSec 3 -ErrorAction Stop
            if ($r.status) {
                $saw = $r
                $b = & $buildOf $r
                if ($b -and ($headSha.StartsWith($b) -or $b.StartsWith($headShort))) { $healthy = $r; break }
            }
        } catch { }
        Start-Sleep -Milliseconds 500
    }
    if (-not $saw) {
        & $log 'FAIL: /api/health 120s 未应答'
        Warn "产物已被消费但 $healthUrl 120 秒内未应答：新进程可能启动失败（见 %APPDATA%\coder\logs\coder.log）"
        exit 1
    }
    $liveBuild = & $buildOf $saw
    & $log "部署后读数：/api/health build=$liveBuild（期望 $headShort）"
    if (-not $healthy) {
        if (-not $liveBuild) {
            Warn '/api/health 没给 build / frontend_build：无法核对部署是否真的生效（看门狗可能还没重启）'
        } else {
            Warn "/api/health 120s 内一直报 build=$liveBuild，期望 $headShort —— 新进程可能没拿到产物（看 %APPDATA%\coder\logs\coder.log）"
        }
        exit 1
    }
    Note ("✓ 部署已生效：/api/health build=$liveBuild（全程 {0:N1}s）" -f ((Get-Date) - $t0).TotalSeconds)
}

# ---------- 9. 清理：artifact 池是账户级 500MB，不主动清后期必然 upload 失败 ----------
if (-not $NoPrune) {
    $keep = @($runs.Keys | ForEach-Object { $runs[$_] })
    foreach ($wf in @($Workflow, $GatesWorkflow)) {
        $live = @(Get-WorkflowRuns $wf | Where-Object { -not ($keep -contains $_.databaseId) })
        $stale = $live | Select-Object -Skip ([math]::Max(0, $KeepRuns - 1))
        foreach ($r in $stale) {
            & gh run delete $r.databaseId --repo $repo 2>$null | Out-Null
            if ($LASTEXITCODE -eq 0) { Note "已删除旧 run $($r.databaseId)（$wf, $($r.createdAt)）" }
        }
    }
}

Info '==> 完成'
Write-Host "    产物目录：$dest" -ForegroundColor Green
if (-not $Deploy) {
    Write-Host '    未部署（默认只下载）。要部署：pwsh ./tools/cloud-build.ps1 -NoPush -Deploy' -ForegroundColor DarkGray
}

# 显式 exit 0：上面最后几条命令是 `gh run delete … 2>$null`，失败时会把 $LASTEXITCODE
# 留成非 0。调用方（build.ps1）拿 $LASTEXITCODE 当本脚本的成败，不清零就会把一次
# 完全成功的构建报成失败。
exit 0
