# build.ps1 — **默认把编译交给云端**（GitHub Actions），下载产物后部署到 dist\coder\coder.exe.new，
# 然后验证外部看门狗完成替换与重启。
#
# 为什么默认改云端（2026-12 操作者反馈「每次更新迭代电脑很卡」）：
#   release 全量编译会在 40~100 秒内把 12 个逻辑核占满，桌面拖窗口都卡；原有缓解手段
#   （`cpu-guard.ps1` 钉核到 67%）只能把痛苦摊长——构建变慢 20%，卡顿只是小一点。
#   真实解是把满载的那十几分钟搬到 GitHub 的 runner：本机只付推送 + 下载的几 MB 流量。
#
# 两条路径：
#   pwsh ./build.ps1                  # **默认**：云端编译（frontend 在 ubuntu、build 在 windows）
#                                     #   → 下载 → 校验 build-info.sha == 本地 HEAD → 写 .new → 验证重启
#   pwsh ./build.ps1 -WithGates       # 同上，并且云端并行跑全套门禁（gates.yml，3 分片）
#   pwsh ./build.ps1 -NoDeploy        # 只编译并下载，不动 dist（产物在 ..\cloudbuild-downloads\coder\）
#   pwsh ./build.ps1 -Local           # 退回本机编译（诊断 / 对比产物差异 / 云端不可用时）
#   pwsh ./build.ps1 -Local -SkipFrontend   # 本机编译并复用现有 dist
#
# 常见坑（云端路径）：
#   · **云端编的是 HEAD，不是工作树**：未提交的改动不在产物里，所以脚本会直接拒绝脏工作树。
#   · **必须先有 GitHub 凭据**：用 `gh auth token`（脚本自己注入 GH_TOKEN）。
#   · 下完后会重新校验 CODER_BUILD 字符串真在 exe 里——只比对文件名不叫“验证”。
#
# 下面保留的是 `-Local` 路径的原有说明（门禁、限流、看门狗双判据），改本地逻辑时看。
#
# 机制（本地路径）：产物写到一个**不被运行进程占用**的 coder.exe.new，由外部看门狗（或手动
# 触发）将其替换为 coder.exe 并重启。因此构建只需「编译 + 复制到 .new」，无需停进程/停看门狗。
#
# **门禁先行**（2026-10-31）：本脚本第一步就跑 `gates.ps1` 的完整门禁，任一失败即中止，
# 不再继续编译。为什么要这样：
#   ① 原先 build.ps1 自己跑 `npm test`，而 check.ps1 也跑一遍 —— `check.ps1; build.ps1`
#      这个标准顺序会把前端测试跑两遍（实测 ~13s ×2），纯浪费；
#   ② 更糟的是覆盖不同：build.ps1 不跑 fmt/clippy/cargo test，于是「build 过了」
#      会被误当成「门禁全绿」，而真正拦住缺陷的那些步骤一条都没执行；
#   ③ 现在只有一份步骤表（`gates.ps1`），加一条门禁不需要改两个文件。
# 唯一被排除的一步是「前端构建（vite）」——本脚本随后自己会跑它（见 [1/3]）。
#
# 收尾为什么不是固定 sleep 5（2026-10-29 优化）：固定等待只是「猜」看门狗干完了，
# 猜错时（看门狗没在位 / 替换卡住）脚本照样说「构建完成」，调用方拿着一个没生效的
# 部署继续跑。现在改成双判据验证：① `.new` 被消费（看门狗已拿走产物）；
# ② `/api/health` 重新应答（新进程已服务）。两条都成立才报完成，超时则如实说卡在哪一步。
#
# 为何编译要限流（2026-10-25 起有了守护，2026-11-19 补上**钉核**）：
#
#   实现全在 `cpu-guard.ps1`（build 与 gates 共用）。本文件只在 [2/3] 调它。
#   下面这段保留的是**为什么不能只提优先级**的实测依据。
#
#   本机装有 **Process Lasso**，它有两处配置直接压榨 rustc（读
#   `C:\ProgramData\ProcessLasso\config\prolasso.ini` 可复核）：
#
#   ① `LowerToIdleInsteadOfBelowNormal=true` —— ProBalance 在 rustc 吃满 CPU 时把它
#      **降级到 Idle 优先级类**（日志码 0x2c）。实测采样里 rustc 有 236/435 次是 Idle。
#      在**有 CPU 竞争**时（同机 12 个 Normal 忙进程），同源码增量构建：
#        不守护 235.1s / 守护 193.3s（+21.6%）。机器空闲时两者差不多，所以这条只在
#      「机器上还有别的事」时才暴露。
#
#   ② `DefaultAffinitiesEx=rustc.exe,0,8-11` —— 把 rustc **钉在 4 个核上**
#      （实测 mask=0xF00，927/951 次采样如此）。12 逻辑核的机器上，编译从并行 4 段
#      永远只能吃到 4 核，frontend 段之后单线程亦然。实测满构建 245s。
#
#   雪上加霜的是 rustc 收尾的 ThinLTO 本来就是单线程（`-Z time-passes` 实测
#   LLVM_thinlto 50.7s / total 100.6s），进程 CPU 长时间不动，而旧脚本在 cargo
#   退出前不打印任何东西 —— 现象就是「Building 268/269 卡很久，CPU 也不转」。
#
#   因此这里做三件事：每 10s 一行心跳（含**实际占用核数**与 CPU 配额）、把官方
#   亲和性配额还原成全部核心、把优先级提到 AboveNormal。
#
# 用法（默认云端；下面这批是 `-Local` 路径的用法）：
#   pwsh ./build.ps1 -Local              # 本机完整构建（门禁 → 前端 → 后端 → 部署 .new）
#   pwsh ./build.ps1 -Local -SkipFrontend   # 跳过前端构建（前端源码未改动时用；门禁照跑）
#   pwsh ./build.ps1 -Local -NoGates     # 只诊断用：跳过门禁直接构建（**不要**用于交付）
#   pwsh ./build.ps1 -Local -NoPriorityGuard -NoAffinityFix   # 诊断用：复现被限速的原状
param(
    # 本地编译（诊断用）。**默认不走这条路径**：默认把 release 编译交给云端 GitHub Actions，
    # 本机只推送与下载，否则 12 个核会被吃满、桌面卡顿。
    [switch]$Local,
    # 云端路径：同时云端跑全套门禁（gates.yml，3 分片并行，与编译并行）。
    [switch]$WithGates,
    # 云端路径：只编译并下载，不动 dist\coder\coder.exe.new（默认会部署并等看门狗重启）。
    [switch]$NoDeploy,
    # 云端路径：不自动删除旧 run / artifact（默认保留最近 3 次）。
    [switch]$NoPrune,
    [switch]$SkipFrontend,
    # 仅供诊断/反向对照：跳过开工前的门禁。交付路径上绝不要用它 ——
    # 它绕过的正是「测试不过就不构建」这条保证。
    [switch]$NoGates,
    # 强制重跑门禁，忽略 check.ps1 刚落下的收据（收据机制见 gates.ps1 末尾）。
    [switch]$ForceGates,
    # 仅供诊断/反向对照：跳过优先级守护，用来复现「被 ProBalance 降到 Idle 后变慢」。
    [switch]$NoPriorityGuard,
    # 仅供诊断/反向对照：不还原 Process Lasso 的 rustc 亲和性配额（默认会还原成全部核心）。
    [switch]$NoAffinityFix
)

