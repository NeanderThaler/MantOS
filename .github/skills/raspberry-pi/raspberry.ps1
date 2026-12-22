[CmdletBinding()]
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidateSet('OpenSession', 'Command', 'Upload', 'Download', 'CloseSession')]
    [string]$Action,

    [Alias('SessionId')]
    [string]$SessionKey,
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
$script:ConnectionRoot = 'HKCU:\Software\MantOS\RaspberryPi\Connections'
$script:PuttySessionRoot = 'HKCU:\Software\SimonTatham\PuTTY\Sessions'
$script:SessionPrefix = 'MantOS-'
$script:ConnectionPrefix = 'MantOS-C-'
$script:LockName = 'MantOS-RaspberryPi-Sessions'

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

function New-Token {
    param([string]$Prefix)

    $bytes = New-Object byte[] 16
    $random = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    try {
        $random.GetBytes($bytes)
    }
    finally {
        $random.Dispose()
    }

    $hex = [System.BitConverter]::ToString($bytes).Replace('-', '').ToLowerInvariant()
    return $Prefix + $hex
}

function Get-ConnectionRecordPath {
    param([string]$Key)

    if ($Key -cnotmatch '^MantOS-C-[0-9a-f]{32}$') {
        throw 'Invalid persistent connection key.'
    }
    return $script:ConnectionRoot + '\' + $Key
}

function Get-PuttySessionPath {
    param([string]$Key)

    if ($Key -cnotmatch '^MantOS-C-[0-9a-f]{32}$') {
        throw 'Invalid PuTTY connection key.'
    }
    return $script:PuttySessionRoot + '\' + $Key
}

function Get-ConnectionRecords {
    if (-not (Test-Path -Path $script:ConnectionRoot)) {
        return
    }

    foreach ($item in Get-ChildItem -Path $script:ConnectionRoot -ErrorAction SilentlyContinue) {
        if (-not $item.PSIsContainer) {
            continue
        }
        $record = Get-ItemProperty -LiteralPath $item.PSPath -ErrorAction SilentlyContinue
        if ($null -eq $record) {
            continue
        }
        $marker = $record.PSObject.Properties['MantOSRaspberryPiConnection']
        if ($null -ne $marker -and [int]$marker.Value -eq 1) {
            $record
        }
    }
}

function Get-SessionKeys {
    param($Record)

    $property = $Record.PSObject.Properties['SessionKeys']
    if ($null -eq $property -or [string]::IsNullOrWhiteSpace([string]$property.Value)) {
        return @()
    }
    return [string]$property.Value -split ';'
}

function Find-ConnectionBySessionKey {
    param([string]$Key)

    if ($Key -cnotmatch '^MantOS-[0-9a-f]{32}$') {
        throw 'SessionKey must be a key returned by OpenSession.'
    }

    foreach ($record in Get-ConnectionRecords) {
        $keys = @(Get-SessionKeys -Record $record)
        if ($keys -ccontains $Key) {
            return $record
        }
    }
    throw 'Session key is invalid, unknown, or closed.'
}

function Find-ConnectionByTarget {
    param([string]$HostAddress, [string]$User, [int]$Port)

    foreach ($record in Get-ConnectionRecords) {
        $sameHost = [string]::Equals([string]$record.HostName, $HostAddress, [System.StringComparison]::OrdinalIgnoreCase)
        if (-not $sameHost -or [int]$record.PortNumber -ne $Port) {
            continue
        }
        $sameUser = [string]::Equals([string]$record.UserName, $User, [System.StringComparison]::OrdinalIgnoreCase)
        if (-not $sameUser) {
            throw "A persistent connection to ${HostAddress}:$Port already uses a different user."
        }
        return $record
    }
    return $null
}

function Set-ConnectionKeys {
    param($Record, [string[]]$Keys)

    $path = Get-ConnectionRecordPath -Key $Record.ConnectionKey
    Set-ItemProperty -Path $path -Name 'SessionKeys' -Value ($Keys -join ';') -Type String
}

