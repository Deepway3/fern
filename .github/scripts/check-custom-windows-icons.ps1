param([Parameter(Mandatory=$true)][string]$Exe)
$ErrorActionPreference = 'Stop'
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class FernIconCheck {
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    public static extern IntPtr LoadLibraryExW(string file, IntPtr reserved, uint flags);
    [DllImport("kernel32.dll")] public static extern bool FreeLibrary(IntPtr module);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    public static extern IntPtr LoadImageW(IntPtr instance, IntPtr resource, uint type, int cx, int cy, uint flags);
    [DllImport("user32.dll", SetLastError=true)]
    public static extern IntPtr CreateIconFromResourceEx(byte[] data, uint length, bool icon, uint version, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool DestroyIcon(IntPtr icon);
}
'@
$module=[FernIconCheck]::LoadLibraryExW((Resolve-Path $Exe).Path,[IntPtr]::Zero,2)
if ($module -eq [IntPtr]::Zero) { throw 'Cannot open executable resources' }
try {
    foreach ($size in @(16,20,24,32,40,48,64)) {
        $icon=[FernIconCheck]::LoadImageW($module,[IntPtr]1,1,$size,$size,0)
        if ($icon -eq [IntPtr]::Zero) { throw "Windows cannot load embedded resource 1 at ${size}px" }
        [void][FernIconCheck]::DestroyIcon($icon)
        Write-Host "Embedded window icon ${size}px OK"
    }
} finally { [void][FernIconCheck]::FreeLibrary($module) }
foreach ($theme in @('dark','light')) {
    $png=[IO.File]::ReadAllBytes((Resolve-Path "assets/icon/fern-custom-tray-$theme.png").Path)
    foreach ($size in @(16,32)) {
        $icon=[FernIconCheck]::CreateIconFromResourceEx($png,$png.Length,$true,0x00030000,$size,$size,0)
        if ($icon -eq [IntPtr]::Zero) { throw "Windows cannot load $theme tray icon at ${size}px" }
        [void][FernIconCheck]::DestroyIcon($icon)
        Write-Host "Tray $theme ${size}px OK"
    }
}
