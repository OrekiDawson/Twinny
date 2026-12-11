param(
    [ValidateSet('Twinny', 'WowType')][string]$项目,
    [switch]$并行,
    [switch]$检查新增
)

$ErrorActionPreference = 'Stop'
$项目列表 = if ($项目) { @($项目) } else { @('Twinny', 'WowType') }
if ($检查新增 -and !$项目) { throw '检查新增前须指定目标项目。' }

$查询 = 'query($name:String!){ repository(owner:"OrekiDawson",name:$name){ pullRequests(states:OPEN){totalCount} } }'
$状态变量 = 'TWINNY_PR_CLOSEOUT_V1'
$状态筛选 = '.variables[] | select(.name == "TWINNY_PR_CLOSEOUT_V1") | .value'
$硬上限 = 5

foreach ($名称 in $项目列表) {
    $仓库 = "OrekiDawson/$名称"
    $适用上限 = if ($名称 -eq 'Twinny' -and !$并行) { 3 } else { $硬上限 }
    $数量 = $null
    $错误 = $null
    $模式 = '无法核实'
    $允许新增 = $false
    try {
        $结果 = gh api graphql --hostname github.com -f "query=$查询" -f "name=$名称" --jq '.data.repository.pullRequests.totalCount'
        if ($LASTEXITCODE -ne 0 -or "$结果" -notmatch '^\d+$') {
            throw '无法确认开放 PR 数。'
        }
        $数量 = [int]$结果
        if ($数量 -gt $硬上限) { $模式 = '强制收口' }

        $状态 = gh api "repos/$仓库/actions/variables" --hostname github.com --paginate --jq $状态筛选
        if ($LASTEXITCODE -ne 0 -or ($null -ne $状态 -and $状态 -cnotin @('active', 'clear'))) {
            throw '无法确认 GitHub 中的收口状态。'
        }
        $新状态 = if ($数量 -gt $硬上限) { 'active' }
            elseif ($数量 -lt $硬上限) { 'clear' }
            else { $状态 }
        # 由总控串行执行，只有跨越硬上限时才写入同一个仓库状态。
        if (($新状态 -ceq 'active' -and $状态 -cne 'active') -or ($新状态 -ceq 'clear' -and $状态 -ceq 'active')) {
            gh variable set $状态变量 --repo "github.com/$仓库" --body $新状态 | Out-Null
            if ($LASTEXITCODE -ne 0) { throw '无法同步 GitHub 中的收口状态。' }
        }
        $模式 = if ($新状态 -ceq 'active') { '强制收口' }
            elseif ($数量 -eq $硬上限) { '硬上限冻结' }
            elseif ($数量 -ge $适用上限) { '常态上限冻结' }
            else { '正常' }
        $允许新增 = $数量 -lt $适用上限
    } catch {
        $错误 = $_.Exception.Message
    }

    [pscustomobject]@{
        仓库 = $仓库
        开放数量 = $数量
        常态或已选上限 = $适用上限
        硬上限 = $硬上限
        模式 = $模式
        允许新增 = $允许新增
        错误 = $错误
    }
    if ($检查新增 -and !$允许新增) { exit 2 }
}
