# 一键发版：改版本号 → 钉 windui → 提交 → 打标签（可选推送）。
#
#   .\scripts\bump.ps1 patch          # 0.1.0 -> 0.1.1
#   .\scripts\bump.ps1 minor          # 0.1.0 -> 0.2.0
#   .\scripts\bump.ps1 0.3.0          # 指定版本
#   .\scripts\bump.ps1 minor -Push    # 并推送 main 与标签（推标签即触发 release.yml）
#
# 把「README 里那一串手工步骤」固化下来，因为每一步漏掉的后果都是发出去之后才发现：
#   - Cargo.toml 版本与标签对不上   -> release.ps1 当场失败（这里先替你对齐）
#   - windui.ref 还是跟随分支       -> release.ps1 拒绝打包（这里替你钉到 windui 的当前提交）
#   - 发版提交没推上去就打了标签    -> CI 检出的是一个远端没有的提交
#
# 默认**不推送**：打完标签先在本地看一眼 `git log` 与更新说明预览，再决定。推送是
# 对外可见的动作，不该是敲错一个参数就发生的事。
#
# 发版提交里 windui.ref 是 40 位提交号（标签指向它）；紧接着再来一个提交把它恢复成
# 原来的跟随模式，所以日常开发不受影响。要保留钉死状态用 -KeepPin。

param(
    [Parameter(Mandatory, Position = 0)]
    # major | minor | patch，或形如 0.3.0 的完整版本号
    [string]$Version,
    # 提交与打标签后推送 main 和标签。
    [switch]$Push,
    # 发版后不把 windui.ref 恢复成跟随模式。
    [switch]$KeepPin
)

