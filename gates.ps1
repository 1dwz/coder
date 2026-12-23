# gates.ps1 — 门禁步骤表的**唯一实现**。
#
# 为什么要有这个文件：`check.ps1`（验证）与 `build.ps1`（构建 + 部署）都要跑同一套门禁。
# 早先 build.ps1 自己写了一份「npm test → npm run build」，于是：
#   ① 同一件事有两处实现，加一条门禁要改两个文件，漏一个就静默失守；
#   ② 两条链路覆盖的步骤不同（build 不做 fmt/clippy/cargo test），
#      「build.ps1 过了」被误当成「门禁全绿」；
#   ③ 执行 `check.ps1; build.ps1` 时 `npm test` 与 `npm run build` 各跑两遍 —— 纯浪费。
#
# 现在两边都 dot-source 本文件：步骤表、判据、汇总只有一份。
# 本文件**不执行任何步骤**，只定义函数与表（被 dot-source 时不应有副作用）。

$GateRoot = $PSScriptRoot

# CPU 限流的唯一实现（build.ps1 与 check.ps1 共用）。dot-source 不做任何事，只定义函数。
# 门禁里的 cargo test / clippy / rustc 与 build.ps1 的 release 编译是同一类满载负载，
# 只限一半等于没限——那正是「跑 check.ps1 时电脑也不能用」的成因。
. (Join-Path $GateRoot 'cpu-guard.ps1')

# 本次门禁允许的核掩码（一次算好，所有步骤共用同一份预算）。
# 想临时放开：`$env:CODER_CPU_PERCENT=100; pwsh ./check.ps1`
$script:GateCpuBudget = Get-CpuBudget
$script:GateCpuMask = $script:GateCpuBudget.Mask

# 步骤表：Name 给人看，Cmd/Args 是真正执行的命令，Dir 是执行目录（相对仓库根）。
$GateSteps = @(
    @{ Name = 'rustfmt（全仓格式）';     Cmd = 'cargo'; Args = @('fmt', '--all', '--', '--check'); Dir = '';
       Globs = @('crates/**', 'Cargo.toml', 'Cargo.lock'); Weight = 8 }
    @{ Name = 'clippy（零告警）';        Cmd = 'cargo'; Args = @('clippy', '--workspace', '--all-targets', '--', '-D', 'warnings'); Dir = '';
       Globs = @('crates/**', 'Cargo.toml', 'Cargo.lock'); Weight = 150 }
    # 测试住在 lib（70 个 `#[cfg(test)] mod tests`）。用 `--bins` 会跑 **0 个用例**而退出码是 0
    # ——那正是本仓记过的「门禁说有成百上千用例、实际一个都没执行」形态，所以同时钉一条用例数下限。
    @{ Name = 'Rust 测试（app lib）';   Cmd = 'cargo'; Args = @('test', '-p', 'app', '--lib'); Dir = ''; MinTests = 950;
       Globs = @('crates/**', 'Cargo.toml', 'Cargo.lock'); Weight = 470 }
    # `mdtable` 是根 workspace 的成员，但 `-p app --lib` 覆盖不到它的用例（单测 + 真跑二进制的集成用例）。
    # 不单列这一行，那 100 项用例就只存在于「有人手动 cd 进去跑」的世界里。
    @{ Name = 'Rust 测试（mdtable 工具）'; Cmd = 'cargo'; Args = @('test', '-p', 'mdtable'); Dir = '';
       Globs = @('crates/**', 'Cargo.toml', 'Cargo.lock'); Weight = 25 }
    # **类型检查必须进门禁**（2026-10-31 实测）：`vite build` 只做转译、**不做类型检查**，
    # 因此「用了没导入的标识符」能一路构建成功并部署上线（实测：`tsc --noEmit` 报
    # TS2304，而 `npm run build` 退出码 0、dist 正常产出）。原判据是旧树那四道 JS 静态
    # 检查的替代品，但那四道已随旧树删除，这条却一直没被补上——中间这段时间
    # 「tsc 覆盖一切」只是文档里的一句话，没有任何门禁在执行它。
    @{ Name = '前端类型检查（tsc）';     Cmd = 'npm';   Args = @('run', 'typecheck'); Dir = 'frontend';
       Globs = @('frontend/**'); Weight = 20 }
    # 前端门禁除了 `frontend/**`，还读后端 DTO / 路由表（`contract.test.mjs` 的 16 张表 / 11 个后端文件、
    # `routes.test.mjs` 的 `api/routes/table.rs`、`finish-blocks.test.mjs` 的 `engine/finish.rs`），
    # 所以 `crates/app/src/**` 也必须触发。
    # 旧树那批读 `.coder/memory` / `docs/` / `AGENTS.md` 的门禁（`refIntegrity` / `instructionDedup` /
    # `architectureDoc`）已随 2026-12 重写删除；文档改动不再触发（靠人工审）。
    @{ Name = '前端契约测试 + 静态检查'; Cmd = 'npm';   Args = @('test'); Dir = 'frontend';
       Globs = @('frontend/**', 'crates/app/src/**'); Weight = 130 }
    # 前端端到端（旧树的「重启窗口 → 失联横幅 → 自动收起」）**已随 2026-12 整份重写删除**：
    # `npm run test:e2e` / `gates/e2e-smoke.mjs` 不存在了，留着这一行只会让 `check.ps1` 永久红
    # （而一条永久红的门禁会训练出「整张表都不看」的习惯）。当前的失联提示是顶栏那个
    # conn 徽标（`App.tsx`），它没有自动化用例；真实二进制链路由 `tools/e2e/coder-e2e.mjs`
    # （`verify-all.ps1` 的 e2e 项）覆盖。要补回横幅用例，就在这里加一条**真能跑**的步骤。
    @{ Name = '前端构建（vite）';        Cmd = 'npm';   Args = @('run', 'build'); Dir = 'frontend';
       Globs = @('frontend/**'); Weight = 25 }
    # 供应链漏洞扫描。为什么它必须进门禁：一次性升级只能修好**当下**的漏洞，而
    # `Cargo.lock` 每次 `cargo update` / 加新依赖都会重新引入。实测代价是这条门禁
    # 从「9 条 RUSTSEC 漏洞」降到 0 —— 而这些漏洞**没有任何一条**会让 clippy 或
    # cargo test 变红，所以只靠那三道门禁永远发现不了。
    #
    # 判据分工（与 -E2E 同一原则，见下面 $GateNeedsGateway 注释）：
    #   · 扫到漏洞        -> 失败（真缺陷，必须修）
    #   · cargo-audit 未装 -> 跳过并告警（环境没准备好，不是代码坏了；把它算成失败会
    #                        训练出「这条门禁偶尔红，忽略它」的习惯）
    #   · 离线 / 索引拉不到 -> 跳过并告警（同上；-SkipAudit 可显式关掉）
    @{ Name = '供应链漏洞（cargo audit）'; Cmd = 'cargo'; Args = @('audit'); Dir = ''; Audit = $true;
       Globs = @('Cargo.toml', 'Cargo.lock', 'crates/**'); Weight = 60 }
    # 上面那条的分流判据本身也是代码，也会漂移。`tools/audit-branch-check.ps1` 用
    # 七条真实输出（含事故原样）逐档验证五分支，其中一条专防「真漏洞被 Fetching
    # 字样劫走成 SKIP」这个漏报方向——实测把判据顺序写反时恰好只有它变红；
    # 另一条专防「stderr 未收集的残缺日志被网络判据说成 SKIP」。
    @{ Name = '供应链分流判据（七条）'; Cmd = 'pwsh'; Args = @('tools/audit-branch-check.ps1'); Dir = ''; Side = 'backend';
       Globs = @('tools/**', 'crates/**', 'Cargo.toml', 'Cargo.lock'); Weight = 3 }
    # 前端依赖的已知漏洞（与 `cargo audit` 对等）。2026-11-15 实测：`happy-dom` 带着一个
    # high 漏洞躺了很久，而任何测试都不会因此变红——后端有 audit、前端一直没有。
    #
    # 实现是 `frontend/gates/audit.mjs`（入口 `npm run test:audit`）：
    #   · 扫到 high/critical（且不在豁免表里）-> exit 1，失败；
    #   · 拿不到报告（离线 / 镜像不实现 audit 端点）-> 打印 `SKIP:` 并 exit 0，
    #     本表见到 `SKIP:` 就记 ⊘ skip（见下面「脚本自报 SKIP」那段），不冒充 ✓；
    #   · 允许显式登记「上游无修复版本」的 GHSA（按 **advisory id** 而不是包名豁免）。
    # **它需要网络**（官方 registry 的 audit 端点；本机默认镜像不实现该端点），同
    # `cargo audit` 一样可用 `-SkipAudit` 显式关掉。
    #
    # **只能跑这一个门禁，不能用 `test:online`**（2026-11-16 实测缺陷）：`test:online`
    # 带 `GATES_ONLINE=1` 跑的是**全部 37 个门禁**，而 `check.ps1` 里「前端契约测试」
    # 已经跑过一遍。后果两条，都是实测到的：
    #   ① 整份前端门禁重复跑，这一步耗时 10.9～18.2s（单跑 npmAudit 只要 ~2s）；
    #   ② **归因错位**：任一本不相干的门禁红了（实测是 `refIntegrity`），红会挂在
    #      「供应链漏洞（npm audit）」名下——报告会写「audit 失败」，而 audit 其实 SKIP/通过。
    #      这与本表开头「环境没准备好和代码坏了必须分开判」的原则直接冲突。
    @{ Name = '供应链漏洞（npm audit）'; Cmd = 'npm'; Args = @('run', 'test:audit'); Dir = 'frontend';
       Globs = @('frontend/package.json', 'frontend/package-lock.json'); Weight = 15 }
)

