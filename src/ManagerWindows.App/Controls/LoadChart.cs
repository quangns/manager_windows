using System.Globalization;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;

namespace ManagerWindows.App.Controls;

/// <summary>Một điểm trên biểu đồ tải; Tooltip hiện khi rê chuột.</summary>
public sealed record LoadPoint(DateTime AtUtc, double Cpu, double Ram, string Tooltip);

/// <summary>Khoảng máy gặp sự cố, tô nền trên biểu đồ.</summary>
public sealed record LoadBand(DateTime FromUtc, DateTime ToUtc);

/// <summary>Dữ liệu biểu đồ, gán một lần để chỉ vẽ lại một lần.</summary>
public sealed record LoadChartData(DateTime FromUtc, DateTime ToUtc, IReadOnlyList<LoadPoint> Points, IReadOnlyList<LoadBand> Bands);

/// <summary>
/// Biểu đồ đường % CPU và % RAM theo thời gian (cùng trục 0–100%). Rê chuột xem số liệu, bấm để chọn thời điểm.
/// Khoảng máy tắt/ngủ (không có số liệu) để trống, không nối liền.
/// </summary>
public sealed class LoadChart : FrameworkElement
{
    private const double AxisWidth = 40, AxisHeight = 20, TopPad = 6;

    public static readonly DependencyProperty DataProperty = Register(nameof(Data), typeof(LoadChartData));
    public static readonly DependencyProperty CpuBrushProperty = Register(nameof(CpuBrush), typeof(Brush));
    public static readonly DependencyProperty RamBrushProperty = Register(nameof(RamBrush), typeof(Brush));
    public static readonly DependencyProperty GridBrushProperty = Register(nameof(GridBrush), typeof(Brush));
    public static readonly DependencyProperty TextBrushProperty = Register(nameof(TextBrush), typeof(Brush));
    public static readonly DependencyProperty BandBrushProperty = Register(nameof(BandBrush), typeof(Brush));
    public static readonly DependencyProperty CursorBrushProperty = Register(nameof(CursorBrush), typeof(Brush));
    public static readonly DependencyProperty FontFamilyProperty = Register(nameof(FontFamily), typeof(FontFamily));
    public static readonly DependencyProperty SelectedAtProperty = DependencyProperty.Register(nameof(SelectedAt), typeof(DateTime?), typeof(LoadChart),
        new FrameworkPropertyMetadata(null, FrameworkPropertyMetadataOptions.AffectsRender | FrameworkPropertyMetadataOptions.BindsTwoWayByDefault));

    private static DependencyProperty Register(string name, Type type) => DependencyProperty.Register(name, type, typeof(LoadChart),
        new FrameworkPropertyMetadata(null, FrameworkPropertyMetadataOptions.AffectsRender));

    public LoadChartData? Data { get => (LoadChartData?)GetValue(DataProperty); set => SetValue(DataProperty, value); }
    public Brush? CpuBrush { get => (Brush?)GetValue(CpuBrushProperty); set => SetValue(CpuBrushProperty, value); }
    public Brush? RamBrush { get => (Brush?)GetValue(RamBrushProperty); set => SetValue(RamBrushProperty, value); }
    public Brush? GridBrush { get => (Brush?)GetValue(GridBrushProperty); set => SetValue(GridBrushProperty, value); }
    public Brush? TextBrush { get => (Brush?)GetValue(TextBrushProperty); set => SetValue(TextBrushProperty, value); }
    public Brush? BandBrush { get => (Brush?)GetValue(BandBrushProperty); set => SetValue(BandBrushProperty, value); }
    public Brush? CursorBrush { get => (Brush?)GetValue(CursorBrushProperty); set => SetValue(CursorBrushProperty, value); }
    public FontFamily? FontFamily { get => (FontFamily?)GetValue(FontFamilyProperty); set => SetValue(FontFamilyProperty, value); }
    /// <summary>Thời điểm (UTC) đang chọn; null = không chọn.</summary>
    public DateTime? SelectedAt { get => (DateTime?)GetValue(SelectedAtProperty); set => SetValue(SelectedAtProperty, value); }

    private readonly ToolTip _tip = new() { Placement = PlacementMode.Relative };
    private LoadPoint? _hover;

    public LoadChart()
    {
        Cursor = Cursors.Hand;
        _tip.PlacementTarget = this;
        IsVisibleChanged += (_, _) => { if (!IsVisible) ClearHover(); };
    }

    private double PlotWidth => Math.Max(1, ActualWidth - AxisWidth);
    private double PlotHeight => Math.Max(1, ActualHeight - AxisHeight - TopPad);

    private double X(LoadChartData d, DateTime t) =>
        AxisWidth + Math.Clamp((t - d.FromUtc) / (d.ToUtc - d.FromUtc), 0, 1) * PlotWidth;

    private double Y(double percent) => TopPad + (1 - Math.Clamp(percent, 0, 100) / 100) * PlotHeight;

