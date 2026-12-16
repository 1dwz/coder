# API 契约取证：直接打**运行中的服务**，验证几条「用户的东西不能丢」的服务端契约。
#
# 为什么需要独立一支：`cargo test` 覆盖的是单元与 mock；`coder-e2e.mjs` 用 mock 走穿任务链；
# 而下面这几条路径**只有在真实服务 + 真实模型下才成立**——排队推进、运行中补入、回退的三档
# 客户端错误、提问卡片的挂起/作答/收尾。它们恰好都是「静默丢数据」会出现的地方。
#
# 用法：先确认服务在跑（默认 http://127.0.0.1:7610），然后
#   pwsh ./tools/api-contract-probe.ps1
#   pwsh ./tools/api-contract-probe.ps1 -Base http://127.0.0.1:7610
# 退出码：0 全过；1 有失败项。
#
# 六组判据：
#   ① 排队 —— A 跑着时排 B，B 自动开跑且两条用户消息**各恰好一次**；
#   ② 运行中补入 —— 补入正文**恰好落成一条**用户消息，任务正常收尾；
#   ③ 回退 —— 活跃任务 409 / 越权消息 404 / 会话不存在 404 / 正常回退 deleted>0；
#   ④ 提问卡片 —— 挂起可观测（health + 会话列表）→ 409 / 400 / 400 → 202 → 继续并收尾；
#   ⑤ 大文本粘贴 —— 落盘字节如实、两次不覆盖、5 MiB 上限 413、单条正文 1 MiB 上限 413、空内容 400；
#   ⑥ 持久目标 —— null → active（`--turns` 生效）→ paused（回执原文）→ active → null。
#
# 代价：会真实调用模型（三四个极小任务，约 3~5 分钟），且会**自己建会话并在结束时删掉**。
# 不碰任何既有会话。判据全部只读服务端可查的事实（状态码 / run 终态 / 消息行 / 队列清单 / 健康读数）。
#
# 两条**自己踩过的坑**（写在这里，免得下次又把探针的锅记到产品头上）：
#   1. 成功路径的状态码不能用 `Invoke-RestMethod` 的默认值：它不抛异常时一律「200」，
#      而本仓有 202（已投递）/ 204（无内容）这类契约 —— 用 `-StatusCodeVariable` 读真实值。
#   2. 已经序列化好的 JSON 字符串**不能再 `ConvertTo-Json` 一次**：那会把它包成 JSON 字符串
#      字面量，后端 `Json` 提取器回 **422**，看起来像「上限坏了」（实测把 413/400 全错报成 422）。
param(
    [string]$Base = 'http://127.0.0.1:7610'
)
$ErrorActionPreference = 'Stop'
$script:fail = 0
$script:LAST_STATUS = 0

function Check($name, $ok, $detail) {
    if ($ok) { Write-Host "  ok  $name — $detail" } else { Write-Host "  FAIL  $name — $detail"; $script:fail++ }
}

# 成功路径也读**真实**状态码：`Invoke-RestMethod` 不抛异常时默认「200」，
# 而本仓有 202（已投递）、204（无内容）这类契约——写死 200 会把契约错报成不符（实测踩过一次）。
function StatusOf($method, $uri, $body) {
    $sc = 0
    try {
        $args = @{ Method = $method; Uri = $uri; TimeoutSec = 25; StatusCodeVariable = 'sc' }
        if ($null -ne $body) {
            $args['ContentType'] = 'application/json'
            # **已经序列化好的 JSON 字符串必须原样发**：再 `ConvertTo-Json` 一次会把它包成
            # 一个 JSON 字符串字面量，后端的 `Json` 提取器于是回 **422**——实测把 413 / 400
            # 全错报成 422，看起来像「服务端上限坏了」（探针自己的锅）。
            $args['Body'] = if ($body -is [string]) { $body } else { $body | ConvertTo-Json -Depth 6 }
        }
        Invoke-RestMethod @args | Out-Null
        return [int]$sc
    } catch {
        $resp = $_.Exception.Response
        if ($null -eq $resp) { throw }
        return [int]$resp.StatusCode
    }
}

function New-Session {
    (Invoke-RestMethod -Method Post -Uri "$Base/api/session" -ContentType 'application/json' `
        -Body (@{ cwd = (Get-Location).Path } | ConvertTo-Json) -TimeoutSec 15).id
}
function Send-Chat($sid, $content) {
    Invoke-RestMethod -Method Post -Uri "$Base/api/chat" -ContentType 'application/json' `
        -Body (@{ session_id = $sid; content = $content } | ConvertTo-Json) -TimeoutSec 20
}
function Wait-Terminal($runId, $secs) {
    $deadline = (Get-Date).AddSeconds($secs)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 1200
        $st = Invoke-RestMethod -Uri "$Base/api/runs/$runId/status" -TimeoutSec 10
        if ($st.terminal) { return $st }
    }
    return $null
}
function Messages($sid) {
    (Invoke-RestMethod -Uri "$Base/api/sessions/$sid/messages?include_superseded=false" -TimeoutSec 15).messages
}

