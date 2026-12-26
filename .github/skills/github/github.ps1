<#
Issues and pull requests of the MantOS repository.
The token comes from GITHUB_MANTOS_PAT in .env and is never printed.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidateSet('ListIssues', 'GetIssue', 'CreateIssue', 'UpdateIssue', 'Comment',
        'AddSubIssue', 'BlockedBy', 'CreateLabel',
        'ListMilestones', 'CreateMilestone', 'SetMilestone',
        'ListPulls', 'GetPull', 'CreatePull', 'UpdatePull', 'MergePull')]
    [string]$Action,

    [int]$Number,
    # The sub-issue, or the issue that blocks -Number.
    [int]$Other,
    [string]$Title,
    # A UTF-8 file with Markdown text, so that no quoting is needed.
    [string]$BodyFile,
    [string[]]$Labels,
    [ValidateSet('open', 'closed', 'all')]
    [string]$State,
    # The number of a milestone, not of an issue.
    [int]$Milestone,

    # Branches of a pull request. Both must exist on GitHub.
    [string]$Head,
    [string]$Base = 'master',
    [switch]$Draft,
    # The tested commit. A merge fails if the branch has moved on.
    [string]$Commit,

    [string]$EnvPath
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'
$script:Api = 'https://api.github.com/repos/NeanderThaler/MantOS'

function Get-EnvironmentFile {
    if ($EnvPath) {
        return $EnvPath
    }
    # Only the main folder has the file, not the other worktrees.
    $common = & git -C $PSScriptRoot rev-parse --path-format=absolute --git-common-dir
    if ($LASTEXITCODE -ne 0) {
        throw 'Not in a Git repository. Pass -EnvPath.'
    }
    return Join-Path (Split-Path -Parent $common) '.env'
}

function Read-Environment {
    $path = Get-EnvironmentFile
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Environment file not found: $path"
    }
    $values = @{}
    foreach ($line in [System.IO.File]::ReadLines($path)) {
        if ($line -match '^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*?)\s*$') {
            $name = $Matches[1]
            $values[$name] = $Matches[2].Trim('"', "'")
        }
    }
    return $values
}

$script:Settings = Read-Environment
if (-not $script:Settings['GITHUB_MANTOS_PAT']) {
    throw 'GITHUB_MANTOS_PAT is missing from the environment file.'
}

# The repository is public, and so is everything sent to it.
function Assert-NoSecret {
    param([string]$Text)

    foreach ($name in $script:Settings.Keys) {
        $value = $script:Settings[$name]
        if ($value.Length -ge 4 -and $Text.Contains($value)) {
            throw "The text contains the value of $name. Nothing was sent."
        }
    }
    if ($Text -match 'gh[pousr]_[A-Za-z0-9]{20}|github_pat_[A-Za-z0-9_]{20}|BEGIN [A-Z ]*PRIVATE KEY') {
        throw 'The text looks like it contains a key. Nothing was sent.'
    }
}

function Invoke-GitHub {
    param([string]$Method, [string]$Path, [hashtable]$Content)

    $request = @{
        Method          = $Method
        Uri             = $script:Api + $Path
        UseBasicParsing = $true
        Headers         = @{
            Authorization          = 'Bearer ' + $script:Settings['GITHUB_MANTOS_PAT']
            Accept                 = 'application/vnd.github+json'
            'X-GitHub-Api-Version' = '2022-11-28'
            'User-Agent'           = 'MantOS'
        }
    }
    if ($Content) {
        $json = $Content | ConvertTo-Json -Depth 5
        foreach ($text in $Content.Values) {
            Assert-NoSecret ([string]$text)
        }
        $request.Body = [System.Text.Encoding]::UTF8.GetBytes($json)
        $request.ContentType = 'application/json; charset=utf-8'
    }
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    try {
        # The parentheses turn a list into single objects.
        return (Invoke-RestMethod @request)
    } catch {
        $status = 'no answer'
        if ($_.Exception.PSObject.Properties['Response'] -and $_.Exception.Response) {
            $status = [int]$_.Exception.Response.StatusCode
        }
        throw "$Method $Path failed: $status $($_.ErrorDetails)"
    }
}

function Get-Number {
    if ($Number -le 0) {
        throw "$Action needs -Number."
    }
    return $Number
}

function Get-TextFields {
    $fields = @{}
    if ($Title) { $fields.title = $Title }
    if ($BodyFile) {
        $path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($BodyFile)
        $fields.body = [System.IO.File]::ReadAllText($path)
    }
    return $fields
}

# GitHub links issues by an internal ID instead of their number.
function Get-OtherId {
    if ($Other -le 0) {
        throw "$Action needs -Other."
    }
    return (Invoke-GitHub GET "/issues/$Other").id
}