# 依赖外部服务的用例默认不进门禁：网关离线时它们必红，而「环境没准备好」和「代码坏了」
# 混在同一个退出码里，会让人干脆跳过整个门禁。显式 -E2E 才追加。
$GateNeedsGateway = @(
    @{ Name = '端到端（真实网关）'; Cmd = 'cargo'; Args = @('test', '-p', 'app', '--lib', '--', '--ignored'); Dir = '';
       Globs = @('crates/**', 'Cargo.toml', 'Cargo.lock'); Weight = 120 }
)

# 「跳过」的哨兵值：与「通过（0）」和「失败（>0 / -1 异常）」都区分开。
# 用负数是为了不与真实进程退出码相撞；-1 已被 catch 分支占用，故取 -2。
$SkipCode = -2

# ---------------------------------------------------------------------------
# 改动面裁剪与分片（`-Changed` / `-Shard`）
# ---------------------------------------------------------------------------
#
# 为什么要有：全量门禁是一条**固定顺序的**步骤表（fmt → clippy → cargo test → tsc →
# npm test → e2e → build → audit）。改一行 CSS 也要跑 clippy 与全量 Rust 测试，
# 于是「边写边验」这一步的成本高到没人愿意跑，而没人跑的门禁等于不存在。
#
# 判据只从**步骤表里已有的字段**来（每个步骤的 `Globs`），不另立一张「改动 → 步骤」表：
# 两处映射一定会漂移，而漂移的症状是「改了 A 却漏跑了该跑的那一步」——静默假绿。
#
# 三条安全阀（缺一条这个功能就会变成假绿的制造机）：
#   ① **没有 `Globs` 的步骤永远跑**（不知道它读什么，就别裁）；
#   ② 任一改动文件**不命中任何步骤** → 退回**全量**并点名那些文件（宁可多跑几十秒，
#      也不猜「这个文件应该没人读」）；
#   ③ 工作区没有改动 → `-Changed` 什么也不跑，并如实说出来（不是「全绿」）。

<#
.SYNOPSIS
    把一个 glob（`**` 跨目录、`*` 单层、`?` 单字符）转成正则。
.DESCRIPTION
    逐字符构造而不是「先 Escape 再替换」：Escape 之后 `**` 会变成 `\*\*`，
    再用正则去替换它需要三层转义，写错一处就变成「永远不匹配」——
    而那种错误的症状是「-Changed 永远判成没有步骤要跑」，不报错。
