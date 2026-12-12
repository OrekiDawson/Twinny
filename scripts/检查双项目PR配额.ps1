param(
    [ValidateSet('Twinny', 'WowType')][string]$项目,
    [switch]$并行,
    [switch]$检查新增,
    [switch]$核对规模,
    [int]$拆分来源,
    [string]$审查程序,
    [string]$候选基线,
    [string]$候选提交 = 'HEAD'
)

$ErrorActionPreference = 'Stop'
$项目列表 = if ($项目) { @($项目) } else { @('Twinny', 'WowType') }
if ($检查新增 -and !$项目) { throw '检查新增前须指定目标项目。' }

$查询 = 'query($name:String!){ repository(owner:"OrekiDawson",name:$name){ pullRequests(states:OPEN){totalCount} } }'
$状态变量 = 'TWINNY_PR_CLOSEOUT_V1'
$状态筛选 = '.variables[] | select(.name == "TWINNY_PR_CLOSEOUT_V1") | .value'
$硬上限 = 5
$行数上限 = 1500
$文件上限 = 30
$授权配置 = Join-Path $PSScriptRoot '../.github/pr-closeout-window.json'
$完整提交格式 = '^[0-9a-f]{40}$'

function 读取拆分授权([DateTimeOffset]$现在) {
    if (!(Test-Path -LiteralPath $授权配置 -PathType Leaf)) { return $null }
    $授权 = Get-Content -LiteralPath $授权配置 -Raw | ConvertFrom-Json -DateKind String
    if ($null -eq $授权 -or $授权.repository -cne 'OrekiDawson/Twinny' -or
        $授权.active -isnot [bool] -or $授权.maxOpen -isnot [long] -or $授权.maxOpen -ne 10 -or
        $授权.expiresAt -cnotmatch '^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$' -or
        @($授权.sourcePullRequests).Count -eq 0 -or
        @($授权.sourcePullRequests | Where-Object { $_ -isnot [long] -or $_ -le 0 }).Count -ne 0 -or
        $授权.candidates -isnot [array]) {
        throw '巨型 PR 临时拆分授权配置无效。'
    }
    $记录头 = @{}
    foreach ($记录 in $授权.candidates) {
        if ($记录.sourcePullRequest -notin $授权.sourcePullRequests -or
            $记录.sourceCommit -cnotmatch $完整提交格式 -or
            $记录.baseSha -cnotmatch $完整提交格式 -or
            $记录.headSha -cnotmatch $完整提交格式 -or
            $记录头.ContainsKey($记录.headSha)) {
            throw '巨型 PR 机器可读拆分记录无效。'
        }
        $记录头[$记录.headSha] = $true
    }
    $截止 = [DateTimeOffset]::ParseExact($授权.expiresAt, "yyyy-MM-dd'T'HH:mm:ss'Z'",
        [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AssumeUniversal)
    if ($授权.active -and $现在 -lt $截止) { return $授权 }
}

function 读取拆分来源([string]$仓库, [int]$编号) {
    $快照 = gh api "repos/$仓库/pulls/$编号" --hostname github.com
    if ($LASTEXITCODE -ne 0 -or !$快照) { throw "无法核实来源 PR #$编号。" }
    $来源 = $快照 | ConvertFrom-Json
    if ($来源.number -ne $编号 -or $来源.state -cnotin @('open', 'closed') -or
        $来源.base.repo.full_name -cne $仓库 -or $来源.base.ref -cne 'main' -or
        $来源.head.sha -cnotmatch $完整提交格式 -or $来源.merged -isnot [bool]) {
        throw "来源 PR #$编号 的身份或状态无法核实。"
    }
    if ($来源.state -ceq 'open' -and !$来源.merged) { return $来源 }
}

function 核验拆分候选($授权, $候选规模, $来源) {
    if (!$来源 -or !$候选规模 -or $候选规模.有效文件 -le 0) {
        throw '临时配额要求开放且已授权的拆分来源和非空候选。'
    }
    $记录 = $授权.candidates | Where-Object {
        $_.sourcePullRequest -eq $来源.number -and $_.headSha -ceq $候选规模.候选提交 -and
            $_.baseSha -ceq $候选规模.基线提交
    }
    if (!$记录) { throw '当前候选提交及基线缺少与来源绑定的机器可读拆分记录。' }
    $主干 = gh api "repos/$($授权.repository)/git/ref/heads/main" --hostname github.com --jq '.object.sha'
    if ($LASTEXITCODE -ne 0 -or $主干 -cne $记录.baseSha) {
        throw '拆分记录的基线不是当前 GitHub 主干。'
    }
    git merge-base --is-ancestor $记录.sourceCommit $来源.head.sha
    if ($LASTEXITCODE -ne 0) { throw '来源提交无法关联到开放 PR 的当前 HEAD。' }
    git merge-base --is-ancestor $记录.sourceCommit $记录.baseSha
    if ($LASTEXITCODE -ne 1) { throw '来源提交不属于尚未并入主干的拆分差异，或无法核验。' }
    $复核 = 读取拆分来源 $授权.repository $来源.number
    if (!$复核 -or $复核.head.sha -cne $来源.head.sha) {
        throw '拆分来源已关闭或提交发生变化，请重新核验。'
    }
}

$锁文件 = @('Cargo.lock', 'package-lock.json', 'pnpm-lock.yaml', 'uv.lock', 'yarn.lock')

function 汇总规模($文件) {
    $可排除 = @($文件 | Where-Object {
        ($_.status -eq 'renamed' -and $_.additions -eq 0 -and $_.deletions -eq 0) -or
        ([IO.Path]::GetFileName($_.filename) -cin $锁文件 -and
            (!$_.previous_filename -or [IO.Path]::GetFileName($_.previous_filename) -cin $锁文件))
    })
    $原始行 = [int](($文件 | Measure-Object -Property additions,deletions -Sum).Sum |
        Measure-Object -Sum).Sum
    $排除行 = [int](($可排除 | Measure-Object -Property additions,deletions -Sum).Sum |
        Measure-Object -Sum).Sum
    $实际行 = $原始行 - $排除行
    $实际文件 = $文件.Count - $可排除.Count
    [pscustomobject]@{
        原始行 = $原始行
        原始文件 = $文件.Count
        有效行 = $实际行
        有效文件 = $实际文件
        排除文件 = @($可排除 | ForEach-Object { $_.filename })
        超限 = $实际行 -gt $行数上限 -or $实际文件 -gt $文件上限
    }
}

function 核验候选规模 {
    $基线 = git rev-parse --verify --end-of-options "${候选基线}^{commit}"
    if ($LASTEXITCODE -ne 0) { throw '无法解析候选目标基线。' }
    $候选 = git rev-parse --verify --end-of-options "${候选提交}^{commit}"
    if ($LASTEXITCODE -ne 0) { throw '无法解析候选提交。' }
    $共同基线 = git merge-base $基线 $候选
    if ($LASTEXITCODE -ne 0) { throw '无法解析候选提交的共同基线。' }
    $差异 = git -c core.quotepath=false diff --no-ext-diff --numstat --find-renames=100% $共同基线 $候选 --
    if ($LASTEXITCODE -ne 0) { throw '候选差异统计失败。' }
    $状态列表 = @(git -c core.quotepath=false diff --no-ext-diff --name-status --find-renames=100% $共同基线 $候选 --)
    if ($LASTEXITCODE -ne 0 -or @($差异).Count -ne $状态列表.Count) { throw '无法核验候选的文件移动记录。' }
    $序号 = 0
    $文件 = @(foreach ($记录 in $差异) {
        $字段 = $记录 -split "`t", 3
        if ($字段.Count -ne 3 -or $字段[0] -notmatch '^(?:[0-9]+|-)$' -or $字段[1] -notmatch '^(?:[0-9]+|-)$') {
            throw '候选差异包含无法核实的记录。'
        }
        $名称 = $字段[2]
        $纯移动 = $状态列表[$序号] -cmatch '^R100	'
        $序号 += 1
        [pscustomobject]@{
            filename = $名称
            previous_filename = if ($纯移动) { $名称 } else { $null }
            additions = if ($字段[0] -eq '-') { 0 } else { [int]$字段[0] }
            deletions = if ($字段[1] -eq '-') { 0 } else { [int]$字段[1] }
            status = if ($纯移动) { 'renamed' } else { 'changed' }
        }
    })
    $规模 = 汇总规模 $文件
    $规模 | Add-Member NoteProperty 基线提交 $基线
    $规模 | Add-Member NoteProperty 候选提交 $候选
    $规模
}

function 核验开放规模($仓库, $数量) {
    if ($数量 -eq 0) { return }
    $拉取列表 = gh pr list --repo $仓库 --state open --limit $数量 --json number,headRefOid,baseRefOid,changedFiles,additions,deletions,createdAt
    if ($LASTEXITCODE -ne 0) { throw '无法读取开放 PR 的完整规模快照。' }
    $拉取列表 = @($拉取列表 | ConvertFrom-Json)
    if ($拉取列表.Count -ne $数量) { throw '统计期间开放 PR 数发生变化。' }
    foreach ($拉取 in $拉取列表) {
        $端点 = "repos/$仓库/pulls/$($拉取.number)"
        $文件页 = gh api "$端点/files?per_page=100" --paginate --slurp
        if ($LASTEXITCODE -ne 0) { throw "PR #$($拉取.number) 的文件差异读取失败。" }
        $文件 = @($文件页 | ConvertFrom-Json | ForEach-Object { foreach ($页 in $_) { $页 } })
        $当前头 = gh api $端点 --jq '.head.sha + " " + .base.sha'
        if ($LASTEXITCODE -ne 0 -or $当前头 -cne "$($拉取.headRefOid) $($拉取.baseRefOid)") {
            throw "PR #$($拉取.number) 的 HEAD 或目标分支已变化。"
        }
        $规模 = 汇总规模 $文件
        if ($规模.原始文件 -ne $拉取.changedFiles -or $规模.原始行 -ne $拉取.additions + $拉取.deletions) {
            throw "PR #$($拉取.number) 的文件或行数不完整。"
        }
        $规模 | Add-Member NoteProperty 拉取请求 $拉取.number
        $开放小时 = ([DateTimeOffset]::UtcNow - [DateTimeOffset]$拉取.createdAt).TotalHours
        $收口阶段 = if ($开放小时 -ge 24) { '专项升级' }
            elseif ($规模.超限 -or $开放小时 -ge 4) { '强制收口' }
            elseif ($开放小时 -ge 2) { '冻结非必要扩张' }
            else { '正常' }
        $规模 | Add-Member NoteProperty 开放小时 ([Math]::Round($开放小时, 2))
        $规模 | Add-Member NoteProperty 收口阶段 $收口阶段
        if ($审查程序) {
            try {
                $证据 = & $审查程序 $仓库 $拉取.number | ConvertFrom-Json
                if ($LASTEXITCODE -ne 0 -or $证据.headSha -cne $拉取.headRefOid -or $证据.baseSha -cne $拉取.baseRefOid) {
                    $证据 = [pscustomobject]@{ state = 'unknown'; kodyGatePassed = $false }
                }
            } catch {
                $证据 = [pscustomobject]@{ state = 'unknown'; kodyGatePassed = $false }
            }
            $规模 | Add-Member NoteProperty 审查 $证据
            $规模 | Add-Member NoteProperty 已核实审查门禁 ($证据.kodyGatePassed -eq $true)
        }
        $规模
    }
}

$候选规模 = if ($候选基线) { 核验候选规模 }
if ($候选规模 -and $候选规模.超限) {
    $候选规模
    exit 3
}

foreach ($名称 in $项目列表) {
    $仓库 = "OrekiDawson/$名称"
    $当前硬上限 = $硬上限
    $适用上限 = if ($名称 -eq 'Twinny' -and !$并行) { 3 } else { $硬上限 }
    $授权 = $null
    $开放拆分来源 = @{}
    $数量 = $null
    $错误 = $null
    $模式 = '无法核实'
    $允许新增 = $false
    $实测规模 = @()
    try {
        if ($名称 -eq 'Twinny') {
            $授权 = 读取拆分授权 ([DateTimeOffset]::UtcNow)
            if ($授权) {
                foreach ($编号 in $授权.sourcePullRequests) {
                    $来源 = 读取拆分来源 $仓库 $编号
                    if ($来源) { $开放拆分来源[[int]$编号] = $来源 }
                }
                if ($开放拆分来源.Count -gt 0) {
                    $当前硬上限 = $授权.maxOpen
                    $适用上限 = $当前硬上限
                } else {
                    $授权 = $null
                }
            }
        }
        $结果 = gh api graphql --hostname github.com -f "query=$查询" -f "name=$名称" --jq '.data.repository.pullRequests.totalCount'
        if ($LASTEXITCODE -ne 0 -or "$结果" -notmatch '^\d+$') {
            throw '无法确认开放 PR 数。'
        }
        $数量 = [int]$结果
        if ($数量 -gt $当前硬上限) { $模式 = '强制收口' }

        $状态 = gh api "repos/$仓库/actions/variables" --hostname github.com --paginate --jq $状态筛选
        if ($LASTEXITCODE -ne 0 -or ($null -ne $状态 -and $状态 -cnotin @('active', 'clear'))) {
            throw '无法确认 GitHub 中的收口状态。'
        }
        $新状态 = if ($数量 -gt $当前硬上限) { 'active' }
            elseif ($数量 -lt $当前硬上限) { 'clear' }
            else { $状态 }
        # 由总控串行执行，只有跨越硬上限时才写入同一个仓库状态。
        if (($新状态 -ceq 'active' -and $状态 -cne 'active') -or ($新状态 -ceq 'clear' -and $状态 -ceq 'active')) {
            gh variable set $状态变量 --repo "github.com/$仓库" --body $新状态 | Out-Null
            if ($LASTEXITCODE -ne 0) { throw '无法同步 GitHub 中的收口状态。' }
        }
        $模式 = if ($新状态 -ceq 'active') { '强制收口' }
            elseif ($数量 -eq $当前硬上限) { '硬上限冻结' }
            elseif ($数量 -ge $适用上限) { '常态上限冻结' }
            elseif ($授权) { '巨型 PR 临时拆分' }
            else { '正常' }
        if ($核对规模 -or $审查程序) {
            $实测规模 = @(核验开放规模 $仓库 $数量)
        }
        if ($授权 -and $检查新增) {
            核验拆分候选 $授权 $候选规模 $开放拆分来源[$拆分来源]
        }
        # Recheck the wall clock after network calls so admission cannot cross the deadline.
        if ($授权 -and !(读取拆分授权 ([DateTimeOffset]::UtcNow))) {
            throw '临时拆分授权已结束，请重新执行配额检查。'
        }
        $允许新增 = $数量 -lt $适用上限
    } catch {
        $错误 = $_.Exception.Message
    }

    [pscustomobject]@{
        仓库 = $仓库
        开放数量 = $数量
        常态或已选上限 = $适用上限
        硬上限 = $当前硬上限
        临时截止 = $授权.expiresAt
        模式 = $模式
        允许新增 = $允许新增
        错误 = $错误
        候选规模 = $候选规模
        开放PR规模 = $实测规模
    }
    if ($检查新增 -and !$允许新增) { exit 2 }
}
