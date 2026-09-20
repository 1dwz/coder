# build.ps1 — 编译并部署到 dist\coder\coder.exe.new，然后等待 5 秒让外部看门狗重启服务器
#
# 机制：产物写到一个**不被运行进程占用**的 coder.exe.new，由外部看门狗（或手动触发）
# 将其替换为 coder.exe 并重启。因此构建只需「编译 + 复制到 .new」，无需停进程/停看门狗。
#
# 用法：
#   pwsh ./build.ps1                 # 完整构建（前端 + 后端 + 部署 .new）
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
        npm test
        if ($LASTEXITCODE -ne 0) { Write-Error 'npm test 失败（前端单元测试未通过，已中止构建）' }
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
    Write-Host "==> [1/3] 跳过前端构建 (-SkipFrontend)，使用现有产物" -ForegroundColor DarkGray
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

# ---------- 3. 部署到 dist\coder\coder.exe.new ----------
Write-Host "==> [3/3] 部署到 $Dist\coder.exe.new" -ForegroundColor Cyan

New-Item -ItemType Directory -Force -Path $Dist | Out-Null
Copy-Item (Join-Path $Root 'target\release\coder.exe') (Join-Path $Dist 'coder.exe.new') -Force

# 数据目录已迁移到全局：%APPDATA%\coder（data.db / mcp.json / skills / roles）
Write-Host "    数据目录: %APPDATA%\coder （全局，随用户漫游）" -ForegroundColor Green

# ---------- 4. 等待看门狗替换并重启 ----------
Write-Host "==> 等待 5 秒，让外部看门狗替换 coder.exe 并重启服务器..." -ForegroundColor Cyan
Start-Sleep -Seconds 5

Write-Host ""
Write-Host "构建完成 ✔" -ForegroundColor Green
Write-Host "  产物: $Dist\coder.exe.new （由看门狗接管替换 coder.exe 并重启）"
Write-Host "  访问: http://127.0.0.1:7610"
Get-ChildItem $Dist -Recurse -File | ForEach-Object {
    Write-Host ("  {0,-40} {1,8:N1} MB" -f $_.FullName.Substring($Dist.Length + 1), ($_.Length / 1MB))
}
