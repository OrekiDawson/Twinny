param(
    [Parameter(Mandatory)][string]$Stage,
    [Parameter(Mandatory)][string]$Output,
    [Parameter(Mandatory)][string]$Publisher,
    [Parameter(Mandatory)][string]$SemVer,
    [Parameter(Mandatory)][string]$CodexPackage,
    [Parameter(Mandatory)][string]$CodexLicense,
    [Parameter(Mandatory)][string]$CodexNotice,
    [ValidateRange(0, 65534)][int]$PrereleaseSequence = 0,
    [version]$PreviousVersion,
    [string]$MakeAppx,
    [ValidatePattern('^[0-9a-fA-F]{64}$')][string]$LanReceiverSha256,
    [string]$SigningThumbprint,
    [switch]$UnsignedCandidate
)

$ErrorActionPreference = 'Stop'
$Stage = (Resolve-Path -LiteralPath $Stage).Path
$Output = [IO.Path]::GetFullPath($Output)
if (![IO.Path]::GetExtension($Output).Equals('.msix', [StringComparison]::OrdinalIgnoreCase)) {
    throw '输出文件须使用 .msix 后缀。'
}
if (!(Test-Path -LiteralPath (Join-Path $Stage 'twinny-desktop.exe') -PathType Leaf)) {
    throw '暂存目录缺少 twinny-desktop.exe。'
}
if ($SemVer -notmatch '^(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})(-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$') {
    throw '无法映射此 SemVer。'
}
$major = [int]$Matches[1] + 1
$minor = [int]$Matches[2]
$patch = [int]$Matches[3]
$prerelease = $Matches.ContainsKey(4)
if ($major -gt 65535 -or $minor -gt 65535 -or $patch -gt 65535 -or
    $prerelease -ne ($PrereleaseSequence -gt 0)) {
    throw '版本段超出 MSIX 范围，或预发行序号未设置。'
}
$revision = if ($prerelease) { $PrereleaseSequence } else { 65535 }
$Version = [version]::new($major, $minor, $patch, $revision)
if ($PreviousVersion -and $Version -le $PreviousVersion) {
    throw 'MSIX 版本须严格高于上一版本。'
}
$testOid = 'OID.2.25.311729368913984317654407730594956997722=1'
if ($UnsignedCandidate -and ($Publisher -notlike "*$testOid" -or $SigningThumbprint)) {
    throw 'Windows 11 未签名候选需要微软规定的独立发布者 OID。'
}
if (!$UnsignedCandidate) {
    if (!$LanReceiverSha256) { throw '签名 MSIX 必须包含已校验的 Twinny 局域网接收服务。' }
    if ($Publisher -like "*$testOid" -or $SigningThumbprint -notmatch '^[0-9a-fA-F]{40}$') {
        throw '签名候选须提供发布者和当前用户证书指纹。'
    }
    $cert = Get-Item -LiteralPath "Cert:/CurrentUser/My/$SigningThumbprint"
    if (!$cert.HasPrivateKey -or $cert.Subject -cne $Publisher -or $cert.NotAfter -le (Get-Date) -or
        $cert.NotBefore -gt (Get-Date) -or
        @($cert.EnhancedKeyUsageList | Where-Object { [string]$_.ObjectId -eq '1.3.6.1.5.5.7.3.3' }).Count -eq 0) {
        throw '证书须有效、包含代码签名用途及私钥，证书主题须与发布者一致。'
    }
}
if (!$MakeAppx) {
    $sdkRoot = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits/10/bin'
    $MakeAppx = Get-ChildItem -LiteralPath $sdkRoot -Directory |
        Where-Object { $_.Name -as [version] } |
        Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64/MakeAppx.exe' } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
        Select-Object -First 1
}
if (!$MakeAppx) { throw '找不到 Windows SDK MakeAppx。' }
if (!$UnsignedCandidate) {
    $signTool = Join-Path (Split-Path -Parent $MakeAppx) 'SignTool.exe'
    if (!(Test-Path -LiteralPath $signTool -PathType Leaf)) { throw '找不到同版本 SDK SignTool。' }
}
if (Test-Path -LiteralPath (Join-Path $Stage 'AppxManifest.xml')) { throw '暂存目录已包含 AppxManifest.xml。' }
if (Test-Path -LiteralPath $Output) { throw '输出文件已存在。' }
$allowedFiles = @('twinny-desktop.exe')
if ($LanReceiverSha256) { $allowedFiles += 'twinny-agent-link.exe' }
$unexpected = @(Get-ChildItem -LiteralPath $Stage -Force |
    Where-Object { $_.PSIsContainer -or $_.Name -notin $allowedFiles -or $_.LinkType })