function Test-ConnectionProcess {
    param($Record)

    $pidProperty = $Record.PSObject.Properties['ProcessId']
    $startProperty = $Record.PSObject.Properties['ProcessStart']
    if ($null -eq $pidProperty -or $null -eq $startProperty) {
        return $false
    }

    $process = Get-Process -Id ([int]$pidProperty.Value) -ErrorAction SilentlyContinue
    if ($null -eq $process) {
        return $false
    }

    try {
        $plink = Get-PuTTYTool -Name 'plink.exe'
        $expectedStart = [long]$startProperty.Value
        $actualStart = $process.StartTime.ToUniversalTime().Ticks
        $sameExecutable = [string]::Equals($process.Path, $plink, [System.StringComparison]::OrdinalIgnoreCase)
        return $actualStart -eq $expectedStart -and $sameExecutable
    }
    catch {
        return $false
    }
}

function Stop-ConnectionProcess {
    param($Record)

    $pidProperty = $Record.PSObject.Properties['ProcessId']
    $startProperty = $Record.PSObject.Properties['ProcessStart']
    if ($null -eq $pidProperty -or $null -eq $startProperty) {
        return
    }

    $process = Get-Process -Id ([int]$pidProperty.Value) -ErrorAction SilentlyContinue
    if ($null -eq $process) {
        return
    }

    $plink = Get-PuTTYTool -Name 'plink.exe'
    $expectedStart = [long]$startProperty.Value
    $actualStart = $process.StartTime.ToUniversalTime().Ticks
    $sameExecutable = [string]::Equals($process.Path, $plink, [System.StringComparison]::OrdinalIgnoreCase)
    if ($actualStart -ne $expectedStart -or -not $sameExecutable) {
        throw 'Refusing to stop an unrecognized process; the connection was left unchanged.'
    }
    Stop-Process -Id $process.Id
    if (-not $process.WaitForExit(5000)) {
        throw 'The persistent SSH process did not exit within 5 seconds.'
    }
}

function Test-ConnectionUpstream {
    param([string]$Plink, [string]$ConnectionKey)

    & $Plink -load $ConnectionKey -ssh -batch -shareexists > $null 2>&1
    return $LASTEXITCODE -eq 0
}

function Assert-ConnectionActive {
    param([string]$Plink, $Record)

    if (-not (Test-ConnectionProcess -Record $Record) -or
        -not (Test-ConnectionUpstream -Plink $Plink -ConnectionKey $Record.ConnectionKey)) {
        throw 'The persistent connection is not active. Close its session keys and open a new session.'
    }
}

function Start-ConnectionUpstream {
    param([string]$Plink, [string]$ConnectionKey, [string]$Password)

    $passwordFile = [System.IO.Path]::GetTempFileName()
    $process = $null
    $started = $false
    try {
        $utf8 = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::WriteAllText($passwordFile, $Password, $utf8)
        $arguments = '-load "{0}" -ssh -share -batch -pwfile "{1}" "sleep infinity"' -f $ConnectionKey, $passwordFile
        $process = Start-Process -FilePath $Plink -ArgumentList $arguments -WindowStyle Hidden -PassThru

        for ($attempt = 0; $attempt -lt 60; $attempt++) {
            if ($process.HasExited) {
                break
            }
            if (Test-ConnectionUpstream -Plink $Plink -ConnectionKey $ConnectionKey) {
                $started = $true
                return $process
            }
            Start-Sleep -Milliseconds 500
        }

        throw 'The persistent SSH connection could not be established. Verify the host key and credentials.'
    }
    finally {
        if (Test-Path -LiteralPath $passwordFile -PathType Leaf) {
            Remove-Item -LiteralPath $passwordFile -Force -ErrorAction SilentlyContinue
        }
        if (-not $started -and $null -ne $process) {
            try {
                if (-not $process.HasExited) {
                    Stop-Process -Id $process.Id -ErrorAction SilentlyContinue
                }
            }
            catch {
            }
        }
    }
}

function Ensure-PuttyConnection {
    param([string]$ConnectionKey, [string]$HostAddress, [string]$User, [int]$Port)

    $path = Get-PuttySessionPath -Key $ConnectionKey
    if (Test-Path -Path $path) {
        $existing = Get-ItemProperty -Path $path
        $marker = $existing.PSObject.Properties['MantOSRaspberryPiConnection']
        if ($null -eq $marker -or [int]$marker.Value -ne 1) {
            throw 'The PuTTY session name is already in use by another configuration.'
        }
    }
    else {
        New-Item -Path $path -Force | Out-Null
    }

    $settings = @{
        HostName = $HostAddress
        PortNumber = $Port
        UserName = $User
        Protocol = 'ssh'
        Present = 1
        ConnectionSharing = 1
        ConnectionSharingUpstream = 1
        ConnectionSharingDownstream = 1
        MantOSRaspberryPiConnection = 1
    }
    foreach ($name in $settings.Keys) {
        $value = $settings[$name]
        $type = if ($value -is [int]) { 'DWord' } else { 'String' }
        Set-ItemProperty -Path $path -Name $name -Value $value -Type $type
    }
}