#>
function Convert-GateGlobToRegex {
    param([string]$Glob)
    $g = $Glob -replace '\\', '/'
    $sb = [System.Text.StringBuilder]::new()
    $i = 0
    while ($i -lt $g.Length) {
        $c = $g[$i]
        if ($c -eq '*') {
            if ($i + 1 -lt $g.Length -and $g[$i + 1] -eq '*') {
                [void]$sb.Append('.*')
                $i += 2
                continue
            }
            [void]$sb.Append('[^/]*')
            $i += 1
            continue
        }
        if ($c -eq '?') {
            [void]$sb.Append('[^/]')
            $i += 1
            continue
        }
        [void]$sb.Append([regex]::Escape([string]$c))
        $i += 1
    }
    return '^' + $sb.ToString() + '$'
}

<#
.SYNOPSIS
    改动文件是否命中某条 glob（路径与 glob 都先归一成正斜杠）。
#>
function Test-GateGlob {
    param([string]$Path, [string]$Glob)
    $p = ($Path -replace '\\', '/')
    return [regex]::IsMatch($p, (Convert-GateGlobToRegex $Glob))
}

<#
.SYNOPSIS
    本轮**未提交**的改动清单（相对仓库根、正斜杠、去重）。
.DESCRIPTION
    判据是 git 自己的两个视图，不是 `git status` 的文本解析（后者带状态前缀与重命名箭头，
    正则迟早会啃到文件名里的空格）：
      · `git diff --name-only $Base`      已跟踪文件的改动（暂存 + 未暂存，相对 $Base）
      · `git ls-files --others --exclude-standard`  未跟踪的新文件（新建 = 改动）

    `-Base` 给基线 ref（默认 `HEAD`）。CI 里传 `origin/main` 之类，本地自迭代用默认值即可。
    拿不到 git（不在仓库里 / 未安装）时返回空清单——**但调用方要据此退回全量**，
    见 `Get-GatePlan` 的「没有改动」分支与 `-Changed` 的行为说明。
#>
function Get-ChangedPaths {
    param([string]$Base = 'HEAD', [string]$Root = $GateRoot)

    $paths = [System.Collections.Generic.List[string]]::new()
    $lines = @()
    Push-Location $Root
    try {
        $lines = @(& git diff --name-only --diff-filter=ACMR $Base 2>$null) +
                 @(& git ls-files --others --exclude-standard 2>$null)
    } catch {
        $lines = @()
    } finally {
        Pop-Location
    }
    foreach ($line in $lines) {
        if ($null -eq $line) { continue }
        $p = (([string]$line) -replace '\\', '/').Trim()
        if ($p -and -not $paths.Contains($p)) { $paths.Add($p) }
    }
    # **不加逗号**（不写成 `return , $x`）：函数返回数组时 PowerShell 本来就会展开，
    # 再套一层会在调用方的 `@(...)` 里变成「一个元素，元素是数组」——症状是
    # 「所有路径被当成一个路径」，然后它必然不命中任何 glob，于是**每次都退回全量**。
    # 空数组同理：调用方用 `@()` 包，`$null` 会被包成一个 `$null` 元素，由 `Get-GatePlan`
    # 入口处的 `Where-Object { $_ }` 滤掉。
    return $paths.ToArray()
}

<#
.SYNOPSIS
    按改动清单算出本轮该跑哪些步骤（唯一实现，`-Changed` 与 `-Plan` 共用）。
.DESCRIPTION
    返回 `{ Steps, Reason, Changed, Unmatched }`：
      · 没有改动      → 不跑任何步骤，Reason 说明「这不是全绿」；
      · 有文件不命中   → Steps = 全部，Reason 点名那些文件（安全阀 ②）；
      · 其余          → Steps = 命中的步骤 + 没有 Globs 的步骤。
#>
function Get-GatePlan {
    param(
        [string[]]$ChangedPaths = @(),
        $Steps = @()
    )

    $ChangedPaths = @($ChangedPaths | Where-Object { $_ })

    if (@($ChangedPaths).Count -eq 0) {
        return [pscustomobject]@{
            Steps     = @()
            Reason    = '工作区没有未提交改动：-Changed 不跑任何步骤（这不等于门禁全绿）'
            Changed   = 0
            Unmatched = @()
        }
    }

    $always = @($Steps | Where-Object { -not $_.Globs })
    $hit = [ordered]@{}
    $unmatched = @()
    foreach ($p in $ChangedPaths) {
        $matched = @()
        foreach ($s in $Steps) {
            if (-not $s.Globs) { continue }
            foreach ($g in $s.Globs) {
                if (Test-GateGlob -Path $p -Glob $g) { $matched += $s; break }
            }
        }
        if ($matched.Count -eq 0) {
            $unmatched += $p
        } else {
            foreach ($m in $matched) { $hit[$m.Name] = $m }
        }
    }

    if ($unmatched.Count -gt 0) {
        return [pscustomobject]@{
            Steps     = @($Steps)
            Reason    = ("有 $($unmatched.Count) 个改动文件不在任何步骤的读取面里（$($unmatched -join '、')）：退回全量")
            Changed   = @($ChangedPaths).Count
            Unmatched = $unmatched
        }
    }

    $selected = @()
    foreach ($s in $always) { $selected += $s }
    foreach ($name in $hit.Keys) {
        if (-not (@($selected) | Where-Object { $_.Name -eq $name })) { $selected += $hit[$name] }
    }
    # 顺序按步骤表的原顺序（表里已按「先快后慢」排过），不按命中顺序：
    # 顺序影响的是「先看到哪个失败」，与命中先后无关。
    $ordered = @($Steps | Where-Object { $n = $_.Name; @($selected | Where-Object { $_.Name -eq $n }) })
    return [pscustomobject]@{
        Steps     = $ordered
        Reason    = ("按改动面裁剪：$($ChangedPaths.Count) 个改动文件 → 命中 $($ordered.Count)/$(@($Steps).Count) 项")
        Changed   = @($ChangedPaths).Count
        Unmatched = @()
    }
}

<#
.SYNOPSIS
    把选中的步骤按 `N/M` 切出第 N 片（1 起）。