# ---------- ① 排队：A 跑着时排 B，B 必须自动开跑且两条消息各恰好一次 ----------
Write-Host '① 排队'
$sid = New-Session
$A = Send-Chat $sid '只回答两个字：甲。'
$null = Invoke-RestMethod -Method Post -Uri "$Base/api/sessions/$sid/queue" -ContentType 'application/json' `
    -Body (@{ content = '只回答两个字：乙。' } | ConvertTo-Json) -TimeoutSec 20
$tA = Wait-Terminal $A.id 180
Check '排队：A 进终态' ($null -ne $tA) "status=$($tA.status)"
$deadline = (Get-Date).AddSeconds(180)
while ((Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 1500
    $ar = Invoke-RestMethod -Uri "$Base/api/sessions/$sid/active-run" -TimeoutSec 10
    $q = Invoke-RestMethod -Uri "$Base/api/sessions/$sid/queue" -TimeoutSec 10
    if (($null -eq $ar.run -or @('done', 'error', 'cancelled', 'interrupted') -contains $ar.run.status) -and
        (@($q.queued | Measure-Object).Count -eq 0)) { break }
}
$users = @(Messages $sid | Where-Object { $_.role -eq 'user' })
$joined = ($users | ForEach-Object { [string]$_.content }) -join ' '
Check '排队：两条用户消息各一次' ($users.Count -eq 2) "用户消息 $($users.Count) 条：$joined"
Check '排队：甲与乙都在' ($joined -match '甲' -and $joined -match '乙') ''
Invoke-RestMethod -Method Delete -Uri "$Base/api/sessions/$sid" -TimeoutSec 15 | Out-Null

# ---------- ② 运行中补入：补入正文必须恰好落成一条用户消息 ----------
Write-Host '② 运行中补入'
$sid = New-Session
$R = Send-Chat $sid '读 crates/app/src/platform/text.rs 的第 1 到第 20 行，然后用一句话总结。'
Start-Sleep -Seconds 3
$null = Invoke-RestMethod -Method Post -Uri "$Base/api/runs/$($R.id)/input" -ContentType 'application/json' `
    -Body (@{ content = '补充要求：总结里必须出现「补充已收到」四个字。' } | ConvertTo-Json) -TimeoutSec 20
$tR = Wait-Terminal $R.id 240
Check '补入：任务进终态' ($null -ne $tR) "status=$($tR.status)"
$injCount = @(Messages $sid | Where-Object { $_.role -eq 'user' -and ([string]$_.content) -match '补充已收到' }).Count
Check '补入：恰好一条用户消息' ($injCount -eq 1) "匹配 $injCount 条"
Invoke-RestMethod -Method Delete -Uri "$Base/api/sessions/$sid" -TimeoutSec 15 | Out-Null

