param(
    [Parameter(Mandatory)][string]$安装包,
    [Parameter(Mandatory)][uri]$更新入口,
    [Parameter(Mandatory)][uri]$安装包地址,
    [Parameter(Mandatory)][string]$输出,
    [string]$生成器 = (Join-Path $PSScriptRoot '../target/release/twinny-appinstaller.exe')
)

$ErrorActionPreference = 'Stop'
function 解析文件路径([string]$路径) {
    $提供程序 = $null
    $驱动器 = $null
    $本机路径 = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath(
        $路径, [ref]$提供程序, [ref]$驱动器)
    if ($提供程序.Name -ne 'FileSystem') { throw '请提供文件系统路径。' }
    return $本机路径
}

$安装包 = 解析文件路径 $安装包
$输出 = 解析文件路径 $输出
$生成器 = 解析文件路径 $生成器
if ([IO.Path]::GetExtension($安装包) -ine '.msix' -or [IO.Path]::GetExtension($输出) -ine '.appinstaller') {
    throw '请提供独立 MSIX 和 .appinstaller 输出路径。'
}
if (![IO.File]::Exists($生成器)) {
    throw '未找到生成器。请先运行 cargo build --locked --release -p twinny-core --bin twinny-appinstaller。'
}
$协议版本 = & {
    $PSNativeCommandUseErrorActionPreference = $false
    '' | & $生成器 --protocol-version 2>$null
}
if ($LASTEXITCODE -ne 0 -or @($协议版本).Count -ne 1 -or $协议版本 -cne '2') {
    throw '更新入口生成器版本不匹配。请重新运行 cargo build --locked --release -p twinny-core --bin twinny-appinstaller。'
}

function 读取Xml([object]$输入流) {
    $读取设置 = [Xml.XmlReaderSettings]::new()
    $读取设置.DtdProcessing = [Xml.DtdProcessing]::Prohibit
    $读取设置.MaxCharactersInDocument = 1048576
    $读取器 = [Xml.XmlReader]::Create($输入流, $读取设置)
    try {
        $清单 = [Xml.XmlDocument]::new()
        $清单.Load($读取器)
        return $清单
    } finally {
        $读取器.Dispose()
    }
}
function 读取身份([Xml.XmlElement]$元素) {
    if (!$元素) { throw '缺少包身份。' }
    return @{
        name = $元素.GetAttribute('Name')
        publisher = $元素.GetAttribute('Publisher')
        architecture = $元素.GetAttribute('ProcessorArchitecture')
        version = $元素.GetAttribute('Version')
    }
}

$输出目录 = [IO.Path]::GetDirectoryName($输出)
# 发布锁文件继承发布目录的权限。
$发布锁路径 = Join-Path $输出目录 ('.' + [IO.Path]::GetFileName($输出) + '.publish.lock')
Add-Type -AssemblyName System.IO.Compression
$包快照目录 = Join-Path ([IO.Path]::GetTempPath()) ('twinny-appinstaller-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $包快照目录 | Out-Null
$包快照 = Join-Path $包快照目录 '输入.msix'
$包流 = $null
try {
    # 将输入复制到本次进程独占的目录。验签和清单读取都只访问该快照。
    $输入流 = [IO.File]::OpenRead($安装包)
    try {
        $快照流 = [IO.File]::Open($包快照, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        try { $输入流.CopyTo($快照流) } finally { $快照流.Dispose() }
    } finally { $输入流.Dispose() }
    $包流 = [IO.File]::OpenRead($包快照)
    $签名 = Get-AuthenticodeSignature -LiteralPath $包快照
    if ($签名.Status -ne 'Valid') { throw '仅可为通过信任验证的 MSIX 生成更新入口。' }
    $归档 = [IO.Compression.ZipArchive]::new($包流, [IO.Compression.ZipArchiveMode]::Read, $true)
    try {
        $清单项 = $归档.GetEntry('AppxManifest.xml')
        if (!$清单项) { throw 'MSIX 缺少 AppxManifest.xml。' }
        $清单流 = $清单项.Open()
        try { $清单 = 读取Xml $清单流 } finally { $清单流.Dispose() }
    } finally { $归档.Dispose() }
    $包身份 = 读取身份 ($清单.SelectSingleNode("/*[local-name()='Package']/*[local-name()='Identity']"))

    $发布锁 = $null
    $计时 = [Diagnostics.Stopwatch]::StartNew()
    while (!$发布锁) {
        try {
            $发布锁 = [IO.File]::Open($发布锁路径, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
        } catch [IO.IOException] {
            $错误码 = $_.Exception.GetBaseException().HResult -band 0xFFFF
            if ($错误码 -ne 32 -and $错误码 -ne 33) { throw }
            if ($计时.Elapsed.TotalSeconds -ge 30) { throw '另一个进程正在生成此更新入口，请稍后重试。' }
            Start-Sleep -Milliseconds 100
        }
    }
    try {
        $已有 = $null
        if ([IO.File]::Exists($输出)) {
            if ([IO.FileInfo]::new($输出).Length -gt 1048576) { throw '现有更新入口文件过大。' }
            $原文 = [IO.File]::ReadAllText($输出)
            $文本流 = [IO.StringReader]::new($原文)
            try { $根 = (读取Xml $文本流).DocumentElement } finally { $文本流.Dispose() }
            if ($根.LocalName -cne 'AppInstaller') { throw '现有更新入口格式无效。' }
            $摘要算法 = [Security.Cryptography.SHA256]::Create()
            try {
                $规范化 = [Text.Encoding]::UTF8.GetBytes($原文.Replace("`r`n", "`n"))
                $摘要 = [BitConverter]::ToString($摘要算法.ComputeHash($规范化)).Replace('-', '').ToLowerInvariant()
            } finally { $摘要算法.Dispose() }
            $已有 = @{
                sha256 = $摘要
                uri = $根.GetAttribute('Uri')
                version = $根.GetAttribute('Version')
                package = 读取身份 ($根.SelectSingleNode("*[local-name()='MainPackage']"))
            }
        }
        $数据 = @{
            package = $包身份
            signerPublisher = $签名.SignerCertificate.Subject
            installerUri = $更新入口.AbsoluteUri
            packageUri = $安装包地址.AbsoluteUri
            previous = $已有
        } | ConvertTo-Json -Depth 6 -Compress

        $暂存目录 = Join-Path $输出目录 ('.appinstaller-' + [guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $暂存目录 | Out-Null
        $暂存 = Join-Path $暂存目录 '更新.appinstaller'
        try {
            $OutputEncoding = [Text.UTF8Encoding]::new($false)
            $结果 = $数据 | & $生成器 $暂存
            if ($LASTEXITCODE -ne 0) { throw '更新入口生成失败。' }
            if ($结果 -ceq 'generated') {
                if ($null -ne $已有) {
                    [IO.File]::Replace($暂存, $输出, [NullString]::Value)
                } else {
                    [IO.File]::Move($暂存, $输出)
                }
            } elseif ($结果 -cne 'unchanged') { throw '更新入口生成器未返回有效结果。' }
        } finally {
            [IO.File]::Delete($暂存)
            [IO.Directory]::Delete($暂存目录)
        }
        Get-FileHash -LiteralPath $输出 -Algorithm SHA256
    } finally {
        $发布锁.Dispose()
    }
} finally {
    if ($包流) { $包流.Dispose() }
    [IO.File]::Delete($包快照)
    [IO.Directory]::Delete($包快照目录)
}
