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
# 代价：会真实调用模型（三四个极小任务，约 40~60 秒），且会**自己建会话并在结束时删掉**。
# 不碰任何既有会话。判据全部只读服务端可查的事实（run 终态 / 消息行 / 队列清单 / 健康读数）。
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
            $args['Body'] = ($body | ConvertTo-Json -Depth 6)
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
$R = Send-Chat $sid '读 crates/app/src/text.rs 的第 1 到第 20 行，然后用一句话总结。'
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
$run = Send-Chat $sid '读 crates/app/src/text.rs 的第 1 到第 10 行，用一句话总结。'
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

Write-Host ("失败 {0} 项" -f $script:fail)
if ($script:fail -gt 0) { exit 1 }
