param(
    [Parameter(Mandatory = $true)][string]$Executable,
    [Parameter(Mandatory = $true)][string]$Name,
    [string]$Version = "0.1.0",
    [string]$OutputDirectory = "dist"
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $Executable -PathType Leaf)) {
    throw "Executable not found: $Executable"
}
if ([System.IO.Path]::GetExtension($Executable) -ne ".exe") {
    throw "The desktop package input must be a Windows .exe"
}
if ($Name -match '[\\/:*?"<>|]') {
    throw "Name cannot contain Windows filename characters"
}
if ([string]::IsNullOrWhiteSpace($Name) -or $Name.EndsWith(' ') -or $Name.EndsWith('.')) {
    throw "Name cannot be empty or end with a space or dot"
}
if ($Version -notmatch '^[A-Za-z0-9._-]+$') {
    throw "Version may contain only letters, digits, dot, underscore, or hyphen"
}

$resolvedExecutable = (Resolve-Path -LiteralPath $Executable).Path
$resolvedOutput = [System.IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Force -Path $resolvedOutput | Out-Null
$packageName = "$Name-$Version-windows-x86_64"
$stage = Join-Path ([System.IO.Path]::GetTempPath()) ("lumen-package-" + [guid]::NewGuid().ToString("N"))
$packageDirectory = Join-Path $stage $packageName
$temporaryArchive = $null

try {
    New-Item -ItemType Directory -Force -Path $packageDirectory | Out-Null
    Copy-Item -LiteralPath $resolvedExecutable -Destination (Join-Path $packageDirectory "$Name.exe")
    $readme = @"
$Name $Version

Run $Name.exe to start the application. This package contains the native
Windows executable and requires a supported x86-64 Windows installation.
"@
    $readme | Set-Content -LiteralPath (Join-Path $packageDirectory "README.txt") -Encoding UTF8

    $archive = Join-Path $resolvedOutput "$packageName.zip"
    if (Test-Path -LiteralPath $archive) {
        throw "Output already exists: $archive"
    }
    $temporaryArchive = Join-Path $resolvedOutput ("." + [guid]::NewGuid().ToString("N") + ".zip")
    Compress-Archive -Path (Join-Path $packageDirectory "*") -DestinationPath $temporaryArchive
    [System.IO.File]::Move($temporaryArchive, $archive)
    Write-Output "Created $archive"
}
finally {
    if ($temporaryArchive -and (Test-Path -LiteralPath $temporaryArchive)) {
        Remove-Item -LiteralPath $temporaryArchive -Force
    }
    if (Test-Path -LiteralPath $stage) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
