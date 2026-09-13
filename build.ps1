# build.ps1 — 编译并组装 dist/coder 发布目录（数据目录为全局 %APPDATA%\coder）
# 用法：
#   pwsh ./build.ps1                 # 完整构建（前端 + 后端 + 组装）
#   pwsh ./build.ps1 -SkipFrontend   # 跳过前端构建（前端源码未改动时用）
param(
    [switch]$SkipFrontend
)

$ErrorActionPreference = 'Stop'
$Root = $PSScriptRoot
$Dist = Join-Path $Root 'dist\coder'

Write-Host "==> coder 构建脚本" -ForegroundColor Cyan

# ---------- 0. 环境检查 ----------
foreach ($tool in 'cargo', 'node', 'npm') {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        Write-Error "缺少工具链: $tool （请先安装并加入 PATH）"
    }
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
        npm run build
        if ($LASTEXITCODE -ne 0) { Write-Error 'npm run build 失败' }
    } finally {
        Pop-Location
    }
} else {
    Write-Host "==> [1/3] 跳过前端构建 (-SkipFrontend)" -ForegroundColor DarkGray
}

# ---------- 2. 后端 release 构建 ----------
Write-Host "==> [2/3] cargo build --release" -ForegroundColor Cyan
Push-Location $Root
try {
    cargo build --release --workspace
    if ($LASTEXITCODE -ne 0) { Write-Error 'cargo build 失败' }
} finally {
    Pop-Location
}

# ---------- 3. 停止会锁定构建产物的 coder 进程（exe 被锁无法覆盖） ----------
# 只终止「运行我们即将覆盖的 exe」的进程（按端口反查 PID，限定本发布目录），
# 绝不 blanket-kill 所有 coder —— 否则会误杀用户从别处（如 %APPDATA%\coder）启动的实例。
$targetExe = (Join-Path $Dist 'coder.exe')
$port = if ($env:CODER_PORT) { [int]$env:CODER_PORT } else { 7610 }
$listening = Get-NetTCPConnection -LocalPort $port -State Listen -ErrorAction SilentlyContinue
$killed = $false
foreach ($conn in $listening) {
    $ownerPid = $conn.OwningProcess
    $proc = Get-Process -Id $ownerPid -ErrorAction SilentlyContinue
    if ($proc -and $proc.Path -and ($proc.Path -ieq $targetExe)) {
        Write-Host "==> 停止运行中的 coder（$($proc.Path)，占用端口 $port）" -ForegroundColor Yellow
        Stop-Process -Id $ownerPid -Force
        $killed = $true
    }
}
if ($killed) { Start-Sleep -Milliseconds 500 }

# ---------- 4. 组装 dist/coder ----------
Write-Host "==> [3/3] 组装 $Dist" -ForegroundColor Cyan

# 发布目录不存在时先创建（首次构建/目录被清理后的自愈）
New-Item -ItemType Directory -Force -Path $Dist | Out-Null

# 清理旧版本发布目录中的插件产物，避免已废弃的 addon 被误认为仍受支持
$legacyAddon = Join-Path $Dist 'addon'
if (Test-Path $legacyAddon) {
    Remove-Item $legacyAddon -Recurse -Force
}

Copy-Item (Join-Path $Root 'target\release\coder.exe') $Dist -Force

# 数据目录已迁移到全局：%APPDATA%\coder（data.db / mcp.json / skills / roles）
Write-Host "    数据目录: %APPDATA%\coder （全局，随用户漫游）" -ForegroundColor Green

# ---------- 完成 ----------
Write-Host ""
Write-Host "构建完成 ✔" -ForegroundColor Green
Write-Host "  启动: cd $Dist; .\coder.exe"
Write-Host "  访问: http://127.0.0.1:7610"
Get-ChildItem $Dist -Recurse -File | ForEach-Object {
    Write-Host ("  {0,-40} {1,8:N1} MB" -f $_.FullName.Substring($Dist.Length + 1), ($_.Length / 1MB))
}