if ($unexpected.Count -gt 0) { throw '候选暂存目录存在未登记文件或链接。' }
if ($LanReceiverSha256) {
    $receiver = Join-Path $Stage 'twinny-agent-link.exe'
    if (!(Test-Path -LiteralPath $receiver -PathType Leaf) -or
        (Get-FileHash -LiteralPath $receiver -Algorithm SHA256).Hash -ine $LanReceiverSha256) {
        throw '局域网接收服务缺失或 SHA-256 不匹配。'
    }
    $receiverVersion = [Diagnostics.FileVersionInfo]::GetVersionInfo($receiver)
    if ($receiverVersion.ProductName -cne 'Twinny' -or
        $receiverVersion.OriginalFilename -cne 'twinny-agent-link.exe' -or
        !$receiverVersion.FileVersion -or !$receiverVersion.FileDescription) {
        throw '局域网接收服务缺少 Twinny 正式版本资源。'
    }
}
$relativeOutput = [IO.Path]::GetRelativePath($Stage, $Output)
if (![IO.Path]::IsPathRooted($relativeOutput) -and !$relativeOutput.StartsWith('..\')) {
    throw '输出文件须位于暂存目录之外。'
}

# 原样保留官方安装布局和附带的第三方材料。校验固定版本后才解包。
$引擎载荷 = @(
    @{ Name = 'codex.tar.gz'; Path = $CodexPackage; Sha256 = '046E192BF216EE99937A2FBFEC376446A1AA3FC4983099E5F7B2F037C76B7BEE' }
    @{ Name = 'LICENSE'; Path = $CodexLicense; Sha256 = 'D17F227E4DF5DA1600391338865CE0F3055211760A36688F816941D58232D8DC' }
    @{ Name = 'NOTICE'; Path = $CodexNotice; Sha256 = '9D71575ECFD9A843FC1677B0EFB08053C6BA9FD686A0DE1A6F5382FD3C220915' }
)
$暂存输入 = $Stage
$父目录 = (Resolve-Path -LiteralPath ([IO.Path]::GetDirectoryName($Output))).Path
$临时根 = Join-Path $父目录 ('.twinny-msix-' + [guid]::NewGuid().ToString('N'))
$Stage = [IO.Directory]::CreateDirectory((Join-Path $临时根 'payload')).FullName
$候选包 = Join-Path $临时根 'candidate.msix'
try {
    $引擎暂存 = [IO.Directory]::CreateDirectory((Join-Path $临时根 'codex-inputs')).FullName
    foreach ($发行文件 in $引擎载荷) {
        $源文件 = (Resolve-Path -LiteralPath $发行文件.Path).Path
        $快照 = Join-Path $引擎暂存 $发行文件.Name
        [IO.File]::Copy($源文件, $快照)
        if ((Get-FileHash -LiteralPath $快照 -Algorithm SHA256).Hash -cne $发行文件.Sha256) {
            throw '官方 Codex 0.174.0 Windows x64 发行文件或许可材料的 SHA-256 不匹配。'
        }
    }
    foreach ($文件 in $allowedFiles) {
        $暂存文件 = Join-Path $Stage $文件
        Copy-Item -LiteralPath (Join-Path $暂存输入 $文件) -Destination $暂存文件
        $读取器 = [IO.BinaryReader]::new([IO.File]::OpenRead($暂存文件))
        try {
            $内容 = $读取器.BaseStream
            if ($内容.Length -lt 64 -or $读取器.ReadUInt16() -ne 0x5A4D) { throw "$文件 不是 PE 可执行文件。" }
            $内容.Position = 0x3C
            $PE头 = $读取器.ReadUInt32()
            if ($PE头 -lt 64 -or $PE头 -gt ($内容.Length - 6)) { throw "$文件 的 PE 头无效。" }
            $内容.Position = $PE头
            if ($读取器.ReadUInt32() -ne 0x00004550 -or $读取器.ReadUInt16() -ne 0x8664) {
                throw "$文件 不是 Windows x64 可执行文件。"
            }
        } finally {
            $读取器.Dispose()
        }
    }

    if ($LanReceiverSha256 -and
        (Get-FileHash -LiteralPath (Join-Path $Stage 'twinny-agent-link.exe') -Algorithm SHA256).Hash -ine $LanReceiverSha256) {
        throw '暂存副本中的局域网接收程序 SHA-256 不匹配。'
    }
    $运行时目录 = Join-Path $Stage 'runtime'
    New-Item -Path $运行时目录 -ItemType Directory | Out-Null
    $解包程序 = Join-Path ([Environment]::SystemDirectory) 'tar.exe'
    & $解包程序 -xf (Join-Path $引擎暂存 'codex.tar.gz') -C $运行时目录
    if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath (Join-Path $运行时目录 'bin/codex.exe') -PathType Leaf)) {
        throw '无法暂存官方 Codex 运行时。'
    }
    foreach ($材料 in @('LICENSE', 'NOTICE')) {
        Copy-Item -LiteralPath (Join-Path $引擎暂存 $材料) -Destination (Join-Path $运行时目录 $材料)
    }

    $graphics = Join-Path $PSScriptRoot 'src-tauri/icons'
    foreach ($name in @('32x32.png', '128x128.png')) {
        if (Test-Path -LiteralPath (Join-Path $Stage $name)) { throw "暂存目录已包含 $name。" }
        Copy-Item -LiteralPath (Join-Path $graphics $name) -Destination (Join-Path $Stage $name)
    }
    $safePublisher = [Security.SecurityElement]::Escape($Publisher)
    $显示名称 = if ($UnsignedCandidate) { 'Twinny Desktop Candidate' } else { 'Twinny' }
    $manifest = @"
