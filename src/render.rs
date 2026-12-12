use crate::config::SensorsConfig;
use crate::sensors::{PollFlags, SensorSnapshot};
use chrono::Local;
use fontdue::{Font, FontSettings, Metrics};
use std::collections::{HashMap, VecDeque};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder,
    Pixmap, Point, Rect, SpreadMode, Stroke, Transform,
};

pub const W: u32 = 480;
pub const H: u32 = 1920;

static FONT_REG_BYTES: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");
static FONT_BOLD_BYTES: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf");
static FONT_EBOLD_BYTES: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-ExtraBold.ttf");

// Palette (Obsidian + Teal, refined from MinimalDark88)
const C_BG: (u8, u8, u8) = (4, 6, 6);
const C_CARD_BG: (u8, u8, u8) = (7, 11, 11);
const C_HDR_BG: (u8, u8, u8) = (10, 17, 16);
const C_BORDER: (u8, u8, u8) = (52, 98, 91);
const C_DIVIDER: (u8, u8, u8) = (26, 48, 45);
const C_GRID: (u8, u8, u8) = (17, 30, 29);
const C_BAR_BG: (u8, u8, u8) = (15, 27, 26);

const C_ACCENT: (u8, u8, u8) = (46, 212, 176);
const C_ACCENT_BRIGHT: (u8, u8, u8) = (96, 240, 208);
const C_ACCENT_DIM: (u8, u8, u8) = (30, 140, 122);
const C_TXT: (u8, u8, u8) = (230, 238, 235);
const C_TXT_DIM: (u8, u8, u8) = (132, 150, 145);
const C_SUBTLE: (u8, u8, u8) = (92, 112, 107);
const C_AMBER: (u8, u8, u8) = (242, 178, 66);
const C_CORAL: (u8, u8, u8) = (240, 92, 86);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum FontKind {
    Reg,
    Bold,
    EBold,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Align {
    Left,
    Right,
}

struct CachedGlyph {
    metrics: Metrics,
    bitmap: Vec<u8>,
}

struct TextEngine {
    reg: Font,
    bold: Font,
    ebold: Font,
    cache: HashMap<(FontKind, u16, char), CachedGlyph>,
}

impl TextEngine {
    fn new() -> Self {
        let settings = FontSettings::default();
        Self {
            reg: Font::from_bytes(FONT_REG_BYTES, settings).expect("load Regular font"),
            bold: Font::from_bytes(FONT_BOLD_BYTES, settings).expect("load Bold font"),
            ebold: Font::from_bytes(FONT_EBOLD_BYTES, settings).expect("load ExtraBold font"),
            cache: HashMap::with_capacity(512),
        }
    }

    fn font(&self, kind: FontKind) -> &Font {
        match kind {
            FontKind::Reg => &self.reg,
            FontKind::Bold => &self.bold,
            FontKind::EBold => &self.ebold,
        }
    }

    fn glyph(&mut self, kind: FontKind, px: f32, ch: char) -> &CachedGlyph {
        let key = (kind, (px * 10.0) as u16, ch);
        if !self.cache.contains_key(&key) {
            let (metrics, bitmap) = self.font(kind).rasterize(ch, px);
            self.cache.insert(key, CachedGlyph { metrics, bitmap });
        }
        &self.cache[&key]
    }

    fn measure_width(&mut self, kind: FontKind, px: f32, text: &str) -> f32 {
        let mut w = 0.0f32;
        for ch in text.chars() {
            w += self.glyph(kind, px, ch).metrics.advance_width;
        }
        w
    }

    /// Draw text with top-left (`Align::Left`) or top-right (`Align::Right`) anchor at `(x, y_top)`.
    fn draw(
        &mut self,
        pixmap: &mut Pixmap,
        kind: FontKind,
        px: f32,
        x: f32,
        y_top: f32,
        align: Align,
        color: (u8, u8, u8),
        text: &str,
    ) {
        let ascent = self
            .font(kind)
            .horizontal_line_metrics(px)
            .map_or(px * 0.82, |m| m.ascent);
        let baseline = y_top + ascent;
        let mut pen_x = match align {
            Align::Left => x,
            Align::Right => x - self.measure_width(kind, px, text),
        };

        let pw = pixmap.width() as i32;
        let ph = pixmap.height() as i32;
        let data = pixmap.data_mut();
        let (cr, cg, cb) = (color.0 as u32, color.1 as u32, color.2 as u32);

        for ch in text.chars() {
            let g = self.glyph(kind, px, ch);
            let gx = (pen_x + g.metrics.xmin as f32).round() as i32;
            let gy = (baseline - g.metrics.ymin as f32 - g.metrics.height as f32).round() as i32;
            let gw = g.metrics.width as i32;
            let gh = g.metrics.height as i32;

            for row in 0..gh {
                let dy = gy + row;
                if dy < 0 || dy >= ph {
                    continue;
                }
                let src_row = (row * gw) as usize;
                let dst_row = (dy * pw) as usize;
                for col in 0..gw {
                    let dx = gx + col;
                    if dx < 0 || dx >= pw {
                        continue;
                    }
                    let a = g.bitmap[src_row + col as usize] as u32;
                    if a == 0 {
                        continue;
                    }
                    let idx = (dst_row + dx as usize) * 4;
                    if a == 255 {
                        data[idx] = cr as u8;
                        data[idx + 1] = cg as u8;
                        data[idx + 2] = cb as u8;
                        data[idx + 3] = 255;
                    } else {
                        let inv = 255 - a;
                        data[idx] = ((cr * a + data[idx] as u32 * inv + 127) / 255) as u8;
                        data[idx + 1] = ((cg * a + data[idx + 1] as u32 * inv + 127) / 255) as u8;
                        data[idx + 2] = ((cb * a + data[idx + 2] as u32 * inv + 127) / 255) as u8;
                        data[idx + 3] = 255;
                    }
                }
            }
            pen_x += g.metrics.advance_width;
        }
    }
}

/// Per-band animation dirty flags so 60 FPS easing only redraws the bars that moved.
#[derive(Debug, Default, Clone, Copy)]
pub struct AnimDirty {
    pub cpu_bar: bool,
    pub core_rows: [bool; 4],
    pub gpu_bars: bool,
    pub mem_bar: bool,
    pub disk_bar: bool,
}

impl AnimDirty {
    pub fn any(self) -> bool {
        self.cpu_bar
            || self.core_rows[0]
            || self.core_rows[1]
            || self.core_rows[2]
            || self.core_rows[3]
            || self.gpu_bars
            || self.mem_bar
            || self.disk_bar
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DirtyFlags {
    pub full: bool,
    pub clock: bool,
    pub poll: PollFlags,
    pub anim: AnimDirty,
}

impl DirtyFlags {
    pub fn all() -> Self {
        Self {
            full: true,
            clock: true,
            poll: PollFlags {
                fast: true,
                med: true,
                slow: true,
                history: true,
            },
            anim: AnimDirty {
                cpu_bar: true,
                core_rows: [true; 4],
                gpu_bars: true,
                mem_bar: true,
                disk_bar: true,
            },
        }
    }

    pub fn any(self) -> bool {
        self.full
            || self.clock
            || self.poll.fast
            || self.poll.med
            || self.poll.slow
            || self.poll.history
            || self.anim.any()
    }
}

/// Exponentially smoothed display state for silky-smooth animations between sensor polls.
pub struct AnimState {
    pub cpu_pct: f32,
    pub cpu_cores: [f32; 32],
    pub gpu_pct: f32,
    pub gpu_vram_pct: f32,
    pub mem_pct: f32,
    pub disk_pct: f32,
    initialized: bool,
}

impl AnimState {
    pub fn new() -> Self {
        Self {
            cpu_pct: 0.0,
            cpu_cores: [0.0; 32],
            gpu_pct: 0.0,
            gpu_vram_pct: 0.0,
            mem_pct: 0.0,
            disk_pct: 0.0,
            initialized: false,
        }
    }

    /// Advance easing and report exactly which bar bands moved visibly.
    pub fn step(&mut self, snap: &SensorSnapshot, dt: f32) -> AnimDirty {
        if !self.initialized {
            self.cpu_pct = snap.cpu_pct;
            self.cpu_cores = snap.cpu_cores;
            self.gpu_pct = snap.gpu_pct;
            self.gpu_vram_pct = snap.gpu_vram_pct;
            self.mem_pct = snap.mem_pct;
            self.disk_pct = snap.disk_pct;
            self.initialized = true;
            return AnimDirty {
                cpu_bar: true,
                core_rows: [true; 4],
                gpu_bars: true,
                mem_bar: true,
                disk_bar: true,
            };
        }
        let k = 1.0 - (-dt * 14.0).exp();
        let mut d = AnimDirty::default();
        d.cpu_bar = approach(&mut self.cpu_pct, snap.cpu_pct, k);
        d.gpu_bars |= approach(&mut self.gpu_pct, snap.gpu_pct, k);
        d.gpu_bars |= approach(&mut self.gpu_vram_pct, snap.gpu_vram_pct, k);
        d.mem_bar = approach(&mut self.mem_pct, snap.mem_pct, k);
        d.disk_bar = approach(&mut self.disk_pct, snap.disk_pct, k);
        let row_bases = [0usize, 16, 8, 24];
        for (r, &base) in row_bases.iter().enumerate() {
            for col in 0..8 {
                if approach(&mut self.cpu_cores[base + col], snap.cpu_cores[base + col], k) {
                    d.core_rows[r] = true;
                }
            }
        }
        d
    }
}

fn approach(cur: &mut f32, target: f32, k: f32) -> bool {
    let diff = target - *cur;
    if diff.abs() < 0.25 {
        if (*cur - target).abs() > 0.01 {
            *cur = target;
            return true;
        }
        return false;
    }
    *cur += diff * k;
    true
}

pub struct Renderer {
    text: TextEngine,
    static_bg: Pixmap,
    canvas: Pixmap,
    /// Per-scanline double-buffer dirty counter (2 = blit to both slots, 1 = blit to back, 0 = clean).
    dirty_rows: [u8; H as usize],
}

impl Renderer {
    pub fn new(sensors_cfg: &SensorsConfig) -> Self {
        let mut text = TextEngine::new();
        let static_bg = build_static_bg(&mut text, sensors_cfg);
        let mut canvas = Pixmap::new(W, H).expect("allocate canvas");
        canvas.data_mut().copy_from_slice(static_bg.data());
        Self {
            text,
            static_bg,
            canvas,
            dirty_rows: [2u8; H as usize],
        }
    }

    pub fn pixmap(&self) -> &Pixmap {
        &self.canvas
    }

    pub fn pixmap_and_dirty_mut(&mut self) -> (&Pixmap, &mut [u8]) {
        (&self.canvas, &mut self.dirty_rows)
    }

    #[inline]
    fn restore_band(&mut self, y0: usize, y1: usize) {
        let y0 = y0.min(H as usize);
        let y1 = y1.min(H as usize);
        let stride = (W as usize) * 4;
        let b0 = y0 * stride;
        let b1 = y1 * stride;
        self.canvas.data_mut()[b0..b1].copy_from_slice(&self.static_bg.data()[b0..b1]);
        self.dirty_rows[y0..y1].fill(2);
    }

    pub fn render(&mut self, anim: &AnimState, snap: &SensorSnapshot) {
        self.render_dirty(anim, snap, DirtyFlags::all());
    }

    pub fn render_dirty(&mut self, anim: &AnimState, snap: &SensorSnapshot, f: DirtyFlags) {
        if f.full {
            self.canvas.data_mut().copy_from_slice(self.static_bg.data());
            self.dirty_rows.fill(2);
        }

        // ── HEADER (clock: 1 Hz) ────────────────────────────────────────────
        if f.full || f.clock {
            if !f.full {
                self.restore_band(6, 74);
            }
            let now = Local::now();
            let time_str = now.format("%H:%M:%S").to_string();
            let date_str = now.format("%a, %-d %b").to_string();
            self.text
                .draw(&mut self.canvas, FontKind::EBold, 56.0, 24.0, 6.0, Align::Left, C_TXT, &time_str);
            self.text
                .draw(&mut self.canvas, FontKind::Reg, 21.0, 460.0, 27.0, Align::Right, C_TXT_DIM, &date_str);
        }

        // ── CPU text (fast/med poll) ────────────────────────────────────────
        if f.full || f.poll.fast || f.poll.med {
            if !f.full {
                self.restore_band(85, 238);
            }
            if let Some(w) = snap.cpu_power_w {
                let s = format!("{w:.0} W");
                self.text
                    .draw(&mut self.canvas, FontKind::Bold, 22.0, 460.0, 88.0, Align::Right, C_ACCENT_DIM, &s);
            }
            let cpu_pct_s = format!("{:.0}%", snap.cpu_pct.round());
            self.text
                .draw(&mut self.canvas, FontKind::EBold, 58.0, 20.0, 122.0, Align::Left, C_TXT, &cpu_pct_s);
            if let Some(t) = snap.cpu_temp {
                let s = format!("{t:.0}°C");
                self.text.draw(
                    &mut self.canvas,
                    FontKind::Bold,
                    44.0,
                    460.0,
                    128.0,
                    Align::Right,
                    thermal_color(t, 72.0, 88.0),
                    &s,
                );
            }
            let freq_s = format!("{:.2} GHz", snap.cpu_freq_ghz);
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 26.0, 20.0, 200.0, Align::Left, C_ACCENT, &freq_s);
            if let Some(rpm) = snap.cpu_fan_rpm {
                let s = format!("{rpm} RPM");
                self.text
                    .draw(&mut self.canvas, FontKind::Reg, 19.0, 460.0, 205.0, Align::Right, C_TXT_DIM, &s);
            }
        }

        // ── CPU total bar (animated up to 60 FPS) ───────────────────────────
        if f.full || f.anim.cpu_bar {
            if !f.full {
                self.restore_band(242, 266);
            }
            draw_bar(
                &mut self.canvas,
                20.0,
                244.0,
                440.0,
                20.0,
                6.0,
                anim.cpu_pct / 100.0,
                C_ACCENT_DIM,
                C_ACCENT_BRIGHT,
            );
        }

        // ── CPU 4x8 CCD core rows (per-row dirty, animated up to 60 FPS) ────
        const PC_X0: f32 = 20.0;
        const PC_W: f32 = 48.0;
        const PC_H: f32 = 25.0;
        const PC_DX: f32 = 56.0;
        let rows: [(usize, f32, usize, usize); 4] = [
            (0, 296.0, 294, 323),
            (16, 330.0, 328, 357),
            (8, 386.0, 384, 413),
            (24, 420.0, 418, 447),
        ];
        for (r, &(base, ry, by0, by1)) in rows.iter().enumerate() {
            if f.full || f.anim.core_rows[r] {
                if !f.full {
                    self.restore_band(by0, by1);
                }
                for col in 0..8 {
                    let load = anim.cpu_cores[base + col].clamp(0.0, 100.0) / 100.0;
                    let (c0, c1) = core_colors(load);
                    draw_bar(
                        &mut self.canvas,
                        PC_X0 + col as f32 * PC_DX,
                        ry,
                        PC_W,
                        PC_H,
                        4.0,
                        load,
                        c0,
                        c1,
                    );
                }
            }
        }

        // ── CPU sparkline (1 Hz history) ────────────────────────────────────
        if f.full || f.poll.history {
            if !f.full {
                self.restore_band(455, 633);
            }
            draw_sparkline(
                &mut self.canvas,
                20.0,
                462.0,
                440.0,
                162.0,
                &snap.hist_cpu,
                0.0,
                100.0,
                false,
                C_ACCENT,
            );
        }

        // ── GPU text (fast poll) ────────────────────────────────────────────
        if f.full || f.poll.fast {
            if !f.full {
                self.restore_band(651, 792);
            }
            if let Some(w) = snap.gpu_power_w {
                let s = format!("{w:.0} W");
                self.text
                    .draw(&mut self.canvas, FontKind::Bold, 22.0, 460.0, 654.0, Align::Right, C_ACCENT_DIM, &s);
            }
            let gpu_pct_s = format!("{:.0}%", snap.gpu_pct.round());
            self.text
                .draw(&mut self.canvas, FontKind::EBold, 58.0, 20.0, 688.0, Align::Left, C_TXT, &gpu_pct_s);
            if let Some(t) = snap.gpu_temp {
                let s = format!("{t:.0}°C");
                self.text.draw(
                    &mut self.canvas,
                    FontKind::Bold,
                    44.0,
                    460.0,
                    694.0,
                    Align::Right,
                    thermal_color(t, 72.0, 84.0),
                    &s,
                );
            }
            let vram_used_s = format!("{:.1} GB", snap.gpu_vram_used_gb);
            let vram_tot_s = format!("{:.1} GB", snap.gpu_vram_total_gb);
            self.text
                .draw(&mut self.canvas, FontKind::Reg, 21.0, 20.0, 760.0, Align::Left, C_TXT_DIM, &vram_used_s);
            self.text
                .draw(&mut self.canvas, FontKind::Reg, 21.0, 460.0, 760.0, Align::Right, C_TXT_DIM, &vram_tot_s);
        }

        // ── GPU bars (animated up to 60 FPS) ────────────────────────────────
        if f.full || f.anim.gpu_bars {
            if !f.full {
                self.restore_band(796, 842);
            }
            draw_bar(
                &mut self.canvas,
                20.0,
                798.0,
                440.0,
                20.0,
                6.0,
                anim.gpu_pct / 100.0,
                C_ACCENT_DIM,
                C_ACCENT_BRIGHT,
            );
            draw_bar(
                &mut self.canvas,
                20.0,
                826.0,
                440.0,
                13.0,
                4.0,
                anim.gpu_vram_pct / 100.0,
                (22, 92, 82),
                C_ACCENT_DIM,
            );
        }

        // ── GPU sparkline (1 Hz history) ────────────────────────────────────
        if f.full || f.poll.history {
            if !f.full {
                self.restore_band(861, 1001);
            }
            draw_sparkline(
                &mut self.canvas,
                20.0,
                868.0,
                440.0,
                124.0,
                &snap.hist_gpu,
                0.0,
                100.0,
                false,
                C_ACCENT,
            );
        }

        // ── MEM text (1 Hz med poll) ────────────────────────────────────────
        if f.full || f.poll.med {
            if !f.full {
                self.restore_band(1050, 1112);
            }
            let mem_used_s = format!("{:.1} GB", snap.mem_used_gb);
            let mem_tot_s = format!("{:.1} GB", snap.mem_total_gb);
            let mem_pct_s = format!("{:.0}%", snap.mem_pct.round());
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 31.0, 20.0, 1054.0, Align::Left, C_ACCENT, &mem_used_s);
            let used_w = self.text.measure_width(FontKind::Bold, 31.0, &mem_used_s);
            self.text.draw(
                &mut self.canvas,
                FontKind::Reg,
                13.0,
                20.0 + used_w + 8.0,
                1067.0,
                Align::Left,
                C_SUBTLE,
                "used",
            );
            self.text
                .draw(&mut self.canvas, FontKind::Reg, 17.0, 20.0, 1091.0, Align::Left, C_TXT_DIM, &mem_tot_s);
            let tot_w = self.text.measure_width(FontKind::Reg, 17.0, &mem_tot_s);
            self.text.draw(
                &mut self.canvas,
                FontKind::Reg,
                13.0,
                20.0 + tot_w + 8.0,
                1094.0,
                Align::Left,
                C_SUBTLE,
                "total",
            );
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 44.0, 460.0, 1054.0, Align::Right, C_TXT, &mem_pct_s);
        }

        // ── MEM bar (animated) ──────────────────────────────────────────────
        if f.full || f.anim.mem_bar {
            if !f.full {
                self.restore_band(1114, 1136);
            }
            draw_bar(
                &mut self.canvas,
                20.0,
                1116.0,
                440.0,
                18.0,
                5.0,
                anim.mem_pct / 100.0,
                C_ACCENT_DIM,
                C_ACCENT_BRIGHT,
            );
        }

        // ── MEM sparkline (1 Hz history) ────────────────────────────────────
        if f.full || f.poll.history {
            if !f.full {
                self.restore_band(1137, 1183);
            }
            draw_sparkline(
                &mut self.canvas,
                20.0,
                1140.0,
                440.0,
                38.0,
                &snap.hist_mem,
                0.0,
                100.0,
                false,
                C_ACCENT,
            );
        }

        // ── NET text (fast poll) + sparklines (1 Hz history) ────────────────
        if f.full || f.poll.fast {
            if !f.full {
                self.restore_band(1227, 1255);
                self.restore_band(1375, 1403);
            }
            let rx_s = format_rate_bps(snap.net_rx_bps);
            let tx_s = format_rate_bps(snap.net_tx_bps);
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 22.0, 460.0, 1230.0, Align::Right, C_ACCENT, &rx_s);
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 22.0, 460.0, 1378.0, Align::Right, C_ACCENT_DIM, &tx_s);
        }
        if f.full || f.poll.history {
            if !f.full {
                self.restore_band(1255, 1371);
                self.restore_band(1403, 1520);
            }
            let rx_ceil = draw_sparkline(
                &mut self.canvas,
                20.0,
                1258.0,
                440.0,
                106.0,
                &snap.hist_net_rx,
                0.0,
                312_500_000.0,
                true,
                C_ACCENT,
            );
            if rx_ceil > 0.0 {
                let lbl = format!("max {}", format_rate_bps(rx_ceil));
                self.text
                    .draw(&mut self.canvas, FontKind::Reg, 12.0, 456.0, 1260.0, Align::Right, C_SUBTLE, &lbl);
            }
            let tx_ceil = draw_sparkline(
                &mut self.canvas,
                20.0,
                1406.0,
                440.0,
                106.0,
                &snap.hist_net_tx,
                0.0,
                312_500_000.0,
                true,
                C_ACCENT_DIM,
            );
            if tx_ceil > 0.0 {
                let lbl = format!("max {}", format_rate_bps(tx_ceil));
                self.text
                    .draw(&mut self.canvas, FontKind::Reg, 12.0, 456.0, 1408.0, Align::Right, C_SUBTLE, &lbl);
            }
        }

        // ── DISK usage text (3 s slow poll) & bar ───────────────────────────
        if f.full || f.poll.slow {
            if !f.full {
                self.restore_band(1570, 1626);
            }
            let disk_pct_s = format!("{:.0}%", snap.disk_pct.round());
            let disk_used_s = format!("{:.0} GB", snap.disk_used_gb);
            let disk_tot_s = format!("{:.0} GB", snap.disk_total_gb);
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 28.0, 20.0, 1584.0, Align::Left, C_TXT_DIM, &disk_used_s);
            let du_w = self.text.measure_width(FontKind::Bold, 28.0, &disk_used_s);
            let of_s = format!("/ {disk_tot_s}");
            self.text.draw(
                &mut self.canvas,
                FontKind::Reg,
                17.0,
                20.0 + du_w + 8.0,
                1595.0,
                Align::Left,
                C_SUBTLE,
                &of_s,
            );
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 44.0, 460.0, 1574.0, Align::Right, C_TXT, &disk_pct_s);
        }
        if f.full || f.anim.disk_bar {
            if !f.full {
                self.restore_band(1630, 1654);
            }
            draw_bar(
                &mut self.canvas,
                20.0,
                1632.0,
                440.0,
                20.0,
                6.0,
                anim.disk_pct / 100.0,
                C_ACCENT_DIM,
                C_ACCENT_BRIGHT,
            );
        }

        // ── DISK I/O text (fast poll) + sparklines (1 Hz history) ───────────
        if f.full || f.poll.fast {
            if !f.full {
                self.restore_band(1665, 1693);
                self.restore_band(1787, 1815);
            }
            let dr_s = format!("{:.1}", snap.disk_read_mbs);
            let dw_s = format!("{:.1}", snap.disk_write_mbs);
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 22.0, 460.0, 1668.0, Align::Right, C_ACCENT, &dr_s);
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 22.0, 460.0, 1790.0, Align::Right, C_ACCENT_DIM, &dw_s);
        }
        if f.full || f.poll.history {
            if !f.full {
                self.restore_band(1693, 1785);
                self.restore_band(1815, 1908);
            }
            let dr_ceil = draw_sparkline(
                &mut self.canvas,
                20.0,
                1696.0,
                440.0,
                82.0,
                &snap.hist_disk_r,
                0.0,
                7000.0,
                true,
                C_ACCENT,
            );
            if dr_ceil > 0.0 {
                let lbl = format!("max {dr_ceil:.0} MB/s");
                self.text
                    .draw(&mut self.canvas, FontKind::Reg, 12.0, 456.0, 1698.0, Align::Right, C_SUBTLE, &lbl);
            }
            let dw_ceil = draw_sparkline(
                &mut self.canvas,
                20.0,
                1818.0,
                440.0,
                82.0,
                &snap.hist_disk_w,
                0.0,
                7000.0,
                true,
                C_ACCENT_DIM,
            );
            if dw_ceil > 0.0 {
                let lbl = format!("max {dw_ceil:.0} MB/s");
                self.text
                    .draw(&mut self.canvas, FontKind::Reg, 12.0, 456.0, 1820.0, Align::Right, C_SUBTLE, &lbl);
            }
        }
    }
}

