# build.ps1 — 编译并组装 dist/coder 发布目录（保留 data 文件夹）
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

# ---------- 3. 停止正在运行的 coder 进程（exe 被锁无法覆盖） ----------
$running = Get-Process coder, fs-tool, shell-tool -ErrorAction SilentlyContinue
if ($running) {
    Write-Host "==> 停止运行中的 coder 进程（exe 被锁定，无法覆盖）" -ForegroundColor Yellow
    $running | Stop-Process -Force
    Start-Sleep -Milliseconds 500
}

# ---------- 4. 组装 dist/coder（保留 data） ----------
Write-Host "==> [3/3] 组装 $Dist" -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path (Join-Path $Dist 'addon'), (Join-Path $Dist 'data') | Out-Null

Copy-Item (Join-Path $Root 'target\release\coder.exe') $Dist -Force
Copy-Item (Join-Path $Root 'target\release\fs-tool.exe'), (Join-Path $Root 'target\release\shell-tool.exe') (Join-Path $Dist 'addon') -Force

# dist/coder/data 原样保留，不做任何删除操作
$dataFiles = Get-ChildItem (Join-Path $Dist 'data') -ErrorAction SilentlyContinue
if ($dataFiles) {
    Write-Host "    data 保留: $($dataFiles.Count) 个文件未动" -ForegroundColor Green
}

# ---------- 完成 ----------
Write-Host ""
Write-Host "构建完成 ✔" -ForegroundColor Green
Write-Host "  启动: cd $Dist; .\coder.exe"
Write-Host "  访问: http://127.0.0.1:7610"
Get-ChildItem $Dist -Recurse -File | ForEach-Object {
    Write-Host ("  {0,-40} {1,8:N1} MB" -f $_.FullName.Substring($Dist.Length + 1), ($_.Length / 1MB))
}