.DESCRIPTION
    按**估算耗时（`Weight`）贪心均衡**（LPT：长的先排，每次放进当前最轻的片）。

    为什么不用下标轮转（旧实现 `index % M`）：它隐含「慢步骤在表里散开」这个假设，
    而真实耗时差可达 100 倍（rustfmt 8s vs `cargo test -p app --lib` 470s）。
    云端实测 3 片时轮转的结果是：片3 独得 `app test` + `npm test` + `cargo audit`
    共 598s，片1/2 只有 200~300s——墙钟取决于最重那片，并行等于没并行。

    权重是**相对秒数**（依据 2026-12 GitHub runner 实测 + 本机读数），只用于分片平衡，
    不参与任何判据；新增步骤没写 `Weight` 就按 1 算（宁可分得不均，也不要分崩）。

    不变量（仍必须成立）：**N 片合起来 = 全量**，每步只出现一次；执行顺序在片内按
    步骤表原顺序（不按权重序，保持可读与依赖关系）。
    分片只切「执行」，不改变「该不该跑」——所以它在 `Select-GateSteps` 里是最后一步。
#>
function Split-GateShard {
    param($Steps, [string]$Shard)

    if ($Shard -notmatch '^(\d+)/(\d+)$') {
        throw "Split-GateShard: -Shard 必须是 'N/M'（如 1/3、2/3），收到 '$Shard'"
    }
    $n = [int]$Matches[1]
    $m = [int]$Matches[2]
    if ($m -lt 1) { throw "Split-GateShard: 分片总数必须 ≥1，收到 $m" }
    if ($n -lt 1 -or $n -gt $m) { throw "Split-GateShard: 片号必须在 1..$m 之间，收到 $n" }

    $list = @($Steps)
    $loads = @(0) * $m
    $assign = @()
    for ($k = 0; $k -lt $m; $k++) { $assign += , @() }

    # 权重降序（同权重保持表内顺序，保证结果确定：同一份输入每次得到同一份分片）。
    $order = @()
    for ($i = 0; $i -lt $list.Count; $i++) {
        $w = if ($list[$i].ContainsKey('Weight')) { [int]$list[$i].Weight } else { 1 }
        $order += [pscustomobject]@{ Index = $i; Weight = $w }
    }
    $sorted = $order | Sort-Object -Property @{ Expression = 'Weight'; Descending = $true },
                                              @{ Expression = 'Index'; Descending = $false }

    foreach ($item in $sorted) {
        $target = 0
        for ($k = 1; $k -lt $m; $k++) { if ($loads[$k] -lt $loads[$target]) { $target = $k } }
        $loads[$target] += $item.Weight
        $assign[$target] = @($assign[$target]) + $item.Index
    }

    # 片内按原始顺序返回（Sort-Object 对空数组返回空，@() 包住后结果仍是数组）。
    $out = @()
    foreach ($ord in @($assign[$n - 1] | Sort-Object)) { $out += $list[$ord] }
    return $out
}

<#
.SYNOPSIS
    把本轮计划写成 JSON（有 `GITHUB_OUTPUT` 时同时追加到那里）。
.DESCRIPTION
    为什么要写出去：分片执行必须是**同一份计划**切出来的，否则「3 片合起来」与
    「全量」覆盖的步骤集合可能不同（漏跑一项，而每一片都是绿的）。
    没有 CI 时它只是给自己看的一行 JSON。
#>
function Publish-GatePlan {
    param($Plan)

    $names = @($Plan.Steps | ForEach-Object { $_.Name })
    $json = [pscustomobject]@{
        changed   = $Plan.Changed
        steps     = $names
        reason    = $Plan.Reason
        unmatched = @($Plan.Unmatched)
    } | ConvertTo-Json -Compress -Depth 4

    if ($env:GITHUB_OUTPUT) {
        try {
            Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value "gate_plan=$json" -Encoding utf8
            Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value "gate_count=$($names.Count)" -Encoding utf8
        } catch {
            Write-Host "    (无法写入 GITHUB_OUTPUT：$($_.Exception.Message) —— 计划仍打印在下面)" -ForegroundColor Yellow
        }
    }
    return $json
}

# 每步耗时（秒），键是步骤名。**不改 `Invoke-GateStep` 的返回值**：它返回退出码，
# 若干调用点（含 `check.ps1` 的退出码口径）都按整数用；旁路记在这里零风险。
$script:GateSecs = @{}