function New-ConnectionRecord {
    param(
        [string]$ConnectionKey,
        [string]$HostAddress,
        [string]$User,
        [int]$Port,
        [string]$SessionKey,
        $Process
    )

    $path = Get-ConnectionRecordPath -Key $ConnectionKey
    New-Item -Path $path -Force | Out-Null
    $settings = @{
        MantOSRaspberryPiConnection = 1
        ConnectionKey = $ConnectionKey
        HostName = $HostAddress
        PortNumber = $Port
        UserName = $User
        ProcessId = $Process.Id.ToString()
        ProcessStart = $Process.StartTime.ToUniversalTime().Ticks.ToString()
        SessionKeys = $SessionKey
    }
    foreach ($name in $settings.Keys) {
        $value = $settings[$name]
        $type = if ($value -is [int]) { 'DWord' } else { 'String' }
        Set-ItemProperty -Path $path -Name $name -Value $value -Type $type
    }
}

function Open-RaspberrySession {
    param(
        [string]$HostAddress,
        [string]$User,
        [int]$Port,
        [string]$EnvPath
    )

    $plink = Get-PuTTYTool -Name 'plink.exe'
    $record = Find-ConnectionByTarget -HostAddress $HostAddress -User $User -Port $Port
    $sessionKey = New-Token -Prefix $script:SessionPrefix

    if ($null -ne $record) {
        if (-not (Test-ConnectionProcess -Record $record) -or
            -not (Test-ConnectionUpstream -Plink $plink -ConnectionKey $record.ConnectionKey)) {
            throw 'The persistent connection is not active. Close its session keys and open a new session.'
        }
        $keys = @(Get-SessionKeys -Record $record)
        $keys += $sessionKey
        Set-ConnectionKeys -Record $record -Keys $keys
        Write-Output $sessionKey
        return
    }

    $password = Get-RaspberryPassword -Path $EnvPath
    $connectionKey = New-Token -Prefix $script:ConnectionPrefix
    $connectionRecordPath = Get-ConnectionRecordPath -Key $connectionKey
    $puttySessionPath = Get-PuttySessionPath -Key $connectionKey
    $createRecord = -not (Test-Path -Path $connectionRecordPath)
    $createPuttySession = -not (Test-Path -Path $puttySessionPath)
    $process = $null

    try {
        if (-not $createRecord) {
            throw 'A connection record with this key already exists.'
        }
        Ensure-PuttyConnection -ConnectionKey $connectionKey -HostAddress $HostAddress -User $User -Port $Port
        if (Test-ConnectionUpstream -Plink $plink -ConnectionKey $connectionKey) {
            throw 'An unmanaged PuTTY upstream is already using this host and port.'
        }

        # A real session channel is needed for downstream channels; -N can leave them hanging.
        $process = Start-ConnectionUpstream -Plink $plink -ConnectionKey $connectionKey -Password $password
        if ($process.HasExited) {
            throw 'The persistent SSH connection exited during setup.'
        }
        New-ConnectionRecord -ConnectionKey $connectionKey -HostAddress $HostAddress -User $User -Port $Port -SessionKey $sessionKey -Process $process
        Write-Output $sessionKey
    }
    catch {
        if ($null -ne $process) {
            try {
                if (-not $process.HasExited) {
                    Stop-Process -Id $process.Id -ErrorAction SilentlyContinue
                }
            }
            catch {
            }
        }
        if ($createRecord -and (Test-Path -Path $connectionRecordPath)) {
            Remove-Item -Path $connectionRecordPath -Recurse -Force -ErrorAction SilentlyContinue
        }
        if ($createPuttySession -and (Test-Path -Path $puttySessionPath)) {
            Remove-Item -Path $puttySessionPath -Recurse -Force -ErrorAction SilentlyContinue
        }
        throw
    }
}

