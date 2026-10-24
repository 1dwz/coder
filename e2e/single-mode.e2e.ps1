# single-mode + subagent acceptance harness
#
# 目标：用**独立假 LLM 网关**（记录真实请求）与真实 HTTP/DB/文件系统观测，
# 重复验证：
#   1) 只有 `.coder/system.md` / `.coder/append_system.md` 两条主 agent system 通道；
#   2) 模式 API/请求字段已下线；
#   3) 子代理可后台派发、可层级委派、可 worktree 隔离、可取消。
#
# 用法（从仓库根执行；每次用全新目录，默认端口 18080，绝不碰生产 7610）：
#   pwsh -NoProfile -File e2e/single-mode.e2e.ps1
#   pwsh -NoProfile -File e2e/single-mode.e2e.ps1 -Binary target/debug/coder.exe
#
# 退出码 = 失败断言数（0 = 全过）。日志在 .tmp/e2e/<时间戳>/。

param(
  [string]$Binary = "target/debug/coder.exe",
  [int]$Port = 18080,
  [int]$GatewayPort = 18099
)

$ErrorActionPreference = "Stop"
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$runDir = Join-Path $repo ".tmp/e2e/$stamp"
$dataDir = Join-Path $runDir "data"
$gatewayLog = Join-Path $runDir "gateway.jsonl"
$appOut = Join-Path $runDir "app.out.log"
$appErr = Join-Path $runDir "app.err.log"
$gatewayOut = Join-Path $runDir "gateway.out.log"
New-Item -ItemType Directory -Force -Path $runDir, $dataDir | Out-Null

$script:failures = 0
$script:checks = 0
function Check([bool]$ok, [string]$message) {
  $script:checks++
  if ($ok) {
    Write-Host "  ok  $message" -ForegroundColor DarkGreen
  } else {
    $script:failures++
    Write-Host "FAIL  $message" -ForegroundColor Red
  }
}
function CheckEq($actual, $expected, [string]$message) {
  Check ($actual -eq $expected) "$message (actual=$actual expected=$expected)"
}
function Write-Text([string]$path, [string]$text) {
  $dir = Split-Path -Parent $path
  if ($dir) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
  [System.IO.File]::WriteAllText($path, $text, [System.Text.UTF8Encoding]::new($false))
}

$base = "http://127.0.0.1:$Port"
function Api([string]$method, [string]$path, $body = $null) {
  $params = @{
    Uri = "$base$path"; Method = $method; SkipHttpErrorCheck = $true
    TimeoutSec = 120
  }
  if ($null -ne $body) {
    $params.ContentType = "application/json"
    $params.Body = ($body | ConvertTo-Json -Depth 30 -Compress)
  }
  $r = Invoke-WebRequest @params
  $json = $null
  try { $json = $r.Content | ConvertFrom-Json } catch {}
  [pscustomobject]@{ status = [int]$r.StatusCode; text = $r.Content; json = $json }
}

function Wait-Health([int]$seconds = 60) {
  $deadline = (Get-Date).AddSeconds($seconds)
  while ((Get-Date) -lt $deadline) {
    try {
      $r = Invoke-WebRequest -Uri "$base/api/health" -SkipHttpErrorCheck -TimeoutSec 3
      if ([int]$r.StatusCode -eq 200) { return $true }
    } catch {}
    Start-Sleep -Milliseconds 500
  }
  return $false
}

function Wait-Run([string]$id, [int]$seconds = 180) {
  $deadline = (Get-Date).AddSeconds($seconds)
  while ((Get-Date) -lt $deadline) {
    $r = Api GET "/api/runs/$id/status"
    if ($r.json -and $r.json.terminal) { return $r.json }
    Start-Sleep -Milliseconds 400
  }
  return $null
}

function New-Session([string]$cwd) {
  $r = Api POST "/api/session" @{ cwd = $cwd }
  if ($r.status -ne 200 -or -not $r.json.id) { throw "创建会话失败: $($r.status) $($r.text)" }
  $r.json.id
}

