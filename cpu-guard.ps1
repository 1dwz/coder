# cpu-guard.ps1 — 「编译时可以继续用电脑」的唯一实现。
#
# 被 `build.ps1` 与 `gates.ps1` 共同 dot-source。**不做任何事**，只定义函数。
#
# # 为什么需要它（2026-11-19 操作者报「每次编译 CPU 全部占满一段时间电脑无法使用」）
#
# 本仓的全量构建会同时吃满三类负载：
#   · cargo build --release --workspace（12 核并行 + ThinLTO），
#   · 门禁里的 cargo test / clippy / rustfmt（同样是满载编译），
#   · vite / npm（构建期短、峰值同样抢核）。
# 三者都没有任何限流，于是 12 逻辑核在 40~100 秒内被占满，桌面拖动窗口都卡。
#
# # 为什么不是 `jobs = N`（cargo 自己的并行度参数）
#
# `jobs = N` 只限制「同时跑几个编译单元」——**不限制单进程的线程数**。rustc 自己会开
# 与核数同量级的 codegen 线程，`-j4` 在 12 核机器上照样能跑到 8~10 核。真正决定
# 「还能不能干别的」的是 **CPU 亲和性**（这个进程被允许用哪些核）与优先级。
#
# # 三条通道（缺一不可）
#
# 1. **亲和性**：把整棵进程树的 `ProcessorAffinity` 钉到前 N 个核。这是硬上限——
#    被钉住的进程物理上无法在别的核上运行，桌面在那几个空闲核上不受影响。
# 2. **优先级 BelowNormal**：让出 CPU 给任何前台进程。这解决「钉住的核上也在抢」
#    的那部分（N 核被打满时，用户在 N 核里跑的东西仍能优先拿到时间片）。
#    不用 Idle：本机的 Process Lasso ProBalance 会把满载进程降到 Idle，而 Idle 在
#    Windows 上连鼠标响应都抢不过；实测 Idle 下构建变慢 21.6%（见 build.ps1 注释）。
# 3. **每 250ms 重新施加**：亲和性是**每进程**属性，新起的 rustc/ld 不带继承保证；
#    Process Lasso 也会把 rustc 的亲和性改回它自己的配额。所以必须在轮询里持续纠正。
#
# # 为什么默认留 4 核
#
# 12 逻辑核里留 4 个空闲：8 线程编译 ≈ 67% 上限，实测（本仓增量 release）43s → 约 58s，
# 而桌面足够流畅（浏览器、视频、拖动窗口都不掉帧）。改一行就重建的内层循环里多 15 秒
# 换「电脑一直能用」，是明显划算的一侧。要更快/更省自己调 `-MaxCpuPercent`。
#
# # 不改用户全局配置
#
# 本文件**不写** Process Lasso 的 ini，也不改任何系统设置：只对「本次启动的子孙进程」
# 施加属性，进程退出即消失。全局配额由用户自己掌握（build.ps1 里那次
# `-NoAffinityFix` 反向对照仍然有效）。

# 默认 8 线程（12 核里留 4 核）。可用环境变量 `CODER_CPU_PERCENT` 覆盖。
if (-not $script:CpuGuardPercent) {
    $script:CpuGuardPercent = if ($env:CODER_CPU_PERCENT) {
        [int]$env:CODER_CPU_PERCENT
    } else { 67 }
}

<#
.SYNOPSIS
    算出本次构建允许使用的逻辑核掩码与线程数。
.PARAMETER MaxCpuPercent
    允许占用的核数百分比（10~100）。默认取 `$script:CpuGuardPercent`（67）。
.OUTPUTS
    hashtable: Mask(int64) / Cores(int) / Total(int)
#>
function Get-CpuBudget {
    param([int]$MaxCpuPercent = 0)

    $total = [Environment]::ProcessorCount
    if ($MaxCpuPercent -le 0) { $MaxCpuPercent = $script:CpuGuardPercent }
    $MaxCpuPercent = [math]::Min(100, [math]::Max(10, $MaxCpuPercent))

    # 向下取整：宁可少用一个核，也不要在临界值上把机器占用推过设定。
    $cores = [int][math]::Floor($total * $MaxCpuPercent / 100.0)
    if ($cores -lt 1) { $cores = 1 }
    # 全量时直接用 -1（Windows 上「所有核」的规范写法）。
    if ($cores -ge $total) {
        return @{ Mask = [int64]-1; Cores = $total; Total = $total }
    }
    # 取**前** N 个核：本机 Process Lasso 默认把 rustc 钉在 0,8-11，用前 N 个至少保证
    # 0 号核（通常承载 IRQ）落在里面，避免整棵树被推到超线程兄弟上。
    $mask = [int64](([math]::Pow(2, $cores)) - 1)
    return @{ Mask = $mask; Cores = $cores; Total = $total }
}

