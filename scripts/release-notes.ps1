# 从提交记录生成一版的更新说明（Markdown），给 GitHub Release 正文用，
# 程序里的「检查更新」对话框读的也是它。
#
#   .\scripts\release-notes.ps1                    # 上一个 v* 标签 .. HEAD，打印到屏幕
#   .\scripts\release-notes.ps1 -Out notes.md      # 写文件（UTF-8 无 BOM，gh --notes-file 直接吃）
#   .\scripts\release-notes.ps1 -From v0.1.0 -To v0.2.0
#
# 只收 feat / fix / perf 三类——它们是用户能感觉到的变化。docs / build / ci / test /
# chore / refactor 对使用者没有信息量，放进去只会把真正的变化淹掉。提交说明本身就是
# 写给人看的一句话（仓库约定 `类型(范围): 说明`），所以不再二次加工，只去掉前缀。

param(
    # 起点（不含）。默认取 To 之前最近的 v* 标签；没有任何标签则视为首个版本。
    [string]$From,
    # 终点（含）。
    [string]$To = "HEAD",
    # 输出文件。不给就打印到屏幕。
    [string]$Out
)

$ErrorActionPreference = "Stop"
. "$PSScriptRoot\common.ps1"
# git 输出的是 UTF-8；控制台代码页（如 936）会把汉字的末字节连同换行一起吃掉，提交说明就粘成一行
[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false

# To 本身若正好是标签，`describe` 会返回它自己；所以从 To 的**父提交**往前找，
# 否则「v0.2.0 的说明」会变成空区间。
if (-not $From) {
    $From = (git -C $Root describe --tags --abbrev=0 --match "v*" "$To^" 2>$null)
    if ($LASTEXITCODE -ne 0) { $From = "" }
}

$groups = [ordered]@{ feat = "新功能"; fix = "修复"; perf = "性能" }
$buckets = @{}
foreach ($k in $groups.Keys) { $buckets[$k] = New-Object System.Collections.Generic.List[string] }

if ($From) {
    $subjects = git -C $Root log --no-merges --format=%s "$From..$To"
    if ($LASTEXITCODE) { throw "读取更新说明的提交记录失败" }
    foreach ($s in $subjects) {
        if ($s -notmatch '^(?<type>[a-z]+)(\((?<scope>[^)]*)\))?!?:\s*(?<msg>.+)$') { continue }
        $type = $Matches.type
        if (-not $groups.Contains($type)) { continue }
        $buckets[$type].Add($Matches.msg.Trim())
    }
}

$sb = New-Object System.Text.StringBuilder
if (-not $From) {
    [void]$sb.AppendLine("首个发布版本。")
} else {
    $any = $false
    foreach ($k in $groups.Keys) {
        if ($buckets[$k].Count -eq 0) { continue }
        $any = $true
        [void]$sb.AppendLine("### $($groups[$k])")
        foreach ($m in $buckets[$k]) { [void]$sb.AppendLine("- $m") }
        [void]$sb.AppendLine()
    }
    if (-not $any) { [void]$sb.AppendLine("内部改进与维护，没有面向用户的变化。") }
}
$text = $sb.ToString().TrimEnd() + "`n"

if ($Out) {
    [IO.File]::WriteAllText($Out, $text, (New-Object Text.UTF8Encoding $false))
    Gray "更新说明 -> $Out"
} else {
    $text
}

exit 0