function Show-Entry {
    param([Parameter(ValueFromPipeline = $true)]$Entry, [switch]$Full)

    process {
        $output = [ordered]@{
            Number = $Entry.number
            State  = $Entry.state
            Title  = $Entry.title
            Url    = $Entry.html_url
        }
        if ($Entry.PSObject.Properties['labels']) {
            $output.Labels = @($Entry.labels | ForEach-Object { $_.name }) -join ', '
        }
        if ($Entry.PSObject.Properties['head']) {
            $output.Branches = "$($Entry.head.ref) -> $($Entry.base.ref)"
        }
        if ($Full) {
            foreach ($name in 'draft', 'mergeable', 'mergeable_state', 'commits', 'changed_files', 'body') {
                if ($Entry.PSObject.Properties[$name]) {
                    $output[$name] = $Entry.$name
                }
            }
        }
        [pscustomobject]$output
    }
}

$script:NewBase = if ($PSBoundParameters.ContainsKey('Base')) { $Base }
$filter = if ($State) { $State } else { 'open' }
switch ($Action) {
    'ListIssues' {
        # GitHub also lists pull requests here.
        Invoke-GitHub GET "/issues?state=$filter&per_page=100" | ForEach-Object { $_ } |
            Where-Object { $_ -and -not $_.PSObject.Properties['pull_request'] } | Show-Entry
    }
    'GetIssue' {
        $id = Get-Number
        Invoke-GitHub GET "/issues/$id" | Show-Entry -Full
        foreach ($list in 'sub_issues', 'dependencies/blocked_by') {
            Invoke-GitHub GET "/issues/$id/${list}?per_page=100" | ForEach-Object { $_ } |
                Where-Object { $_ } | ForEach-Object { "${list}: #$($_.number) $($_.state) $($_.title)" }
        }
        Invoke-GitHub GET "/issues/$id/comments?per_page=100" | ForEach-Object { $_ } |
            Where-Object { $_ } | ForEach-Object { "--- $($_.user.login) $($_.created_at)"; $_.body }
    }
    'CreateIssue' {
        if (-not $Title) { throw 'CreateIssue needs -Title.' }
        $fields = Get-TextFields
        if ($Labels) { $fields.labels = $Labels }
        Invoke-GitHub POST '/issues' $fields | Show-Entry
    }
    'UpdateIssue' {
        $id = Get-Number
        $fields = Get-TextFields
        if ($Labels) { $fields.labels = $Labels }
        if ($State -eq 'all') { throw '-State must be open or closed.' }
        if ($State) { $fields.state = $State }
        Invoke-GitHub PATCH "/issues/$id" $fields | Show-Entry
    }
    'Comment' {
        $id = Get-Number
        if (-not $BodyFile) { throw 'Comment needs -BodyFile.' }
        (Invoke-GitHub POST "/issues/$id/comments" (Get-TextFields)).html_url
    }
    'AddSubIssue' {
        $id = Get-Number
        Invoke-GitHub POST "/issues/$id/sub_issues" @{ sub_issue_id = (Get-OtherId) } | Out-Null
        "#$Other is now part of #$id"
    }
    'BlockedBy' {
        $id = Get-Number
        Invoke-GitHub POST "/issues/$id/dependencies/blocked_by" @{ issue_id = (Get-OtherId) } | Out-Null
        "#$id is now blocked by #$Other"
    }
    'CreateLabel' {
        if (-not $Title) { throw 'CreateLabel needs -Title.' }
        (Invoke-GitHub POST '/labels' @{ name = $Title; color = '5319e7' }).name
    }
    'ListMilestones' {
        Invoke-GitHub GET "/milestones?state=$filter&per_page=100" | ForEach-Object { $_ } |
            Where-Object { $_ } | Select-Object number, state, title, open_issues, closed_issues
    }
    'CreateMilestone' {
        if (-not $Title) { throw 'CreateMilestone needs -Title.' }
        (Invoke-GitHub POST '/milestones' @{ title = $Title }).number
    }
    'SetMilestone' {
        $id = Get-Number
        if ($Milestone -le 0) { throw 'SetMilestone needs -Milestone.' }
        Invoke-GitHub PATCH "/issues/$id" @{ milestone = $Milestone } | Out-Null
        "#$id is in milestone $Milestone"
    }
    'ListPulls' {
        Invoke-GitHub GET "/pulls?state=$filter&per_page=100" | ForEach-Object { $_ } |
            Where-Object { $_ } | Show-Entry
    }
    'GetPull' {
        Invoke-GitHub GET "/pulls/$(Get-Number)" | Show-Entry -Full
    }
    'CreatePull' {
        if (-not $Title -or -not $Head) { throw 'CreatePull needs -Title and -Head.' }
        $fields = Get-TextFields
        $fields.head = $Head
        $fields.base = $Base
        $fields.draft = [bool]$Draft
        Invoke-GitHub POST '/pulls' $fields | Show-Entry
    }
    'UpdatePull' {
        $id = Get-Number
        $fields = Get-TextFields
        if ($State -eq 'all') { throw '-State must be open or closed.' }
        if ($State) { $fields.state = $State }
        if ($script:NewBase) { $fields.base = $script:NewBase }
        Invoke-GitHub PATCH "/pulls/$id" $fields | Show-Entry
    }
    'MergePull' {
        $id = Get-Number
        if ($Commit -notmatch '^[0-9a-f]{40}$') { throw 'MergePull needs -Commit with the full hash of the tested commit.' }
        (Invoke-GitHub PUT "/pulls/$id/merge" @{ sha = $Commit; merge_method = 'merge' }).message
    }
}
