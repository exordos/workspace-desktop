# Проверяет встроенные кнопки главного окна на экране входа в Windows (OS-001).
# Запуск: pwsh -File tests/windows-window-controls.ps1 -Executable target/debug/workspace-desktop.exe
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$Executable
)

$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'Для проверки нужно окно Windows в интерактивном сеансе.'
}
$executablePath = (Resolve-Path -LiteralPath $Executable).ProviderPath

if (-not ('WindowControlsSmoke' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class WindowControlsSmoke
{
    [StructLayout(LayoutKind.Sequential)]
    public struct Point { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    public struct Rect
    {
        public int Left, Top, Right, Bottom;

        public override string ToString()
        {
            return String.Format("({0}, {1})–({2}, {3})", Left, Top, Right, Bottom);
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MonitorInfo
    {
        public uint Size;
        public Rect Monitor, Work;
        public uint Flags;
    }

    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr window);
    [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr window, int command);
    [DllImport("user32.dll", SetLastError = true)] private static extern bool GetClientRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll", SetLastError = true)] private static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32.dll")] private static extern IntPtr MonitorFromWindow(IntPtr window, uint flags);
    [DllImport("user32.dll", EntryPoint = "GetMonitorInfoW", SetLastError = true)]
    private static extern bool GetMonitorInfo(IntPtr monitor, ref MonitorInfo info);
    [DllImport("dwmapi.dll")] private static extern int DwmGetWindowAttribute(IntPtr window, uint attribute, out Rect bounds, uint size);
    [DllImport("user32.dll", EntryPoint = "SendMessageTimeoutW", SetLastError = true)]
    private static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr wParam,
        IntPtr lParam, uint flags, uint timeout, out UIntPtr result);

    public static Rect ClientOnScreen(IntPtr window)
    {
        Rect client;
        Point origin = new Point();
        if (!GetClientRect(window, out client) || !ClientToScreen(window, ref origin))
            throw new Win32Exception();
        return new Rect { Left = origin.X, Top = origin.Y,
            Right = origin.X + client.Right, Bottom = origin.Y + client.Bottom };
    }

    public static Rect WorkArea(IntPtr window)
    {
        var info = new MonitorInfo { Size = (uint)Marshal.SizeOf(typeof(MonitorInfo)) };
        if (!GetMonitorInfo(MonitorFromWindow(window, 2), ref info))
            throw new Win32Exception();
        return info.Work;
    }

    public static Rect VisibleFrame(IntPtr window)
    {
        Rect bounds;
        // DWM указывает видимую рамку без невидимых границ изменения размера.
        int hr = DwmGetWindowAttribute(window, 9, out bounds, (uint)Marshal.SizeOf(typeof(Rect)));
        Marshal.ThrowExceptionForHR(hr);
        return bounds;
    }

    public static int Send(IntPtr window, uint message, uint hit, int x, int y)
    {
        UIntPtr result;
        int coords = (x & 0xFFFF) | ((y & 0xFFFF) << 16);
        if (SendMessageTimeout(window, message, new UIntPtr(hit), new IntPtr(coords),
                               3, 1000, out result) == IntPtr.Zero)
            throw new Win32Exception();
        return unchecked((int)result.ToUInt64());
    }
}
'@
}

function Wait-Until([string]$Step, [scriptblock]$Condition) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if (& $Condition) { return }
        Start-Sleep -Milliseconds 50
    } while ($timer.Elapsed.TotalSeconds -lt 10)
    throw "Ожидание не выполнено: $Step."
}

function Invoke-TitleBarGesture([string]$Name, [int]$Offset, [uint32]$HitCode, [uint32]$DownMessage) {
    [uint32]$owner = 0
    if ([WindowControlsSmoke]::GetWindowThreadProcessId($window, [ref]$owner) -eq 0 -or $owner -ne $client.Id) {
        throw 'Окно не принадлежит запущенному тестовому процессу.'
    }
    $clientBounds = [WindowControlsSmoke]::ClientOnScreen($window)
    $scale = [WindowControlsSmoke]::GetDpiForWindow($window) / 96.0
    # Отрицательный отступ отсчитывается от правого края панели.
    $x = [int]($Offset * $scale)
    if ($Offset -lt 0) { $x += $clientBounds.Right } else { $x += $clientBounds.Left }
    # Середина панели экрана входа высотой 36 логических пикселей.
    $y = $clientBounds.Top + [int](18 * $scale)

    # Наведение и нажатие идут в HWND тестового окна без перемещения указателя пользователя.
    Wait-Until "Windows распознаёт область «$Name»" {
        $null = [WindowControlsSmoke]::Send($window, 0x0200, 0, $x - $clientBounds.Left, $y - $clientBounds.Top)
        # WM_NCHITTEST возвращает системный код свободной области или нужной кнопки.
        [WindowControlsSmoke]::Send($window, 0x0084, 0, $x, $y) -eq $HitCode
    }
    $null = [WindowControlsSmoke]::Send($window, $DownMessage, $HitCode, $x, $y)
    $null = [WindowControlsSmoke]::Send($window, 0x00A2, $HitCode, $x, $y)
}

