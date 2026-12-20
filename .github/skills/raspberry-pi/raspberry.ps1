[CmdletBinding()]
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidateSet('Command', 'Upload', 'Download')]
    [string]$Action,

    [string]$Command,

    [string]$LocalPath,
    [string]$RemotePath,

    [ValidateRange(1, 65535)]
    [int]$Port = 22,

    [Alias('Host')]
    [string]$HostAddress = '192.168.178.36',
    [string]$User = 'pi',
    [string]$EnvPath,
    [switch]$Recurse
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

function Get-RaspberryPassword {
    param([string]$Path)

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Environment file not found: $Path"
    }

    foreach ($rawLine in [System.IO.File]::ReadLines($Path)) {
        $line = $rawLine.Trim()
        if ([string]::IsNullOrWhiteSpace($line) -or $line.StartsWith('#')) {
            continue
        }

        $separator = $line.IndexOf('=')
        if ($separator -lt 0) {
            continue
        }

        $key = $line.Substring(0, $separator).Trim()
        if ($key -ne 'RASPBERRY_PASSWORD') {
            continue
        }

        $value = $line.Substring($separator + 1).Trim()
        if ($value.Length -ge 2 -and
            (($value[0] -eq '"' -and $value[-1] -eq '"') -or
             ($value[0] -eq "'" -and $value[-1] -eq "'"))) {
            $value = $value.Substring(1, $value.Length - 2)
        }

        if ($value.Length -eq 0) {
            throw 'RASPBERRY_PASSWORD is empty.'
        }

        return $value
    }

    throw "RASPBERRY_PASSWORD is missing from $Path"
}

function Get-PuTTYTool {
    param([string]$Name)

    $tool = Get-Command $Name -ErrorAction SilentlyContinue
    if ($tool) {
        return $tool.Source
    }

    $candidate = Join-Path ${env:ProgramFiles} "PuTTY\$Name"
    if (Test-Path -LiteralPath $candidate -PathType Leaf) {
        return $candidate
    }

    throw "$Name was not found on PATH or in the PuTTY installation directory."
}

if (-not $EnvPath) {
    $repositoryRoot = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $PSScriptRoot))
    $EnvPath = Join-Path $repositoryRoot '.env'
}

if ($Action -eq 'Command' -and [string]::IsNullOrWhiteSpace($Command)) {
    throw 'Command is required for the Command action.'
}
if ($Action -ne 'Command' -and
    ([string]::IsNullOrWhiteSpace($LocalPath) -or [string]::IsNullOrWhiteSpace($RemotePath))) {
    throw 'LocalPath and RemotePath are required for file transfers.'
}

$password = Get-RaspberryPassword -Path $EnvPath
$target = "$User@$HostAddress"

try {
    if ($Action -eq 'Command') {
        $plink = Get-PuTTYTool -Name 'plink.exe'
        & $plink -ssh -P $Port -batch -pw $password $target $Command
        exit $LASTEXITCODE
    }

    $pscp = Get-PuTTYTool -Name 'pscp.exe'
    $remoteArgument = "${target}:$RemotePath"
    $recurseArgument = @()
    if ($Recurse) {
        $recurseArgument = @('-r')
    }

    if ($Action -eq 'Upload') {
        if (-not (Test-Path -LiteralPath $LocalPath)) {
            throw "Local path not found: $LocalPath"
        }

        $source = (Get-Item -LiteralPath $LocalPath).FullName
        & $pscp -P $Port -batch -pw $password $recurseArgument $source $remoteArgument
    }
    else {
        $destination = [System.IO.Path]::GetFullPath($LocalPath)
        & $pscp -P $Port -batch -pw $password $recurseArgument $remoteArgument $destination
    }

    exit $LASTEXITCODE
}
catch {
    Write-Error $_.Exception.Message
    exit 1
}