fn build_static_bg(text: &mut TextEngine, cfg: &SensorsConfig) -> Pixmap {
    let mut pm = Pixmap::new(W, H).expect("allocate static_bg");
    pm.fill(rgb(C_BG, 255));

    let cards: [(f32, f32, Option<&str>, Option<&str>); 6] = [
        (2.0, 78.0, None, None),
        (82.0, 644.0, Some("CPU"), Some(cfg.cpu_label.as_str())),
        (648.0, 1012.0, Some("GPU"), Some(cfg.gpu_label.as_str())),
        (1016.0, 1186.0, Some("MEM"), None),
        (1190.0, 1534.0, Some("NET"), Some(cfg.eth_interface.as_str())),
        (1538.0, 1918.0, Some("DISK"), Some(cfg.disk_mount.as_str())),
    ];

    let margin = 8.0f32;
    let cw = W as f32 - 2.0 * margin;
    let radius = 16.0f32;
    let hdr_h = 36.0f32;

    for (yt, yb, label, sub) in cards {
        let ch = yb - yt;
        // Card fill
        if let Some(p) = rounded_rect_path(margin, yt, cw, ch, radius) {
            let mut paint = Paint::default();
            paint.set_color(rgb(C_CARD_BG, 255));
            paint.anti_alias = true;
            pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
        }
        // Subtle header band tint + divider
        if let Some(lbl) = label {
            if let Some(p) = top_rounded_rect_path(margin + 1.0, yt + 1.0, cw - 2.0, hdr_h - 1.0, radius - 1.0) {
                let mut paint = Paint::default();
                paint.set_color(rgb(C_HDR_BG, 255));
                paint.anti_alias = true;
                pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
            }
            fill_rect(&mut pm, margin + 1.0, yt + hdr_h, cw - 2.0, 1.0, rgb(C_DIVIDER, 255));
            text.draw(&mut pm, FontKind::EBold, 24.0, 20.0, yt + 5.0, Align::Left, C_ACCENT, lbl);
            if let Some(sub_s) = sub {
                if !sub_s.is_empty() {
                    let lbl_w = text.measure_width(FontKind::EBold, 24.0, lbl);
                    text.draw(&mut pm, FontKind::Reg, 13.0, 20.0 + lbl_w + 14.0, yt + 12.0, Align::Left, C_SUBTLE, sub_s);
                }
            }
        }
        // Crisp rounded border
        if let Some(p) = rounded_rect_path(margin + 0.75, yt + 0.75, cw - 1.5, ch - 1.5, radius) {
            let mut paint = Paint::default();
            paint.set_color(rgb(C_BORDER, 255));
            paint.anti_alias = true;
            let stroke = Stroke {
                width: 1.5,
                ..Stroke::default()
            };
            pm.stroke_path(&p, &paint, &stroke, Transform::identity(), None);
        }
    }

    // Header rounded accent pill tucked cleanly inside radius=16 corners
    if let Some(p) = rounded_rect_path(12.0, 15.0, 4.0, 50.0, 2.0) {
        let mut paint = Paint::default();
        paint.set_color(rgb(C_ACCENT, 255));
        paint.anti_alias = true;
        pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
    }

    // Static section sub-labels
    text.draw(&mut pm, FontKind::Bold, 14.0, 20.0, 276.0, Align::Left, C_ACCENT, "CCD0");
    text.draw(&mut pm, FontKind::Bold, 14.0, 20.0, 366.0, Align::Left, C_ACCENT_DIM, "CCD1");
    text.draw(&mut pm, FontKind::Reg, 13.0, 20.0, 850.0, Align::Left, C_SUBTLE, "GPU UTIL %");
    text.draw(&mut pm, FontKind::Reg, 13.0, 20.0, 1236.0, Align::Left, C_SUBTLE, "ETH  ↓");
    text.draw(&mut pm, FontKind::Reg, 13.0, 20.0, 1384.0, Align::Left, C_SUBTLE, "ETH  ↑");
    text.draw(&mut pm, FontKind::Reg, 13.0, 20.0, 1674.0, Align::Left, C_SUBTLE, "READ  MB/s");
    text.draw(&mut pm, FontKind::Reg, 13.0, 20.0, 1796.0, Align::Left, C_SUBTLE, "WRITE MB/s");

    // Subtle horizontal oscilloscope gridlines inside sparkline boxes
    for (gy, gh) in [
        (462.0, 162.0),
        (868.0, 124.0),
        (1258.0, 106.0),
        (1406.0, 106.0),
        (1696.0, 82.0),
        (1818.0, 82.0),
    ] {
        for frac in [0.25f32, 0.50, 0.75] {
            fill_rect(&mut pm, 20.0, (gy + gh * frac).round(), 440.0, 1.0, rgb(C_GRID, 255));
        }
        // Bottom baseline
        fill_rect(&mut pm, 20.0, gy + gh - 1.0, 440.0, 1.0, rgb(C_DIVIDER, 255));
    }

    pm
}

