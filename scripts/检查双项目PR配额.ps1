param(
    [ValidateSet('Twinny', 'WowType')][string]$项目,
    [switch]$并行,
    [switch]$检查新增
)

$ErrorActionPreference = 'Stop'
$项目列表 = if ($项目) { @($项目) } else { @('Twinny', 'WowType') }
if ($检查新增 -and !$项目) { throw '检查新增前须指定目标项目。' }
$拒绝新增 = $false
$本机数据 = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { [Environment]::GetFolderPath('LocalApplicationData') }
if (!$本机数据) { throw '无法确定 PR 收口状态的本机存储目录。' }
$状态目录 = Join-Path $本机数据 'TwinnyOps/pr-quota'
$查询 = 'query($name:String!){ repository(owner:"OrekiDawson",name:$name){ pullRequests(states:OPEN){totalCount} } }'
foreach ($名称 in $项目列表) {
    $结果 = gh api graphql --hostname github.com -f "query=$查询" -f "name=$名称" --jq '.data.repository.pullRequests.totalCount'
    if ($LASTEXITCODE -ne 0 -or "$结果" -notmatch '^\d+$') {
        throw "无法确认 OrekiDawson/$名称 的开放 PR 数。"
    }
    $数量 = [int]$结果
    $硬上限 = 5
    $适用上限 = if ($名称 -eq 'Twinny' -and !$并行) { 3 } else { $硬上限 }
    $记录 = Join-Path $状态目录 "$名称.closeout"
    if ($数量 -gt $硬上限) {
        [IO.Directory]::CreateDirectory($状态目录) | Out-Null
        [IO.File]::WriteAllText($记录, '')
    } elseif ($数量 -lt $硬上限) {
        if ([IO.Directory]::Exists($状态目录)) { [IO.File]::Delete($记录) }
    }
    $模式 = if (Test-Path -LiteralPath $记录 -PathType Leaf) { '强制收口' }
        elseif ($数量 -ge $硬上限) { '硬上限冻结' }
        elseif ($数量 -ge $适用上限) { '常态上限冻结' }
        else { '正常' }
    $允许新增 = $数量 -lt $适用上限
    $拒绝新增 = $拒绝新增 -or !$允许新增
    [pscustomobject]@{
        仓库 = "OrekiDawson/$名称"
        开放数量 = $数量
        常态或已选上限 = $适用上限
        硬上限 = $硬上限
        模式 = $模式
        允许新增 = $允许新增
    }
}
if ($检查新增 -and $拒绝新增) { exit 2 }