<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
         xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
         xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
         IgnorableNamespaces="uap rescap">
  <Identity Name="Twinny.Desktop.Candidate" Publisher="$safePublisher" Version="$Version" ProcessorArchitecture="x64" />
  <Properties>
    <DisplayName>$显示名称</DisplayName>
    <PublisherDisplayName>Twinny</PublisherDisplayName>
    <Logo>32x32.png</Logo>
  </Properties>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.22000.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Resources><Resource Language="en-us" /><Resource Language="zh-cn" /></Resources>
  <Applications>
    <Application Id="TwinnyDesktop" Executable="twinny-desktop.exe" EntryPoint="Windows.FullTrustApplication">
      <uap:VisualElements DisplayName="$显示名称"
                         Description="Twinny development workspace"
                         BackgroundColor="transparent" Square150x150Logo="128x128.png" Square44x44Logo="32x32.png" />
    </Application>
  </Applications>
  <Capabilities><rescap:Capability Name="runFullTrust" /></Capabilities>
</Package>
"@
    [IO.File]::WriteAllText((Join-Path $Stage 'AppxManifest.xml'), $manifest, [Text.UTF8Encoding]::new($false))
    & $MakeAppx pack /d $Stage /p $候选包
    if ($LASTEXITCODE -ne 0) { throw "MakeAppx 失败 ($LASTEXITCODE)。" }
    if (!$UnsignedCandidate) {
        & $signTool sign /fd SHA256 /sha1 $SigningThumbprint $候选包
        if ($LASTEXITCODE -ne 0) { throw "SignTool 失败 ($LASTEXITCODE)。产物不可发布。" }
        $signature = Get-AuthenticodeSignature -LiteralPath $候选包
        if ($signature.SignerCertificate.Thumbprint -ne $SigningThumbprint) {
            throw '未核实到指定签名者。产物不可发布。'
        }
        if ($signature.Status -ne 'Valid') { throw "候选签名未通过信任验证：$($signature.StatusMessage)" }
    }
    [IO.File]::Move($候选包, $Output)
} finally {
    if ([IO.Directory]::Exists($临时根)) {
        $目录项 = Get-Item -LiteralPath $临时根 -Force
        if ($目录项.FullName -ieq $临时根 -and $目录项.Parent.FullName -ieq $父目录 -and
            !($目录项.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            [IO.Directory]::Delete($目录项.FullName, $true)
        }
    }
}
Get-FileHash -LiteralPath $Output -Algorithm SHA256