fn draw_bar(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    frac: f32,
    c_start: (u8, u8, u8),
    c_end: (u8, u8, u8),
) {
    let frac = frac.clamp(0.0, 1.0);
    if let Some(bg) = rounded_rect_path(x, y, w, h, r) {
        let mut p = Paint::default();
        p.set_color(rgb(C_BAR_BG, 255));
        p.anti_alias = true;
        pm.fill_path(&bg, &p, FillRule::Winding, Transform::identity(), None);
    }
    let fw = (w * frac).round();
    if fw < 2.0 {
        return;
    }
    let fr = r.min(fw * 0.5).min(h * 0.5);
    if let Some(fg) = rounded_rect_path(x, y, fw, h, fr) {
        let mut p = Paint::default();
        p.anti_alias = true;
        if let Some(grad) = LinearGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x + w, y),
            vec![
                GradientStop::new(0.0, rgb(c_start, 255)),
                GradientStop::new(1.0, rgb(c_end, 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            p.shader = grad;
        } else {
            p.set_color(rgb(c_end, 255));
        }
        pm.fill_path(&fg, &p, FillRule::Winding, Transform::identity(), None);
    }
}

/// Draw a smooth anti-aliased gradient-filled area sparkline with live trailing dot.
/// Returns the resolved ceiling value (useful for autoscale scale badges).
fn draw_sparkline(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    values: &VecDeque<f32>,
    min_v: f32,
    max_v: f32,
    autoscale: bool,
    color: (u8, u8, u8),
) -> f32 {
    let n = values.len();
    if n < 2 {
        return 0.0;
    }

    let mut ceiling = max_v;
    if autoscale {
        let mut peak = 0.0f32;
        for &v in values {
            if v.is_finite() && v > peak {
                peak = v;
            }
        }
        if peak <= 0.0 {
            return 0.0;
        }
        ceiling = (peak * 1.18).max(1.0).min(max_v);
    }

    let span = (ceiling - min_v).max(1e-6);
    let step = w / (n - 1) as f32;
    let bottom = y + h - 1.5;
    let usable_h = (h - 4.0).max(1.0);

    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(n);
    for (i, &raw) in values.iter().enumerate() {
        if raw.is_finite() {
            let norm = ((raw - min_v) / span).clamp(0.0, 1.0);
            let px = x + i as f32 * step;
            let py = bottom - norm * usable_h;
            pts.push((px, py));
        }
    }
    if pts.len() < 2 {
        return if autoscale { ceiling } else { 0.0 };
    }

    // Area fill under curve
    let mut area_pb = PathBuilder::new();
    area_pb.move_to(pts[0].0, bottom);
    for &(px, py) in &pts {
        area_pb.line_to(px, py);
    }
    area_pb.line_to(pts[pts.len() - 1].0, bottom);
    area_pb.close();
    if let Some(area_path) = area_pb.finish() {
        let mut paint = Paint::default();
        paint.anti_alias = true;
        if let Some(grad) = LinearGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x, bottom),
            vec![
                GradientStop::new(0.0, rgb(color, 82)),
                GradientStop::new(1.0, rgb(color, 4)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            paint.shader = grad;
            pm.fill_path(&area_path, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    // Crisp anti-aliased line stroke
    let mut line_pb = PathBuilder::new();
    line_pb.move_to(pts[0].0, pts[0].1);
    for &(px, py) in &pts[1..] {
        line_pb.line_to(px, py);
    }
    if let Some(line_path) = line_pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(rgb(color, 255));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: 2.0,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&line_path, &paint, &stroke, Transform::identity(), None);
    }

    // Glowing live dot on latest point
    let (lx, ly) = pts[pts.len() - 1];
    if let Some(halo) = PathBuilder::from_circle(lx, ly, 5.5) {
        let mut p = Paint::default();
        p.set_color(rgb(color, 72));
        p.anti_alias = true;
        pm.fill_path(&halo, &p, FillRule::Winding, Transform::identity(), None);
    }
    if let Some(dot) = PathBuilder::from_circle(lx, ly, 2.6) {
        let mut p = Paint::default();
        p.set_color(rgb(C_ACCENT_BRIGHT, 255));
        p.anti_alias = true;
        pm.fill_path(&dot, &p, FillRule::Winding, Transform::identity(), None);
    }

    if autoscale { ceiling } else { 0.0 }
}

fn thermal_color(temp: f32, warn: f32, hot: f32) -> (u8, u8, u8) {
    if temp >= hot {
        C_CORAL
    } else if temp >= warn {
        let t = ((temp - warn) / (hot - warn)).clamp(0.0, 1.0);
        lerp_rgb(C_AMBER, C_CORAL, t)
    } else if temp >= warn - 10.0 {
        let t = ((temp - (warn - 10.0)) / 10.0).clamp(0.0, 1.0);
        lerp_rgb(C_TXT, C_AMBER, t * 0.45)
    } else {
        C_TXT
    }
}

fn core_colors(load: f32) -> ((u8, u8, u8), (u8, u8, u8)) {
    if load > 0.85 {
        (C_ACCENT, C_AMBER)
    } else if load > 0.40 {
        (C_ACCENT_DIM, C_ACCENT_BRIGHT)
    } else {
        ((24, 110, 96), C_ACCENT)
    }
}

fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    (
        (a.0 as f32 + (b.0 as f32 - a.0 as f32) * t).round() as u8,
        (a.1 as f32 + (b.1 as f32 - a.1 as f32) * t).round() as u8,
        (a.2 as f32 + (b.2 as f32 - a.2 as f32) * t).round() as u8,
    )
}

fn format_rate_bps(bps: f32) -> String {
    if bps >= 1_048_576.0 {
        format!("{:.1} MB/s", bps / 1_048_576.0)
    } else if bps >= 1024.0 {
        format!("{:.1} KB/s", bps / 1024.0)
    } else {
        format!("{:.0} B/s", bps)
    }
}

fn rgb(c: (u8, u8, u8), a: u8) -> Color {
    Color::from_rgba8(c.0, c.1, c.2, a)
}

fn fill_rect(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, c: Color) {
    if let Some(rect) = Rect::from_xywh(x, y, w, h) {
        let mut p = Paint::default();
        p.set_color(c);
        pm.fill_rect(rect, &p, Transform::identity(), None);
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w * 0.5).min(h * 0.5);
    let k = r * 0.55228475;
    let x1 = x + w;
    let y1 = y + h;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x1 - r, y);
    pb.cubic_to(x1 - r + k, y, x1, y + r - k, x1, y + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x + r, y1);
    pb.cubic_to(x + r - k, y1, x, y1 - r + k, x, y1 - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn top_rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w * 0.5).min(h);
    let k = r * 0.55228475;
    let x1 = x + w;
    let y1 = y + h;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x1 - r, y);
    pb.cubic_to(x1 - r + k, y, x1, y + r - k, x1, y + r);
    pb.line_to(x1, y1);
    pb.line_to(x, y1);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}
