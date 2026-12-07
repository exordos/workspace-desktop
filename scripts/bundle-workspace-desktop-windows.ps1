# Упаковывает релизный клиент в MSI и проверяет бинарник из установочного пакета.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$Installer,
    [Parameter(Mandatory)][string]$Version,
    [switch]$Prerelease,
    [string]$WixBin = (Join-Path $env:WIX 'bin'),
    [string]$OpenBlasDll
)

$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
$installerPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Installer)
$manifest = Join-Path $PSScriptRoot '../packaging/windows/workspace-desktop.wxs'
$openBlasDefinitions = @()
if ($OpenBlasDll) {
    $openBlasDllPath = (Resolve-Path -LiteralPath $OpenBlasDll).Path
    $openBlasLicensePath = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../packaging/windows/OpenBLAS-LICENSE.txt')).Path
    $openBlasDefinitions = @("-dOpenBlasDll=$openBlasDllPath", "-dOpenBlasLicense=$openBlasLicensePath")
}
$emojiLicenses = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../crates/workspace-desktop/assets/emoji')).Path
$scratch = New-Item -ItemType Directory -Path (Join-Path (Split-Path -Parent $installerPath) "workspace-msi-$([guid]::NewGuid())")

try {
    $object = Join-Path $scratch.FullName 'workspace-desktop.wixobj'
    $releaseChannel = if ($Prerelease) { 'yes' } else { 'no' }
    & (Join-Path $WixBin 'candle.exe') -nologo -arch x64 "-dExecutable=$executablePath" "-dVersion=$Version" `
        "-dPrerelease=$releaseChannel" "-dEmojiLicenses=$emojiLicenses" @openBlasDefinitions -out $object $manifest
    if ($LASTEXITCODE -ne 0) { throw 'WiX could not compile the Windows installer' }
    & (Join-Path $WixBin 'light.exe') -nologo -spdb -out $installerPath $object
    if ($LASTEXITCODE -ne 0) { throw 'WiX could not link the Windows installer' }

    $expanded = Join-Path $scratch.FullName 'expanded'
    $log = Join-Path $scratch.FullName 'expand.log'
    $msi = Start-Process msiexec.exe -ArgumentList "/a `"$installerPath`" /qn TARGETDIR=`"$expanded`" /l*v `"$log`"" -Wait -PassThru
    if ($msi.ExitCode -ne 0) {
        Get-Content -LiteralPath $log -Tail 40 -ErrorAction Continue
        throw "Windows Installer could not extract the MSI (exit $($msi.ExitCode))"
    }

    $installedExe = Get-ChildItem -LiteralPath $expanded -File -Recurse -Filter 'workspace-desktop.exe'
    if (@($installedExe).Count -ne 1 -or
        (Get-FileHash -LiteralPath $installedExe.FullName).Hash -ne (Get-FileHash -LiteralPath $executablePath).Hash) {
        throw 'The Windows installer does not contain the expected executable'
    }
    if ($OpenBlasDll) {
        $openBlasFiles = @{
            'libopenblas.dll' = $openBlasDllPath
            'OpenBLAS-LICENSE.txt' = $openBlasLicensePath
        }
        foreach ($name in $openBlasFiles.Keys) {
            $installedFile = Join-Path $installedExe.DirectoryName $name
            if (!(Test-Path -LiteralPath $installedFile -PathType Leaf) -or
                (Get-FileHash -LiteralPath $installedFile).Hash -ne (Get-FileHash -LiteralPath $openBlasFiles[$name]).Hash) {
                throw "The Windows installer does not contain the expected OpenBLAS file $name"
            }
        }
    }
    $installedLicenses = Join-Path $installedExe.DirectoryName 'licenses/emoji'
    foreach ($license in Get-ChildItem -LiteralPath $emojiLicenses -File -Filter '*.txt') {
        $installedLicense = Join-Path $installedLicenses $license.Name
        if (!(Test-Path -LiteralPath $installedLicense -PathType Leaf) -or
            (Get-FileHash -LiteralPath $installedLicense).Hash -ne (Get-FileHash -LiteralPath $license.FullName).Hash) {
            throw "The Windows installer does not contain the expected emoji license $($license.Name)"
        }
    }

    $stream = [IO.File]::OpenRead($installedExe.FullName)
    try {
        $header = [IO.BinaryReader]::new($stream)
        $stream.Position = 0x3c
        $peOffset = $header.ReadUInt32()
        $stream.Position = $peOffset
        if ($header.ReadUInt32() -ne 0x4550 -or $header.ReadUInt16() -ne 0x8664) {
            throw 'Expected an x64 PE executable'
        }
        # Поле Subsystem находится на смещении 68 от начала опционального заголовка.
        $stream.Position = $peOffset + 24 + 68
        if ($header.ReadUInt16() -ne 2) {
            throw 'Expected a Windows GUI executable that starts without a console'
        }
    } finally {
        $stream.Dispose()
    }

    $helpFile = Join-Path $scratch.FullName 'help.txt'
    $process = Start-Process -FilePath $installedExe.FullName -ArgumentList '--help' `
        -RedirectStandardOutput $helpFile -Wait -PassThru
    if ($process.ExitCode -ne 0 -or (Get-Content -LiteralPath $helpFile -Raw) -notlike 'Usage: workspace-desktop *') {
        throw 'The packaged Windows executable failed the smoke test'
    }
} finally {
    $resolvedScratch = (Resolve-Path -LiteralPath $scratch.FullName).Path
    if ($resolvedScratch -eq $scratch.FullName -and $scratch.Name -match '^workspace-msi-[0-9a-f-]{36}$') {
        Remove-Item -LiteralPath $resolvedScratch -Recurse -Force
    }
}
