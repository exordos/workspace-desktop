# Упаковывает клиент в MSI и проверяет AUMID ярлыка, значки и запуск установленного файла.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$Installer,
    [Parameter(Mandatory)][string]$Version,
    [switch]$Prerelease,
    [string]$WixBin = (Join-Path $env:WIX 'bin')
)

# Проверяет, какой AUMID Windows Installer запишет в ярлык меню «Пуск».
function Assert-MsiStartMenuAumid([string]$MsiPath) {
    $installerApi = New-Object -ComObject WindowsInstaller.Installer
    $database = $installerApi.GetType().InvokeMember('OpenDatabase', 'InvokeMethod', $null, $installerApi, @($MsiPath, 0))
    $query = @'
SELECT `PropVariantValue` FROM `MsiShortcutProperty`
WHERE `Shortcut_` = 'StartMenuShortcut' AND `PropertyKey` = 'System.AppUserModel.ID'
'@
    $view = $database.GetType().InvokeMember('OpenView', 'InvokeMethod', $null, $database, @($query))
    try {
        $null = $view.GetType().InvokeMember('Execute', 'InvokeMethod', $null, $view, $null)
        $record = $view.GetType().InvokeMember('Fetch', 'InvokeMethod', $null, $view, $null)
        if (!$record -or $record.GetType().InvokeMember('StringData', 'GetProperty', $null, $record, @(1)) -cne 'Exordos.WorkspaceDesktop') {
            throw 'The Windows installer must set System.AppUserModel.ID to Exordos.WorkspaceDesktop on StartMenuShortcut'
        }
        if ($view.GetType().InvokeMember('Fetch', 'InvokeMethod', $null, $view, $null)) {
            throw 'The Windows installer sets System.AppUserModel.ID on StartMenuShortcut more than once'
        }
    } finally {
        $null = $view.GetType().InvokeMember('Close', 'InvokeMethod', $null, $view, $null)
    }
}

# Проверяет, что список установленных приложений получит ожидаемый значок из MSI.
function Assert-MsiAppIcon([string]$MsiPath, [string]$IconPath, [string]$ScratchPath) {
    $installerApi = New-Object -ComObject WindowsInstaller.Installer
    $database = $installerApi.GetType().InvokeMember('OpenDatabase', 'InvokeMethod', $null, $installerApi, @($MsiPath, 0))
    $query = 'SELECT `Value` FROM `Property` WHERE `Property` = ''ARPPRODUCTICON'''
    $view = $database.GetType().InvokeMember('OpenView', 'InvokeMethod', $null, $database, @($query))
    try {
        $null = $view.GetType().InvokeMember('Execute', 'InvokeMethod', $null, $view, $null)
        $record = $view.GetType().InvokeMember('Fetch', 'InvokeMethod', $null, $view, $null)
        if (!$record -or $record.GetType().InvokeMember('StringData', 'GetProperty', $null, $record, @(1)) -ne 'WorkspaceDesktop.ico') {
            throw 'The Windows installer does not reference the expected product icon'
        }
        $null = $database.GetType().InvokeMember('Export', 'InvokeMethod', $null, $database, @('Icon', $ScratchPath, 'Icon.idt'))
        $msiIcon = Join-Path $ScratchPath 'Icon/WorkspaceDesktop.ico.ibd'
        if (!(Test-Path -LiteralPath $msiIcon -PathType Leaf) -or
            (Get-FileHash -LiteralPath $msiIcon).Hash -ne (Get-FileHash -LiteralPath $IconPath).Hash) {
            throw 'The Windows installer does not contain the expected product icon'
        }
    } finally {
        $null = $view.GetType().InvokeMember('Close', 'InvokeMethod', $null, $view, $null)
    }
}

