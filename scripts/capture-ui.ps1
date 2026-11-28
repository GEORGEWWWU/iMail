param(
    [string]$ExePath = "I:\A_Rust\iMail\dist\BluebirdMail\BluebirdMail.exe",
    [string]$OutDir = "I:\A_Rust\iMail\screenshots"
)

Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

public static class WinCapture {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool BringWindowToTop(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool PrintWindow(IntPtr hwnd, IntPtr hdcBlt, uint nFlags);

    [DllImport("dwmapi.dll")]
    public static extern int DwmGetWindowAttribute(IntPtr hwnd, int dwAttribute, out RECT pvAttribute, int cbAttribute);

    public static IntPtr FindMainVisibleWindow(uint pid) {
        IntPtr best = IntPtr.Zero;
        long bestArea = 0;
        EnumWindows((hWnd, lParam) => {
            uint wpid = 0;
            GetWindowThreadProcessId(hWnd, out wpid);
            if (wpid == pid && IsWindowVisible(hWnd)) {
                RECT r;
                if (GetWindowRect(hWnd, out r)) {
                    long area = (long)(r.Right - r.Left) * (long)(r.Bottom - r.Top);
                    if (area > bestArea && (r.Right - r.Left) >= 600 && (r.Bottom - r.Top) >= 400) {
                        bestArea = area;
                        best = hWnd;
                    }
                }
            }
            return true;
        }, IntPtr.Zero);
        return best;
    }
}
"@

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

function Capture-Scenario {
    param([string]$Name, [int]$W, [int]$H, [string]$Theme, [string]$View)
    $argsList = @("--width", "$W", "--height", "$H", "--theme", $Theme, "--view", $View, "--allow-multi")
    $p = Start-Process -FilePath $ExePath -ArgumentList $argsList -PassThru
    $hwnd = [IntPtr]::Zero
    for ($i = 0; $i -lt 40; $i++) {
        Start-Sleep -Milliseconds 200
        $hwnd = [WinCapture]::FindMainVisibleWindow([uint32]$p.Id)
        if ($hwnd -ne [IntPtr]::Zero) { break }
    }
    Start-Sleep -Milliseconds 1200
    $p.Refresh()
    $wsMB = [math]::Round($p.WorkingSet64 / 1MB, 2)
    $privMB = [math]::Round($p.PrivateMemorySize64 / 1MB, 2)

    if ($hwnd -ne [IntPtr]::Zero) {
        [WinCapture]::SetForegroundWindow($hwnd) | Out-Null
        [WinCapture]::BringWindowToTop($hwnd) | Out-Null
        Start-Sleep -Milliseconds 400
        $rect = New-Object WinCapture+RECT
        $dwmRes = [WinCapture]::DwmGetWindowAttribute($hwnd, 9, [ref]$rect, [System.Runtime.InteropServices.Marshal]::SizeOf($rect))
        if ($dwmRes -ne 0) {
            [WinCapture]::GetWindowRect($hwnd, [ref]$rect) | Out-Null
        }
        $rw = $rect.Right - $rect.Left
        $rh = $rect.Bottom - $rect.Top
        if ($rw -gt 500 -and $rh -gt 350) {
            $bmp = New-Object System.Drawing.Bitmap($rw, $rh)
            $g = [System.Drawing.Graphics]::FromImage($bmp)
            $hdc = $g.GetHdc()
            $ok = [WinCapture]::PrintWindow($hwnd, $hdc, 2)
            $g.ReleaseHdc($hdc)
            $outFile = Join-Path $OutDir "$Name.png"
            $bmp.Save($outFile, [System.Drawing.Imaging.ImageFormat]::Png)
            $g.Dispose()
            $bmp.Dispose()
            Write-Output "CAPTURED $Name (${rw}x${rh}) PrintWindow=$ok WorkingSet=${wsMB}MB Private=${privMB}MB -> $outFile"
        } else {
            Write-Warning "Invalid rect for ${Name}: ${rw}x${rh}"
        }
    } else {
        Write-Warning "No visible GPUI window found for ${Name} (WorkingSet=${wsMB}MB Private=${privMB}MB)"
    }

    if (-not $p.HasExited) {
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 250
    }
}

Capture-Scenario -Name "01-light-1280x820-inbox" -W 1280 -H 820 -Theme "light" -View "inbox"
Capture-Scenario -Name "02-dark-1280x820-inbox" -W 1280 -H 820 -Theme "dark" -View "inbox"
Capture-Scenario -Name "03-light-1024x768-settings" -W 1024 -H 768 -Theme "light" -View "settings"
Capture-Scenario -Name "04-light-900x620-add-account" -W 900 -H 620 -Theme "light" -View "add-account"
