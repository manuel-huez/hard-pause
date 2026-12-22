<#
.SYNOPSIS
End-to-end test of the installed Hard Pause service on a disposable Windows machine.

.DESCRIPTION
Installs the service from BinDir into a test folder under Program Files, enrolls the
current user with hard-pause.exe as the only approved client, then checks one block
from activation to its full unlock and the uninstall. Needs an elevated PowerShell 7.

Run it ONLY on a throwaway machine such as a CI runner. It changes the hosts file, WFP
filters and services. Uninstall deletes %ProgramData%\HardPause, and the test checks it.

The binaries are unsigned, so the service checks clients by path only (the
`client_unsigned` development mode). The test confirms that the binaries are unsigned.
#>
param(
    [Parameter(Mandatory)] [string] $BinDir,
    [string] $InstallDir = (Join-Path $env:ProgramFiles 'Hard Pause E2E'),
    [string] $GuidanceFile = (Join-Path $PSScriptRoot '..\..\AGENTS.md')
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)

$ServiceName = 'HardPause'
$Domain = 'e2e-blocked.example'
$Address = '203.0.113.7'
$PlanName = 'E2E plan'
$Delay = 60
$WfpProvider = '3f6c2b1e-8a54-4c1d-9e27-5b0d1a6f4c01'
$EndMarker = '# END HARD PAUSE'
$BeginPrefix = '# BEGIN HARD PAUSE'
$HostsPath = Join-Path $env:SystemRoot 'System32\drivers\etc\hosts'
$Work = Join-Path ([IO.Path]::GetTempPath()) "hard-pause-e2e-$PID"
$Service = Join-Path $InstallDir 'hard-pause-service.exe'
$Cli = Join-Path $InstallDir 'hard-pause.exe'

function Step([string] $Message) { Write-Host "==> $Message" }

function Assert([bool] $Condition, [string] $Message) {
    if (-not $Condition) { throw "FAILED: $Message" }
    Write-Host "    ok: $Message"
}

# Runs a program and returns its exit code, stdout and stderr.
function Invoke-Program([string] $Path, [string[]] $Arguments) {
    $errorFile = Join-Path $Work 'stderr.txt'
    $out = & $Path @Arguments 2> $errorFile
    [pscustomobject]@{
        Code = $LASTEXITCODE
        Out  = ($out -join "`n")
        Err  = (Get-Content -Raw -LiteralPath $errorFile -ErrorAction SilentlyContinue) ?? ''
    }
}

function Invoke-Cli([string[]] $Arguments) {
    $result = Invoke-Program $Cli $Arguments
    if ($result.Code -ne 0) {
        throw "hard-pause $($Arguments -join ' ') exited $($result.Code): $($result.Err)"
    }
    $result.Out
}

# Polls until the script block returns a true value or the time runs out.
function Wait-Until([scriptblock] $Condition, [double] $Seconds, [string] $Message) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    $lastError = ''
    while ($true) {
        # A failed read, such as the hosts file while the service replaces it, is retried.
        try {
            if (& $Condition) {
                Write-Host "    ok: $Message"
                return
            }
        } catch { $lastError = " (last error: $_)" }
        if ([DateTime]::UtcNow -ge $deadline) { throw "FAILED after $Seconds s: $Message$lastError" }
        Start-Sleep -Milliseconds 250
    }
}

function Get-Snapshot { Invoke-Cli @('list') | ConvertFrom-Json }

function Get-Plan {
    (Get-Snapshot).blocks | Where-Object { $_.draft.name -eq $PlanName } | Select-Object -First 1
}

function Get-Phase { (Get-Plan).phase.PSObject.Properties.Name }

function Get-Hosts { [IO.File]::ReadAllText($HostsPath) }

function Test-HostsSection {
    $text = Get-Hosts
    $text.Contains($BeginPrefix) -and $text.Contains($EndMarker) -and
        $text -match "(?m)^0\.0\.0\.0\s+$([regex]::Escape($Domain))\s*$" -and
        $text -match "(?m)^::\s+$([regex]::Escape($Domain))\s*$"
}

function Test-NoHostsSection {
    $text = Get-Hosts
    -not $text.Contains($BeginPrefix) -and -not $text.Contains($Domain)
}

function Get-WfpFilterCount {
    $file = Join-Path $Work 'filters.xml'
    Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue
    $null = & netsh.exe wfp show filters "file=$file"
    if ($LASTEXITCODE -ne 0) { throw "netsh wfp show filters exited $LASTEXITCODE" }
    # Count filters only: the output also lists the provider itself.
    $filters = ([xml](Get-Content -Raw -LiteralPath $file)).SelectNodes('//filters/item')
    @($filters | Where-Object { "$($_.providerKey)" -eq "{$WfpProvider}" }).Count
}

function Test-DomainSinks {
    try {
        $records = Resolve-DnsName -Name $Domain -Type A -QuickTimeout -ErrorAction Stop
        @($records | Where-Object { $_.PSObject.Properties['IPAddress'] -and $_.IPAddress -eq '0.0.0.0' }).Count -gt 0
    } catch { $false }
}

