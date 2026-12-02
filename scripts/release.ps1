# wind-filemanager 发布脚本：构建 → 组装 → **验证** → 压包。
#
#   .\scripts\release.ps1                        # 打包到 artifacts\release\
#   .\scripts\release.ps1 -SkipBuild             # 复用现成的 target\release\windfm.exe
#   .\scripts\release.ps1 -NoSmoke               # 无桌面会话的 runner 上跳过冒烟
#
# 产物：
#   wind-filemanager-<版本>-x64.zip          exe + 说明
#   wind-filemanager-<版本>-x64.zip.sha256   sha256sum 格式，scoop / 校验用
#   wind-filemanager-<版本>-smoke.png        冒烟截图（不进包，是"这个包长这样"的存照）
#
# ## 为什么打包要跑一次程序
#
# 编得过 ≠ 跑得起来。这一步用**暂存目录里的那个 exe**（不是 target 下的）跑一次离屏
# 截图，走完真实的启动路径：读配置、建窗口、渲染首帧、落盘 PNG。它是唯一一道端到端
# 检查，能挡住"少带了一个运行时依赖""首帧就 panic"这类只在打包产物上才出现的问题。
#
# 冒烟用的是**临时配置目录**（WINDFM_CONFIG_DIR），不碰开发机上真正的那份：否则打一次
# 包就把自己的会话、标签页覆盖一遍。

param(
    # 输出目录。默认 artifacts\release\。
    [string]$Out,
    # 期望的版本号（CI 传 git tag，前缀 v 会被去掉）。与 Cargo.toml 不符即失败。
    [string]$ExpectVersion,
    # 允许从有未提交改动的工作树打包。
    [switch]$AllowDirty,
    # 复用 target\release 里已有的 exe，不重新 cargo build。
    [switch]$SkipBuild,
    # 跳过启动冒烟（无桌面会话的 CI runner 上用）。
    [switch]$NoSmoke,
    # 允许 windui.ref 处于"跟随分支"模式下打包。**发正式版时不要用**。
    [switch]$AllowFloatingWindui
)

$ErrorActionPreference = "Stop"
. "$PSScriptRoot\common.ps1"

$App    = "wind-filemanager"   # 包名 / scoop 应用名
$Exe    = "windfm.exe"         # [[bin]] name
$Arch   = "x64"
$OutDir = if ($Out) { $Out } else { "$ArtifactDir\release" }
$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$Root\target" }

# ---------- 版本 ----------
# （版本号读取 Get-CargoVersion 在 common.ps1：bump.ps1 也要用。）

# git 提交与工作树状态。不在 git 仓库里也能打包（返回空提交号），只是包里没有出处。
function Get-GitInfo ([string]$path) {
    $info = @{ Commit = ""; Dirty = $false; Known = $false }
    if (-not (Test-Path $path)) { return $info }
    $commit = git -C $path rev-parse --verify HEAD 2>$null
    if ($LASTEXITCODE -ne 0) { return $info }
    $info.Commit = $commit.Trim()
    $info.Dirty  = [bool]((git -C $path status --porcelain) -join "")
    $info.Known  = $true
    return $info
}

# path 依赖各自的 git 状态。
#
# 拒绝脏工作树，图的是"这个包由哪次提交产生"有个准数。而 windui 是 **path 依赖**
# （../wind-ui-rust）——它占了这个 exe 的一大半，却完全不在本仓库的 git status 里。
# 只管本仓库等于把那半边的可重现性凭空丢了：同一个提交，隔壁改一行，打出来就是另一个
# 程序，而包上任何地方都看不出区别。
#
# 从 Cargo.toml 现扫而不是把 ../wind-ui-rust 写死：日后再添一个 path 依赖时，写死的
# 那种会**静默**漏掉它——正是这里要防的那类事。
function Get-PathDeps {
    $deps = @()
    $seen = @{}
    foreach ($line in Get-Content "$Root\Cargo.toml" -Encoding UTF8) {
        if ($line -notmatch 'path\s*=\s*"([^"]+)"') { continue }
        $rel = $Matches[1]
        # 本仓库内部的 crates/* 不算：它们就在本仓库的 git status 里，已经管着了
        if ($rel -like "crates/*") { continue }
        $raw = Join-Path $Root $rel
        if (-not (Test-Path $raw)) { continue }
        $full = (Resolve-Path $raw).Path
        if ($seen.ContainsKey($full)) { continue }
        $seen[$full] = $true
        $g = Get-GitInfo $full
        $deps += @{ Name = (Split-Path $full -Leaf); Path = $full; Commit = $g.Commit; Dirty = $g.Dirty; Known = $g.Known }
    }
    return $deps
}