<#
.SYNOPSIS
    后台持续把一棵进程树钉在指定核上并降优先级。返回 `{ Stats, Stop }`。
.PARAMETER RootPid
    被守护进程的 PID（它的整棵子树都会被施加属性）。
.PARAMETER Mask
    允许的核掩码（来自 `Get-CpuBudget`）。`-1` = 不限制核。
.PARAMETER Priority
    目标优先级，默认 BelowNormal。
#>
function Start-CpuGuard {
    param(
        [Parameter(Mandatory)][int]$RootPid,
        [int64]$Mask = -1,
        [System.Diagnostics.ProcessPriorityClass]$Priority = [System.Diagnostics.ProcessPriorityClass]::BelowNormal
    )

    $state = [pscustomobject]@{
        RootPid      = $RootPid
        Mask         = $Mask
        Priority     = $Priority
        PriorityHits = 0
        AffinityHits = 0
        Seen         = 0
        LastSeenIds  = @()
        Stopped      = $false
    }

    $ps = [powershell]::Create()
    [void]$ps.AddScript({
        param($state)

        function Get-GuardTree([int]$rootPid) {
            $all = @(Get-Process -ErrorAction SilentlyContinue)
            $childrenOf = @{}
            foreach ($p in $all) {
                $ppid = 0
                try { if ($p.Parent) { $ppid = [int]$p.Parent.Id } } catch {}
                if ($ppid -le 0) { continue }
                if (-not $childrenOf.ContainsKey($ppid)) {
                    $childrenOf[$ppid] = [System.Collections.Generic.List[int]]::new()
                }
                $childrenOf[$ppid].Add([int]$p.Id)
            }
            $out = [System.Collections.Generic.List[int]]::new()
            $seen = [System.Collections.Generic.HashSet[int]]::new()
            [void]$seen.Add($rootPid)
            $q = [System.Collections.Generic.Queue[int]]::new()
            $q.Enqueue($rootPid)
            while ($q.Count -gt 0) {
                $cur = $q.Dequeue()
                if (-not $childrenOf.ContainsKey($cur)) { continue }
                foreach ($kid in $childrenOf[$cur]) {
                    if (-not $seen.Add($kid)) { continue }
                    $out.Add($kid)
                    $q.Enqueue($kid)
                }
            }
            return , $out
        }

        $missed = 0
        while (-not $state.Stopped) {
            $ids = [System.Collections.Generic.List[int]]::new()
            $ids.Add($state.RootPid)
            foreach ($k in (Get-GuardTree -rootPid $state.RootPid)) { $ids.Add($k) }
            $state.Seen = $ids.Count
            $state.LastSeenIds = @($ids)

            foreach ($id in $ids) {
                $p = Get-Process -Id $id -ErrorAction SilentlyContinue
                if (-not $p) { continue }
                try {
                    # High 不覆盖：那是用户/系统刻意提上去的，抢回 Normal 反而是错。
                    if ($p.PriorityClass -ne $state.Priority -and
                        $p.PriorityClass -ne [System.Diagnostics.ProcessPriorityClass]::High) {
                        $p.PriorityClass = $state.Priority
                        $state.PriorityHits++
                    }
                } catch {}
                try {
                    if ($state.Mask -ne -1) {
                        $cur = [int64]$p.ProcessorAffinity
                        if ($cur -ne $state.Mask) {
                            $p.ProcessorAffinity = [IntPtr]$state.Mask
                            $state.AffinityHits++
                        }
                    }
                } catch {}
            }

            # 根进程退出后子树可能还有 ld/linkgen 在收尾：连扫两拍再收工。
            if (-not (Get-Process -Id $state.RootPid -ErrorAction SilentlyContinue)) {
                $missed++
                if ($missed -ge 2) { break }
            } else {
                $missed = 0
            }
            Start-Sleep -Milliseconds 250
        }
    }).AddArgument($state)

    [void]$ps.BeginInvoke()

    return [pscustomobject]@{
        Stats = $state
        Stop  = { $state.Stopped = $true; try { $ps.Stop() } catch {}; try { $ps.Dispose() } catch {} }.GetNewClosure()
    }
}

