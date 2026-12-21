<#
.SYNOPSIS
Writes the Tauri updater manifest (latest.json) for a signed Windows installer.

.DESCRIPTION
Checks that the minisign signature names the installer file and was made with the
key whose public half is PublicKey (same key ID), then writes the manifest. The
service reads the version from the signed file name, so the name must stay
HardPause_<version>_x64-setup.exe.
#>
param(
    [Parameter(Mandatory)] [string] $Installer,
    [Parameter(Mandatory)] [string] $PublicKey,
    [Parameter(Mandatory)] [string] $Tag,
    [Parameter(Mandatory)] [string] $Repository,
    [Parameter(Mandatory)] [string] $Output
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-Lines([string] $Base64) {
    [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Base64.Trim())) -split "`r?`n"
}

# Bytes 2 to 9 of a minisign key or signature line are the key ID.
function Get-KeyId([string] $Line) {
    $bytes = [Convert]::FromBase64String($Line.Trim())
    [BitConverter]::ToString($bytes, 2, 8)
}

$version = $Tag -replace '^v', ''
$name = Split-Path -Leaf $Installer
if ($name -ne "HardPause_${version}_x64-setup.exe") { throw "Unexpected installer name: $name" }

$signature = (Get-Content -Raw -LiteralPath "$Installer.sig").Trim()
$signatureLines = Get-Lines $signature
if ($signatureLines.Count -lt 4 -or -not $signatureLines[0].StartsWith('untrusted comment:')) {
    throw 'The update signature is not a minisign signature.'
}
$trusted = $signatureLines[2]
if (-not ($trusted.StartsWith('trusted comment:') -and ($trusted -split "`t") -contains "file:$name")) {
    throw "The update signature does not name $name."
}

$keyLine = $PublicKey.Trim()
if (-not $keyLine.StartsWith('RW')) { $keyLine = (Get-Lines $PublicKey)[1] }
if ((Get-KeyId $keyLine) -ne (Get-KeyId $signatureLines[1])) {
    throw 'The update was signed with a key other than HARD_PAUSE_UPDATE_PUBKEY.'
}

$manifest = [ordered]@{
    version   = $version
    notes     = "Hard Pause $version"
    pub_date  = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
    platforms = [ordered]@{
        'windows-x86_64' = [ordered]@{
            signature = $signature
            url       = "https://github.com/$Repository/releases/download/$Tag/$name"
        }
    }
}
[IO.File]::WriteAllText($Output, ($manifest | ConvertTo-Json -Depth 5), [Text.UTF8Encoding]::new($false))
Write-Host "Wrote $Output for $name"
