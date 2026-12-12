param(
    [Parameter(Mandatory)][string]$安装包,
    [Parameter(Mandatory)][uri]$更新入口,
    [Parameter(Mandatory)][uri]$安装包地址,
    [Parameter(Mandatory)][string]$输出
)

$ErrorActionPreference = 'Stop'
$安装包 = (Resolve-Path -LiteralPath $安装包).Path
$输出 = [IO.Path]::GetFullPath($输出)
if ([IO.Path]::GetExtension($安装包) -ine '.msix' -or [IO.Path]::GetExtension($输出) -ine '.appinstaller') {
    throw '请提供独立 MSIX 和 .appinstaller 输出路径。'
}
foreach ($地址 in @($更新入口, $安装包地址)) {
    if (!$地址.IsAbsoluteUri -or $地址.Scheme -ne 'https' -or $地址.UserInfo -or $地址.Fragment) {
        throw '更新入口和安装包地址均须为 HTTPS URL。'
    }
}
if ($更新入口.AbsolutePath -inotlike '*.appinstaller' -or $安装包地址.AbsolutePath -inotlike '*.msix') {
    throw '更新入口须指向 .appinstaller，安装包地址须指向独立 .msix。'
}

$签名 = Get-AuthenticodeSignature -LiteralPath $安装包
if ($签名.Status -ne 'Valid') { throw '仅可为通过信任验证的 MSIX 生成更新入口。' }
function 读取Xml([IO.Stream]$流) {
    $读取设置 = [Xml.XmlReaderSettings]::new()
    $读取设置.DtdProcessing = [Xml.DtdProcessing]::Prohibit
    $读取器 = [Xml.XmlReader]::Create($流, $读取设置)
    try {
        $清单 = [Xml.XmlDocument]::new()
        $清单.Load($读取器)
        return $清单
    } finally {
        $读取器.Dispose()
    }
}
$归档 = [IO.Compression.ZipFile]::OpenRead($安装包)
try {
    $清单项 = $归档.GetEntry('AppxManifest.xml')
    if (!$清单项) { throw 'MSIX 缺少 AppxManifest.xml。' }
    $清单流 = $清单项.Open()
    try { $清单 = 读取Xml $清单流 } finally { $清单流.Dispose() }
} finally {
    $归档.Dispose()
}
$身份 = $清单.SelectSingleNode("/*[local-name()='Package']/*[local-name()='Identity']")
if (!$身份 -or $身份.GetAttribute('Name') -cne 'Twinny.Desktop.Candidate' -or
    $身份.GetAttribute('ProcessorArchitecture') -ne 'x64' -or
    $身份.GetAttribute('Publisher') -cne $签名.SignerCertificate.Subject -or
    $身份.GetAttribute('Version') -notmatch '^\d+\.\d+\.\d+\.\d+$') {
    throw 'MSIX 清单身份与 Twinny x64 签名安装包不匹配。'
}

$版本 = $身份.GetAttribute('Version')
$发布者 = [Security.SecurityElement]::Escape($身份.GetAttribute('Publisher'))
$更新地址 = [Security.SecurityElement]::Escape($更新入口.AbsoluteUri)
$包地址 = [Security.SecurityElement]::Escape($安装包地址.AbsoluteUri)
$描述 = @"
<?xml version="1.0" encoding="utf-8"?>
<AppInstaller xmlns="http://schemas.microsoft.com/appx/appinstaller/2018" Uri="$更新地址" Version="$版本">
  <MainPackage Name="Twinny.Desktop.Candidate" Publisher="$发布者" Version="$版本" ProcessorArchitecture="x64" Uri="$包地址" />
  <UpdateSettings><OnLaunch HoursBetweenUpdateChecks="12" /></UpdateSettings>
</AppInstaller>
"@
# Keep the current-version check and replacement in the same cross-process lock.
$摘要算法 = [Security.Cryptography.SHA256]::Create()
try {
    $路径摘要 = [BitConverter]::ToString($摘要算法.ComputeHash(
        [Text.Encoding]::UTF8.GetBytes($输出.ToUpperInvariant()))).Replace('-', '')
} finally {
    $摘要算法.Dispose()
}
$发布锁 = [Threading.Mutex]::new($false, "Global\Twinny.AppInstaller.$路径摘要")
$已取得发布锁 = $false
try {
    try {
        $已取得发布锁 = $发布锁.WaitOne([TimeSpan]::FromSeconds(30))
    } catch [Threading.AbandonedMutexException] {
        # A previous publisher exited. Recheck the actual file while holding the lock.
        $已取得发布锁 = $true
    }
    if (!$已取得发布锁) { throw '另一个进程正在生成此更新入口，请稍后重试。' }
    $暂存 = Join-Path (Split-Path -Parent $输出) ([IO.Path]::GetRandomFileName())
    try {
        [IO.File]::WriteAllText($暂存, $描述, [Text.UTF8Encoding]::new($false))
        if ([IO.File]::Exists($输出)) {
            if ([IO.File]::ReadAllText($输出) -ceq $描述) {
                Get-FileHash -LiteralPath $输出 -Algorithm SHA256
                return
            }
            $现有流 = [IO.File]::OpenRead($输出)
            try { $现有清单 = 读取Xml $现有流 } finally { $现有流.Dispose() }
            $现有包 = $现有清单.DocumentElement.SelectSingleNode("*[local-name()='MainPackage']")
            if (!$现有包 -or $现有清单.DocumentElement.GetAttribute('Uri') -cne $更新入口.AbsoluteUri -or
                $现有包.GetAttribute('Name') -cne $身份.GetAttribute('Name') -or
                $现有包.GetAttribute('Publisher') -cne $身份.GetAttribute('Publisher') -or
                $现有包.GetAttribute('ProcessorArchitecture') -ne 'x64' -or
                [version]$版本 -le [version]$现有包.GetAttribute('Version')) {
                throw '现有更新入口的身份、地址或版本与新包不兼容。'
            }
            [IO.File]::Replace($暂存, $输出, [NullString]::Value)
        } else {
            [IO.File]::Move($暂存, $输出)
        }
    } finally {
        if ([IO.File]::Exists($暂存)) { [IO.File]::Delete($暂存) }
    }
    Get-FileHash -LiteralPath $输出 -Algorithm SHA256
} finally {
    if ($已取得发布锁) { $发布锁.ReleaseMutex() }
    $发布锁.Dispose()
}