<#
.SYNOPSIS
    以「限流」方式运行一条原生命令，**边跑边把输出实时打出来**，返回退出码。
.DESCRIPTION
    这是门禁与构建共同使用的**唯一入口**：把 `Start-Process` + `Start-CpuGuard` +
    输出转写三件事包起来，调用方不再各写一份（各写一份必然有一处忘了限流，
    而「忘了」的表现是电脑卡——不是报错，所以永远不会被发现）。

    输出两条路同时走：
      · `-LogPath` 给了就写文件（供调用方事后按内容判定，如 audit 的三档分流）；
      · 无论有没有文件，都实时 `Write-Host`，否则用户面对一个黑屏几十秒。
.PARAMETER HeartbeatSeconds
    > 0 时每 N 秒打一行读数（实际占用核数 / 进程数 / 守护计数）。
#>
function Invoke-CpuLimited {
    param(
        [Parameter(Mandatory)][string]$FilePath,
        [string[]]$Arguments = @(),
        [string]$WorkingDirectory = (Get-Location).Path,
        [int64]$Mask = -1,
        [string]$LogPath = '',
        [int]$HeartbeatSeconds = 0,
        [switch]$NoGuard
    )

    $stdout = if ($LogPath) { $LogPath } else { Join-Path ([System.IO.Path]::GetTempPath()) ("cgu-" + [guid]::NewGuid().ToString('N') + ".log") }
    $stderr = "$stdout.err"

    # **必须解析成真实可执行文件**：`npm` / `npx` / `cargo` 在 PATH 上是 `.cmd` 包装
    # （npm.cmd / npx.cmd），而 `Start-Process -FilePath 'npm'` 对 `.cmd` 会报
    # 「%1 不是有效的 Win32 应用程序」——实测把 5 项前端门禁一次性打红。
    #
    # 解析方式：找 `Application` 类型的那一条（不是 `.cmd/.ps1`），它才是 exe。
    $resolved = $FilePath
    $cmd = Get-Command $FilePath -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandType -eq 'Application' } |
        Select-Object -First 1
    if (-not $cmd) {
        # `Get-Command npm` 只回 npm.ps1（ExternalScript），**不会枚举同目录的 npm.cmd**；
        # 经 cmd 包一层 npm.ps1 后，Start-Process 的重定向 stdio 会让它卡住（实测 tsc
        # 十分钟不产出）。先显式找 `<名>.cmd` 这个 Application 形态。
        $cmd = Get-Command "$FilePath.cmd" -ErrorAction SilentlyContinue |
            Where-Object { $_.CommandType -eq 'Application' } |
            Select-Object -First 1
    }
    if (-not $cmd) {
        # 没有真 exe（比如真的只是个 .ps1）：用 cmd.exe /c 包一层，行为等价。
        $cmd = Get-Command $FilePath -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $cmd) { throw "找不到可执行文件: $FilePath" }
        $resolved = $env:ComSpec
        $Arguments = @('/c', $cmd.Source) + $Arguments
    } else {
        $resolved = $cmd.Source
    }

    $t0 = Get-Date
    $proc = Start-Process -FilePath $resolved -ArgumentList $Arguments `
        -WorkingDirectory $WorkingDirectory -PassThru -NoNewWindow `
        -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    if (-not $proc) { throw "$FilePath 启动失败" }

    $guard = $null
    if (-not $NoGuard) {
        try {
            # 守护**根进程**（npm.cmd 已摊成 cmd.exe 或 node.exe）；子进程由守卫递归施加。
            $guard = Start-CpuGuard -RootPid $proc.Id -Mask $Mask
        } catch {
            Write-Host "    ! CPU 守护启动失败（继续构建，但可能占满 CPU）: $($_.Exception.Message)" -ForegroundColor Yellow
        }
    }

    # 逐行回放：只读「上次之后新增的字节」，因此不会把同一行打两遍。
    $offOut = 0
    $offErr = 0
    $lastBeat = Get-Date
    $prevCpu = 0.0
    $prevAt = Get-Date
    $parallel = 0.0

    function Read-NewLines([string]$path, [ref]$offset) {
        if (-not (Test-Path $path)) { return @() }
        try {
            $fs = [System.IO.File]::Open($path, 'Open', 'Read', 'ReadWrite')
            try {
                $len = $fs.Length
                if ($len -le $offset.Value) { return @() }
                [void]$fs.Seek($offset.Value, 'Begin')
                $buf = New-Object byte[] ($len - $offset.Value)
                $read = $fs.Read($buf, 0, $buf.Length)
                $offset.Value = $len
                $text = [System.Text.Encoding]::UTF8.GetString($buf, 0, $read)
                return @($text -split "`r?`n" | Where-Object { $_ -ne '' })
            } finally { $fs.Dispose() }
        } catch { return @() }
    }

    try {
        while (-not $proc.HasExited) {
            foreach ($line in (Read-NewLines $stdout ([ref]$offOut))) { Write-Host $line }
            foreach ($line in (Read-NewLines $stderr ([ref]$offErr))) { Write-Host $line }

            if ($HeartbeatSeconds -gt 0) {
                $now = Get-Date
                if (($now - $lastBeat).TotalSeconds -ge $HeartbeatSeconds) {
                    $lastBeat = $now
                    $cpuNow = 0.0
                    if ($guard) {
                        foreach ($id in $guard.Stats.LastSeenIds) {
                            try {
                                $p = Get-Process -Id $id -ErrorAction SilentlyContinue
                                if ($p) { $cpuNow += $p.TotalProcessorTime.TotalSeconds }
                            } catch {}
                        }
                    }
                    $dt = ($now - $prevAt).TotalSeconds
                    if ($dt -gt 0.2) {
                        $parallel = if ($cpuNow -ge $prevCpu) {
                            [math]::Round(($cpuNow - $prevCpu) / $dt, 1)
                        } else { 0.0 }
                        $prevCpu = $cpuNow
                        $prevAt = $now
                    }
                    $seen = if ($guard) { $guard.Stats.Seen } else { 0 }
                    $hint = if ($guard) {
                        "，守护 优先级 $($guard.Stats.PriorityHits) / 钉核 $($guard.Stats.AffinityHits)"
                    } else { '（未守护）' }
                    Write-Host ("    … {0,4}s | 实际占用 {1:N1} 核 | {2} 个进程{3}" -f `
                        [int]($now - $t0).TotalSeconds, $parallel, $seen, $hint) -ForegroundColor DarkGray
                }
            }
            Start-Sleep -Milliseconds 200
        }
        $proc.WaitForExit()
        # 收尾：进程退出后可能还有最后几行没回放。
        foreach ($line in (Read-NewLines $stdout ([ref]$offOut))) { Write-Host $line }
        foreach ($line in (Read-NewLines $stderr ([ref]$offErr))) { Write-Host $line }
        return $proc.ExitCode
    } finally {
        if ($guard) { & $guard.Stop }
        if (-not $LogPath) {
            Remove-Item $stdout -Force -ErrorAction SilentlyContinue
            Remove-Item $stderr -Force -ErrorAction SilentlyContinue
        } else {
            # stderr 并进同一份日志：调用方（gates.ps1 的 audit 分流）只读 `-LogPath`
            # 那份文件判成败类型，而 cargo / npm 的错误写在 stderr。
            #
            # 字节级复制，且 stdout 末尾不是换行时先补一个：`Get-Content | Add-Content`
            # 会把 stderr 首行焊到 stdout 末行（`…advisory-db.giterror: …`），
            # 使 `gates.ps1` 的 `(?m)^\s*error:` 判据失配；逐行往返在 5 MB 日志上也慢两个量级。
            if ((Test-Path $stderr) -and (Get-Item $stderr).Length -gt 0) {
                $last = 10 # 空 stdout 视作已有行边界
                $probe = [System.IO.File]::OpenRead($stdout)
                try { if ($probe.Length -gt 0) { [void]$probe.Seek(-1, 'End'); $last = $probe.ReadByte() } }
                finally { $probe.Dispose() }
                $dst = [System.IO.File]::Open($stdout, 'Append', 'Write')
                try {
                    if ($last -ne 10) { $dst.WriteByte(10) }
                    $src = [System.IO.File]::OpenRead($stderr)
                    try { $src.CopyTo($dst) } finally { $src.Dispose() }
                } finally { $dst.Dispose() }
            }
            Remove-Item $stderr -Force -ErrorAction SilentlyContinue
        }
        $wall = ((Get-Date) - $t0).TotalSeconds
        $hits = if ($guard) { "优先级 $($guard.Stats.PriorityHits) / 钉核 $($guard.Stats.AffinityHits)" } else { '未守护' }
        Write-Host ("    墙钟 {0:N1}s，退出码 {1}，守护计数 {2}" -f $wall, $proc.ExitCode, $hits) -ForegroundColor DarkGray
    }
}
