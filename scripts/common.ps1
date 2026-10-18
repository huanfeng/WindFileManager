# wind-filemanager 脚本的公共部分：路径、windui 指针、输出辅助。由 release.ps1 点源。
#
# 只放**确实有两处要用**的东西。这个文件一旦变成杂物间，下一个人就得先读完它才敢改
# 别的脚本——那时它带来的麻烦就超过它省下的重复了。
#
# ## 编码必须是带 BOM 的 UTF-8
#
# Windows PowerShell 5.1 对无 BOM 的文件按**系统 ANSI 代码页**解释，本文件的中文注释
# 在非简中 locale 上会解成乱码，而失败的样子是一个指向随机行号的语法错误——一个极费
# 时的假故障。

# ---------- 路径 ----------
# 层级: <repo>\scripts\*.ps1
$ScriptDir   = $PSScriptRoot
$Root        = Split-Path $ScriptDir -Parent
$ArtifactDir = "$Root\artifacts"       # 发布包、冒烟截图（不入库）
$PinFile     = "$Root\windui.ref"      # windui 的提交号（CI 按它检出）

# ---------- path 依赖的提交号 ----------
# windui.ref 里第一个非注释非空行就是那个提交号。为什么需要它、谁来维护，都写在那个
# 文件自己的注释里——这里只负责读，不重复一遍理由。
#
# 读不到就返回 $null（文件被删、或只剩注释）：调用方各自决定这算警告还是硬失败。
function Get-PinnedWindui {
    if (-not (Test-Path $PinFile)) { return $null }
    foreach ($line in Get-Content $PinFile -Encoding UTF8) {
        $t = $line.Trim()
        if ($t -and -not $t.StartsWith("#")) { return $t }
    }
    return $null
}

# windui.ref 那一行是**钉死的提交号**还是**跟随的分支名**。
#
# 分界就这一条正则：40 位十六进制 = 钉死，其余（如 `main`）= 跟随。
# `actions/checkout` 的 ref 两种都认，故 CI 侧不必分支判断。
function Test-IsCommitSha ([string]$ref) {
    return ($ref -match '^[0-9a-fA-F]{40}$')
}

# ---------- 原生命令的失败方式 ----------
# PowerShell 7.3 起 $PSNativeCommandUseErrorActionPreference 会让"退出码非零的原生命令"
# 在 ErrorActionPreference=Stop 下**抛异常**。本脚本是先跑 cargo、再看 $LASTEXITCODE
# 自己报错——那条开关一旦为真就永远走不到那句检查，用户看到的是一段 PowerShell 异常
# 堆栈而不是"构建失败"。
#
# 当前 pwsh 默认为 $false，但这是**默认值**不是保证；显式钉死。
$PSNativeCommandUseErrorActionPreference = $false

# ---------- 输出辅助 ----------
function Say    ([string]$m) { Write-Host $m -ForegroundColor Green }
function Warn   ([string]$m) { Write-Host $m -ForegroundColor Yellow }
function ErrMsg ([string]$m) { Write-Host $m -ForegroundColor Red }
function Gray   ([string]$m) { Write-Host $m -ForegroundColor DarkGray }

# 人类可读的字节数。发布清单里全用它，免得同一份文件在两处报出两种单位。
function Size-Of ([string]$path) {
    $n = (Get-Item $path).Length
    if ($n -ge 1MB) { return "{0:N1} MB" -f ($n / 1MB) }
    if ($n -ge 1KB) { return "{0:N0} KB" -f ($n / 1KB) }
    return "$n B"
}

# ---------- 版本 ----------
# 版本号只有一个来源：Cargo.toml 的 [workspace.package] 段（各 crate 都 version.workspace
# = true）。exe 的资源版本也从这里来，故包名与文件属性天然一致，不存在第二份。
#
# 限定在那一段里是必须的：[workspace.dependencies] 底下满是 version = "1"。
function Get-CargoVersion {
    $inPkg = $false
    foreach ($line in Get-Content "$Root\Cargo.toml" -Encoding UTF8) {
        if ($line -match '^\s*\[(.+)\]\s*$') { $inPkg = ($Matches[1] -eq 'workspace.package'); continue }
        if ($inPkg -and $line -match '^\s*version\s*=\s*"([^"]+)"') { return $Matches[1] }
    }
    return $null
}