function Invoke-GateStep($step) {
    $dir = if ($step.Dir) { Join-Path $GateRoot $step.Dir } else { $GateRoot }
    Write-Host ''
    Write-Host "==> $($step.Name)  [$dir]  $($step.Cmd) $($step.Args -join ' ')" -ForegroundColor Cyan
    Push-Location $dir
    $stepStart = Get-Date
    $code = $null
    $lines = @()
    try {
        # **统一经 Invoke-CpuLimited 启动**：全仓只有这一处「跑门禁命令」的实现，
        # 于是不可能出现「某条步骤忘了限流」——而忘了的表现是电脑卡，不是报错，
        # 永远不会被任何测试发现。
        #
        # 为什么要落一份日志再回读，而不是直接 `& cmd | ForEach`：
        # audit 的三档分流必须按**输出内容**判（不能只看退出码），而限流要求用
        # `Start-Process` 起子进程（才能拿到 PID 去钉核）。`Invoke-CpuLimited` 同时
        # 承担「实时回放给用户看」与「落盘供事后判文本」两件事。
        $logFile = Join-Path ([System.IO.Path]::GetTempPath()) ("gate-" + [guid]::NewGuid().ToString('N') + ".log")
        $lines = @()
        try {
            $code = Invoke-CpuLimited -FilePath $step.Cmd -Arguments @($step.Args) `
                -WorkingDirectory $dir -Mask $script:GateCpuMask -LogPath $logFile
            if (Test-Path $logFile) { $lines = @(Get-Content $logFile -Encoding utf8) }
        } finally {
            Remove-Item $logFile -Force -ErrorAction SilentlyContinue
        }
    } catch {
        Write-Host "    执行异常: $($_.Exception.Message)" -ForegroundColor Red
        $code = -1
    } finally {
        Pop-Location
        # 早退（audit 分流 / 用例数下限）也走这里，耗时因此不会漏记。
        $script:GateSecs[$step.Name] = ((Get-Date) - $stepStart).TotalSeconds
    }
    # $null 一律按失败：PS 5.1 在某些路径下不会设置 ExitCode，「空」不能当成通过。
    if ($null -eq $code) { $code = -1 }

    # 「脚本自报 SKIP」：有些步骤的「环境没准备好」无法用退出码表达（例如 npm audit 的镜像
    # 不实现端点，判据只能在脚本里）。约定：输出里有以 `SKIP:` 开头的行 = 本次未验证，
    # 记 ⊘ skip 并在回执里显示——**不能因为退出码是 0 就把它算成 ✓**
    # （否则「镜像不支持」会被读成「零漏洞」，正是本表开头要防的假绿）。
    if ($code -eq 0 -and (($lines -join "`n") -match '(?m)^SKIP:')) {
        return $SkipCode
    }

    # 供应链扫描的三档分流（判据写在 $GateSteps 里 audit 项的注释）。
    #
    # **判「有没有漏洞」必须认 cargo-audit 自己的汇总行**，不能靠「退出码非零 +
    # 没匹配上网络错误」反推。原实现就是这么写的，于是网络抖动被误报成「发现漏洞」：
    # 实测输出是 `couldn't fetch advisory database: ... failed to prepare fetch`，
    # 而当时只枚举了 `failed to (fetch|update|load)` —— `failed to **prepare** fetch`
    # 不匹配，于是退回「✗ FAIL（发现漏洞）」，把一个纯粹的网络问题说成了安全缺陷。
    # 枚举第三方文案必然漂移，所以判据换成正向信号：
    #   · 有 `N vulnerabilities found`  -> 真漏洞，FAIL
    #   · 有已知的环境类文案            -> SKIP（不静默：把原因打出来）
    #   · 都不认识                      -> FAIL（宁可误红，不可漏报真漏洞）
    if ($step.Audit -and $code -ne 0) {
        $text = $lines -join "`n"
        # 收集链路自检：cargo 把错误写在 **stderr**，而分流判据只读这份日志。
        # 若日志里连一个 `error:` 都没有，说明 stderr 没被并进来（`cpu-guard.ps1`
        # 曾经直接删掉 stderr），此时任何判定都不可信——明确报出来，别猜。
        # 判据副本在 `tools/audit-branch-check.ps1::Get-AuditBranch`，改这里必须同步那边。
        if ($text -notmatch '(?m)^\s*error:') {
            Write-Host '    ✗ FAIL（日志里没有 cargo 的错误输出：stderr 未被收集，判据不可信）' -ForegroundColor Red
            Write-Host '      ↑ 检查 cpu-guard.ps1 的 -LogPath 分支是否把 stderr 并进同一份日志' -ForegroundColor Red
            return $code
        }
        if ($text -match 'no such command') {
            Write-Host '    ⊘ SKIP（未安装 cargo-audit：cargo install cargo-audit --locked）' -ForegroundColor Yellow
            return $SkipCode
        }
        # 正向判据：cargo-audit 的汇总行。这是它唯一的「确实发现漏洞」陈述。
        #
        # **必须写成 `vulnerabilit(y|ies)`**（2026-11-26 实测的真漏报）：原写法
        # `vulnerabilities?` 只匹配复数，cargo-audit 报**单个**漏洞时的原文是
        # `error: 1 vulnerability found!`（少一个 `ie`），于是这一档不命中，
        # 紧接着的 `fetch|proxy` 广谱环境判据把日志里的 `Fetching advisory database`
        # 命中 —— **一个真漏洞被判成 SKIP**，门禁显示全绿。那天 `url 2.5.8`
        # （RUSTSEC-2026-0592）就是这样躺过去的。
        if ($text -match '\d+ vulnerabilit(y|ies) found') {
            Write-Host '    ✗ FAIL（发现漏洞，见上方 cargo audit 输出）' -ForegroundColor Red
            return $code
        }
        # 环境类失败：抓不到 advisory 库 / 连不上 / DNS / 证书。这些都是**广谱**匹配，
        # 因为一旦误判成 SKIP 也会把原因打印出来，不会静默。
        if ($text -match '(?i)advisory database|fetch|couldn''t|could not|Network is unreachable|unable to get local issuer|Io error|IO error occurred|talking to the server|dns error|timed? ?out|proxy') {
            Write-Host '    ⊘ SKIP（连不上 advisory 数据库：离线 / 被墙 / 代理不可用，可用 -SkipAudit 显式关闭）' -ForegroundColor Yellow
            Write-Host '      ↑ 这是**环境**问题，不是代码有漏洞；本次门禁未验证供应链状态' -ForegroundColor Yellow
            return $SkipCode
        }
        # 不认识的失败：按失败处理（漏报真漏洞比误红一次危险得多）。
        Write-Host '    ✗ FAIL（cargo audit 报了未识别的失败，见上方输出）' -ForegroundColor Red
        return $code
    }

    # 「用例数下限」：`--lib` 被写回 `--bins`（或测试模块被移出 crate）时，cargo 会以
    # **0 个用例**跑完并返回 0。解析 cargo 自己的汇总行，把「0 用例」变成红——
    # 否则拆 lib 这个改动本身就会把整条 Rust 门禁静默变成空转。
    if ($step.MinTests -and $code -eq 0) {
        $passed = 0
        foreach ($l in $lines) {
            if ($l -match 'test result: ok\. (\d+) passed') { $passed += [int]$Matches[1] }
        }
        if ($passed -lt $step.MinTests) {
            Write-Host "    ✗ FAIL（只跑了 $passed 个用例，低于下限 $($step.MinTests)）" -ForegroundColor Red
            return 1
        }
    }

    if ($code -eq 0) {
        Write-Host "    ✓ PASS" -ForegroundColor Green
    } else {
        Write-Host "    ✗ FAIL (exit=$code)" -ForegroundColor Red
    }
    return $code
}

<#
.SYNOPSIS
    按开关选出要跑的步骤（唯一选择逻辑）。
.DESCRIPTION
    -Fast / -Backend / -Frontend / -Changed 互斥（优先级：-Fast > -Backend > -Frontend >
    -Changed）；都不给则全量。互斥项同时给是**配置错误**，当场抛错而不是悄悄取其一——
    静默取一的后果是「以为跑了后端，其实只跑了前端」。

    -ExcludeName 用于「调用方自己会跑那一步」的场景（build.ps1 自己跑 vite 构建，
    在门禁里再跑一遍纯属重复劳动）。

    -Changed 按本次改动面裁剪（判据见 `Get-GatePlan`），结果记进 `$script:GatePlan`
    供调用方打印「为什么跑了这几步」。-Shard 在选中之后按 N/M 切片（CI 并行用）。
#>
function Select-GateSteps {
    param(
        [switch]$Fast,
        [switch]$Backend,
        [switch]$Frontend,
        [switch]$E2E,
        [switch]$SkipAudit,
        [switch]$Changed,
        [string]$Base = 'HEAD',
        [string]$Shard = '',
        [string[]]$ExcludeName = @()
    )

    # 排除项必须**真的存在**：按名排除是字面量匹配，步骤改名后这里会静默排除 0 项，
    # 于是 build.ps1 又变成「vite 构建跑两遍」而没有任何报错。宁可当场红。
    foreach ($n in $ExcludeName) {
        if (-not (@($GateSteps) | Where-Object { $_.Name -eq $n })) {
            throw "Select-GateSteps: ExcludeName 里的 '$n' 不是任何步骤的名字（步骤改名了？同步调用方）"
        }
    }

    # 选择模式互斥（见上面的说明）。数一数几种模式同时开了。
    $modes = @()
    if ($Fast) { $modes += '-Fast' }
    if ($Backend) { $modes += '-Backend' }
    if ($Frontend) { $modes += '-Frontend' }
    if ($Changed) { $modes += '-Changed' }
    if ($modes.Count -gt 1) {
        throw "Select-GateSteps: 选择模式互斥，同时给了 $($modes -join ' / ')。想只跑一部分就挑一个，想全量就都不给。"
    }

    $pool = if ($E2E) { @($GateSteps + $GateNeedsGateway) } else { @($GateSteps) }
    if ($SkipAudit) { $pool = @($pool | Where-Object { -not $_.Audit }) }

    $selected = @($pool)
    if ($Fast) {
        # 只查「不必编译到测试就能发现」的两项：fmt + clippy
        $selected = @($pool | Where-Object { $_.Name -like 'rustfmt*' -or $_.Name -like 'clippy*' })
    } elseif ($Backend) {
        # `Side = 'backend'` 是给「不是 cargo 命令但属于后端验证」的步骤用的：
        # 原先按 `Cmd -eq 'cargo'` 过滤，任何非 cargo 的后端检查都会被 **-Backend 静默漏掉**
        # （实测：tokens 分流判据加进来后 `-Backend` 里根本看不到它，而默认全量又跑得到——
        # 同一份清单两种跑法覆盖的步骤不同，是最难察觉的门禁缺口）。
        $selected = @($pool | Where-Object { $_.Cmd -eq 'cargo' -or $_.Side -eq 'backend' })
    } elseif ($Frontend) {
        $selected = @($pool | Where-Object { $_.Cmd -eq 'npm' })
    } elseif ($Changed) {
        $plan = Get-GatePlan -ChangedPaths (Get-ChangedPaths -Base $Base) -Steps $pool
        $script:GatePlan = $plan
        # 裁剪只在 ExcludeName 之后生效（排除是「调用方自己会跑」，与被改了什么是两件事）。
        $selected = @($plan.Steps)
    }

    if ($ExcludeName.Count -gt 0) {
        $selected = @($selected | Where-Object { $ExcludeName -notcontains $_.Name })
    }

    # 分片最后做：它切的是执行，不是「该不该跑」。
    if ($Shard) { $selected = @(Split-GateShard -Steps $selected -Shard $Shard) }

    return , $selected
}

<#
.SYNOPSIS
    依次执行选中的步骤，打印汇总表，返回结果清单（不设置退出码）。
.DESCRIPTION
    一步失败**不中断后续步骤**：一次跑完能看到全部问题，而不是修一个跑一次。
    退出码由调用方决定（check.ps1 = 失败步骤数；build.ps1 = 有失败即中止构建）。
#>
function Invoke-Gates {
    param(
        [switch]$Fast,
        [switch]$Backend,
        [switch]$Frontend,
        [switch]$E2E,
        [switch]$SkipAudit,
        [switch]$Changed,
        [string]$Base = 'HEAD',
        [string]$Shard = '',
        # 只打印计划、不执行（CI 先算计划再分片，本地用来核对「我这轮会跑哪几步」）。
        [switch]$Plan,
        [string[]]$ExcludeName = @()
    )

    # 计划是**每次调用现算**的；不残留上一次的结果（同一个 pwsh 里连跑两次时，
    # 残留会让第二次打印第一步计划）。
    $script:GatePlan = $null
    $selected = Select-GateSteps -Fast:$Fast -Backend:$Backend -Frontend:$Frontend `
        -E2E:$E2E -SkipAudit:$SkipAudit -Changed:$Changed -Base $Base -Shard $Shard `
        -ExcludeName $ExcludeName

    if ($Changed -or $Plan) {
        # 局部变量**不能叫 `$plan`**：它与参数 `[switch]$Plan` 是同一个变量（PS 变量名
        # 大小写不敏感），赋值 PSCustomObject 会撞上 SwitchParameter 的类型约束而在这里炸。
        $planned = if ($script:GatePlan) {
            $script:GatePlan
        } else {
            [pscustomobject]@{
                Steps = @($selected); Reason = '未按改动面裁剪（全量）'; Changed = 0; Unmatched = @()
            }
        }
        $json = Publish-GatePlan -Plan $planned
        Write-Host ''
        Write-Host "==> 门禁计划：$($planned.Reason)" -ForegroundColor Cyan
        if ($Shard) {
            # 带上本片的估算耗时：均衡不均一看就知道（分片算法的唯一验收判据）。
            $shardWeight = (@($selected | ForEach-Object {
                if ($_.ContainsKey('Weight')) { [int]$_.Weight } else { 1 }
            }) | Measure-Object -Sum).Sum
            Write-Host ("    分片：{0}（本片 {1} 项，估算 {2}s）" -f $Shard, $selected.Count, $shardWeight) -ForegroundColor DarkGray
        }
        foreach ($s in $selected) {
            $w = if ($s.ContainsKey('Weight')) { " ~$($s.Weight)s" } else { '' }
            Write-Host "    · $($s.Name)$w" -ForegroundColor DarkGray
        }
        if ($Plan) {
            Write-Host $json
            return , @()
        }
    }

    # 记下"这轮验证的是哪份代码"：`Save-GateReceipt` 用它落收据，并在收尾时比对
    # 指纹是否被改动（跑的过程中改文件 → 不落收据，见该函数注释）。
    $script:GatesFingerprintBefore = Get-WorktreeFingerprint

    $results = @()
    foreach ($s in $selected) {
        $code = Invoke-GateStep $s
        $results += [pscustomobject]@{ Name = $s.Name; Code = $code }
    }

    # 失败判据必须显式排除「跳过」哨兵：否则 -SkipAudit / 未装 cargo-audit / 离线
    # 都会被算成失败，退出码随之非零，这条门禁就变成了噪声源。
    $failed = @($results | Where-Object { $_.Code -ne 0 -and $_.Code -ne $SkipCode })
    $skipped = @($results | Where-Object { $_.Code -eq $SkipCode })
    Write-Host ''
    if ($results.Count -eq 0) {
        # 0 项不是「全绿」：-Changed 在没有改动时什么都不跑，-Plan 只打印计划。
        # 不打这一句的话，界面上出现的是一张空表和「失败 0 项」，读起来就是通过。
        Write-Host '  本轮没有执行任何步骤（-Changed 无改动 / -Plan）：这不等于门禁全绿。' -ForegroundColor Yellow
    }
    Write-Host '================ 门禁结果 ================' -ForegroundColor Cyan
    foreach ($r in $results) {
        $mark = if ($r.Code -eq 0) { '✓' } elseif ($r.Code -eq $SkipCode) { '⊘ skip' } else { "✗ exit=$($r.Code)" }
        $color = if ($r.Code -eq 0) { 'Green' } elseif ($r.Code -eq $SkipCode) { 'Yellow' } else { 'Red' }
        # 耗时逐项列出：这轮自迭代要优化哪一步，靠这张表看，不靠猜。
        $secs = if ($script:GateSecs.ContainsKey($r.Name)) { "{0,7:N1}s" -f $script:GateSecs[$r.Name] } else { '' }
        Write-Host ("  {0,-28} {1} {2}" -f $r.Name, $mark, $secs) -ForegroundColor $color
    }
    $tail = "  共 $($results.Count) 项，失败 $($failed.Count) 项"
    if ($skipped.Count -gt 0) { $tail += "，跳过 $($skipped.Count) 项" }
    $elapsed = 0.0
    foreach ($r in $results) { if ($script:GateSecs.ContainsKey($r.Name)) { $elapsed += $script:GateSecs[$r.Name] } }
    $tail += ("，耗时 {0:N1}s" -f $elapsed)
    Write-Host $tail
    return , $results
}

<# 失败步骤数（= 既有退出码口径）。#>
function Get-GateFailureCount($results) {
    return @($results | Where-Object { $_.Code -ne 0 -and $_.Code -ne $SkipCode }).Count
}

# ---------------------------------------------------------------------------
# 门禁收据：让 `check.ps1; build.ps1` 这条标准自迭代命令不再把同一批门禁跑两遍
# ---------------------------------------------------------------------------
#
# 问题（本仓实测）：两个脚本都 dot-source 本文件、跑同一份步骤表，于是「一轮自迭代」
# 里 fmt / clippy / cargo test / tsc / npm test / e2e 全部跑两遍，纯浪费 ~90s。
#
# 为什么不直接在 build.ps1 里「跑过就跳过」：那样只要有人手动跑过一次 check.ps1，
# 之后**任何**改动都能白拿一张通行证 —— 这是标准的假绿。所以收据必须绑定工作区指纹：
# 指纹覆盖「门禁真正读取的输入」（Rust 源码 / 前端源码与配置 / docs / 门禁脚本自身），
# 任何一处内容或 mtime 变化都会换指纹，收据当场失效。
#
# 指纹用 mtime 而不是内容哈希：门禁的输入有 400+ 文件，逐份 SHA256 要几秒；
# 而 `Length + LastWriteTimeUtc` 对「内容变了但类型/大小/mtime 都没变」这种情形
# 实际上不会出现在正常编辑路径上，且**偏保守**（无谓失效只是重跑一次门禁，
# 不会漏跑）。真要做内容级指纹，等这里成为瓶颈再说。

# 门禁输入的显式清单：**新增读取新目录的门禁时，必须把那个目录加进来**，
# 否则该目录的改动不会让收据失效（= 假绿）。这条比"图省事就扫全仓"可靠：
# 扫全仓会把 .tmp / target / node_modules 的写入也算进指纹，收据几乎永远失效。
$GateInputFiles = @(
    'Cargo.toml', 'Cargo.lock', 'gates.ps1', 'check.ps1', 'build.ps1',
    'frontend/package.json', 'frontend/package-lock.json', 'frontend/tsconfig.json',
    'frontend/vite.config.ts',
    'frontend/index.html'
)
$GateInputDirs = @(
    'crates', 'tools', 'docs', 'frontend/src', 'frontend/gates',
    # 规则与记忆是**若干门禁的输入**：`refIntegrity`（符号/路径/双链/索引覆盖）、
    # `instructionDedup`（跨载体去重）、`contextBudget`（记忆条数）都直接读它们。
    # 不列入时，改完 `.coder/rules/*.md` 指纹不变 → `build.ps1` 复用旧收据跳过门禁，
    # 而那几个门禁读的正是刚改过的文件 —— 标准的假绿（2026-11-15 实测证实）。
    '.coder/rules', '.coder/memory'
)
# `AGENTS.md` 同样是 `instructionDedup` / `refIntegrity` 的输入（恒全量注入的那份）。
$GateInputFiles += @('AGENTS.md')
# 这些目录在输入清单的子树里但**不是**输入（产物/缓存），必须排除。
$GateInputExclude = '(?i)[\\/](node_modules|dist|target|\.git|\.tmp)[\\/]'

$GateReceiptPath = Join-Path $GateRoot '.tmp\gates-receipt.json'

<#
.SYNOPSIS
    工作区指纹：`Length + LastWriteTimeUtc` 排序后 SHA256 前 16 位。
.DESCRIPTION
    返回 `{ Hash, Files }`。只读、无副作用，不写任何文件。
#>
function Get-WorktreeFingerprint {
    param([string]$Root = $GateRoot)

    $items = [System.Collections.Generic.List[string]]::new()
    foreach ($rel in $GateInputFiles) {
        $p = Join-Path $Root $rel
        if (Test-Path -LiteralPath $p -PathType Leaf) {
            $f = Get-Item -LiteralPath $p
            $items.Add("$rel|$($f.Length)|$($f.LastWriteTimeUtc.Ticks)")
        }
    }
    foreach ($rel in $GateInputDirs) {
        $d = Join-Path $Root $rel
        if (-not (Test-Path -LiteralPath $d -PathType Container)) { continue }
        $files = Get-ChildItem -LiteralPath $d -Recurse -File -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -notmatch $GateInputExclude }
        foreach ($f in $files) {
            $r = $f.FullName.Substring($Root.Length + 1) -replace '\\', '/'
            $items.Add("$r|$($f.Length)|$($f.LastWriteTimeUtc.Ticks)")
        }
    }
    $items.Sort([System.StringComparer]::Ordinal)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = [System.Text.Encoding]::UTF8.GetBytes(($items -join "`n"))
        $hash = $sha.ComputeHash($bytes)
    } finally { $sha.Dispose() }
    $hex = -join ($hash[0..7] | ForEach-Object { $_.ToString('x2') })
    return [pscustomobject]@{ Hash = $hex; Files = $items.Count }
}

