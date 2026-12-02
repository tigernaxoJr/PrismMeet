# Controlled test content for screen-share benchmarks, drawn with GDI+ from compiled C#.
#   -Mode static : full-screen dense text that never changes (only the timestamp bar repaints)
#   -Mode scroll : full-screen text scrolling up at 240 px/s (repainted every tick)
#   -Mode bar    : only the timestamp bar (put it on top of a full-screen video player)
# Every mode shows the timestamp bar at (BarX, BarY) relative to the window: 4 sentinel blocks
# (R,G,R,G) + 22 bits of (Unix ms mod 2^22), 14 px blocks, MSB first. The time comes from
# GetSystemTimePreciseAsFileTime, i.e. the same clock as JavaScript's Date.now() on this machine.
param(
  [ValidateSet('static', 'scroll', 'bar')][string]$Mode = 'static',
  [int]$X = -1920, [int]$Y = 0, [int]$W = 1920, [int]$H = 1080,
  [int]$Seconds = 600
)
$src = @"
using System;
using System.Drawing;
using System.Drawing.Text;
using System.Runtime.InteropServices;
using System.Windows.Forms;

public class ContentForm : Form {
  [DllImport("kernel32.dll")] static extern void GetSystemTimePreciseAsFileTime(out long ft);
  [DllImport("winmm.dll")] static extern uint timeBeginPeriod(uint p);
  const int B = 14, BITS = 22, PAD = 4;
  readonly string mode; Bitmap page; readonly DateTime start = DateTime.UtcNow; readonly Timer timer = new Timer();
  readonly int barX, barY;

  static long NowMs() { long ft; GetSystemTimePreciseAsFileTime(out ft); return (ft - 116444736000000000L) / 10000L; }

  public ContentForm(string mode, int x, int y, int w, int h, int seconds) {
    this.mode = mode;
    timeBeginPeriod(1);
    FormBorderStyle = FormBorderStyle.None; StartPosition = FormStartPosition.Manual; TopMost = true; ShowInTaskbar = false;
    DoubleBuffered = true; BackColor = Color.White;
    if (mode == "bar") { Location = new Point(x, y); ClientSize = new Size((4 + BITS) * B + 2 * PAD, B + 2 * PAD); barX = PAD; barY = PAD; }
    else { Location = new Point(x, y); ClientSize = new Size(w, h); barX = 40; barY = 40; page = RenderPage(w, mode == "scroll" ? h * 3 : h); }
    timer.Interval = 15;
    timer.Tick += (s, e) => {
      if ((DateTime.UtcNow - start).TotalSeconds > seconds) { Close(); return; }
      if (this.mode == "static") Invalidate(new Rectangle(barX - PAD, barY - PAD, (4 + BITS) * B + 2 * PAD, B + 2 * PAD));
      else Invalidate();
    };
    timer.Start();
  }

  static Bitmap RenderPage(int w, int h) {
    var bmp = new Bitmap(w, h);
    using (var g = Graphics.FromImage(bmp)) {
      g.Clear(Color.White); g.TextRenderingHint = TextRenderingHint.ClearTypeGridFit;
      var font = new Font("Consolas", 13f); var bold = new Font("Segoe UI", 18f, FontStyle.Bold);
      var rnd = new Random(42); int line = 0;
      for (int yy = 110; yy < h - 24; yy += 24, line++) {
        if (line % 20 == 0) { g.DrawString("Section " + (line / 20 + 1) + " - screen share benchmark text", bold, Brushes.DarkBlue, 40, yy); yy += 12; continue; }
        var sb = new System.Text.StringBuilder();
        sb.Append(string.Format("{0,5}  ", line));
        for (int k = 0; k < 18; k++) { int len = rnd.Next(2, 9); for (int c = 0; c < len; c++) sb.Append((char)('a' + rnd.Next(26))); sb.Append(k % 5 == 4 ? ", " : " "); }
        g.DrawString(sb.ToString(), font, line % 7 == 3 ? Brushes.DarkRed : Brushes.Black, 40, yy);
      }
    }
    return bmp;
  }

  protected override void OnPaint(PaintEventArgs e) {
    var g = e.Graphics;
    if (page != null) {
      int off = 0;
      if (mode == "scroll") { int span = page.Height - ClientSize.Height; off = (int)((DateTime.UtcNow - start).TotalMilliseconds * 0.24) % span; }
      g.DrawImage(page, new Rectangle(0, 0, ClientSize.Width, ClientSize.Height), new Rectangle(0, off, ClientSize.Width, ClientSize.Height), GraphicsUnit.Pixel);
    }
    long t = NowMs() % (1L << BITS);
    g.FillRectangle(Brushes.Gray, barX - PAD, barY - PAD, (4 + BITS) * B + 2 * PAD, B + 2 * PAD);
    Brush[] sent = { Brushes.Red, Brushes.Lime, Brushes.Red, Brushes.Lime };
    for (int i = 0; i < 4; i++) g.FillRectangle(sent[i], barX + i * B, barY, B, B);
    for (int b = 0; b < BITS; b++) g.FillRectangle(((t >> (BITS - 1 - b)) & 1) == 1 ? Brushes.White : Brushes.Black, barX + (4 + b) * B, barY, B, B);
  }
}
"@
Add-Type -TypeDefinition $src -ReferencedAssemblies System.Windows.Forms, System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()
[System.Windows.Forms.Application]::Run((New-Object ContentForm($Mode, $X, $Y, $W, $H, $Seconds)))
