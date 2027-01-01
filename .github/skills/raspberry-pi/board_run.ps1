<#
Runs the checked image of this worktree once on the Raspberry Pi, waits until Linux is
back, restores the boot files and compares the card. Takes about five minutes.

The image comes from board_build.sh. One run at a time: a second one waits for the first.
#>
[CmdletBinding()]
param(
    [string]$HostAddress = '192.168.178.36',
    [switch]$AllowHistoricalUndervoltage,
    [ValidatePattern('^[0-9a-fA-F]{64}$')][string]$HardwareOnlyDigest
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..\..\..").Path
$ssh = "$PSScriptRoot\raspberry.ps1"
# Only the main folder has the file with the password, not the other worktrees.
$main = Split-Path (& git -C $root rev-parse --path-format=absolute --git-common-dir)
$output = "$root\target\board"

function Open-Board {
    # The board is slow, and a login sometimes takes too long.
    foreach ($attempt in 1..3) {
        $key = try { & $ssh -Action OpenSession -HostAddress $HostAddress -EnvPath "$main\.env" } catch { }
        if ($key) { return $key }
        Start-Sleep 5
    }
    throw 'no login on the board after three tries'
}
function Close-Board($key) { try { & $ssh -Action CloseSession -SessionKey $key | Out-Null } catch { } }
function Invoke-Board($key, [string]$script) {
    # Quotes do not survive the way to the board, base64 does.
    $text = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($script.Replace("`r", '')))
    & $ssh -Action Command -SessionKey $key -Command "echo $text | base64 -d | bash"
}
function Send-Tools($key, [string[]]$files) {
    & $ssh -Action Command -SessionKey $key -Command 'mkdir -p /dev/shm/mantos' | Out-Null
    foreach ($file in $files) {
        & $ssh -Action Upload -SessionKey $key -LocalPath $file -RemotePath "/dev/shm/mantos/$(Split-Path $file -Leaf)" | Out-Null
    }
}
function Test-Linux {
    $client = New-Object Net.Sockets.TcpClient
    try { $client.ConnectAsync($HostAddress, 22).Wait(800) -and $client.Connected } catch { $false } finally { $client.Dispose() }
}
function Get-Value($lines, [string]$name) {
    $line = @($lines | Where-Object { "$_" -match "^$name=" })[0]
    if (-not $line) { $lines; throw "the board did not tell its $name" }
    "$line".Substring($name.Length + 1).Trim()
}