function Chat([string]$sessionId, [string]$content) {
  $r = Api POST "/api/chat" @{ session_id = $sessionId; content = $content }
  if ($r.status -ne 202) { throw "chat 未返回 202: $($r.status) $($r.text)" }
  $r.json
}

function Db([string]$sql) {
  $raw = & python (Join-Path $PSScriptRoot "db-query.py") (Join-Path $dataDir "data.db") $sql
  if ($LASTEXITCODE -ne 0) { throw "db-query 失败: $raw" }
  $raw | ConvertFrom-Json
}

function GatewayEntries() {
  if (-not (Test-Path $gatewayLog)) { return @() }
  @(Get-Content -Encoding UTF8 $gatewayLog | Where-Object { $_.Trim() } | ForEach-Object { $_ | ConvertFrom-Json })
}

$app = $null
$gateway = $null
$oldEnv = @{}
function Set-ChildEnv([hashtable]$map) {
  foreach ($k in $map.Keys) {
    if (-not $oldEnv.ContainsKey($k)) { $oldEnv[$k] = [Environment]::GetEnvironmentVariable($k) }
    [Environment]::SetEnvironmentVariable($k, [string]$map[$k])
  }
}
function Restore-Env() {
  foreach ($k in $oldEnv.Keys) { [Environment]::SetEnvironmentVariable($k, $oldEnv[$k]) }
}