    protected override void OnRender(DrawingContext dc)
    {
        // Nền trong suốt để cả vùng biểu đồ nhận chuột.
        dc.DrawRectangle(Brushes.Transparent, null, new Rect(0, 0, ActualWidth, ActualHeight));
        if (Data is not { } d || d.ToUtc <= d.FromUtc) return;

        foreach (var b in d.Bands)
        {
            double x0 = X(d, b.FromUtc), x1 = X(d, b.ToUtc);
            dc.DrawRectangle(BandBrush, null, new Rect(x0, TopPad, Math.Max(3, x1 - x0), PlotHeight));
        }

        var grid = Pen(GridBrush, 1);
        foreach (var p in new[] { 0, 50, 100 })
        {
            var y = Math.Round(Y(p)) + 0.5;
            dc.DrawLine(grid, new Point(AxisWidth, y), new Point(ActualWidth, y));
            var label = Text($"{p}%");
            dc.DrawText(label, new Point(AxisWidth - 6 - label.Width, y - label.Height / 2));
        }
        var span = d.ToUtc - d.FromUtc;
        for (var i = 0; i <= 4; i++)
        {
            var t = d.FromUtc + span * (i / 4.0);
            var label = Text(t.ToLocalTime().ToString(span > TimeSpan.FromHours(25) ? "dd/MM HH:mm" : "HH:mm", CultureInfo.InvariantCulture));
            var x = Math.Clamp(X(d, t) - label.Width / 2, AxisWidth, Math.Max(AxisWidth, ActualWidth - label.Width));
            dc.DrawText(label, new Point(x, ActualHeight - label.Height));
        }

        Line(dc, d, p => p.Ram, RamBrush);
        Line(dc, d, p => p.Cpu, CpuBrush);

        if (SelectedAt is { } at && at >= d.FromUtc && at <= d.ToUtc)
        {
            var x = X(d, at);
            dc.DrawLine(Pen(CursorBrush, 1.5), new Point(x, TopPad), new Point(x, TopPad + PlotHeight));
        }
        if (_hover is { } h)
        {
            var x = X(d, h.AtUtc);
            dc.DrawLine(Pen(TextBrush, 1), new Point(x, TopPad), new Point(x, TopPad + PlotHeight));
            dc.DrawEllipse(RamBrush, null, new Point(x, Y(h.Ram)), 4, 4);
            dc.DrawEllipse(CpuBrush, null, new Point(x, Y(h.Cpu)), 4, 4);
        }
    }

    private void Line(DrawingContext dc, LoadChartData d, Func<LoadPoint, double> value, Brush? brush)
    {
        if (d.Points.Count == 0) return;
        // Các điểm cách đều theo số ô; cách xa hơn hẳn là lúc máy tắt/ngủ → ngắt nét.
        var maxGap = TimeSpan.FromSeconds(Math.Max(180, (d.ToUtc - d.FromUtc).TotalSeconds / 100));
        var g = new StreamGeometry();
        using (var c = g.Open())
        {
            DateTime? prev = null;
            foreach (var p in d.Points)
            {
                var pt = new Point(X(d, p.AtUtc), Y(value(p)));
                if (prev == null || p.AtUtc - prev > maxGap)
                {
                    c.BeginFigure(pt, false, false);
                    c.LineTo(new Point(pt.X + 0.5, pt.Y), true, true); // điểm lẻ vẫn thấy được
                }
                else c.LineTo(pt, true, true);
                prev = p.AtUtc;
            }
        }
        g.Freeze();
        dc.DrawGeometry(null, Pen(brush, 2), g);
    }

    private static Pen Pen(Brush? brush, double width) =>
        new(brush, width) { LineJoin = PenLineJoin.Round, StartLineCap = PenLineCap.Round, EndLineCap = PenLineCap.Round };

    private FormattedText Text(string s) => new(s, CultureInfo.CurrentUICulture, FlowDirection.LeftToRight,
        new Typeface(FontFamily ?? new FontFamily("Segoe UI"), FontStyles.Normal, FontWeights.Normal, FontStretches.Normal), 11, TextBrush,
        VisualTreeHelper.GetDpi(this).PixelsPerDip);

    private LoadPoint? Nearest(double x)
    {
        if (Data is not { Points.Count: > 0 } d) return null;
        var t = d.FromUtc + (d.ToUtc - d.FromUtc) * Math.Clamp((x - AxisWidth) / PlotWidth, 0, 1);
        return d.Points.MinBy(p => Math.Abs((p.AtUtc - t).Ticks));
    }

    protected override void OnMouseMove(MouseEventArgs e)
    {
        base.OnMouseMove(e);
        var pos = e.GetPosition(this);
        var p = Nearest(pos.X);
        if (p == null) { ClearHover(); return; }
        if (!ReferenceEquals(p, _hover))
        {
            _hover = p;
            _tip.Content = p.Tooltip;
            InvalidateVisual();
        }
        _tip.HorizontalOffset = pos.X + 16;
        _tip.VerticalOffset = pos.Y + 16;
        _tip.IsOpen = true;
    }

    protected override void OnMouseLeave(MouseEventArgs e)
    {
        base.OnMouseLeave(e);
        ClearHover();
    }

    protected override void OnMouseLeftButtonUp(MouseButtonEventArgs e)
    {
        base.OnMouseLeftButtonUp(e);
        if (Nearest(e.GetPosition(this).X) is { } p) SetCurrentValue(SelectedAtProperty, (DateTime?)p.AtUtc);
    }

    private void ClearHover()
    {
        _tip.IsOpen = false;
        if (_hover == null) return;
        _hover = null;
        InvalidateVisual();
    }
}