# ---------- 组装 ----------
function Copy-Staging ([string]$stage, [string]$version, [array]$deps) {
    # 先确认**暂存目录里那一个** exe 没开着。否则 Copy-Item 会丢一句含混的
    # "another process" 报错指着 exe，而真正要说的是"先把那个程序关掉"。
    #
    # 必须按**路径**过滤，不能只按进程名：开发机上多半正开着一个自己在用的 windfm，
    # 按名字找会把它也算进来，于是打包永远被一个与打包无关的进程挡住。
    $target = "$stage\$Exe"
    $live = Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($Exe)) -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $target }
    if ($live) {
        ErrMsg "暂存目录里的 $Exe 正开着 (PID $($live.Id -join ', '))，先关掉它再打包"
        ErrMsg "  $target"
        return $false
    }

    if (Test-Path -LiteralPath $stage) {
        $resolvedStage = (Resolve-Path -LiteralPath $stage).Path
        $resolvedOut = (Resolve-Path -LiteralPath $OutDir).Path
        if ((Split-Path -Parent $resolvedStage) -ne $resolvedOut) { throw "打包暂存目录必须位于输出目录中" }
        Remove-Item -LiteralPath $resolvedStage -Recurse -Force
    }
    New-Item -ItemType Directory -Path $stage -Force | Out-Null

    $built = "$TargetDir\release\$Exe"
    if (-not (Test-Path $built)) { ErrMsg "没找到 $built"; return $false }
    Copy-Item $built "$stage\$Exe" -Force
    Copy-Item "$Root\LICENSE-BINARY.txt" "$stage\LICENSE.txt"
    Copy-Item "$Root\licenses" "$stage\licenses" -Recurse
    $windui = $deps | Where-Object Name -eq "wind-ui-rust"
    Copy-Item "$($windui.Path)\LICENSE-MIT" "$stage\licenses\WindUI-MIT.txt"
    Copy-Item "$($windui.Path)\LICENSE-APACHE" "$stage\licenses\WindUI-Apache-2.0.txt"
    Copy-CrateLicenses "$stage\licenses"

    Write-Readme "$stage\README.txt" $version $windui.Commit
    return $true
}

function Copy-CrateLicenses ([string]$directory) {
    $json = cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw "无法读取 Cargo 依赖的许可证" }
    $crates = ($json | ConvertFrom-Json).packages | Where-Object source -like "registry+*"
    $notices = [System.Collections.Generic.List[string]]::new()
    foreach ($crate in $crates | Sort-Object name,version) {
        $base = Split-Path $crate.manifest_path -Parent
        $files = @(Get-ChildItem $base -File | Where-Object Name -match '^(LICEN[CS]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)([._-]|$)')
        if ($crate.license_file) {
            $files += Get-Item (Join-Path $base $crate.license_file)
        }
        $notices.Add("$($crate.name) $($crate.version) ($($crate.license))")
        foreach ($file in $files | Sort-Object FullName -Unique) {
            $notices.Add($file.Name)
            $notices.Add([IO.File]::ReadAllText($file.FullName).TrimEnd())
        }
        $notices.Add("")
        if ($crate.name -eq 'option-ext') {
            # option-ext 以 MPL-2.0 分发，随包提供该版本的源文件及许可。
            $source = Join-Path $directory "$($crate.name)-$($crate.version)"
            New-Item -ItemType Directory -Path $source | Out-Null
            Copy-Item -Path @("$base/src", "$base/Cargo.toml", "$base/README.md", "$base/LICENSE.txt") -Destination $source -Recurse
        }
    }
    [IO.File]::WriteAllLines((Join-Path $directory "Rust-dependencies.txt"), $notices)
}