# True when a local WFP filter refuses the connection (WSAEACCES).
function Test-AddressRefused {
    $client = [Net.Sockets.TcpClient]::new()
    try {
        $client.ConnectAsync($Address, 443).Wait(3000) | Out-Null
        $false
    } catch {
        $socketError = $_.Exception.GetBaseException() -as [Net.Sockets.SocketException]
        $null -ne $socketError -and $socketError.SocketErrorCode -eq [Net.Sockets.SocketError]::AccessDenied
    } finally { $client.Dispose() }
}

function Remove-HostsSection {
    $text = Get-Hosts
    $pattern = "(?ms)^$([regex]::Escape($BeginPrefix)).*?^$([regex]::Escape($EndMarker))\r?\n?"
    [IO.File]::WriteAllText($HostsPath, [regex]::Replace($text, $pattern, ''), [Text.UTF8Encoding]::new($false))
}

function Write-Diagnostics {
    Write-Host '==> Diagnostics'
    try {
        $snapshot = Get-Snapshot
        Write-Host "isEnforcing: $($snapshot.protection.isEnforcing)"
        Write-Host "issues: $($snapshot.protection.issues | ConvertTo-Json -Depth 8 -Compress)"
        Write-Host "blocks: $($snapshot.blocks | ConvertTo-Json -Depth 8 -Compress)"
    } catch { Write-Host "list failed: $_" }
    & sc.exe queryex $ServiceName
    & sc.exe qc $ServiceName
    Write-Host '--- hosts'
    Get-Content -LiteralPath $HostsPath -ErrorAction SilentlyContinue
    Write-Host '--- Hard Pause service log'
    # The "HardPause" source is not registered, so filter by name after reading.
    Get-WinEvent -LogName Application -MaxEvents 500 -ErrorAction SilentlyContinue |
        Where-Object ProviderName -EQ 'HardPause' |
        Sort-Object TimeCreated |
        Select-Object -First 40 TimeCreated, @{ Name = 'Text'; Expression = { $_.Properties.Value -join ' ' } } | Format-List
    Write-Host '--- Service Control Manager events'
    Get-WinEvent -FilterHashtable @{ LogName = 'System'; ProviderName = 'Service Control Manager'; StartTime = (Get-Date).AddMinutes(-20) } -ErrorAction SilentlyContinue |
        Where-Object { $_.Message -match 'Hard Pause' } |
        Select-Object -First 20 TimeCreated, Id, Message | Format-List
}