try {
  $exe = (Resolve-Path (Join-Path $repo $Binary)).Path
  Write-Host "== e2e run: $runDir" -ForegroundColor Cyan
  Write-Host "   binary: $exe"

  # 二进制必须是按当前源码编出来的，否则断言打的是旧常量（实测踩过：默认 target/debug 是前一天
  # 的产物，含已被替换掉的旧系统指令，于是 3 条 system 断言假红、与代码无关）。
  # 判据只看 mtime：`prompt_builtin.rs` 这类正文常量的改动不改变断言字面量，比文件名无从判断。
  $exeTime = (Get-Item $exe).LastWriteTime
  $newer = Get-ChildItem -Path (Join-Path $repo "crates/app/src") -Recurse -File -Include *.rs |
    Where-Object { $_.LastWriteTime -gt $exeTime }
  if ($newer) {
    $names = ($newer | Select-Object -First 5 | ForEach-Object { $_.FullName.Substring($repo.Length + 1) }) -join ", "
    throw "二进制比源码旧（$exe @ $($exeTime.ToString('yyyy-MM-dd HH:mm:ss'))；更新的源码: $names）。" +
      "请先 pwsh ./build.ps1，或用 -Binary 指向新构建的 release 产物。"
  }

  Set-ChildEnv @{
    E2E_GATEWAY_PORT = $GatewayPort
    E2E_GATEWAY_LOG = $gatewayLog
  }
  $gateway = Start-Process -FilePath "node" -ArgumentList @("e2e/fake-llm.mjs") `
    -WorkingDirectory $repo -PassThru -WindowStyle Hidden `
    -RedirectStandardOutput $gatewayOut -RedirectStandardError (Join-Path $runDir "gateway.err.log")

  Set-ChildEnv @{
    CODER_DATA_DIR = $dataDir
    CODER_PORT = "$Port"
    RUST_LOG = "info"
  }
  $app = Start-Process -FilePath $exe -ArgumentList @("--port", "$Port") `
    -WorkingDirectory $repo -PassThru -WindowStyle Hidden `
    -RedirectStandardOutput $appOut -RedirectStandardError $appErr
  Restore-Env

  if (-not (Wait-Health 90)) { throw "服务未在 90s 内就绪；见 $appOut / $appErr" }
  Check $true "服务启动（端口 $Port，数据目录隔离）"

  # ---- 配置假网关为唯一模型 ----
  $put = Api PUT "/api/settings" @{
    llm_models = @(@{
        name = "fake"; base_url = "http://127.0.0.1:$GatewayPort/v1";
        api_key = "x"; model = "fake-model"
      })
    llm_active = "fake"
    subagent_max_concurrency = 4
    subagent_max_depth = 2
    subagent_max_runs_per_root = 50
  }
  Check ($put.status -in @(200,204)) "设置写入（假模型 + 深度/预算，HTTP $($put.status)）"

  # ---- 工作区 ----
  $wsA = Join-Path $runDir "ws-a"; New-Item -ItemType Directory -Force -Path $wsA | Out-Null
  $wsB = Join-Path $runDir "ws-b"; New-Item -ItemType Directory -Force -Path $wsB | Out-Null
  $wsC = Join-Path $runDir "ws-c"; New-Item -ItemType Directory -Force -Path $wsC | Out-Null
  $wsD = Join-Path $runDir "ws-d"; New-Item -ItemType Directory -Force -Path $wsD | Out-Null
  $wsE = Join-Path $runDir "ws-e"; New-Item -ItemType Directory -Force -Path $wsE | Out-Null
  $wsWt = Join-Path $runDir "ws-wt"; New-Item -ItemType Directory -Force -Path $wsWt | Out-Null

  Write-Text (Join-Path $wsC "AGENTS.md") "# 项目规则`n`nPROJECT_CONTEXT_MARKER`n"
  Write-Text (Join-Path $wsC ".coder/system.md") "SYSTEM_OVERRIDE_MARKER`n`n{{project_context}}"
  Write-Text (Join-Path $wsC ".coder/append_system.md") "APPEND_MARKER"
  Write-Text (Join-Path $wsD ".coder/system.md") "ONLY_SYSTEM_MARKER"
  Write-Text (Join-Path $wsE ".coder/append_system.md") "ONLY_APPEND_MARKER"

  & git -C $wsWt init -q
  & git -C $wsWt config user.email "e2e@example.invalid"
  & git -C $wsWt config user.name "e2e"
  Write-Text (Join-Path $wsWt "README.md") "worktree e2e`n"
  & git -C $wsWt add -A
  & git -C $wsWt commit -q -m "init"
  CheckEq $LASTEXITCODE 0 "worktree 工作区初始化（git commit）"

  function Prompt([string]$cwd) {
    $enc = [uri]::EscapeDataString($cwd)
    (Api GET "/api/prompt?cwd=$enc").json
  }

  # ---- 单系统唯一性 ----
  Write-Host "`n-- system 文件语义" -ForegroundColor Cyan
  $pa = Prompt $wsA; $pb = Prompt $wsB
  Check ($pa.system.Contains("You are Pi, a local AI assistant")) "空工作区使用内置默认 system"
  $na = $pa.system.Replace($wsA.Replace('\', '/'), "<WS>").Replace($wsA, "<WS>")
  $nb = $pb.system.Replace($wsB.Replace('\', '/'), "<WS>").Replace($wsB, "<WS>")
  Check ($na -eq $nb) "两个空工作区的 system 逐字相同（仅 cwd 不同）"

  $pc = Prompt $wsC
  Check ($pc.system.Contains("SYSTEM_OVERRIDE_MARKER")) "system.md 覆盖生效"
  Check (-not $pc.system.Contains("You are Pi, a local AI assistant")) "system.md 只替换身份（内置身份消失）"
  Check ($pc.system.Contains("【Anti-Laziness Protocol】")) "system.md 覆盖身份后行为契约仍在场"
  Check ($pc.system.Contains("APPEND_MARKER")) "append_system.md 生效"
  $ctxAt = $pc.system.LastIndexOf("PROJECT_CONTEXT_MARKER")
  $appAt = $pc.system.LastIndexOf("APPEND_MARKER")
  Check ($ctxAt -ge 0 -and $appAt -gt $ctxAt) "append 位于展开后的项目上下文之后"
  Check ($pc.system.TrimEnd().EndsWith("APPEND_MARKER")) "append 是 system 最后一个非空段"
  Check (-not $pc.system.Contains("{{")) "system 无未替换占位符"

  $pd = Prompt $wsD
  Check ($pd.system.Contains("ONLY_SYSTEM_MARKER") -and -not $pd.system.Contains("You are Pi, a local AI assistant") -and -not $pd.system.Contains("APPEND_MARKER")) "只有 system.md：替换身份且无 append"

  $pe = Prompt $wsE
  Check ($pe.system.Contains("You are Pi, a local AI assistant") -and $pe.system.Contains("ONLY_APPEND_MARKER")) "只有 append_system.md：保留内置并追加"
  Check ($pe.system.TrimEnd().EndsWith("ONLY_APPEND_MARKER")) "只有 append 时仍在末尾"

  # ---- 工具面与 API 下线 ----
  Write-Host "`n-- 工具面 / 已下线 API" -ForegroundColor Cyan
  $toolsA = @((Api GET "/api/tools?cwd=$([uri]::EscapeDataString($wsA))").json.tools | ForEach-Object { $_.name })
  $toolsB = @((Api GET "/api/tools?cwd=$([uri]::EscapeDataString($wsB))").json.tools | ForEach-Object { $_.name })
  CheckEq (($toolsA | Sort-Object) -join ",") (($toolsB | Sort-Object) -join ",") "两个空工作区的工具名集合相同"
  Check ($toolsA -contains "spawn_subagent" -and $toolsA -contains "subagents_status" -and $toolsA -contains "subagents_wait" -and $toolsA -contains "subagents_cancel") "工具面含派发与三个生命周期工具"

  $rm = Api GET "/api/modes"; CheckEq $rm.status 404 "/api/modes 已 404"
  $rp = Api GET "/api/presets"; CheckEq $rp.status 404 "/api/presets 已 404"

  $sessA = New-Session $wsA
  $bad = Api POST "/api/chat" @{ session_id = $sessA; content = "x"; mode = "minimal" }
  CheckEq $bad.status 400 "带 mode 的 chat 被拒绝"
  Check ($bad.text -match "模式已移除") "400 文案说明模式已移除"

  # ---- 异步 ----
  Write-Host "`n-- 后台派发 / 状态 / 等待" -ForegroundColor Cyan
  $asyncRun = Chat $sessA "E2E_ASYNC"
  $asyncDone = Wait-Run $asyncRun.id 180
  Check ($asyncDone -and $asyncDone.status -eq "done") "主 run 先结束（异步不阻塞）"
  $rows = @(Db "SELECT id AS run_id,status,depth,batch_id,result,session_id FROM subagent_runs ORDER BY created_at")
  Check ($rows.Count -ge 1) "产生 subagent_runs 行"
  $batch = $rows[0].batch_id
  $st = Api GET "/api/subagents/status?batch_id=$([uri]::EscapeDataString($batch))"
  CheckEq $st.status 200 "subagents_status HTTP 200"
  Check (@($st.json.runs | Where-Object { $_.status -eq "running" }).Count -ge 1) "主 run 结束后子 run 仍 running（异步证据）"
  $waited = Api GET "/api/subagents/wait?batch_id=$([uri]::EscapeDataString($batch))&timeout_secs=60"
  Check ($waited.status -eq 200 -and @($waited.json.runs | Where-Object { $_.result -match "CHILD-OK" }).Count -eq 1) "subagents_wait 返回 CHILD-OK"
  $asyncRows = @(Db "SELECT status,depth,parent_subagent_run_id,root_run_id FROM subagent_runs WHERE batch_id='$batch'")
  Check (@($asyncRows | Where-Object { $_.status -eq "done" }).Count -eq 1) "异步子 run 最终 done"

  $mainRow = @(Db "SELECT finished_at FROM runs WHERE id='$($asyncRun.id)'")
  $childFinished = @(Db "SELECT finished_at,status FROM runs WHERE session_id='$($rows[0].session_id)'")
  if ($mainRow.Count -ge 1 -and $childFinished.Count -ge 1 -and $mainRow[0].finished_at -and $childFinished[0].finished_at) {
    Check (([datetime]$mainRow[0].finished_at) -le ([datetime]$childFinished[0].finished_at)) "主 run 结束时间不晚于子 run（main=$($mainRow[0].finished_at) child=$($childFinished[0].finished_at)）"
  } else {
    Check $false "主/子 run 的 finished_at 均可读（main=$($mainRow.Count) child=$($childFinished.Count)）"
  }

  # ---- 层级 ----
  Write-Host "`n-- 层级委派" -ForegroundColor Cyan
  $depthRun = Chat $sessA "E2E_DEPTH"
  $depthDone = Wait-Run $depthRun.id 180
  Check ($depthDone -and $depthDone.status -eq "done") "层级主 run 完成"
  $depthRows = @(Db "SELECT id AS run_id,status,depth,parent_subagent_run_id,root_run_id,batch_id FROM subagent_runs WHERE depth IN (1,2) ORDER BY created_at")
  $d1 = @($depthRows | Where-Object { $_.depth -eq 1 } | Select-Object -Last 1)
  $d2 = @($depthRows | Where-Object { $_.depth -eq 2 } | Select-Object -Last 1)
  Check ($d1.Count -eq 1 -and $d2.Count -eq 1) "同时存在 depth=1 与 depth=2"
  if ($d1.Count -eq 1 -and $d2.Count -eq 1) {
    CheckEq $d2[0].parent_subagent_run_id $d1[0].run_id "depth=2 的 parent_subagent_run_id 指向 depth=1"
    CheckEq $d2[0].root_run_id $d1[0].root_run_id "同一根 run"
  }
  $entries = GatewayEntries
  $grand = @($entries | Where-Object { $_.scenario -eq "E2E_GRANDCHILD" })
  Check ($grand.Count -ge 1) "假网关收到 depth=2 请求"
  if ($grand.Count -ge 1) {
    Check (-not (@($grand[-1].tools) -contains "spawn_subagent")) "depth=2 的 tools 不含 spawn_subagent"
  }

  # ---- worktree ----
  Write-Host "`n-- worktree 隔离" -ForegroundColor Cyan
  $wtSession = New-Session $wsWt
  $wtRun = Chat $wtSession "E2E_WORKTREE"
  $observedWt = $null
  $observedFile = $false
  $deadline = (Get-Date).AddSeconds(30)
  while ((Get-Date) -lt $deadline -and -not $observedFile) {
    $list = & git -C $wsWt worktree list 2>$null
    foreach ($line in @($list)) {
      $p = ($line -split '\s+')[0]
      if ($p -and $p -ne $wsWt -and (Test-Path (Join-Path $p "E2E_WORKTREE.txt"))) {
        $observedWt = $p
        $observedFile = $true
        break
      }
    }
    if (-not $observedFile) { Start-Sleep -Milliseconds 400 }
  }
  Check $observedFile "运行期 git worktree 含子代理工作树且文件已写"
  Check (-not (Test-Path (Join-Path $wsWt "E2E_WORKTREE.txt"))) "主工作区没有被写入 E2E_WORKTREE.txt"
  $wtDone = Wait-Run $wtRun.id 180
  Check ($wtDone -and $wtDone.status -eq "done") "worktree 主 run 完成"
  $wtRows = @(Db "SELECT id AS run_id,status,isolation,patch_path,diff_stat,session_id FROM subagent_runs WHERE isolation='worktree' ORDER BY created_at")
  Check ($wtRows.Count -ge 1) "存在 isolation=worktree 的子 run"
  if ($wtRows.Count -ge 1) {
    $wr = $wtRows[-1]
    CheckEq $wr.isolation "worktree" "返回 JSON isolation=worktree（DB 同源）"
    Check ($wr.patch_path -and (Test-Path $wr.patch_path)) "patch_path 存在且文件存在"
    if ($wr.patch_path -and (Test-Path $wr.patch_path)) {
      Check (([string](Get-Content -Raw -Encoding UTF8 $wr.patch_path)).Contains("E2E_WORKTREE.txt")) "补丁内容含 E2E_WORKTREE.txt"
    }
    Check ([string]$wr.diff_stat -match "E2E_WORKTREE\.txt") "diff_stat 含文件名"
  }
  $wtAfter = & git -C $wsWt worktree list 2>$null
  Check (-not ($wtAfter -match "worktrees")) "结束后工作树已清理"
  $statusAfter = & git -C $wsWt status --porcelain
  CheckEq ($statusAfter -join "`n") "" "主工作区 git status 干净"

  # ---- 取消 ----
  Write-Host "`n-- 取消" -ForegroundColor Cyan
  $cancelRun = Chat $sessA "E2E_CANCEL"
  $cancelRow = $null
  $deadline = (Get-Date).AddSeconds(30)
  while ((Get-Date) -lt $deadline -and -not $cancelRow) {
    $cand = @(Db "SELECT id AS run_id,status,batch_id FROM subagent_runs WHERE task LIKE '%CANCEL_SLOW%' ORDER BY created_at DESC")
    if ($cand.Count -ge 1 -and $cand[0].status -eq "running") { $cancelRow = $cand[0] }
    else { Start-Sleep -Milliseconds 300 }
  }
  Check ($null -ne $cancelRow) "取消目标子 run 处于 running"
  if ($cancelRow) {
    $beforeReqs = @(GatewayEntries | Where-Object { $_.scenario -eq "E2E_CANCEL_CHILD" }).Count
    $cr = Api POST "/api/subagents/cancel?batch_id=$([uri]::EscapeDataString($cancelRow.batch_id))"
    CheckEq $cr.status 200 "取消请求 200"
    $cancelled = $false
    $deadline = (Get-Date).AddSeconds(5)
    while ((Get-Date) -lt $deadline -and -not $cancelled) {
      $now = @(Db "SELECT status FROM subagent_runs WHERE id='$($cancelRow.run_id)'")
      if ($now.Count -ge 1 -and $now[0].status -eq "cancelled") { $cancelled = $true }
      if (-not $cancelled) { Start-Sleep -Milliseconds 300 }
    }
    Check $cancelled "5 秒内状态变为 cancelled（不是 failed）"
    Start-Sleep -Seconds 2
    $afterReqs = @(GatewayEntries | Where-Object { $_.scenario -eq "E2E_CANCEL_CHILD" }).Count
    CheckEq $afterReqs $beforeReqs "取消后该批次不再发新请求"
  }
  $cancelDone = Wait-Run $cancelRun.id 120
  Check ($cancelDone -and $cancelDone.status -in @("done", "error", "cancelled")) "取消后主 run 到达终态"

  # ---- DB 死列 ----
  Write-Host "`n-- DB 不再写模式" -ForegroundColor Cyan
  $dbRuns = @(Db "SELECT COUNT(*) AS c FROM runs WHERE mode IS NOT NULL")
  $dbSess = @(Db "SELECT COUNT(*) AS c FROM sessions WHERE mode_locked <> 0")
  CheckEq ([int]$dbRuns[0].c) 0 "runs.mode 全为 NULL"
  CheckEq ([int]$dbSess[0].c) 0 "sessions.mode_locked 全为 0"

  Write-Host "`n== 结果：$($script:checks - $script:failures)/$($script:checks) 通过" -ForegroundColor Cyan
} catch {
  $script:failures++
  Write-Host "`nE2E 异常: $($_.Exception.Message)" -ForegroundColor Red
  Write-Host $_.ScriptStackTrace -ForegroundColor DarkGray
} finally {
  if ($app -and -not $app.HasExited) { Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue }
  if ($gateway -and -not $gateway.HasExited) { Stop-Process -Id $gateway.Id -Force -ErrorAction SilentlyContinue }
  Restore-Env
  Write-Host "日志：$runDir" -ForegroundColor DarkGray
}

exit $script:failures