# ---------- ③ 回退的三档客户端错误 + 正路径 ----------
Write-Host '③ 回退判据'
$sid = New-Session
$run = Send-Chat $sid '读 crates/app/src/platform/text.rs 的第 1 到第 10 行，用一句话总结。'
$firstUser = @(Messages $sid | Where-Object { $_.role -eq 'user' })[0]
$code = StatusOf 'Post' "$Base/api/sessions/$sid/rewind" @{ message_id = [int]$firstUser.id }
Check '回退：有活跃任务 → 409' ($code -eq 409) "HTTP $code"
$st = Wait-Terminal $run.id 240
Check '回退：前置任务已终态' ($null -ne $st) "status=$($st.status)"
$code = StatusOf 'Post' "$Base/api/sessions/$sid/rewind" @{ message_id = 999999 }
Check '回退：消息不属于该会话 → 404' ($code -eq 404) "HTTP $code"
$code = StatusOf 'Post' "$Base/api/sessions/no-such-session/rewind" @{ message_id = 1 }
Check '回退：会话不存在 → 404' ($code -eq 404) "HTTP $code"
$r = Invoke-RestMethod -Method Post -Uri "$Base/api/sessions/$sid/rewind" -ContentType 'application/json' `
    -Body (@{ message_id = [int]$firstUser.id } | ConvertTo-Json) -TimeoutSec 20
Check '回退：正常路径 deleted>0' ([int]$r.deleted -gt 0) "deleted=$($r.deleted)"
Invoke-RestMethod -Method Delete -Uri "$Base/api/sessions/$sid" -TimeoutSec 15 | Out-Null

# ---------- ④ 提问卡片：挂起 → 列表标注 → 三档客户端错误 → 202 → 收尾 ----------
Write-Host '④ 提问卡片'
$sid = New-Session
$ask = Send-Chat $sid '先用 ask_user_question 工具问我一个问题：问题正文「要不要继续」，两个选项「继续」与「停止」（单选）。拿到我的回答后，只复述我选了什么并调用 finish_task 收尾。'
$deadline = (Get-Date).AddSeconds(150)
$pending = $false
$h = $null
while ((Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 1500
    $h = Invoke-RestMethod -Uri "$Base/api/health" -TimeoutSec 10
    if ([int]$h.ask.pending -gt 0) { $pending = $true; break }
    $st = Invoke-RestMethod -Uri "$Base/api/runs/$($ask.id)/status" -TimeoutSec 10
    if ($st.terminal) { break }
}
Check '提问：挂起了（health.ask.pending > 0）' $pending "pending=$($h.ask.pending)"
if ($pending) {
    $rows = Invoke-RestMethod -Uri "$Base/api/sessions?limit=50" -TimeoutSec 15
    $row = @($rows | Where-Object { $_.id -eq $sid })[0]
    Check '提问：会话列表标出 pending_ask' ($row.active_run.pending_ask -eq $true) 'active_run.pending_ask=true'
    Check '提问：带出第一个问题正文' ([string]$row.active_run.pending_ask_text -match '继续') "text=$($row.active_run.pending_ask_text)"
    $ev = curl.exe -s -N -m 8 "$Base/api/runs/$($ask.id)/events?since=0" 2>&1 | Out-String
    $callId = $null
    foreach ($m in [regex]::Matches($ev, '"call_id"\s*:\s*"([^"]+)"')) { $callId = $m.Groups[1].Value; break }
    Check '提问：事件流里取到 call_id' ($null -ne $callId) "call_id=$callId"
    if ($callId) {
        $code = StatusOf 'Post' "$Base/api/runs/$($ask.id)/answer" @{ call_id = 'nope'; answers = @() }
        Check '提问：错误 call_id → 409' ($code -eq 409) "HTTP $code"
        $code = StatusOf 'Post' "$Base/api/runs/$($ask.id)/answer" @{ call_id = $callId; answers = @(@{ question_index = 9; selected = @('继续') }) }
        Check '提问：越界 question_index → 400' ($code -eq 400) "HTTP $code"
        $code = StatusOf 'Post' "$Base/api/runs/$($ask.id)/answer" @{ call_id = $callId; answers = @(@{ question_index = 0; selected = @('这个选项不存在') }) }
        Check '提问：不存在的选项 → 400' ($code -eq 400) "HTTP $code"
        $code = StatusOf 'Post' "$Base/api/runs/$($ask.id)/answer" @{ call_id = $callId; answers = @(@{ question_index = 0; selected = @('继续') }) }
        Check '提问：正常作答 → 202' ($code -eq 202) "HTTP $code"
        $tail = Wait-Terminal $ask.id 240
        Check '提问：作答后继续并进终态' ($null -ne $tail -and $tail.status -eq 'done') "status=$($tail.status)"
        $all = ((Messages $sid) | ForEach-Object { [string]$_.content }) -join "`n"
        Check '提问：所选真的进了工具结果' ($all -match '继续') ''
    }
}
Invoke-RestMethod -Method Delete -Uri "$Base/api/sessions/$sid" -TimeoutSec 15 | Out-Null