New-Item -ItemType Directory -Force -Path $Work | Out-Null
try {
    Step 'Check the machine'
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    Assert $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) 'runs elevated'
    $sid = $identity.User.Value
    Write-Host "    user $($identity.Name) $sid"
    Assert ($null -eq (Get-Service $ServiceName -ErrorAction SilentlyContinue)) 'no HardPause service exists yet'
    Assert (-not (Get-Hosts).Contains($BeginPrefix)) 'the hosts file has no Hard Pause section yet'

    Step 'Copy the binaries'
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    foreach ($name in 'hard-pause-service.exe', 'hard-pause.exe') {
        Copy-Item -LiteralPath (Join-Path $BinDir $name) -Destination $InstallDir -Force
        Assert ((Get-AuthenticodeSignature -LiteralPath (Join-Path $InstallDir $name)).Status -eq 'NotSigned') "$name is unsigned, so clients are checked by path only"
    }
    Copy-Item -LiteralPath $GuidanceFile -Destination (Join-Path $InstallDir 'AGENTS.md') -Force
    # Same hardening as the installer's post-install hook: Administrators own the folder,
    # and only SYSTEM and Administrators can change it.
    & icacls.exe $InstallDir /setowner '*S-1-5-32-544' /T /C /Q | Out-Null
    & icacls.exe $InstallDir /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-32-545:(OI)(CI)RX' /Q | Out-Null
    Assert ($LASTEXITCODE -eq 0) 'the install folder is limited to administrators'
    & icacls.exe (Join-Path $InstallDir '*') /reset /T /C /Q | Out-Null
    Assert ($LASTEXITCODE -eq 0) 'the installed files inherit the folder access'

    Step 'Install the service'
    $install = Invoke-Program $Service @('install', '--enroll-sid', $sid, '--client', $Cli)
    Write-Host $install.Out
    Assert ($install.Code -eq 0) "install exits 0 ($($install.Code): $($install.Err))"
    Assert ((Get-Service $ServiceName).Status -eq 'Running') 'the service runs'
    Wait-Until { (Invoke-Program $Cli @('list')).Code -eq 0 } 15 'the CLI reaches the service'
    Assert (@((Get-Snapshot).blocks).Count -eq 0) 'there are no blocks'

    Step 'Create and activate a plan'
    $request = @{
        draft = @{
            name             = $PlanName
            rules            = @{
                blockedDomains      = @($Domain, $Address)
                blockedAdultDomains = @()
                blockedURLPatterns  = @()
            }
            protectionMode   = 'softLock'
            breakDelay       = $Delay
            fullUnlockDelay  = $Delay
            breakDuration    = $Delay
        }
    }
    $requestFile = Join-Path $Work 'create.json'
    [IO.File]::WriteAllText($requestFile, ($request | ConvertTo-Json -Depth 8), [Text.UTF8Encoding]::new($false))
    $null = Invoke-Cli @('create', $requestFile)
    $plan = Get-Plan
    Assert ($null -ne $plan) 'the plan exists'
    Assert ((Get-Phase) -eq 'inactive') 'the new plan is inactive'
    $null = Invoke-Cli @('activate', $plan.id, [string]$plan.revision)
    Assert ((Get-Phase) -eq 'active') 'the plan is active'

    Step 'Check enforcement'
    Wait-Until { Test-HostsSection } 10 "the hosts file sends $Domain to 0.0.0.0 and ::"
    Wait-Until { Test-DomainSinks } 10 "$Domain resolves to 0.0.0.0"
    Assert ((Get-WfpFilterCount) -ge 1) 'a WFP filter of the Hard Pause provider exists'
    Assert (Test-AddressRefused) "WFP refuses connections to $Address"

    Step 'Check tamper resistance'
    Remove-HostsSection
    # The service waits about 1 s after a change before it repairs the file.
    Assert (-not (Test-HostsSection)) 'the hosts section was removed'
    Wait-Until { Test-HostsSection } 5 'the service restores the hosts section'
    $stop = Invoke-Program 'sc.exe' @('stop', $ServiceName)
    Assert ($stop.Code -eq 5) "an administrator cannot stop the service (sc.exe exit $($stop.Code))"
    $delete = Invoke-Program 'sc.exe' @('delete', $ServiceName)
    Assert ($delete.Code -eq 5) "an administrator cannot delete the service (sc.exe exit $($delete.Code))"
    Assert ((Get-Service $ServiceName).Status -eq 'Running') 'the service still runs'

    Step 'Check that uninstall is refused while the plan is active'
    $canUninstall = Invoke-Program $Cli @('can-uninstall')
    Assert ($canUninstall.Code -eq 3) "can-uninstall exits 3 ($($canUninstall.Code))"
    $uninstall = Invoke-Program $Service @('uninstall')
    Assert ($uninstall.Code -eq 3) "uninstall exits 3 ($($uninstall.Code): $($uninstall.Err.Trim().Split("`n")[-1]))"
    Assert ((Get-Service $ServiceName).Status -eq 'Running') 'the service still runs'
    Assert (Test-HostsSection) 'the hosts section is still in place'

    Step 'Request the end and wait for the full unlock'
    $null = Invoke-Cli @('end', $plan.id)
    $requested = [DateTime]::UtcNow
    Assert ((Get-Phase) -eq 'waitingForFullUnlock') 'the plan waits for the full unlock'
    Start-Sleep -Seconds 10
    Assert ((Get-Phase) -eq 'waitingForFullUnlock') 'the plan is still waiting after 10 s'
    Assert (Test-HostsSection) 'the hosts section stays while waiting'
    Assert ((Get-WfpFilterCount) -ge 1) 'the WFP filter stays while waiting'
    Wait-Until { (Get-Phase) -eq 'inactive' } ($Delay + 30) 'the plan becomes inactive'
    $waited = ([DateTime]::UtcNow - $requested).TotalSeconds
    Assert ($waited -ge ($Delay - 5)) "the full unlock took the delay ($([int]$waited) s)"
    Wait-Until { Test-NoHostsSection } 10 'the hosts section is removed'
    Wait-Until { (Get-WfpFilterCount) -eq 0 } 10 'the WFP filters are removed'
    Assert (-not (Test-AddressRefused)) "WFP no longer refuses $Address"

    Step 'Uninstall'
    $canUninstall = Invoke-Program $Cli @('can-uninstall')
    Assert ($canUninstall.Code -eq 0) "can-uninstall exits 0 ($($canUninstall.Code): $($canUninstall.Err.Trim().Split("`n")[-1]))"
    $uninstall = Invoke-Program $Service @('uninstall')
    Write-Host $uninstall.Out
    Assert ($uninstall.Code -eq 0) "uninstall exits 0 ($($uninstall.Code): $($uninstall.Err.Trim().Split("`n")[-1]))"
    Wait-Until { $null -eq (Get-Service $ServiceName -ErrorAction SilentlyContinue) } 30 'the service is gone'
    Assert (Test-NoHostsSection) 'the hosts file has no Hard Pause section'
    Wait-Until { -not (Test-Path -LiteralPath (Join-Path $env:ProgramData 'HardPause')) } 30 '%ProgramData%\HardPause is deleted'

    Write-Host 'End-to-end test passed.'
} catch {
    Write-Host $_
    Write-Diagnostics
    exit 1
} finally {
    Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue
}