$ErrorActionPreference = 'Stop'
$Root = $PSScriptRoot
$Dist = Join-Path $Root 'dist\coder'

# ---------- 部署前置：看门狗必须在运行（2026-12-28 运行事故后加的先后顺序） ----------
# 操作者定的顺序：**先保证 hotkey.ahk 在运行，再执行 build.ps1**（云端路径在
# tools/cloud-build.ps1 里有同口径检查）。替换与重启全靠它；不在位时 .new 没人消费。
$ahk = @(Get-CimInstance Win32_Process -Filter "Name='AutoHotkey64.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $_.CommandLine -match 'hotkey\.ahk' })
if ($ahk.Count -eq 0) {
    $runCmd = (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -ErrorAction SilentlyContinue).hotkey
    throw ("看门狗（hotkey.ahk）没在运行——必须先保证它在运行再执行 build.ps1，否则 .new 没人消费、拉不起来。" +
        "恢复：按注册表 Run 键命令拉起一个实例：$runCmd；等 watchdog.log 出现「看门狗启动」后再跑。")
}

# ---------- 默认路径：云端编译（本机不跑 cargo） ----------
# 这里只做三件事：参数互斥校验 → 转调 tools/cloud-build.ps1 → 把它的退出码原样传出去。
# 重活全在 workflow 里（.github/workflows/build-windows.yml 与 gates.yml）。
if (-not $Local) {
    $localOnly = @()
    if ($SkipFrontend) { $localOnly += '-SkipFrontend' }
    if ($NoGates) { $localOnly += '-NoGates' }
    if ($ForceGates) { $localOnly += '-ForceGates' }
    if ($NoPriorityGuard) { $localOnly += '-NoPriorityGuard' }
    if ($NoAffinityFix) { $localOnly += '-NoAffinityFix' }
    if ($localOnly.Count -gt 0) {
        throw "这些开关只对本地编译有效：$($localOnly -join ' / ')——云端路径不需要它们（连同 -Local 使用）"
    }
    $cloudArgs = @{}
    if (-not $NoDeploy) { $cloudArgs['Deploy'] = $true }
    if ($WithGates) { $cloudArgs['WithGates'] = $true }
    if ($NoPrune) { $cloudArgs['NoPrune'] = $true }
    & (Join-Path $Root 'tools\cloud-build.ps1') @cloudArgs
    # 云端路径的退出码就是本脚本的退出码：cloud-build.ps1 在自己成功时显式 exit 0，
    # 所以这里不会被上一条 git/gh 命令的残留退出码污染。
    exit $LASTEXITCODE
}

# ---------- 本地路径（-Local）：以下为原有实现 ----------
# 门禁步骤表 / 判据 / 汇总的唯一实现。dot-source 不执行任何步骤。
. (Join-Path $Root 'gates.ps1')

# CPU 限流（钉核 + 降优先级）的唯一实现。gates.ps1 也 dot-source 它——
# 门禁里的 cargo test/clippy 与这里的 release 编译是同一类满载负载。
. (Join-Path $Root 'cpu-guard.ps1')

# 本次构建的 CPU 预算（默认 67% = 12 核里留 4 核给桌面）。
# 想临时放开：`$env:CODER_CPU_PERCENT=100; pwsh ./build.ps1`
$CpuBudget = Get-CpuBudget
$script:CpuMaskForBuild = $CpuBudget.Mask

# ---------- 构建器：心跳 + 优先级守护 ----------
# 只提自己的子孙进程，不去动同机别的构建。
#
# 坑 1（必须这样写）：`cargo` 在 PATH 上是 **rustup shim**
#   C:\Users\<u>\.cargo\bin\cargo.exe → 真正干活的是
#   C:\Users\<u>\.rustup\toolchains\<tc>\bin\cargo.exe → rustc → gcc/ld
# 所以「按名字筛 rustc 再比对父进程」会漏掉整条链（中间隔着 cargo），
# 守护会静默失效而 rustc 一直留在 Idle。这里改成**整棵树向下遍历**，不预设进程名。
#
# 坑 2（性能）：`Get-CimInstance Win32_Process` 全量一次约 **100ms**，500ms 轮询一次
# 就是把 20% 的时间花在枚举进程上。`Get-Process` 只要 **3ms**，且 PowerShell 7 的
# Process 对象自带 `.Parent`，足以还原父链。
function Invoke-CargoBuild {
    param(
        [string[]]$CargoArgs = @('build', '--release', '--workspace'),
        [int]$HeartbeatSeconds = 10
    )
    # 所有守护逻辑（亲和性 + 优先级 + 心跳 + 输出回放）都在 cpu-guard.ps1 里，
    # 门禁与构建共用同一份实现。这里只保留「cargo 专用」的那点差异。
    #
    # 历史：本函数曾自己实现一遍 200 行的守护（`Get-ChildProcessIds` + 每轮重提优先级 +
    # CPU 增量算并行度）。2026-11-19 把它下沉成 `Invoke-CpuLimited`，原因很简单——
    # 门禁里的 cargo test/clippy 同样满载，而那份实现只有 cargo build 走得到。
    # 现在两处共用一条路径，且**钉核**是新增的硬上限（原实现只提优先级，12 核照样全占）。
    $mask = if ($NoAffinityFix) { [int64]-1 } else { $script:CpuMaskForBuild }
    return Invoke-CpuLimited -FilePath 'cargo' -Arguments $CargoArgs `
        -WorkingDirectory $Root -Mask $mask -HeartbeatSeconds $HeartbeatSeconds `
        -NoGuard:$NoPriorityGuard
}

Write-Host "==> coder 构建脚本" -ForegroundColor Cyan

# ---------- 0. 环境检查 ----------
foreach ($tool in 'cargo', 'node', 'npm') {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        Write-Error "缺少工具链: $tool （请先安装并加入 PATH）"
    }
}