function Close-RaspberrySession {
    param([string]$Key)

    $record = Find-ConnectionBySessionKey -Key $Key
    $remainingKeys = @(
        foreach ($sessionKey in @(Get-SessionKeys -Record $record)) {
            if ($sessionKey -cne $Key) {
                $sessionKey
            }
        }
    )

    if ($remainingKeys.Count -gt 0) {
        Set-ConnectionKeys -Record $record -Keys $remainingKeys
        return
    }

    Stop-ConnectionProcess -Record $record
    $connectionRecordPath = Get-ConnectionRecordPath -Key $record.ConnectionKey
    Remove-Item -Path $connectionRecordPath -Recurse -Force
    $puttySessionPath = Get-PuttySessionPath -Key $record.ConnectionKey
    if (Test-Path -Path $puttySessionPath) {
        Remove-Item -Path $puttySessionPath -Recurse -Force
    }
}

function Invoke-WithSessionLock {
    param([scriptblock]$ScriptBlock)

    $mutex = [System.Threading.Mutex]::new($false, $script:LockName)
    $taken = $false
    try {
        try {
            $taken = $mutex.WaitOne(60000)
        }
        catch [System.Threading.AbandonedMutexException] {
            $taken = $true
        }
        if (-not $taken) {
            throw 'Timed out waiting for the Raspberry Pi session lock.'
        }
        return & $ScriptBlock
    }
    finally {
        if ($taken) {
            $mutex.ReleaseMutex()
        }
        $mutex.Dispose()
    }
}

if ($Action -eq 'OpenSession' -and -not $EnvPath) {
    # Only the main folder has the file, not the other worktrees.
    $repositoryRoot = Split-Path -Parent (& git -C $PSScriptRoot rev-parse --path-format=absolute --git-common-dir)
    $EnvPath = Join-Path $repositoryRoot '.env'
}

try {
    if ($Action -ne 'OpenSession' -and [string]::IsNullOrWhiteSpace($SessionKey)) {
        throw 'SessionKey is required for Command, Upload, Download, and CloseSession.'
    }
    if ($Action -eq 'Command' -and [string]::IsNullOrWhiteSpace($Command)) {
        throw 'Command is required for the Command action.'
    }
    if (($Action -eq 'Upload' -or $Action -eq 'Download') -and
        ([string]::IsNullOrWhiteSpace($LocalPath) -or [string]::IsNullOrWhiteSpace($RemotePath))) {
        throw 'LocalPath and RemotePath are required for file transfers.'
    }

    if ($Action -eq 'OpenSession') {
        $key = Invoke-WithSessionLock -ScriptBlock {
            Open-RaspberrySession -HostAddress $HostAddress -User $User -Port $Port -EnvPath $EnvPath
        }
        Write-Output $key
        exit 0
    }

    if ($Action -eq 'CloseSession') {
        Invoke-WithSessionLock -ScriptBlock {
            Close-RaspberrySession -Key $SessionKey
        } | Out-Null
        exit 0
    }

    $record = Find-ConnectionBySessionKey -Key $SessionKey
    $connectionKey = [string]$record.ConnectionKey

    if ($Action -eq 'Command') {
        $plink = Get-PuTTYTool -Name 'plink.exe'
        Assert-ConnectionActive -Plink $plink -Record $record
        & $plink -load $connectionKey -ssh -share -batch $Command
        exit $LASTEXITCODE
    }

    $pscp = Get-PuTTYTool -Name 'pscp.exe'
    Assert-ConnectionActive -Plink (Get-PuTTYTool -Name 'plink.exe') -Record $record
    $remoteArgument = "${connectionKey}:$RemotePath"
    $recurseArgument = @()
    if ($Recurse) {
        $recurseArgument = @('-r')
    }

    if ($Action -eq 'Upload') {
        if (-not (Test-Path -LiteralPath $LocalPath)) {
            throw "Local path not found: $LocalPath"
        }

        $source = (Get-Item -LiteralPath $LocalPath).FullName
        & $pscp -batch $recurseArgument $source $remoteArgument
    }
    else {
        $destination = [System.IO.Path]::GetFullPath($LocalPath)
        & $pscp -batch $recurseArgument $remoteArgument $destination
    }

    exit $LASTEXITCODE
}
catch {
    Write-Error $_.Exception.Message
    exit 1
}