function Invoke-WindowButton([string]$Name, [int]$IndexFromRight, [uint32]$HitCode) {
    # Кнопки Windows имеют ширину 46 логических пикселей.
    Invoke-TitleBarGesture $Name (-46 * ($IndexFromRight + 0.5)) $HitCode 0x00A1
}

function Invoke-TitleBarDoubleClick {
    # WM_NCLBUTTONDBLCLK и HTCAPTION передают двойной клик по свободной части шапки.
    Invoke-TitleBarGesture 'свободная часть заголовка' 120 2 0x00A3
}

function Assert-MaximizedBounds {
    $content = [WindowControlsSmoke]::ClientOnScreen($window)
    $frame = [WindowControlsSmoke]::VisibleFrame($window)
    $workArea = [WindowControlsSmoke]::WorkArea($window)
    Write-Output "Развёрнутое окно: содержимое $content, видимая рамка $frame, рабочая область $workArea."
    foreach ($edge in 'Left', 'Top', 'Right', 'Bottom') {
        # Windows оставляет один физический пиксель для скрывающейся панели задач.
        if ([Math]::Abs($content.$edge - $workArea.$edge) -gt 1) {
            throw "Граница $edge содержимого не совпадает с рабочей областью монитора."
        }
    }
}

$tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd([IO.Path]::DirectorySeparatorChar)
$profile = [IO.Path]::Combine($tempRoot, "workspace-window-controls-$([Guid]::NewGuid().ToString('N'))")
$client = $null
$previousDpiContext = [WindowControlsSmoke]::SetThreadDpiAwarenessContext([IntPtr](-4))
try {
    if ($previousDpiContext -eq [IntPtr]::Zero) { throw 'Не удалось включить физические координаты монитора.' }
    $null = [IO.Directory]::CreateDirectory($profile)
    $start = [Diagnostics.ProcessStartInfo]::new($executablePath)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.EnvironmentVariables['WORKSPACE_AUTH_STATE_DIR'] = $profile
    $client = [Diagnostics.Process]::Start($start)
    Wait-Until 'открылось главное окно' {
        $client.Refresh()
        if ($client.HasExited) { throw "Приложение завершилось при запуске (код $($client.ExitCode))." }
        $client.MainWindowHandle -ne [IntPtr]::Zero
    }
    $window = $client.MainWindowHandle

    Invoke-WindowButton 'Развернуть' 1 9
    Wait-Until 'окно развернулось по нажатию кнопки' { [WindowControlsSmoke]::IsZoomed($window) }
    Assert-MaximizedBounds

    Invoke-WindowButton 'Восстановить' 1 9
    Wait-Until 'окно вернулось к обычному размеру по нажатию кнопки' { -not [WindowControlsSmoke]::IsZoomed($window) }

    Invoke-TitleBarDoubleClick
    Wait-Until 'окно развернулось по двойному клику на заголовке' { [WindowControlsSmoke]::IsZoomed($window) }
    Assert-MaximizedBounds

    Invoke-TitleBarDoubleClick
    Wait-Until 'окно вернулось к обычному размеру по двойному клику на заголовке' { -not [WindowControlsSmoke]::IsZoomed($window) }

    Invoke-WindowButton 'Свернуть' 2 8
    Wait-Until 'окно свернулось по нажатию кнопки' { [WindowControlsSmoke]::IsIconic($window) }
    $null = [WindowControlsSmoke]::ShowWindowAsync($window, 9)
    Wait-Until 'окно вернулось после сворачивания' { -not [WindowControlsSmoke]::IsIconic($window) }

    Invoke-WindowButton 'Закрыть' 0 20
    if (-not $client.WaitForExit(10000)) { throw 'Приложение не завершилось по кнопке закрытия.' }
    if ($client.ExitCode -ne 0) { throw "Не удалось штатно завершить приложение (код $($client.ExitCode))." }
    Write-Output 'Пройдены оконные кнопки, двойной клик по заголовку и проверка границ развёрнутого окна.'
} finally {
    if ($null -ne $client) {
        if (-not $client.HasExited) {
            $null = $client.CloseMainWindow()
            if (-not $client.WaitForExit(2000)) {
                $client.Kill()
                $null = $client.WaitForExit(2000)
            }
        }
        $client.Dispose()
    }
    if ($previousDpiContext -ne [IntPtr]::Zero) {
        $null = [WindowControlsSmoke]::SetThreadDpiAwarenessContext($previousDpiContext)
    }
    if ([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($profile)) -eq $tempRoot -and (Test-Path -LiteralPath $profile)) {
        Remove-Item -LiteralPath $profile -Recurse -Force
    }
}