# ---------- 0.5 门禁（测试不过就不构建） ----------
#
# 与 `check.ps1` 共用同一份步骤表（`gates.ps1`）—— 这是「减少无用重复劳动」的落点：
#   · 原先本脚本的 `npm test` 与 check.ps1 的 `npm test` 是同一步跑两遍；
#   · 而本脚本又漏掉 fmt/clippy/cargo test，两条链路覆盖的步骤不同。
# 唯一排除的是「前端构建（vite）」：本脚本紧接着自己会跑它（[1/3]），
# 在门禁里再跑一次只是把同一份产物构建两遍。
if (-not $NoGates) {
    Write-Host ''
    Write-Host '==> [0/3] 门禁（测试不过就不构建）' -ForegroundColor Cyan
    # 本脚本需要的步骤集合（排除 vite：紧接着 [1/3] 自己会跑）。
    $requiredGates = @(Select-GateSteps -ExcludeName @('前端构建（vite）') | ForEach-Object { $_.Name })

    # 先看收据：`check.ps1; build.ps1` 是标准自迭代命令，两边跑同一份步骤表，
    # 不认收据就等于每轮把同一批门禁跑两遍（实测 ~90s×2）。
    # 收据的采纳条件由 gates.ps1 的 Test-GateReceipt 判定（指纹 + 覆盖 + 时效），
    # 这里只负责把"为什么采纳/为什么重跑"如实打出来 —— 静默跳过是最危险的形态。
    $reused = $false
    if (-not $ForceGates) {
        $judge = Test-GateReceipt -Required $requiredGates
        if ($judge.Ok) {
            $at = ([datetime]$judge.Receipt.at).ToString('HH:mm:ss')
            Write-Host ("    复用 check.ps1 的门禁收据：{0} 通过 {1} 项，指纹 {2} 未变 → 跳过重跑（-ForceGates 可强制重跑）" -f `
                $at, @($judge.Receipt.covered).Count, $judge.Receipt.fingerprint) -ForegroundColor Green
            $reused = $true
        } else {
            Write-Host ("    收据不可用：{0} → 正常重跑门禁" -f $judge.Reason) -ForegroundColor DarkGray
        }
    } else {
        Write-Host '    -ForceGates：忽略收据，强制重跑门禁' -ForegroundColor DarkGray
    }

    if (-not $reused) {
        $gateResults = Invoke-Gates -ExcludeName @('前端构建（vite）')
        $gateFailures = Get-GateFailureCount $gateResults
        if ($gateFailures -gt 0) {
            Write-Host ''
            Write-Host "构建已中止：门禁失败 $gateFailures 项（见上表）。修好后再跑本脚本。" -ForegroundColor Red
            Write-Host '  仅诊断时可加 -NoGates 绕过——**不要**用它交付。' -ForegroundColor Yellow
            exit 1
        }
        # 全绿就落收据：紧接着再跑一次 build.ps1（或改完只是重编）不必再跑一遍门禁。
        [void](Save-GateReceipt -Results $gateResults)
    }
    Write-Host '    门禁全绿，开始构建' -ForegroundColor Green
} else {
    Write-Host '==> [0/3] 跳过门禁（-NoGates：仅供诊断，交付路径不要用）' -ForegroundColor Yellow
}

# ---------- 1. 前端构建（产物入库，可跳过） ----------
if (-not $SkipFrontend) {
    Write-Host "==> [1/3] 构建前端 (vite)" -ForegroundColor Cyan
    Push-Location (Join-Path $Root 'frontend')
    try {
        if (-not (Test-Path 'node_modules')) {
            npm install --no-fund --no-audit
            if ($LASTEXITCODE -ne 0) { Write-Error 'npm install 失败' }
        }
        # `npm test` 已在 [0/3] 门禁里跑过（且失败会中止），这里只产出 vite 产物。
        npm run build
        if ($LASTEXITCODE -ne 0) { Write-Error 'npm run build 失败' }
    } finally {
        Pop-Location
    }
} else {
    $EmbeddedIndex = Join-Path $Root 'frontend\dist\index.html'
    if (-not (Test-Path $EmbeddedIndex)) {
        Write-Error "-SkipFrontend 需要已有前端产物: $EmbeddedIndex（请先运行一次不带 -SkipFrontend 的构建）"
    }
    # 产物里的 build id 必须与当前 HEAD 同一份，否则页头会**恒亮**「新版本已部署 · 刷新」。
    #
    # 为什么这条必须守（2026-10-31 实测踩到）：`__BUILD__` 是 vite 在**构建期**跑
    # `git rev-parse` 算出来的常量，而 `-SkipFrontend` 复用上一次的 dist。只要中间
    # 有过新提交，dist 里的 id 就落后于 HEAD；而后端 `frontend_build` 由 `build.rs`
    # 在**编译期**重算（它是当前 HEAD）——两侧不相等，`sameBuild` 判不一致，横幅出现。
    # 更坏的是它**不会自己消失**：刷多少次都一样，因为 dist 里那份 id 就是旧的。
    # 实测读数：dist = `1f02cc6+dirty`、后端 = `c93eef9`。
    #
    # 判据只比提交号（丢掉 `+dirty`，与 `state/connection.ts::comparableBuild` 同口径）：
    # dirty 说的是「构建时还有未提交改动」，它天然在两侧取样于不同时刻。
    $headSha = (& git -C $Root rev-parse --short HEAD 2>$null | Out-String).Trim()
    $distId = $null
    $jsFile = Get-ChildItem (Join-Path $Root 'frontend\dist\assets') -Filter 'index-*.js' -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($jsFile) {
        $m = [regex]::Match((Get-Content $jsFile.FullName -Raw), "\b$([regex]::Escape($headSha))(\+dirty)?\b")
        if ($m.Success) { $distId = $headSha }
    }
    if ($headSha -and -not $distId) {
        Write-Host ''
        Write-Host "  ✗ 前端产物的 build id 不是当前 HEAD（$headSha）" -ForegroundColor Red
        Write-Host '    这类漂移的症状是页头**恒亮**「新版本已部署 · 刷新」，刷新也不会消失：' -ForegroundColor Yellow
        Write-Host '    dist 里那份 __BUILD__ 是构建期常量，它不会跟着 HEAD 走。' -ForegroundColor Yellow
        Write-Error "请去掉 -SkipFrontend 重跑（它会重建 dist），或先回退到与 dist 一致的提交。"
    }
    Write-Host "==> [1/3] 跳过前端构建 (-SkipFrontend)，使用现有产物（build id = $distId，与 HEAD 一致）" -ForegroundColor DarkGray
}

# ---------- 2. 后端 release 构建 ----------
$guardNote = if ($NoPriorityGuard) { '（-NoPriorityGuard：不守护优先级）' } else { '' }
$budgetNote = if ($NoAffinityFix) { '（-NoAffinityFix：不限制核数）' }
    elseif ($NoPriorityGuard) { '（-NoPriorityGuard：不降优先级）' }
    else { "，CPU 上限 $($CpuBudget.Cores)/$($CpuBudget.Total) 核（留 $($CpuBudget.Total - $CpuBudget.Cores) 核给桌面）" }
Write-Host "==> [2/3] cargo build --release$budgetNote" -ForegroundColor Cyan
Push-Location $Root
try {
    $code = Invoke-CargoBuild -CargoArgs @('build', '--release', '--workspace')
    if ($code -ne 0) { Write-Error "cargo build 失败（exit=$code）" }
} finally {
    Pop-Location
}

# ---------- 2.5 真实端到端（新产物 + llm-mock-server）----------
# 为什么放在部署**之前**：这里验的是刚落盘的这个产物。等看门狗替换完再验，
# 验到的可能是另一个二进制（看门狗没消费时 `dist` 里还是旧的），而「验错对象」
# 是比「没验」更糟的假绿。
#
# 为什么不在 check.ps1 里：它需要 `target/release/coder.exe`，而 check.ps1 在
# **编译之前**跑（它只做静态检查与 debug 测试）。放到这里才拿得到新产物。
#
# 没有 mock 二进制时**跳过并告警**（不是失败）：那是「环境没准备好」，与代码坏了
# 是两件事。设置 `CODER_E2E_MOCK` 可指向别处的 mock。
$E2E = Join-Path $Root 'tools\e2e\coder-e2e.mjs'
$MockExe = if ($env:CODER_E2E_MOCK) { $env:CODER_E2E_MOCK } else {
    Join-Path $Root 'tools\llm-mock\llm-mock-server.exe'
}
if ((Test-Path $E2E) -and (Test-Path $MockExe)) {
    Write-Host "==> [2.5/3] 真实端到端（新产物 + mock LLM）" -ForegroundColor Cyan
    & node $E2E
    if ($LASTEXITCODE -ne 0) { Write-Error "真实端到端失败（exit=$LASTEXITCODE）" }
} else {
    Write-Host ("    跳过真实端到端：{0}" -f $(if (-not (Test-Path $E2E)) { "缺 $E2E" } else { "缺 mock（$MockExe），用 CODER_E2E_MOCK 指定" })) -ForegroundColor Yellow
}

# ---------- 3. 部署到 dist\coder\coder.exe.new ----------
Write-Host "==> [3/3] 部署到 $Dist\coder.exe.new" -ForegroundColor Cyan

$built = Join-Path $Root 'target\release\coder.exe'
if (-not (Test-Path $built)) { Write-Error "构建产物不存在: $built" }
New-Item -ItemType Directory -Force -Path $Dist | Out-Null
Copy-Item $built (Join-Path $Dist 'coder.exe.new') -Force

$info = Get-Item $built
Write-Host ("    产物 {0:N1} MB，时间 {1:yyyy-MM-dd HH:mm:ss}" -f ($info.Length / 1MB), $info.LastWriteTime) -ForegroundColor DarkGray

# 数据目录已迁移到全局：%APPDATA%\coder（data.db / mcp.json / skills / roles）
Write-Host "    数据目录: %APPDATA%\coder （全局，随用户漫游）" -ForegroundColor Green

# ---------- 4. 验证看门狗替换并重启（双判据，不再是固定 sleep） ----------
$NewFile = Join-Path $Dist 'coder.exe.new'
$HealthUrl = "http://127.0.0.1:$($env:CODER_PORT ?? '7610')/api/health"

# 验证时间线落盘：重启会杀掉本脚本的父进程（coder），调用方拿不到 stdout，
# 落到 .tmp 的日志是重启后唯一能回看「替换花了多久、新进程多久起服务」的取证。
$VerifyLog = Join-Path $Root '.tmp\build-verify.log'
New-Item -ItemType Directory -Force -Path (Join-Path $Root '.tmp') | Out-Null
$Log = { param($msg) Add-Content -Path $VerifyLog -Value ("{0:yyyy-MM-dd HH:mm:ss.fff} {1}" -f (Get-Date), $msg) }
& $Log "build.ps1 验证开始：等待看门狗消费 $NewFile"

# ① 等 `.new` 被消费：看门狗每 500ms 轮询一次，正常 2~4s 内拿走。
#    60s 还没动 = 看门狗大概率不在位，如实报告而不是假装完成。
Write-Host "==> 等待看门狗消费 coder.exe.new…" -ForegroundColor Cyan
$waitStart = Get-Date
$consumed = $false
while (((Get-Date) - $waitStart).TotalSeconds -lt 60) {
    if (-not (Test-Path $NewFile)) { $consumed = $true; break }
    Start-Sleep -Milliseconds 300
}
if (-not $consumed) {
    & $Log "FAIL：.new 60s 未被消费（看门狗可能不在位）"
    # 看门狗探活（2026-12-28 运行事故后加，与 cloud-build.ps1 同口径）：报出 AHK 进程
    # 读数与恢复命令，不让操作者事后猜「流程为什么中断」。
    $ahk = @(Get-CimInstance Win32_Process -Filter "Name='AutoHotkey64.exe'" -ErrorAction SilentlyContinue)
    if ($ahk.Count -eq 0) {
        Write-Warning "coder.exe.new 60 秒后仍在，且 AutoHotkey64.exe 进程不存在：看门狗没在运行。产物已就位；按注册表 Run 键的命令重启 hotkey.ahk 后会自动接管；本次部署尚未生效。"
    } else {
        Write-Warning ("coder.exe.new 60 秒后仍在，但 AutoHotkey64.exe 在运行（PID {0}）：hotkey.ahk 的文件监视可能没触发。重启该 AHK 实例（先停旧 PID 再拉起**一个**）可重新挂监视；本次部署尚未生效。" -f (($ahk | ForEach-Object ProcessId) -join ','))
    }
    exit 0
}
& $Log (".new 已被消费（+{0:N1}s）" -f ((Get-Date) - $waitStart).TotalSeconds)
Write-Host ("    .new 已被消费（{0:N1}s）" -f ((Get-Date) - $waitStart).TotalSeconds) -ForegroundColor DarkGray

# ② 等 /api/health 重新应答：新进程已服务才算部署生效。
#    旧进程被杀到新进程起监听之间有一个短窗口，探测失败属预期，继续轮询即可。
Write-Host "==> 等待新进程服务 /api/health…" -ForegroundColor Cyan
$healthy = $false
while (((Get-Date) - $waitStart).TotalSeconds -lt 120) {
    try {
        $r = Invoke-RestMethod -Uri $HealthUrl -Method GET -TimeoutSec 3 -ErrorAction Stop
        if ($r.status) { $healthy = $true; break }
    } catch { Start-Sleep -Milliseconds 500 }
}
if (-not $healthy) {
    & $Log "FAIL：.new 已消费但 /api/health 120s 未应答"
    Write-Warning "产物已被消费但 /api/health 120 秒内未应答：新进程可能启动失败（看日志 %APPDATA%\coder\logs\coder.log）。"
    exit 1
}
& $Log ("部署生效：/api/health 已应答（全程 {0:N1}s）" -f ((Get-Date) - $waitStart).TotalSeconds)

Write-Host ""
Write-Host "构建完成 ✔（部署已生效：产物被消费且新进程已服务）" -ForegroundColor Green
Write-Host "  访问: $HealthUrl"
Get-ChildItem $Dist -Recurse -File | ForEach-Object {
    Write-Host ("  {0,-40} {1,8:N1} MB" -f $_.FullName.Substring($Dist.Length + 1), ($_.Length / 1MB))
}

# ---------- 5. 收尾：提示可回收的构建缓存（不自动删） ----------
#
# 为什么放在最后且做成「只提示」：`incremental = true` 之后，
# `target/*/incremental/` 下每个（crate × profile × 编译参数组合）留一个会话目录，
# **cargo 自己从不回收**（实测 3 天积累到 4.34 GB）。回收工具存在但没人记得跑，
# 等于没有——所以在构建成功这个「人一定会看到输出」的时刻提示一下。
#
# 三条约束，都是有意为之：
#   ① **绝不自动删**：构建刚成功就删缓存，下次改一行就变全量重编（实测 16s → 58s）；
#   ② **失败不能影响构建结果**：这是收尾提示，不是构建步骤。用 try/catch 包住，
#      即使脚本本身坏了也不得让一次成功的部署变成失败；
#   ③ 只在**真有可回收量**时输出一行（`-Quiet`），否则完全沉默，不污染构建输出。
$PruneScript = Join-Path $Root 'tools\prune-target.ps1'
if (Test-Path $PruneScript) {
    # 失败隔离开关（实测踩到，不能写成 try/catch）：`& pwsh -File xxx` 是**子进程**，
    # 它内部 throw 产生的异常**不会**被调用方的 try/catch 捕到（那是跨进程边界，
    # 不是 PowerShell 异常）——实测 catch 分支根本走不到。
    # 真正的失败信号是 `$LASTEXITCODE`，必须显式判它。
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    & pwsh -NoProfile -File $PruneScript -Quiet
    $pruneCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($pruneCode -ne 0) {
        # 回收提示失败不影响部署结果，但要说出来（否则「为什么从来没提示过」无法归因）
        Write-Host "  （构建缓存回收提示未能执行：exit=$pruneCode）" -ForegroundColor DarkYellow
    }
}
