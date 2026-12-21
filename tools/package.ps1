# BilidownRust 发布打包脚本
# 用法: pwsh -File tools\package.ps1 [-OutputDir release] [-NoFFmpeg]
# 产出: release\BilidownRust-v<版本>-windows-x64\  （bili-cli.exe + ffmpeg.exe + README）
#   -NoFFmpeg: 生成精简包（不附带 ffmpeg.exe，包名带 -lite 后缀，约省 220MB）；
#              用户可自行放置 ffmpeg.exe 到程序目录或安装后在 PATH 中探测。
param(
    [string]$OutputDir = "release",
    [string]$Profile = "release",
    [switch]$NoFFmpeg
)
$ErrorActionPreference = "Continue"
# $PSScriptRoot 在 Invoke-Expression 场景为空；脚本固定位于 <root>\tools\，
# 兜底用当前目录向上找 Cargo.toml
$scriptDir = if ($PSScriptRoot) { $PSScriptRoot } elseif ($MyInvocation.MyCommand.Path) { Split-Path -Parent $MyInvocation.MyCommand.Path } else { $null }
if ($scriptDir) {
    $root = Split-Path -Parent (Split-Path -Parent $scriptDir)
} else {
    $root = (Get-Location).Path
    while ($root -and -not (Test-Path (Join-Path $root "Cargo.toml"))) {
        $parent = Split-Path -Parent $root
        if ($parent -eq $root) { $root = $null; break }
        $root = $parent
    }
    if (-not $root) { throw "找不到包含 Cargo.toml 的项目根目录" }
}
Set-Location $root

# 1. 读版本号
$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"(.+)"').Matches[0].Groups[1].Value
Write-Host "版本: v$version"

# 2. 编译 release
cargo build --workspace --profile $Profile 2>&1 | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'cargo build 失败' }

# 3. 组装发布目录
$pkgName = "BilidownRust-v$version-windows-x64"
if ($NoFFmpeg) { $pkgName = "$pkgName-lite" }
$pkgDir = Join-Path $OutputDir $pkgName
if (Test-Path $pkgDir) { Remove-Item $pkgDir -Recurse -Force }
New-Item -ItemType Directory -Path $pkgDir | Out-Null

# 4. 复制主程序（CLI + GUI）
Copy-Item "target\$Profile\bili-cli.exe" $pkgDir
# GUI：Tauri 产物名 bilidown-gui.exe；dist 资源已用 tauri-build 的 include 嵌入，
# 但 WebView2Loader.dll 需随包分发（GUI 启动依赖）
Copy-Item "target\$Profile\bilidown-gui.exe" $pkgDir
# 若构建目录（沙箱/下载区）带 Low 完整性标签，exe 会继承它，导致无法与
# Medium 级别的 explorer/Shell 通信（表现为「打开目录」无反应）。显式设回 Medium。
$guiExeForLabel = Join-Path $pkgDir "bilidown-gui.exe"
if (Test-Path $guiExeForLabel) {
    icacls $guiExeForLabel /setintegritylevel Medium | Out-Null
}
foreach ($dll in @("WebView2Loader.dll")) {
    $dllPath = "target\$Profile\$dll"
    if (Test-Path $dllPath) { Copy-Item $dllPath $pkgDir }
}

# 5. 自带 ffmpeg：探测顺序与 mux.rs 一致（自带优先于 PATH）
$ffmpegSrc = $null
foreach ($cand in @(
    $env:BILIDOWN_FFMPEG,
    (Join-Path $root "ffmpeg\ffmpeg.exe"),
    (Join-Path $root "bin\ffmpeg.exe"),
    (Get-Command ffmpeg.exe -ErrorAction SilentlyContinue).Source,
    (Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\Gyan.FFmpeg*" -Recurse -Filter ffmpeg.exe -ErrorAction SilentlyContinue | Select-Object -First 1).FullName
)) {
    if ($cand -and (Test-Path $cand)) { $ffmpegSrc = $cand; break }
}
if (-not $NoFFmpeg -and $ffmpegSrc) {
    Copy-Item $ffmpegSrc (Join-Path $pkgDir "ffmpeg.exe")
    Write-Host "自带 ffmpeg: $ffmpegSrc ($([math]::Round((Get-Item $ffmpegSrc).Length/1MB,1)) MB)"
} elseif ($NoFFmpeg) {
    Write-Host "精简包（-NoFFmpeg）：不附带 ffmpeg.exe；混流/转 MP3 需用户自行准备 ffmpeg"
} else {
    Write-Warning "未找到 ffmpeg.exe——发布包将不含混流工具，用户需 winget install Gyan.FFmpeg 或手动放置"
}

# 6. 附带 README
Copy-Item "README.md" $pkgDir

# 7. GUI 便携数据说明：GUI 首次运行在 exe 同目录建 history.jsonl（portable 模式），
#    无需额外配置文件。检查 dist 资源是否已编译进 GUI exe（Tauri 默认嵌入）。
$guiExe = Join-Path $pkgDir "bilidown-gui.exe"
if (Test-Path $guiExe) {
    $size = (Get-Item $guiExe).Length
    if ($size -lt 5MB) { Write-Warning "bilidown-gui.exe 仅 $([math]::Round($size/1MB,1)) MB，前端 dist 可能未嵌入，请确认 tauri.conf.json frontendDist 配置" }
}

# 8. 产物清单 + 大小
Write-Host ""
Write-Host "=== 发布包就绪: $pkgDir ==="
Get-ChildItem $pkgDir | ForEach-Object { Write-Host ("{0,-16} {1,10} bytes" -f $_.Name, $_.Length) }
$zip = Join-Path $OutputDir "$pkgName.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path "$pkgDir\*" -DestinationPath $zip
Write-Host ("压缩包: {0} ({1} MB)" -f $zip, [math]::Round((Get-Item $zip).Length/1MB,1))