function Write-Readme ([string]$path, [string]$version, [string]$winduiCommit) {
    $body = @"
WindFM $version ($Arch)

双栏文件管理器。绿色应用：解压到一个目录，双击 $Exe 即可使用。

配置存在 %APPDATA%\windfm\，卸载或换目录都不影响。想改成便携（配置跟着程序走），
在 $Exe 旁边建一个名为 portable 的空文件即可。

  $Exe        程序
  README.txt  本文件
  LICENSE.txt WindFM 官方二进制使用许可
  licenses/   第三方许可证及 option-ext 源码

WindUI 版本 https://github.com/huanfeng/wind-ui-rust/tree/$winduiCommit
构建：$(Get-Date -Format 'yyyy-MM-dd')

版本下载 https://github.com/huanfeng/scoop-bucket/releases/tag/wind-filemanager-v$version
"@
    # 记事本打开要能正常换行，故 CRLF；带 BOM 免得被当成 ANSI
    $body = $body -replace "`r?`n", "`r`n"
    [IO.File]::WriteAllText($path, $body, (New-Object Text.UTF8Encoding $true))
}

# ---------- 冒烟 ----------
# 用暂存目录里的 exe 跑一次离屏截图。见文件头「为什么打包要跑一次程序」。
function Invoke-Smoke ([string]$stage, [string]$shot) {
    if (Test-Path $shot) { Remove-Item $shot -Force }
    $tmpCfg = Join-Path ([IO.Path]::GetTempPath()) ("windfm-smoke-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
    New-Item -ItemType Directory -Path $tmpCfg -Force | Out-Null
    $saved = $env:WINDFM_CONFIG_DIR
    $env:WINDFM_CONFIG_DIR = $tmpCfg
    try {
        # 必须 Start-Process -PassThru + WaitForExit：release 是 GUI 子系统程序
        # （windows_subsystem = "windows"），`& exe` 不会阻塞，脚本会在它画完之前
        # 就去查截图，然后报一句"没出图"——而图其实一秒后才落盘。
        $p = Start-Process -FilePath "$stage\$Exe" -ArgumentList "--screenshot", "`"$shot`"" -PassThru
        if (-not $p.WaitForExit(90000)) {
            $p.Kill()
            ErrMsg "启动 90 秒没退出——多半是弹了个错误框在等人点确定"
            return $false
        }
        if ($p.ExitCode -ne 0) { ErrMsg "冒烟退出码 $($p.ExitCode)"; return $false }
        if (-not (Test-Path $shot)) { ErrMsg "冒烟没出截图：$shot"; return $false }
        return (Test-Shot $shot)
    } finally {
        $env:WINDFM_CONFIG_DIR = $saved
        Remove-Item $tmpCfg -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# 截图不是一张空窗口。
#
# **不按文件大小判**。纯色大片的正确截图也可能很小，按阈值设判据会误伤好产物——
# 而一个会误伤正确结果的判据比没有判据更坏：它教人去调阈值，而不是去看那张图。
#
# 判据是取样点上有多少种颜色：渲染器起不来时窗口是纯白或纯黑（1~2 种），真画出来
# 就有底色、文字、强调色、边框、图标。
function Test-Shot ([string]$shot) {
    Add-Type -AssemblyName System.Drawing
    $img = [Drawing.Image]::FromFile($shot)
    try {
        $bmp = New-Object Drawing.Bitmap $img
        $colors = @{}
        # 网格取样而不是逐像素：一张 1100x700 有七十万个点，而这里只需要知道
        # "画面上不止一种颜色"
        for ($x = 5; $x -lt $bmp.Width; $x += 37) {
            for ($y = 5; $y -lt $bmp.Height; $y += 29) {
                $colors[$bmp.GetPixel($x, $y).ToArgb()] = $true
            }
        }
        $n = $colors.Count
        $bmp.Dispose()
        if ($n -lt 4) {
            ErrMsg "截图上只有 $n 种颜色，界面多半没画出来（渲染器起不来？）"
            return $false
        }
        Gray "  冒烟截图 $(Size-Of $shot)，取样到 $n 种颜色"
        return $true
    } finally {
        $img.Dispose()
    }
}

# ---------- 主流程 ----------
$version = Get-CargoVersion
if (-not $version) { ErrMsg "Cargo.toml 里读不到 [workspace.package] 的 version"; exit 1 }

if ($ExpectVersion -and ($AllowDirty -or $SkipBuild -or $AllowFloatingWindui)) {
    ErrMsg "正式打包需要从固定依赖与干净工作树重新构建"
    exit 1
}
if ($ExpectVersion) {
    $want = $ExpectVersion -replace '^v', ''
    if ($want -ne $version) {
        ErrMsg "版本对不上: 期望 $want (来自 tag)，Cargo.toml 是 $version"
        ErrMsg "改 Cargo.toml 的版本并提交，再重新打 tag"
        exit 1
    }
}

$git = Get-GitInfo $Root
if ($git.Dirty -and -not $AllowDirty) {
    ErrMsg "工作树有未提交的改动。发布包必须能对应到一个确定的提交。"
    ErrMsg "提交它们，或加 -AllowDirty（仅限试打包）"
    exit 1
}

$deps = Get-PathDeps
foreach ($d in $deps) {
    if (-not $d.Known) { Warn "path 依赖 $($d.Name) 不在 git 工作树里，包内 README 记不下它的出处"; continue }
    if ($d.Dirty -and -not $AllowDirty) {
        ErrMsg "path 依赖 $($d.Name) 有未提交的改动（$($d.Path)）"
        ErrMsg "它编进了这个 exe 的一大半，脏着打出来的包说不清是哪一版"
        exit 1
    }
}

# windui.ref 处于跟随模式时拒绝打包：包内 README 写的那个提交号必须确有其事，
# 而分支名什么都没说——同一个分支名今天与下周指向的是两份不同的代码。
$pin = Get-PinnedWindui
$windui = $deps | Where-Object Name -eq "wind-ui-rust"
if (-not $windui -or -not $windui.Known) {
    ErrMsg "找不到 ../wind-ui-rust 的 Git 提交"
    exit 1
}
if ((Test-IsCommitSha $pin) -and $windui.Commit -ne $pin) {
    ErrMsg "windui.ref 固定为 $pin，但实际检出的是 $($windui.Commit)"
    exit 1
}
if ($pin -and -not (Test-IsCommitSha $pin) -and -not $AllowFloatingWindui) {
    ErrMsg "windui.ref 现在是跟随模式（$pin），不能用来发版"
    ErrMsg "把它改成 ../wind-ui-rust 的 40 位提交号（且那个提交已推到远端），或加 -AllowFloatingWindui 试打包"
    exit 1
}

Say "== wind-filemanager $version ($Arch) =="
Gray "  提交 $(if ($git.Known) { $git.Commit } else { '未知' })$(if ($git.Dirty) { ' (dirty)' })"
foreach ($d in $deps) { Gray "  $($d.Name) $($d.Commit)$(if ($d.Dirty) { ' (dirty)' })" }

if (-not $SkipBuild) {
    Say "`n[1/4] 构建"
    cargo build --locked --release -p windfm-app
    if ($LASTEXITCODE -ne 0) { ErrMsg "构建失败"; exit 1 }
} else {
    Warn "`n[1/4] 跳过构建（-SkipBuild）"
}

Say "`n[2/4] 组装"
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$stage = "$OutDir\$App-$version-$Arch"
if (-not (Copy-Staging $stage $version $deps)) { exit 1 }
Gray "  $stage"

Say "`n[3/4] 验证"
if ($NoSmoke) {
    Warn "  跳过冒烟（-NoSmoke）—— 这是唯一一道端到端检查，只在没有桌面会话时才该跳"
} else {
    $shot = "$OutDir\$App-$version-smoke.png"
    if (-not (Invoke-Smoke $stage $shot)) { ErrMsg "冒烟失败：这个包起不来，不该发出去"; exit 1 }
}

Say "`n[4/4] 压包"
$zip = "$OutDir\$App-$version-$Arch.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path "$stage\*" -DestinationPath $zip -CompressionLevel Optimal
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
# sha256sum 格式（两个空格），`sha256sum -c` 与 scoop 都认这个形状
[IO.File]::WriteAllText("$zip.sha256", "$hash  $(Split-Path $zip -Leaf)`n", [System.Text.Encoding]::ASCII)
Remove-Item -LiteralPath $stage -Recurse -Force

Say "`n完成"
Gray "  $zip  $(Size-Of $zip)"
Gray "  sha256 $hash"
