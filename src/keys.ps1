# Types into the game. It brings the game to the front itself, and waits whenever another window is in
# front, so nothing ends up in the wrong place.
# Steps are split by |, such as: key:192|wait:700|click:235,528|type:observe
# middle:0,-93 clicks that far from the middle of the window, where the game centres its menus and
# dialogs, and snap:C:/folder/file.png saves a picture of the window even when it is covered.
param([int]$GameId, [string]$Steps, [string]$Go = '', [int]$Patience = 120)

Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Keys {
	[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
	[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
	[DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr window, ref Spot spot);
	[DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr window, ref Box box);
	[DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr target, uint flags);
	[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
	[DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint action, UIntPtr extra);
	[DllImport("user32.dll")] public static extern short VkKeyScan(char letter);
	[DllImport("user32.dll")] public static extern uint MapVirtualKey(uint key, uint type);
	[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, IntPtr process);
	[DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
	[DllImport("user32.dll")] public static extern bool AttachThreadInput(uint from, uint to, bool attach);
	[DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr window);
	[DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr window, int how);
	[DllImport("user32.dll")] public static extern bool IsIconic(IntPtr window);
	[DllImport("user32.dll")] public static extern int GetSystemMetrics(int which);
	[DllImport("user32.dll", SetLastError = true)] public static extern uint SendInput(uint count, Input[] inputs, int size);
	public struct Spot { public int X, Y; }
	public struct Box { public int Left, Top, Right, Bottom; }
	[StructLayout(LayoutKind.Sequential)] public struct Mouse { public int X, Y; public uint Data, Flags, Time; public IntPtr Extra; }
	[StructLayout(LayoutKind.Sequential)] public struct Input { public uint Kind; public Mouse M; }

	// Windows only lets the window in front hand the front to another. Joining its input queue for a
	// moment counts as being it, so the game can be brought forward without anyone clicking on it.
	public static void Focus(IntPtr window) {
		if (IsIconic(window)) { ShowWindow(window, 9); }
		IntPtr front = GetForegroundWindow();
		uint theirs = GetWindowThreadProcessId(front, IntPtr.Zero);
		uint ours = GetCurrentThreadId();
		bool joined = theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, true);
		BringWindowToTop(window);
		SetForegroundWindow(window);
		if (joined) { AttachThreadInput(ours, theirs, false); }
	}

	// The move and both button presses go in as one batch, so moving the real mouse can't land
	// between them and send the click somewhere else.
	public static uint Click(int x, int y) {
		int left = GetSystemMetrics(76), top = GetSystemMetrics(77);
		int width = GetSystemMetrics(78), height = GetSystemMetrics(79);
		int nx = (int)(((long)(x - left) * 65535) / Math.Max(width - 1, 1));
		int ny = (int)(((long)(y - top) * 65535) / Math.Max(height - 1, 1));
		Input[] batch = new Input[3];
		batch[0].M = new Mouse { X = nx, Y = ny, Flags = 0x0001 | 0x8000 | 0x4000 };
		batch[1].M = new Mouse { X = nx, Y = ny, Flags = 0x0002 | 0x8000 | 0x4000 };
		batch[2].M = new Mouse { X = nx, Y = ny, Flags = 0x0004 | 0x8000 | 0x4000 };
		return SendInput(3, batch, Marshal.SizeOf(typeof(Input)));
	}
}
"@
[Keys]::SetProcessDPIAware() | Out-Null
$none = [UIntPtr]::Zero

function Get-GameWindow {
	$game = Get-Process -Id $GameId -ErrorAction SilentlyContinue
	if (-not $game) { exit 2 }
	$game.MainWindowHandle
}

# Brings the game forward, trying again every second, since a window someone is using can take the front back.
function Wait-ForGame {
	$window = Get-GameWindow
	$started = Get-Date
	$tried = [DateTime]::MinValue
	$waited = $false
	while ($window -eq [IntPtr]::Zero -or [Keys]::GetForegroundWindow() -ne $window) {
		if (((Get-Date) - $started).TotalSeconds -gt $Patience) { exit 1 }
		if ($window -ne [IntPtr]::Zero -and ((Get-Date) - $tried).TotalMilliseconds -gt 1000) {
			[Keys]::Focus($window)
			$tried = Get-Date
		}
		$waited = $true
		Start-Sleep -Milliseconds 100
		$window = Get-GameWindow
	}
	if ($waited) { Start-Sleep -Milliseconds 300 }
	$window
}

# The game only reads the scan code, so the key alone isn't enough.
function Send-Key([byte]$Key) {
	$scan = [byte][Keys]::MapVirtualKey($Key, 0)
	[Keys]::keybd_event($Key, $scan, 0, $none)
	Start-Sleep -Milliseconds 20
	[Keys]::keybd_event($Key, $scan, 2, $none)
	Start-Sleep -Milliseconds 20
}

# VkKeyScan puts the key in the low byte and the shift state in the high one, so _ needs shift held.
function Send-Letter([char]$Letter) {
	$code = [Keys]::VkKeyScan($Letter)
	$shift = ($code -shr 8) -band 1
	if ($shift) { [Keys]::keybd_event(0x10, [byte][Keys]::MapVirtualKey(0x10, 0), 0, $none) }
	Send-Key ($code -band 255)
	if ($shift) { [Keys]::keybd_event(0x10, [byte][Keys]::MapVirtualKey(0x10, 0), 2, $none) }
}

# Started while the game loads; waits here until told to type, or to stop.
if ($Go) {
	while (-not (Test-Path $Go)) {
		Get-GameWindow | Out-Null
		Start-Sleep -Milliseconds 100
	}
	if ((Get-Content $Go) -eq 'stop') { exit 1 }
}

foreach ($step in $Steps -split '\|') {
	$window = Wait-ForGame
	$action, $value = $step -split ':', 2
	switch ($action) {
		'key' { Send-Key ([int]$value) }
		# checked before every letter, so a window that takes the front mid-word gets none of it.
		'type' { foreach ($letter in $value.ToCharArray()) { Wait-ForGame | Out-Null; Send-Letter $letter; Start-Sleep -Milliseconds 40 } }
		'wait' { Start-Sleep -Milliseconds ([int]$value) }
		'click' {
			$corner = New-Object Keys+Spot
			[Keys]::ClientToScreen($window, [ref]$corner) | Out-Null
			$x, $y = $value -split ','
			if ([Keys]::Click($corner.X + [int]$x, $corner.Y + [int]$y) -ne 3) { exit 3 }
		}
		'middle' {
			$corner = New-Object Keys+Spot
			[Keys]::ClientToScreen($window, [ref]$corner) | Out-Null
			$box = New-Object Keys+Box
			[Keys]::GetClientRect($window, [ref]$box) | Out-Null
			$x, $y = $value -split ','
			if ([Keys]::Click($corner.X + [int]($box.Right / 2) + [int]$x, $corner.Y + [int]($box.Bottom / 2) + [int]$y) -ne 3) { exit 3 }
		}
		# PrintWindow asks the game to draw itself, so the picture is the game even when another
		# window covers it. 3 is full content, which DirectX windows need, of the inside only.
		'snap' {
			Add-Type -AssemblyName System.Drawing
			$box = New-Object Keys+Box
			[Keys]::GetClientRect($window, [ref]$box) | Out-Null
			$picture = New-Object System.Drawing.Bitmap ([Math]::Max($box.Right, 1)), ([Math]::Max($box.Bottom, 1))
			$canvas = [System.Drawing.Graphics]::FromImage($picture)
			$target = $canvas.GetHdc()
			[Keys]::PrintWindow($window, $target, 3) | Out-Null
			$canvas.ReleaseHdc($target)
			$canvas.Dispose()
			$picture.Save($value, [System.Drawing.Imaging.ImageFormat]::Png)
			$picture.Dispose()
		}
	}
	Start-Sleep -Milliseconds 40
}