<#
.SYNOPSIS
    把「刚刚这轮门禁绿了」落盘，供 build.ps1 复用。
.DESCRIPTION
    只在**没有任何失败**时由调用方调用。`Covered` 记下实际跑过的步骤名：
    `check.ps1 -Fast` 只跑 2 项，那张收据覆盖不了 build 需要的 9 项，因此不会被采纳
    —— 「跑过一部分」不能冒充「全绿」。
#>
function Save-GateReceipt {
    param($Results)

    $current = Get-WorktreeFingerprint
    # 门禁**跑之前**的指纹才是"这轮验证的是哪份代码"。跑的过程中若有人改了文件，
    # 用结束时的指纹落盘等于给"没被验证的那份代码"发通行证 —— 这是假绿的经典形态，
    # 所以这里宁可拒绝落盘（下次 build 会正常重跑门禁，代价只有几十秒）。
    $before = $script:GatesFingerprintBefore
    if ($before -and $before.Hash -ne $current.Hash) {
        Write-Host ("    门禁期间工作区变了（{0} → {1}）：不落收据，下次构建会重跑门禁" -f `
            $before.Hash, $current.Hash) -ForegroundColor Yellow
        return $null
    }

    $covered = @($Results | Where-Object { $_.Code -eq 0 -or $_.Code -eq $SkipCode } |
        ForEach-Object { $_.Name })
    $receipt = [pscustomobject]@{
        fingerprint = $(if ($before) { $before.Hash } else { $current.Hash })
        files       = $(if ($before) { $before.Files } else { $current.Files })
        at          = (Get-Date).ToString('o')
        covered     = $covered
    }
    New-Item -ItemType Directory -Force -Path (Split-Path $GateReceiptPath) | Out-Null
    $receipt | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $GateReceiptPath -Encoding utf8
    return $receipt
}

<#
.SYNOPSIS
    判断收据能否替代本轮门禁。
.DESCRIPTION
    返回 `{ Ok, Reason, Receipt }`。三种失效原因分别说清，便于判断是"该重跑"还是
    "哪里配错了"：
      · 没有收据      → 没跑过 check.ps1
      · 指纹不一致    → 收据之后工作区又改过（这是最常见的、也是必须重跑的那种）
      · 覆盖不全      → 只跑了 -Fast / -Backend 之类的一部分
      · 过期          → 超过 MaxAgeMinutes（默认 30 分钟，防「上午绿了下午还认」）
#>
function Test-GateReceipt {
    param(
        [string[]]$Required = @(),
        [int]$MaxAgeMinutes = 30,
        [string]$Root = $GateRoot
    )

    if (-not (Test-Path -LiteralPath $GateReceiptPath -PathType Leaf)) {
        return [pscustomobject]@{ Ok = $false; Reason = '没有门禁收据（本轮还没跑过 check.ps1）'; Receipt = $null }
    }
    try {
        $receipt = Get-Content -LiteralPath $GateReceiptPath -Raw | ConvertFrom-Json
    } catch {
        return [pscustomobject]@{ Ok = $false; Reason = '收据文件损坏（无法解析）'; Receipt = $null }
    }

    $missing = @($Required | Where-Object { @($receipt.covered) -notcontains $_ })
    if ($missing.Count -gt 0) {
        return [pscustomobject]@{
            Ok = $false; Receipt = $receipt
            Reason = "收据覆盖不全（缺 $($missing.Count) 项：$($missing -join '、')）"
        }
    }

    $age = ((Get-Date) - ([datetime]$receipt.at)).TotalMinutes
    if ($age -gt $MaxAgeMinutes) {
        return [pscustomobject]@{
            Ok = $false; Receipt = $receipt
            Reason = ("收据过期（{0:N0} 分钟前，上限 {1} 分钟）" -f $age, $MaxAgeMinutes)
        }
    }

    $fp = Get-WorktreeFingerprint -Root $Root
    if ($fp.Hash -ne $receipt.fingerprint) {
        return [pscustomobject]@{
            Ok = $false; Receipt = $receipt
            Reason = "指纹不一致（收据 $($receipt.fingerprint) / 当前 $($fp.Hash)：收据之后改过被门禁读取的文件）"
        }
    }

    return [pscustomobject]@{ Ok = $true; Reason = ''; Receipt = $receipt }
}