$install = @'
set -eu
B=/run/mantos-trial
sudo -n rm -rf $B; sudo -n install -d -o root -g root -m 755 $B
sudo -n install -o root -g root -m 644 /dev/shm/mantos/* $B/; rm -r /dev/shm/mantos
ID=$(cat /proc/sys/kernel/random/boot_id); L="sudo -n python3 -B $B/pi_launch.py"
'@
$stage = @'
power=$(vcgencmd get_throttled)
case "$power" in
    throttled=0x0) ;;
    throttled=0x10000|throttled=0x40000|throttled=0x50000)
        [ "${ALLOW_HISTORICAL_UNDERVOLTAGE:-0}" = 1 ] || { echo "historical undervoltage or throttling: $power"; exit 1; }
        echo "owner approved historical power flags: $power"
        ;;
    *) echo "active or unrecognized power flags: $power"; exit 1 ;;
esac
grep -q mmcblk0p3 /proc/mounts && { echo "p3 is mounted"; exit 1; }
$L stage --system
$L stage --system --apply --boot-id $ID
$L test --system
sync
echo "READY $ID"
'@
$restore = @'
for i in $(seq 1 60); do st=$(systemctl is-system-running || true); [ "$st" = starting ] || break; sleep 5; done
$L restore --system --apply --boot-id $ID
$L status --system
ls /boot/firmware/mt3b* 2>/dev/null && { echo "files of the trial are left"; exit 1; }
sudo -n rm -r $B
sudo -n dmesg | grep -iE 'mmc0.*error|I/O error|EXT4-fs error|EXT4-fs.*recover|Undervoltage' || echo "no errors of the card or voltage"
echo "Linux is $st"
'@
$state = @'
echo "boot=$(cat /proc/sys/kernel/random/boot_id)"
echo "p3=$(sudo -n dd if=/dev/mmcblk0p3 bs=1M count=8 status=none | sha256sum | cut -c1-64)"
echo "table=$(sudo -n dd if=/dev/mmcblk0 bs=512 count=1 status=none | sha256sum | cut -c1-64)"
echo "files=$(cd /boot/firmware && sha256sum kernel.img initramfs config.txt cmdline.txt kernelpi.img cmdprobe.txt tryboot.txt | sha256sum | cut -c1-64)"
'@

$lock = $null
while (-not $lock) {
    try { $lock = [IO.File]::Open("$env:TEMP\mantos-board.lock", 'OpenOrCreate', 'ReadWrite', 'None') }
    catch [IO.IOException] { 'another run uses the board; waiting'; Start-Sleep 20 }
}
try {
    $image = Get-Item "$output\mantos-system.bin"
    $digest = (Get-FileHash $image).Hash.ToLower()
    if ($HardwareOnlyDigest) {
        if ($digest -ne $HardwareOnlyDigest -or $image.Length -le 0 -or $image.Length -gt 2MB) {
            throw 'hardware-only image does not match the reviewed digest or size limit'
        }
        'HARDWARE ONLY: emulator check skipped at owner request'
    } else {
        $check = Get-Content "$output\check.txt" -Raw
        if ($check -notmatch $digest -or $check -notmatch '(\d+)/\1 emulated') { throw 'this image did not pass the emulated check' }
    }

    $key = Open-Board
    try { $before = Invoke-Board $key $state } finally { Close-Board $key }
    $boot = Get-Value $before 'boot'
    "image $($image.Length) bytes, $digest"

    $launcher = "$root\tools\pi\pi_launch.py"
    $text = [IO.File]::ReadAllText($launcher)
    $text = $text -replace 'SYSTEM_BOOT = "[^"]*"', "SYSTEM_BOOT = `"$boot`"" `
        -replace 'SYSTEM_SIZE = \d+', "SYSTEM_SIZE = $($image.Length)" `
        -replace 'SYSTEM_DIGEST = "[^"]*"', "SYSTEM_DIGEST = `"$digest`""
    [IO.File]::WriteAllText($launcher, $text)
    $drive = $root.Substring(0, 1).ToLower()
    $linux = "/mnt/$drive" + $root.Substring(2).Replace('\', '/')
    $tests = & wsl.exe bash -c "cd '$linux' && python3 -m unittest discover -s tools/pi -p 'pi_*_test.py' 2>&1 | tail -1"
    if ("$tests".Trim() -ne 'OK') { throw "the tests of the launcher fail: $tests" }

    $tools = $launcher, "$root\tools\pi\pi_trial.py", "$root\tools\pi\pi_preflight.py"
    $key = Open-Board
    try {
        Send-Tools $key ($tools + $image.FullName)
        $allowHistorical = [int]$AllowHistoricalUndervoltage.IsPresent
        $staged = Invoke-Board $key "$install`nALLOW_HISTORICAL_UNDERVOLTAGE=$allowHistorical`n$stage"
        $staged | Set-Content "$output\stage.txt"
        if (@($staged | Where-Object { "$_".Trim() -eq "READY $boot" }).Count -ne 1) { $staged; throw 'not ready, so the board was not restarted' }
        & $ssh -Action Command -SessionKey $key -Command "sudo -n setsid -f sh -c 'sleep 2; exec python3 -B /run/mantos-trial/pi_launch.py test --system --apply --boot-id $boot' >/dev/null 2>&1" | Out-Null
    } finally { Close-Board $key }
    "restart requested at $(Get-Date -Format HH:mm:ss)"

    # Linux must be gone for three tries in a row before its return counts.
    $start = Get-Date
    $down = $null
    $missed = 0
    while ($true) {
        if (((Get-Date) - $start).TotalMinutes -gt 14) {
            throw 'Linux did not come back within 14 minutes; the owner can switch the board off and on'
        }
        if (Test-Linux) {
            if ($down) { break }
            $missed = 0
        } elseif (++$missed -ge 3 -and -not $down) {
            $down = Get-Date
        }
        Start-Sleep -Milliseconds 400
    }
    "Linux answers again after $([int]((Get-Date) - $down).TotalSeconds) seconds; about 245 are normal, 165 of them for Linux"
    Start-Sleep 15

    $key = Open-Board
    try {
        Send-Tools $key $tools
        $restored = Invoke-Board $key "$install`n$restore`n$state"
    } finally { Close-Board $key }
    $restored | Set-Content "$output\restore.txt"
    $restored | Where-Object { "$_" -match 'restored|are left|no errors|error|voltage|Linux is' }
    if ((Get-Value $restored 'boot') -eq $boot) { throw 'the board did not restart' }
    foreach ($name in 'files', 'table', 'p3') {
        if ((Get-Value $restored $name) -ne (Get-Value $before $name)) { throw "CHANGED on the card: $name" }
    }
    'BOARD OK: boot files, partition table and p3 are unchanged'
} finally { $lock.Dispose() }
