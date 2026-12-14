# Fills the open-file dialog of one process with a path and presses Open (Win32 messages).
param([int]$ProcId, [string]$Path)
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @"
using System; using System.Runtime.InteropServices; using System.Text; using System.Collections.Generic;
public static class Dlg {
  delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumProc cb, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder sb, int n);
  [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr h);
  [DllImport("user32.dll")] static extern IntPtr GetParent(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr SendMessage(IntPtr h, uint msg, IntPtr w, string l);
  [DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr h, int id);
  static string Cls(IntPtr h) { var sb = new StringBuilder(128); GetClassName(h, sb, 128); return sb.ToString(); }
  public static string Fill(IntPtr dlg, string path) {
    IntPtr edit = IntPtr.Zero; var seen = new List<string>();
    EnumChildWindows(dlg, (h, l) => {
      string c = Cls(h);
      if (c == "Edit") {
        IntPtr p = GetParent(h);
        if (GetDlgCtrlID(p) == 1148 || GetDlgCtrlID(GetParent(p)) == 1148) { edit = h; return false; }
      }
      seen.Add(c + ":" + GetDlgCtrlID(h)); return true;
    }, IntPtr.Zero);
    if (edit == IntPtr.Zero) return "no edit; children " + string.Join(",", seen);
    SendMessage(edit, 0x000C, IntPtr.Zero, path);
    IntPtr ok = GetDlgItem(dlg, 1);
    SendMessage(dlg, 0x0111, (IntPtr)1, ok);
    return "ok";
  }
}
"@
$AE = [System.Windows.Automation.AutomationElement]
$TS = [System.Windows.Automation.TreeScope]
$cond = New-Object System.Windows.Automation.AndCondition(
  (New-Object System.Windows.Automation.PropertyCondition($AE::ProcessIdProperty, $ProcId)),
  (New-Object System.Windows.Automation.PropertyCondition($AE::ClassNameProperty, "#32770")))
$result = "no dialog"
for ($i = 0; $i -lt 40; $i++) {
  $w = $AE::RootElement.FindFirst($TS::Children, $cond)
  if ($w) {
    Start-Sleep -Milliseconds 400
    $result = [Dlg]::Fill([IntPtr]$w.Current.NativeWindowHandle, $Path)
    if ($result -eq "ok") { break }
  }
  Start-Sleep -Milliseconds 250
}
Write-Output $result
if ($result -ne "ok") { exit 1 }