# ---------- ⑤ 大文本粘贴：落盘、字节如实、两次不覆盖、两条正文上限 ----------
Write-Host '⑤ 大文本粘贴'
$ws = Join-Path $env:TEMP 'coder-paste-probe'
if (Test-Path $ws) { Remove-Item -LiteralPath $ws -Recurse -Force }
New-Item -ItemType Directory -Path $ws -Force | Out-Null
$sid = (Invoke-RestMethod -Method Post -Uri "$Base/api/session" -ContentType 'application/json' `
        -Body (@{ cwd = $ws } | ConvertTo-Json) -TimeoutSec 15).id
$big = ('A' * 1024) * 1536   # 1.5 MiB（大于单条消息的 1 MiB 上限、小于粘贴的 5 MiB 上限）
$pasteBody = @{ session_id = $sid; content = $big } | ConvertTo-Json -Compress
$p1 = Invoke-RestMethod -Method Post -Uri "$Base/api/paste" -ContentType 'application/json' -Body $pasteBody -TimeoutSec 90
$p2 = Invoke-RestMethod -Method Post -Uri "$Base/api/paste" -ContentType 'application/json' -Body $pasteBody -TimeoutSec 90
Check '粘贴：返回 bytes 与原文一致' ([int]$p1.bytes -eq $big.Length) "bytes=$($p1.bytes) 期望=$($big.Length)"
Check '粘贴：路径是 .coder/tmp/paste*.txt' ($p1.path -match '^\.coder/tmp/paste\d+-\d+\.txt$') "path=$($p1.path)"
Check '粘贴：文件真的落盘且大小一致' ((Test-Path -LiteralPath $p1.abs_path) -and ((Get-Item -LiteralPath $p1.abs_path).Length -eq $big.Length)) "size=$((Get-Item -LiteralPath $p1.abs_path).Length)"
Check '粘贴：两次不互相覆盖' ($p1.path -ne $p2.path) "p1=$($p1.path) p2=$($p2.path)"
$code = StatusOf 'Post' "$Base/api/paste" (@{ session_id = $sid; content = (('B' * 1024) * 5121) } | ConvertTo-Json -Compress)
Check '粘贴：超过 5 MiB → 413' ($code -eq 413) "HTTP $code"
$code = StatusOf 'Post' "$Base/api/chat" (@{ session_id = $sid; content = (('C' * 1024) * 1025) } | ConvertTo-Json -Compress)
Check '正文上限：单条消息超过 1 MiB → 413' ($code -eq 413) "HTTP $code"
$code = StatusOf 'Post' "$Base/api/paste" (@{ session_id = $sid; content = '' } | ConvertTo-Json -Compress)
Check '粘贴：空 content → 400' ($code -eq 400) "HTTP $code"
Invoke-RestMethod -Method Delete -Uri "$Base/api/sessions/$sid" -TimeoutSec 15 | Out-Null
Remove-Item -LiteralPath $ws -Recurse -Force

# ---------- ⑥ 持久目标状态机：null → active → paused → active → null ----------
Write-Host '⑥ 持久目标'
$sid = New-Session
$g0 = Invoke-RestMethod -Uri "$Base/api/sessions/$sid/goal" -TimeoutSec 15
Check '目标：无目标时 GET 回 null（事实，不是空对象）' ($null -eq $g0.goal) 'goal=null'
# `--turns 1` 钉住轮次，避免目标自激刷跑。
function GoalCmd($sid, $command) {
    Invoke-RestMethod -Method Post -Uri "$Base/api/sessions/$sid/goal" -ContentType 'application/json' `
        -Body (@{ command = $command } | ConvertTo-Json) -TimeoutSec 40
}
function GoalOf($sid) { (Invoke-RestMethod -Uri "$Base/api/sessions/$sid/goal" -TimeoutSec 15).goal }
$null = GoalCmd $sid '/goal 读 crates/app/src/platform/text.rs 的第 1 到第 5 行，复述第 1 行原文。--turns 1'
Start-Sleep -Milliseconds 800
$g1 = GoalOf $sid
Check '目标：set 之后 active 且 --turns 生效' ($g1.status -eq 'active' -and [int]$g1.max_turns -eq 1) "status=$($g1.status) turns=$($g1.turns_used)/$($g1.max_turns)"
$pause = GoalCmd $sid 'pause'
$g2 = GoalOf $sid
Check '目标：pause 之后 paused（点停止同款语义）' ($g2.status -eq 'paused') "status=$($g2.status) notice=$($pause.notice)"
$ar = Invoke-RestMethod -Uri "$Base/api/sessions/$sid/active-run" -TimeoutSec 10
if ($null -ne $ar.run -and -not $ar.run.terminal) {
    Invoke-RestMethod -Method Post -Uri "$Base/api/runs/$($ar.run.id)/cancel" -TimeoutSec 20 | Out-Null
    Start-Sleep -Seconds 2
}
$null = GoalCmd $sid 'resume'
Start-Sleep -Milliseconds 800
$g3 = GoalOf $sid
Check '目标：resume 之后不再 paused' ($null -ne $g3 -and $g3.status -ne 'paused') "status=$($g3.status)"
$null = GoalCmd $sid 'clear'
$g4 = GoalOf $sid
Check '目标：clear 之后 GET 回 null' ($null -eq $g4) 'goal=null'
$ar = Invoke-RestMethod -Uri "$Base/api/sessions/$sid/active-run" -TimeoutSec 10
if ($null -ne $ar.run -and -not $ar.run.terminal) {
    Invoke-RestMethod -Method Post -Uri "$Base/api/runs/$($ar.run.id)/cancel" -TimeoutSec 20 | Out-Null
}
Invoke-RestMethod -Method Delete -Uri "$Base/api/sessions/$sid" -TimeoutSec 15 | Out-Null

Write-Host ("失败 {0} 项" -f $script:fail)
if ($script:fail -gt 0) { exit 1 }