# Читает группу значков из EXE без запуска приложения.
function Assert-ExecutableAppIcon([string]$ExePath) {
    if (!('WorkspaceDesktop.ExecutableResources' -as [type])) {
        Add-Type -Namespace WorkspaceDesktop -Name ExecutableResources -MemberDefinition @'
[DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
public static extern IntPtr LoadLibraryExW(string path, IntPtr reserved, uint flags);

[DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
public static extern IntPtr FindResourceW(IntPtr module, IntPtr name, IntPtr type);

[DllImport("kernel32.dll")]
public static extern bool FreeLibrary(IntPtr module);
'@
    }
    # LOAD_LIBRARY_AS_DATAFILE позволяет читать ресурсы без загрузки зависимых DLL.
    $module = [WorkspaceDesktop.ExecutableResources]::LoadLibraryExW($ExePath, [IntPtr]::Zero, 2)
    if ($module -eq [IntPtr]::Zero) {
        throw 'Could not read resources from the packaged Windows executable'
    }
    try {
        # Тип 14 обозначает группу изображений одного значка. Группа 1 светлая, группа 2 тёмная.
        foreach ($resourceId in 1, 2) {
            if ([WorkspaceDesktop.ExecutableResources]::FindResourceW($module, [IntPtr]$resourceId, [IntPtr]14) -eq [IntPtr]::Zero) {
                throw "The packaged Windows executable is missing application icon resource $resourceId"
            }
        }
    } finally {
        $null = [WorkspaceDesktop.ExecutableResources]::FreeLibrary($module)
    }
}

# На чистой Windows ONNX Runtime нужен redistributable Visual C++ рядом с EXE.
function Copy-OnnxRuntimeCrt([string]$Destination) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    $visualStudio = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (!$visualStudio) { throw 'Visual Studio with the x64 C++ redistributable was not found' }
    $redist = Join-Path $visualStudio 'VC/Redist/MSVC'
    $version = Get-ChildItem -LiteralPath $redist -Directory |
        Where-Object Name -Match '^\d+\.\d+\.\d+$' |
        Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
    if (!$version) { throw 'Visual C++ redistributable directory was not found' }
    $crt = Get-ChildItem -LiteralPath (Join-Path $version.FullName 'x64') -Directory -Filter 'Microsoft.VC*.CRT' |
        Select-Object -First 1
    if (!$crt) { throw 'Visual C++ x64 CRT directory was not found' }
    foreach ($dll in @('msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140.dll', 'vcruntime140_1.dll')) {
        Copy-Item -LiteralPath (Join-Path $crt.FullName $dll) -Destination $Destination
    }
}

$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
$installerPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Installer)
$manifest = Join-Path $PSScriptRoot '../packaging/windows/workspace-desktop.wxs'
$appIcon = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../crates/workspace-desktop/assets/branding/app-icon.ico')).Path
$emojiLicenses = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../crates/workspace-desktop/assets/emoji')).Path
$scratch = New-Item -ItemType Directory -Path (Join-Path (Split-Path -Parent $installerPath) "workspace-msi-$([guid]::NewGuid())")

try {
    $runtimePath = Join-Path $scratch.FullName 'onnxruntime'
    python (Join-Path $PSScriptRoot 'prepare-dictation-runtime.py') $runtimePath
    if ($LASTEXITCODE -ne 0) { throw 'ONNX Runtime preparation failed' }
    Copy-OnnxRuntimeCrt $runtimePath

    $object = Join-Path $scratch.FullName 'workspace-desktop.wixobj'
    $releaseChannel = if ($Prerelease) { 'yes' } else { 'no' }
    & (Join-Path $WixBin 'candle.exe') -nologo -arch x64 "-dExecutable=$executablePath" "-dVersion=$Version" `
        "-dPrerelease=$releaseChannel" "-dAppIcon=$appIcon" "-dEmojiLicenses=$emojiLicenses" "-dOnnxRuntime=$runtimePath" -out $object $manifest
    if ($LASTEXITCODE -ne 0) { throw 'WiX could not compile the Windows installer' }
    & (Join-Path $WixBin 'light.exe') -nologo -spdb -out $installerPath $object
    if ($LASTEXITCODE -ne 0) { throw 'WiX could not link the Windows installer' }
    Assert-MsiStartMenuAumid $installerPath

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
    foreach ($runtimeFile in Get-ChildItem -LiteralPath $runtimePath -File) {
        $installedFile = Join-Path $installedExe.DirectoryName $runtimeFile.Name
        if (!(Test-Path -LiteralPath $installedFile -PathType Leaf) -or
            (Get-FileHash -LiteralPath $installedFile).Hash -ne (Get-FileHash -LiteralPath $runtimeFile.FullName).Hash) {
            throw "The Windows installer does not contain the expected ONNX Runtime file $($runtimeFile.Name)"
        }
    }

    $runtimeLog = Join-Path $scratch.FullName 'onnxruntime.log'
    $process = Start-Process -FilePath $installedExe.FullName -ArgumentList '--check-dictation-runtime' `
        -RedirectStandardError $runtimeLog -Wait -PassThru
    if ($process.ExitCode -ne 0) {
        Get-Content -LiteralPath $runtimeLog
        throw 'ONNX Runtime could not load from the unpacked MSI'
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

    Assert-MsiAppIcon $installerPath $appIcon $scratch.FullName
    Assert-ExecutableAppIcon $installedExe.FullName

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
