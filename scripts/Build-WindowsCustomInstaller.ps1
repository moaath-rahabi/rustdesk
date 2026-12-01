[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string]$RunnerDirectory,
    [Parameter(Mandatory)] [string]$BuildRoot,
    [string]$MSBuild,
    [ValidateSet('v143', 'v145')] [string]$PlatformToolset = 'v143'
)

$ErrorActionPreference = 'Stop'
$source = Split-Path -Parent $PSScriptRoot
$runner = (Resolve-Path -LiteralPath $RunnerDirectory).Path
$BuildRoot = (Resolve-Path -LiteralPath $BuildRoot).Path
$nuget = Join-Path $BuildRoot 'packaging/nuget.exe'
$driverArchive = Join-Path $BuildRoot 'packaging/usbmmidd_v2.zip'

function Invoke-Checked {
    param([string]$Executable, [string[]]$Arguments)
    Write-Host "$Executable $($Arguments -join ' ')"
    & $Executable @Arguments | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "$Executable exited with code $LASTEXITCODE" }
}

function Assert-Hash {
    param([string]$File, [string]$Sha256)
    if ((Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash -ine $Sha256) {
        throw "SHA-256 mismatch for $File"
    }
}

Assert-Hash $nuget '0790bb7a0c898e44b70f2b65e3070b4db8af23897e38b8653d72d268b6e8bb11'
Assert-Hash $driverArchive '629b51e9944762bae73948171c65d09a79595cf4c771a82ebc003fbba5b24f51'
$manifest = Get-Content -LiteralPath (Join-Path $runner 'SHA256SUMS.txt')
$files = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($line in $manifest) {
    if ($line -notmatch '^([0-9a-fA-F]{64}) \*([a-zA-Z0-9._/-]+)$') {
        throw "Invalid runner checksum entry $line"
    }
    $hash = $Matches[1]
    $relative = $Matches[2]
    if ($relative -match '^(?:/|privacy-appearance/)' -or
        ($relative.Split('/') | Where-Object { $_ -in '', '.', '..' }) -or
        !$files.Add($relative)) {
        throw "Invalid runner manifest path $relative"
    }
    Assert-Hash (Join-Path $runner $relative) $hash
}
foreach ($file in @('rustdesk.exe', 'librustdesk.dll', 'WindowInjection.dll', 'BUILD-INPUTS.txt')) {
    if (!$files.Contains($file)) { throw "The runner manifest is missing $file" }
}
if (!$MSBuild) {
    $programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    $vswhere = Join-Path $programFilesX86 'Microsoft Visual Studio/Installer/vswhere.exe'
    $MSBuild = & $vswhere -latest -products '*' -requires Microsoft.Component.MSBuild -find 'MSBuild\Current\Bin\amd64\MSBuild.exe' |
        Select-Object -First 1
}
if (!$MSBuild -or !(Test-Path -LiteralPath $MSBuild -PathType Leaf)) {
    throw 'Set -MSBuild to the x64 MSBuild executable.'
}

$run = Get-Date -Format 'yyyyMMdd-HHmmss-fff'
$family = Join-Path $BuildRoot 'artifacts/custom-edition-1.5.3'
$output = Join-Path $family "Installer-$run"
$stage = Join-Path $BuildRoot "custom-msi-$run"
$payload = Join-Path $stage 'rustdesk'
New-Item -ItemType Directory -Path $output, $stage, $payload | Out-Null
Invoke-Checked 'git' @('-C', $source, 'archive', '--format=zip', "--output=$stage.zip",
    '95cca3f661f635b3cc85c04935fe8d96d8f432ef', 'res/msi', 'res/icon.ico')
Expand-Archive -LiteralPath "$stage.zip" -DestinationPath $stage
foreach ($relative in $files) {
    if ($relative -eq 'BUILD-INPUTS.txt') { continue }
    $destination = Join-Path $payload $relative
    [IO.Directory]::CreateDirectory((Split-Path -Parent $destination)) | Out-Null
    Copy-Item -LiteralPath (Join-Path $runner $relative) -Destination $destination
}

$driverStage = Join-Path $stage 'driver-source'
Expand-Archive -LiteralPath $driverArchive -DestinationPath $driverStage
$driverSource = Join-Path $driverStage 'usbmmidd_v2'
$driverTarget = Join-Path $payload 'usbmmidd_v2'
New-Item -ItemType Directory -Path $driverTarget,(Join-Path $driverTarget 'x64') | Out-Null
foreach ($file in @('idd_instructions.txt', 'License.txt', 'usbmmidd.cat', 'usbmmIdd.inf', 'x64/usbmmIdd.dll')) {
    Copy-Item -LiteralPath (Join-Path $driverSource $file) -Destination (Join-Path $driverTarget $file)
}

Push-Location -LiteralPath (Join-Path $stage 'res/msi')
try {
    Invoke-Checked 'python' @('preprocess.py', '--arp', '-d', '../../rustdesk')
    Invoke-Checked $nuget @('restore', 'msi.sln', '-NonInteractive')
    Invoke-Checked $MSBuild @('msi.sln', '-p:Configuration=Release', '-p:Platform=x64',
        '-p:TargetVersion=Windows10', "-p:PlatformToolset=$PlatformToolset")
    $built = @(Get-ChildItem -Path 'Package/bin/*/Release/en-us/Package.msi' -File)
    if ($built.Count -ne 1) { throw 'Expected a single x64 MSI output' }
    $name = 'rustdesk-custom-1.5.3-x86_64.msi'
    $package = Join-Path $output $name
    Copy-Item -LiteralPath $built[0].FullName -Destination $package
    $hash = (Get-FileHash -LiteralPath $package -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash *$name" | Set-Content -LiteralPath (Join-Path $output 'SHA256SUMS.txt') -Encoding ascii
    Copy-Item -LiteralPath (Join-Path $runner 'BUILD-INPUTS.txt') -Destination $output
    Write-Host "Installer $package"
}
finally {
    Pop-Location
}