$ErrorActionPreference = "Stop"
. "$PSScriptRoot\common.ps1"
# git 输出的是 UTF-8；控制台代码页（如 936）会把汉字的末字节连同换行一起吃掉，提交说明就粘成一行
[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false

function Invoke-Git { git -C $Root @args; if ($LASTEXITCODE -ne 0) { throw "git $($args -join ' ') 失败" } }
function Die ([string]$m) { ErrMsg $m; exit 1 }

# ---------- 新版本号 ----------
$cur = Get-CargoVersion
if (-not $cur -or $cur -notmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') { Die "Cargo.toml 的版本读不出来或不是 x.y.z: '$cur'" }
$c = [version]$cur
$new = switch ($Version) {
    "major" { "$($c.Major + 1).0.0" }
    "minor" { "$($c.Major).$($c.Minor + 1).0" }
    "patch" { "$($c.Major).$($c.Minor).$($c.Build + 1)" }
    default { $Version -replace '^v', '' }
}
if ($new -notmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') { Die "版本号要形如 0.3.0（或 major / minor / patch）: '$Version'" }
if ([version]$new -lt $c) { Die "新版本 $new 不能小于当前的 $cur" }
$tag = "v$new"

# ---------- 前置检查 ----------
$branch = (Invoke-Git rev-parse --abbrev-ref HEAD).Trim()
if ($branch -ne "main") { Die "只能在 main 上发版（现在在 $branch）" }
# 未跟踪文件不算脏：它们进不了发版提交，也不影响打出来的包
if ((Invoke-Git status --porcelain --untracked-files=no) -join "") { Die "工作树有未提交的改动，先提交或贮藏" }
Invoke-Git fetch origin --tags --quiet
if (Invoke-Git tag --list $tag) { Die "标签 $tag 已存在" }
if ([version]$new -eq $c -and (Invoke-Git tag --list "v*")) {
    Die "只有首次发版可以使用当前版本，后续版本必须大于 $cur"
}
$behind = [int](Invoke-Git rev-list --count "HEAD..origin/main")
if ($behind -gt 0) { Die "本地落后 origin/main $behind 个提交，先 pull" }

# ---------- windui 钉死 ----------
$origRef = Get-Content $PinFile -Raw -Encoding UTF8
$pinned = Get-PinnedWindui
$pinNote = ""
if (-not (Test-IsCommitSha $pinned)) {
    $ui = (Resolve-Path "$Root\..\wind-ui-rust" -ErrorAction SilentlyContinue)
    if (-not $ui) { Die "找不到 ../wind-ui-rust，没法钉 windui.ref" }
    if ((git -C $ui.Path status --porcelain --untracked-files=no) -join "") { Die "windui 有未提交的改动，先处理" }
    $sha = (git -C $ui.Path rev-parse HEAD).Trim()
    # 钉的提交必须 CI 检得出来，也就是远端已有
    if (-not (git -C $ui.Path branch -r --contains $sha)) { Die "windui 的 $($sha.Substring(0,7)) 还没推到远端，先推" }
    $lines = $origRef -split "`n"
    $idx = -1
    for ($i = 0; $i -lt $lines.Count; $i++) {
        $t = $lines[$i].Trim()
        if ($t -and -not $t.StartsWith("#")) { $idx = $i; break }
    }
    if ($idx -lt 0) { Die "windui.ref 里没有可替换的提交号行" }
    $lines[$idx] = $sha
    [IO.File]::WriteAllText($PinFile, ($lines -join "`n"), (New-Object Text.UTF8Encoding $false))
    $pinNote = "windui -> $($sha.Substring(0,7))"
}

# ---------- 改版本号 ----------
$toml = Get-Content "$Root\Cargo.toml" -Raw -Encoding UTF8
$pat = '(?ms)(\[workspace\.package\].*?^version\s*=\s*")[^"]+(")'
if ($toml -notmatch $pat) { Die "Cargo.toml 里没找到 [workspace.package] 的 version" }
$toml = [regex]::Replace($toml, $pat, "`${1}$new`${2}", 1)
[IO.File]::WriteAllText("$Root\Cargo.toml", $toml, (New-Object Text.UTF8Encoding $false))
# 只刷新本工作区各 crate 在 Cargo.lock 里的版本号，不升级任何第三方依赖
cargo update --workspace --manifest-path "$Root\Cargo.toml" 2>&1 | Out-Null
if ($LASTEXITCODE -ne 0) { Die "cargo update --workspace 失败" }

Say "== $cur -> $new =="
if ($pinNote) { Gray "  $pinNote" }

# ---------- 提交 + 标签 ----------
Invoke-Git add Cargo.toml Cargo.lock windui.ref
git -C $Root diff --cached --quiet
if ($LASTEXITCODE -eq 1) {
    "chore(release): $tag" | git -C $Root commit -F -
    if ($LASTEXITCODE -ne 0) { throw "提交失败" }
} elseif ($LASTEXITCODE -ne 0) {
    throw "读取待提交的发版改动失败"
}
Invoke-Git tag -a $tag -m "WindFM $tag"

# 更新说明预览（CI 发布时会用同一个脚本再生成一遍）
Say "`n更新说明预览："
& "$PSScriptRoot\release-notes.ps1" -To $tag

# ---------- 恢复跟随 ----------
if ($pinNote -and -not $KeepPin) {
    [IO.File]::WriteAllText($PinFile, $origRef, (New-Object Text.UTF8Encoding $false))
    Invoke-Git add windui.ref
    "chore: windui.ref 恢复跟随" | git -C $Root commit -F -
    if ($LASTEXITCODE -ne 0) { throw "提交失败" }
    Gray "windui.ref 已恢复为跟随模式（标签指向的发版提交里它仍是钉死的）"
}

# ---------- 推送 ----------
if ($Push) {
    Say "`n推送 main 与 $tag"
    Invoke-Git push --atomic origin main $tag
    Say "已推送。release.yml 将检查、打包并发布到 Scoop bucket"
} else {
    Say "`n本地已就绪。确认无误后推送（推标签即触发发布）："
    Gray "  git push --atomic origin main $tag"
}
