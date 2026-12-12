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
    Center,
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
            Align::Center => x - self.measure_width(kind, px, text) * 0.5,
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
    pub cooling_gauges: bool,
    pub mem_bar: bool,
    pub disk_bar: bool,
    pub net_rx_ceil: bool,
    pub net_tx_ceil: bool,
    pub disk_r_ceil: bool,
    pub disk_w_ceil: bool,
}

impl AnimDirty {
    pub fn any(self) -> bool {
        self.cpu_bar
            || self.core_rows[0]
            || self.core_rows[1]
            || self.core_rows[2]
            || self.core_rows[3]
            || self.gpu_bars
            || self.cooling_gauges
            || self.mem_bar
            || self.disk_bar
            || self.net_rx_ceil
            || self.net_tx_ceil
            || self.disk_r_ceil
            || self.disk_w_ceil
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DirtyFlags {
    pub full: bool,
    pub clock: bool,
    pub graph_scroll: bool,
    pub poll: PollFlags,
    pub anim: AnimDirty,
}

impl DirtyFlags {
    pub fn all() -> Self {
        Self {
            full: true,
            clock: true,
            graph_scroll: true,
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
                cooling_gauges: true,
                mem_bar: true,
                disk_bar: true,
                net_rx_ceil: true,
                net_tx_ceil: true,
                disk_r_ceil: true,
                disk_w_ceil: true,
            },
        }
    }

    pub fn any(self) -> bool {
        self.full
            || self.clock
            || self.graph_scroll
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
    pub pump_pct: f32,
    pub cpu_fan_pct: f32,
    pub case_fan_pct: f32,
    pub vrm_fan_pct: f32,
    pub mem_pct: f32,
    pub disk_pct: f32,
    pub net_rx_ceil: f32,
    pub net_tx_ceil: f32,
    pub disk_r_ceil: f32,
    pub disk_w_ceil: f32,
    pub graph_scroll: f32,
    initialized: bool,
}

impl AnimState {
    pub fn new() -> Self {
        Self {
            cpu_pct: 0.0,
            cpu_cores: [0.0; 32],
            gpu_pct: 0.0,
            gpu_vram_pct: 0.0,
            pump_pct: 0.0,
            cpu_fan_pct: 0.0,
            case_fan_pct: 0.0,
            vrm_fan_pct: 0.0,
            mem_pct: 0.0,
            disk_pct: 0.0,
            net_rx_ceil: 0.0,
            net_tx_ceil: 0.0,
            disk_r_ceil: 0.0,
            disk_w_ceil: 0.0,
            graph_scroll: 0.0,
            initialized: false,
        }
    }

    /// Advance easing and report exactly which bar bands moved visibly.
    pub fn step(&mut self, snap: &SensorSnapshot, dt: f32) -> AnimDirty {
        let tgt_rx = autoscale_target(&snap.hist_net_rx, 312_500_000.0);
        let tgt_tx = autoscale_target(&snap.hist_net_tx, 312_500_000.0);
        let tgt_dr = autoscale_target(&snap.hist_disk_r, 7000.0);
        let tgt_dw = autoscale_target(&snap.hist_disk_w, 7000.0);
        let tgt_pump = snap.pump_pct.unwrap_or(0.0);
        let tgt_rad = snap.cpu_fan_pct.unwrap_or(0.0);
        let tgt_case = snap.case_fan_pct.unwrap_or(0.0);
        let tgt_vrm = snap.vrm_fan_pct.unwrap_or(0.0);

        if !self.initialized {
            self.cpu_pct = snap.cpu_pct;
            self.cpu_cores = snap.cpu_cores;
            self.gpu_pct = snap.gpu_pct;
            self.gpu_vram_pct = snap.gpu_vram_pct;
            self.pump_pct = tgt_pump;
            self.cpu_fan_pct = tgt_rad;
            self.case_fan_pct = tgt_case;
            self.vrm_fan_pct = tgt_vrm;
            self.mem_pct = snap.mem_pct;
            self.disk_pct = snap.disk_pct;
            self.net_rx_ceil = tgt_rx;
            self.net_tx_ceil = tgt_tx;
            self.disk_r_ceil = tgt_dr;
            self.disk_w_ceil = tgt_dw;
            self.initialized = true;
            return AnimDirty {
                cpu_bar: true,
                core_rows: [true; 4],
                gpu_bars: true,
                cooling_gauges: true,
                mem_bar: true,
                disk_bar: true,
                net_rx_ceil: true,
                net_tx_ceil: true,
                disk_r_ceil: true,
                disk_w_ceil: true,
            };
        }
        let k = 1.0 - (-dt * 14.0).exp();
        let k_cool = 1.0 - (-dt * 8.0).exp();
        let k_ceil = 1.0 - (-dt * 6.0).exp();
        let mut d = AnimDirty::default();
        d.cpu_bar = approach(&mut self.cpu_pct, snap.cpu_pct, k);
        d.gpu_bars |= approach(&mut self.gpu_pct, snap.gpu_pct, k);
        d.gpu_bars |= approach(&mut self.gpu_vram_pct, snap.gpu_vram_pct, k);
        d.cooling_gauges |= approach(&mut self.pump_pct, tgt_pump, k_cool);
        d.cooling_gauges |= approach(&mut self.cpu_fan_pct, tgt_rad, k_cool);
        d.cooling_gauges |= approach(&mut self.case_fan_pct, tgt_case, k_cool);
        d.cooling_gauges |= approach(&mut self.vrm_fan_pct, tgt_vrm, k_cool);
        d.mem_bar = approach(&mut self.mem_pct, snap.mem_pct, k);
        d.disk_bar = approach(&mut self.disk_pct, snap.disk_pct, k);
        d.net_rx_ceil = approach_ceiling(&mut self.net_rx_ceil, tgt_rx, k_ceil);
        d.net_tx_ceil = approach_ceiling(&mut self.net_tx_ceil, tgt_tx, k_ceil);
        d.disk_r_ceil = approach_ceiling(&mut self.disk_r_ceil, tgt_dr, k_ceil);
        d.disk_w_ceil = approach_ceiling(&mut self.disk_w_ceil, tgt_dw, k_ceil);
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

fn autoscale_target(values: &VecDeque<f32>, max_v: f32) -> f32 {
    let mut peak = 0.0f32;
    for &v in values {
        if v.is_finite() && v > peak {
            peak = v;
        }
    }
    if peak <= 0.0 {
        0.0
    } else {
        (peak * 1.18).max(1.0).min(max_v)
    }
}

fn approach_ceiling(cur: &mut f32, target: f32, k: f32) -> bool {
    if target <= 0.0 {
        if *cur > 0.0 {
            *cur = 0.0;
            return true;
        }
        return false;
    }
    if *cur <= 0.0 {
        *cur = target;
        return true;
    }
    // Never let a sudden spike clip above the graph box; expand immediately when needed, glide down smoothly.
    if target > *cur {
        let diff = target - *cur;
        if diff / target < 0.005 {
            *cur = target;
            return false;
        }
        *cur = (*cur + diff * (k * 3.0).min(1.0)).max(target * 0.90);
        return true;
    }
    let diff = *cur - target;
    if diff / target.max(1.0) < 0.005 {
        if diff > 1e-4 {
            *cur = target;
            return true;
        }
        return false;
    }
    *cur -= diff * k;
    true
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
            if let (Some(c0), Some(c1)) = (snap.cpu_ccd_temps[0], snap.cpu_ccd_temps[1]) {
                let s = format!("CCD {c0:.0}° / {c1:.0}°C");
                self.text
                    .draw(&mut self.canvas, FontKind::Reg, 18.0, 460.0, 206.0, Align::Right, C_TXT_DIM, &s);
            } else if let Some(rpm) = snap.cpu_fan_rpm {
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

        // ── CPU sparkline (4 Hz history, smooth 8 Hz oscilloscope scroll) ───
        let scroll = anim.graph_scroll;
        if f.full || f.poll.history || (f.graph_scroll && series_has_motion(&snap.hist_cpu)) {
            if !f.full {
                self.restore_band(455, 584);
            }
            draw_sparkline(
                &mut self.canvas,
                20.0,
                462.0,
                440.0,
                114.0,
                &snap.hist_cpu,
                0.0,
                100.0,
                scroll,
                C_ACCENT,
            );
        }

        // ── GPU text (fast poll) ────────────────────────────────────────────
        if f.full || f.poll.fast {
            if !f.full {
                self.restore_band(601, 742);
            }
            if let Some(w) = snap.gpu_power_w {
                let s = format!("{w:.0} W");
                self.text
                    .draw(&mut self.canvas, FontKind::Bold, 22.0, 460.0, 604.0, Align::Right, C_ACCENT_DIM, &s);
            }
            let gpu_pct_s = format!("{:.0}%", snap.gpu_pct.round());
            self.text
                .draw(&mut self.canvas, FontKind::EBold, 58.0, 20.0, 638.0, Align::Left, C_TXT, &gpu_pct_s);
            if let Some(t) = snap.gpu_temp {
                let s = format!("{t:.0}°C");
                self.text.draw(
                    &mut self.canvas,
                    FontKind::Bold,
                    44.0,
                    460.0,
                    644.0,
                    Align::Right,
                    thermal_color(t, 64.0, 76.0),
                    &s,
                );
            }
            let vram_s = format!("{:.1} / {:.1} GB", snap.gpu_vram_used_gb, snap.gpu_vram_total_gb);
            self.text
                .draw(&mut self.canvas, FontKind::Reg, 20.0, 20.0, 710.0, Align::Left, C_TXT_DIM, &vram_s);
            if let Some(fan) = snap.gpu_fan_pct {
                let fan_s = format!("FAN {fan}%");
                let (fk, col) = if fan > 0 {
                    (FontKind::Bold, C_ACCENT)
                } else {
                    (FontKind::Reg, C_SUBTLE)
                };
                self.text
                    .draw(&mut self.canvas, fk, 18.0, 460.0, 712.0, Align::Right, col, &fan_s);
            }
        }

        // ── GPU bars (animated up to 60 FPS) ────────────────────────────────
        if f.full || f.anim.gpu_bars {
            if !f.full {
                self.restore_band(746, 792);
            }
            draw_bar(
                &mut self.canvas,
                20.0,
                748.0,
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
                776.0,
                440.0,
                13.0,
                4.0,
                anim.gpu_vram_pct / 100.0,
                (22, 92, 82),
                C_ACCENT_DIM,
            );
        }

        // ── GPU sparkline ───────────────────────────────────────────────────
        if f.full || f.poll.history || (f.graph_scroll && series_has_motion(&snap.hist_gpu)) {
            if !f.full {
                self.restore_band(811, 920);
            }
            draw_sparkline(
                &mut self.canvas,
                20.0,
                818.0,
                440.0,
                94.0,
                &snap.hist_gpu,
                0.0,
                100.0,
                scroll,
                C_ACCENT,
            );
        }

        // ── COOLING card header (1 Hz med poll: VRM temp) ───────────────────
        if f.full || f.poll.med {
            if !f.full {
                self.restore_band(937, 969);
            }
            if let Some(vt) = snap.vrm_temp {
                let s = format!("VRM {vt:.0}°C");
                self.text.draw(
                    &mut self.canvas,
                    FontKind::Bold,
                    19.0,
                    460.0,
                    941.0,
                    Align::Right,
                    thermal_color(vt, 65.0, 85.0),
                    &s,
                );
            }
        }

        // ── COOLING radial arc gauges (animated up to 60 FPS) ───────────────
        if f.full || f.poll.med || f.anim.cooling_gauges {
            if !f.full {
                self.restore_band(972, 1056);
            }
            let gauges: [(f32, Option<f32>, f32, Option<u32>, bool); 4] = [
                (75.0, snap.pump_pct, anim.pump_pct, snap.pump_rpm, true),
                (185.0, snap.cpu_fan_pct, anim.cpu_fan_pct, snap.cpu_fan_rpm, false),
                (295.0, snap.case_fan_pct, anim.case_fan_pct, snap.case_fan_rpm, false),
                (405.0, snap.vrm_fan_pct, anim.vrm_fan_pct, snap.vrm_fan_rpm, false),
            ];
            for (cx, pct_opt, anim_pct, rpm_opt, is_pump) in gauges {
                let pump_fault = is_pump && rpm_opt.is_some_and(|r| r < 400);
                if pump_fault {
                    draw_cooling_gauge_arc(
                        &mut self.canvas,
                        cx,
                        COOLING_GAUGE_CY,
                        COOLING_GAUGE_R,
                        1.0,
                        C_CORAL,
                        C_CORAL,
                        (255, 170, 165),
                    );
                    self.text.draw(
                        &mut self.canvas,
                        FontKind::EBold,
                        20.0,
                        cx,
                        1012.0,
                        Align::Center,
                        C_CORAL,
                        "ERR",
                    );
                    if let Some(rpm) = rpm_opt {
                        let s = format!("{rpm}");
                        self.text.draw(
                            &mut self.canvas,
                            FontKind::Bold,
                            11.5,
                            cx,
                            1037.0,
                            Align::Center,
                            C_CORAL,
                            &s,
                        );
                    }
                } else if let Some(raw_pct) = pct_opt {
                    let frac = (anim_pct / 100.0).clamp(0.0, 1.0);
                    let (c_start, c_end, c_tip, pct_col) = cooling_gauge_colors(frac, is_pump);
                    if frac > 0.005 {
                        draw_cooling_gauge_arc(
                            &mut self.canvas,
                            cx,
                            COOLING_GAUGE_CY,
                            COOLING_GAUGE_R,
                            frac,
                            c_start,
                            c_end,
                            c_tip,
                        );
                    }
                    let pct_s = format!("{:.0}%", raw_pct.round());
                    let val_col = if raw_pct < 0.5 { C_SUBTLE } else { pct_col };
                    self.text.draw(
                        &mut self.canvas,
                        FontKind::EBold,
                        21.0,
                        cx,
                        1011.0,
                        Align::Center,
                        val_col,
                        &pct_s,
                    );
                    if let Some(rpm) = rpm_opt {
                        let s = format!("{rpm}");
                        self.text.draw(
                            &mut self.canvas,
                            FontKind::Reg,
                            11.5,
                            cx,
                            1037.0,
                            Align::Center,
                            C_SUBTLE,
                            &s,
                        );
                    }
                } else {
                    self.text.draw(
                        &mut self.canvas,
                        FontKind::Bold,
                        20.0,
                        cx,
                        1012.0,
                        Align::Center,
                        C_SUBTLE,
                        "--",
                    );
                }
            }
        }

        // ── MEM text & DDR5 temps (1 Hz med poll) ───────────────────────────
        if f.full || f.poll.med {
            if !f.full {
                self.restore_band(1091, 1182);
            }
            if let Some((t_s, max_t)) = format_temps_compact(&snap.mem_temps) {
                self.text.draw(
                    &mut self.canvas,
                    FontKind::Bold,
                    20.0,
                    460.0,
                    1095.0,
                    Align::Right,
                    thermal_color(max_t, 50.0, 62.0),
                    &t_s,
                );
            }
            let mem_used_s = format!("{:.1} GB", snap.mem_used_gb);
            let mem_tot_s = format!("{:.1} GB", snap.mem_total_gb);
            let mem_pct_s = format!("{:.0}%", snap.mem_pct.round());
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 30.0, 20.0, 1128.0, Align::Left, C_ACCENT, &mem_used_s);
            let used_w = self.text.measure_width(FontKind::Bold, 30.0, &mem_used_s);
            self.text.draw(
                &mut self.canvas,
                FontKind::Reg,
                13.0,
                20.0 + used_w + 8.0,
                1140.0,
                Align::Left,
                C_SUBTLE,
                "used",
            );
            self.text
                .draw(&mut self.canvas, FontKind::Reg, 16.0, 20.0, 1162.0, Align::Left, C_TXT_DIM, &mem_tot_s);
            let tot_w = self.text.measure_width(FontKind::Reg, 16.0, &mem_tot_s);
            self.text.draw(
                &mut self.canvas,
                FontKind::Reg,
                13.0,
                20.0 + tot_w + 8.0,
                1164.0,
                Align::Left,
                C_SUBTLE,
                "total",
            );
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 42.0, 460.0, 1128.0, Align::Right, C_TXT, &mem_pct_s);
        }

        // ── MEM bar (animated) ──────────────────────────────────────────────
        if f.full || f.anim.mem_bar {
            if !f.full {
                self.restore_band(1184, 1205);
            }
            draw_bar(
                &mut self.canvas,
                20.0,
                1186.0,
                440.0,
                17.0,
                5.0,
                anim.mem_pct / 100.0,
                C_ACCENT_DIM,
                C_ACCENT_BRIGHT,
            );
        }

        // ── MEM sparkline ───────────────────────────────────────────────────
        if f.full || f.poll.history || (f.graph_scroll && series_has_motion(&snap.hist_mem)) {
            if !f.full {
                self.restore_band(1205, 1248);
            }
            draw_sparkline(
                &mut self.canvas,
                20.0,
                1208.0,
                440.0,
                34.0,
                &snap.hist_mem,
                0.0,
                100.0,
                scroll,
                C_ACCENT,
            );
        }

        // ── NET text (fast poll) + sparklines ───────────────────────────────
        if f.full || f.poll.fast {
            if !f.full {
                self.restore_band(1293, 1321);
                self.restore_band(1414, 1442);
            }
            let rx_s = format_rate_bps(snap.net_rx_bps);
            let tx_s = format_rate_bps(snap.net_tx_bps);
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 22.0, 460.0, 1296.0, Align::Right, C_ACCENT, &rx_s);
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 22.0, 460.0, 1417.0, Align::Right, C_ACCENT_DIM, &tx_s);
        }
        if f.full
            || f.poll.history
            || f.anim.net_rx_ceil
            || (f.graph_scroll && series_has_motion(&snap.hist_net_rx))
        {
            if !f.full {
                self.restore_band(1321, 1413);
            }
            if anim.net_rx_ceil > 0.0 {
                draw_sparkline(
                    &mut self.canvas,
                    20.0,
                    1324.0,
                    440.0,
                    85.0,
                    &snap.hist_net_rx,
                    0.0,
                    anim.net_rx_ceil,
                    scroll,
                    C_ACCENT,
                );
                let lbl = format!("max {}", format_rate_bps(anim.net_rx_ceil));
                self.text
                    .draw(&mut self.canvas, FontKind::Reg, 12.0, 456.0, 1326.0, Align::Right, C_SUBTLE, &lbl);
            }
        }
        if f.full
            || f.poll.history
            || f.anim.net_tx_ceil
            || (f.graph_scroll && series_has_motion(&snap.hist_net_tx))
        {
            if !f.full {
                self.restore_band(1442, 1538);
            }
            if anim.net_tx_ceil > 0.0 {
                draw_sparkline(
                    &mut self.canvas,
                    20.0,
                    1445.0,
                    440.0,
                    85.0,
                    &snap.hist_net_tx,
                    0.0,
                    anim.net_tx_ceil,
                    scroll,
                    C_ACCENT_DIM,
                );
                let lbl = format!("max {}", format_rate_bps(anim.net_tx_ceil));
                self.text
                    .draw(&mut self.canvas, FontKind::Reg, 12.0, 456.0, 1447.0, Align::Right, C_SUBTLE, &lbl);
            }
        }

        // ── DISK drive temps (1 Hz med poll) ────────────────────────────────
        if f.full || f.poll.med {
            if !f.full {
                self.restore_band(1553, 1585);
            }
            if let Some((t_s, max_t)) = format_temps_compact(&snap.drive_temps) {
                self.text.draw(
                    &mut self.canvas,
                    FontKind::Bold,
                    20.0,
                    460.0,
                    1557.0,
                    Align::Right,
                    thermal_color(max_t, 55.0, 70.0),
                    &t_s,
                );
            }
        }

        // ── DISK usage text (3 s slow poll) & bar ───────────────────────────
        if f.full || f.poll.slow {
            if !f.full {
                self.restore_band(1587, 1639);
            }
            let disk_pct_s = format!("{:.0}%", snap.disk_pct.round());
            let disk_used_s = format!("{:.0} GB", snap.disk_used_gb);
            let disk_tot_s = format!("{:.0} GB", snap.disk_total_gb);
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 28.0, 20.0, 1596.0, Align::Left, C_TXT_DIM, &disk_used_s);
            let du_w = self.text.measure_width(FontKind::Bold, 28.0, &disk_used_s);
            let of_s = format!("/ {disk_tot_s}");
            self.text.draw(
                &mut self.canvas,
                FontKind::Reg,
                17.0,
                20.0 + du_w + 8.0,
                1607.0,
                Align::Left,
                C_SUBTLE,
                &of_s,
            );
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 44.0, 460.0, 1588.0, Align::Right, C_TXT, &disk_pct_s);
        }
        if f.full || f.anim.disk_bar {
            if !f.full {
                self.restore_band(1642, 1664);
            }
            draw_bar(
                &mut self.canvas,
                20.0,
                1644.0,
                440.0,
                18.0,
                6.0,
                anim.disk_pct / 100.0,
                C_ACCENT_DIM,
                C_ACCENT_BRIGHT,
            );
        }

        // ── DISK I/O text (fast poll) + sparklines ──────────────────────────
        if f.full || f.poll.fast {
            if !f.full {
                self.restore_band(1669, 1697);
                self.restore_band(1790, 1818);
            }
            let dr_s = format!("{:.1}", snap.disk_read_mbs);
            let dw_s = format!("{:.1}", snap.disk_write_mbs);
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 22.0, 460.0, 1672.0, Align::Right, C_ACCENT, &dr_s);
            self.text
                .draw(&mut self.canvas, FontKind::Bold, 22.0, 460.0, 1793.0, Align::Right, C_ACCENT_DIM, &dw_s);
        }
        if f.full
            || f.poll.history
            || f.anim.disk_r_ceil
            || (f.graph_scroll && series_has_motion(&snap.hist_disk_r))
        {
            if !f.full {
                self.restore_band(1697, 1788);
            }
            if anim.disk_r_ceil > 0.0 {
                draw_sparkline(
                    &mut self.canvas,
                    20.0,
                    1700.0,
                    440.0,
                    81.0,
                    &snap.hist_disk_r,
                    0.0,
                    anim.disk_r_ceil,
                    scroll,
                    C_ACCENT,
                );
                let lbl = format!("max {:.0} MB/s", anim.disk_r_ceil);
                self.text
                    .draw(&mut self.canvas, FontKind::Reg, 12.0, 456.0, 1702.0, Align::Right, C_SUBTLE, &lbl);
            }
        }
        if f.full
            || f.poll.history
            || f.anim.disk_w_ceil
            || (f.graph_scroll && series_has_motion(&snap.hist_disk_w))
        {
            if !f.full {
                self.restore_band(1818, 1910);
            }
            if anim.disk_w_ceil > 0.0 {
                draw_sparkline(
                    &mut self.canvas,
                    20.0,
                    1821.0,
                    440.0,
                    81.0,
                    &snap.hist_disk_w,
                    0.0,
                    anim.disk_w_ceil,
                    scroll,
                    C_ACCENT_DIM,
                );
                let lbl = format!("max {:.0} MB/s", anim.disk_w_ceil);
                self.text
                    .draw(&mut self.canvas, FontKind::Reg, 12.0, 456.0, 1823.0, Align::Right, C_SUBTLE, &lbl);
            }
        }
    }
}

const COOLING_GAUGE_CY: f32 = 1026.0;
const COOLING_GAUGE_R: f32 = 39.0;
const COOLING_ARC_START_DEG: f32 = 150.0;
const COOLING_ARC_SWEEP_DEG: f32 = 240.0;

fn build_static_bg(text: &mut TextEngine, cfg: &SensorsConfig) -> Pixmap {
    let mut pm = Pixmap::new(W, H).expect("allocate static_bg");
    pm.fill(rgb(C_BG, 255));

    let cards: [(f32, f32, Option<&str>, Option<&str>); 7] = [
        (2.0, 78.0, None, None),
        (82.0, 594.0, Some("CPU"), Some(cfg.cpu_label.as_str())),
        (598.0, 930.0, Some("GPU"), Some(cfg.gpu_label.as_str())),
        (934.0, 1084.0, Some("COOLING"), Some("AIO + CASE")),
        (1088.0, 1252.0, Some("MEM"), Some("DDR5")),
        (1256.0, 1546.0, Some("NET"), Some(cfg.eth_interface.as_str())),
        (1550.0, 1918.0, Some("DISK"), Some(cfg.disk_mount.as_str())),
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
    text.draw(&mut pm, FontKind::Reg, 13.0, 20.0, 800.0, Align::Left, C_SUBTLE, "GPU UTIL %");

    // COOLING card radial gauge tracks, outer scale ticks, and labels
    let gauge_specs: [(f32, &str, (u8, u8, u8)); 4] = [
        (75.0, "PUMP", C_ACCENT),
        (185.0, "RAD", C_TXT_DIM),
        (295.0, "CASE", C_TXT_DIM),
        (405.0, "VRM", C_TXT_DIM),
    ];
    for (cx, label, col) in gauge_specs {
        draw_cooling_gauge_track(&mut pm, cx, COOLING_GAUGE_CY, COOLING_GAUGE_R);
        text.draw(&mut pm, FontKind::Bold, 13.5, cx, 1058.0, Align::Center, col, label);
    }

    text.draw(&mut pm, FontKind::Reg, 13.0, 20.0, 1302.0, Align::Left, C_SUBTLE, "ETH  ↓");
    text.draw(&mut pm, FontKind::Reg, 13.0, 20.0, 1423.0, Align::Left, C_SUBTLE, "ETH  ↑");
    text.draw(&mut pm, FontKind::Reg, 13.0, 20.0, 1678.0, Align::Left, C_SUBTLE, "READ  MB/s");
    text.draw(&mut pm, FontKind::Reg, 13.0, 20.0, 1799.0, Align::Left, C_SUBTLE, "WRITE MB/s");

    // Subtle horizontal oscilloscope gridlines inside sparkline boxes
    for (gy, gh) in [
        (462.0, 114.0),
        (818.0, 94.0),
        (1324.0, 85.0),
        (1445.0, 85.0),
        (1700.0, 81.0),
        (1821.0, 81.0),
    ] {
        for frac in [0.25f32, 0.50, 0.75] {
            fill_rect(&mut pm, 20.0, (gy + gh * frac).round(), 440.0, 1.0, rgb(C_GRID, 255));
        }
        // Bottom baseline
        fill_rect(&mut pm, 20.0, gy + gh - 1.0, 440.0, 1.0, rgb(C_DIVIDER, 255));
    }

    pm
}

fn cooling_gauge_colors(
    frac: f32,
    is_pump: bool,
) -> ((u8, u8, u8), (u8, u8, u8), (u8, u8, u8), (u8, u8, u8)) {
    if is_pump {
        if frac >= 0.50 {
            (C_ACCENT, C_ACCENT_BRIGHT, (168, 255, 236), C_ACCENT_BRIGHT)
        } else {
            (C_ACCENT_DIM, C_ACCENT, C_ACCENT_BRIGHT, C_ACCENT_BRIGHT)
        }
    } else if frac >= 0.88 {
        (C_AMBER, C_CORAL, (255, 168, 160), C_CORAL)
    } else if frac >= 0.65 {
        (C_ACCENT, C_AMBER, (255, 218, 132), C_AMBER)
    } else if frac >= 0.35 {
        (C_ACCENT_DIM, C_ACCENT_BRIGHT, (156, 252, 230), C_TXT)
    } else {
        ((24, 118, 104), C_ACCENT, C_ACCENT_BRIGHT, C_TXT)
    }
}

fn draw_cooling_gauge_track(pm: &mut Pixmap, cx: f32, cy: f32, r: f32) {
    // Full 240° recessed track arc
    if let Some(track) = arc_path(cx, cy, r, COOLING_ARC_START_DEG, COOLING_ARC_SWEEP_DEG) {
        let mut paint = Paint::default();
        paint.set_color(rgb((19, 36, 35), 255));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: 10.0,
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&track, &paint, &stroke, Transform::identity(), None);
    }

    // Subtle outer scale tick marks at 0%, 25%, 50%, 75%, 100%
    let mut tb = PathBuilder::new();
    for step in 0..=4 {
        let deg = COOLING_ARC_START_DEG + COOLING_ARC_SWEEP_DEG * (step as f32 / 4.0);
        let rad = deg.to_radians();
        let (ca, sa) = (rad.cos(), rad.sin());
        let r0 = r + 6.5;
        let r1 = if step % 2 == 0 { r + 9.5 } else { r + 8.2 };
        tb.move_to(cx + r0 * ca, cy + r0 * sa);
        tb.line_to(cx + r1 * ca, cy + r1 * sa);
    }
    if let Some(ticks) = tb.finish() {
        let mut paint = Paint::default();
        paint.set_color(rgb(C_DIVIDER, 255));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: 1.5,
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&ticks, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_cooling_gauge_arc(
    pm: &mut Pixmap,
    cx: f32,
    cy: f32,
    r: f32,
    frac: f32,
    c_start: (u8, u8, u8),
    c_end: (u8, u8, u8),
    c_tip: (u8, u8, u8),
) {
    let frac = frac.clamp(0.0, 1.0);
    let sweep = (COOLING_ARC_SWEEP_DEG * frac).max(1.5);
    let Some(path) = arc_path(cx, cy, r, COOLING_ARC_START_DEG, sweep) else {
        return;
    };

    // Soft outer glow halo so active effort pops from across the room
    let mut glow_paint = Paint::default();
    glow_paint.set_color(rgb(c_end, 44));
    glow_paint.anti_alias = true;
    let glow_stroke = Stroke {
        width: 16.0,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    pm.stroke_path(&path, &glow_paint, &glow_stroke, Transform::identity(), None);

    // Crisp anti-aliased effort-colored gradient arc
    let mut paint = Paint::default();
    paint.anti_alias = true;
    if let Some(grad) = LinearGradient::new(
        Point::from_xy(cx - r, cy),
        Point::from_xy(cx + r, cy),
        vec![
            GradientStop::new(0.0, rgb(c_start, 255)),
            GradientStop::new(1.0, rgb(c_end, 255)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        paint.shader = grad;
    } else {
        paint.set_color(rgb(c_end, 255));
    }
    let stroke = Stroke {
        width: 10.0,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);

    // Glowing specular tip dot at the active arc endpoint
    let end_rad = (COOLING_ARC_START_DEG + sweep).to_radians();
    let tx = cx + r * end_rad.cos();
    let ty = cy + r * end_rad.sin();
    if let Some(dot) = PathBuilder::from_circle(tx, ty, 2.8) {
        let mut dp = Paint::default();
        dp.set_color(rgb(c_tip, 255));
        dp.anti_alias = true;
        pm.fill_path(&dot, &dp, FillRule::Winding, Transform::identity(), None);
    }
}

/// Build an exact circular arc path using cubic Bézier segments (max 60° per segment).
fn arc_path(cx: f32, cy: f32, r: f32, start_deg: f32, sweep_deg: f32) -> Option<Path> {
    if r <= 0.0 || sweep_deg.abs() < 0.01 {
        return None;
    }
    let segs = ((sweep_deg.abs() / 60.0).ceil() as usize).max(1);
    let step = sweep_deg.to_radians() / segs as f32;
    let k = (4.0 / 3.0) * (step * 0.25).tan();
    let mut a0 = start_deg.to_radians();

    let mut pb = PathBuilder::new();
    pb.move_to(cx + r * a0.cos(), cy + r * a0.sin());
    for _ in 0..segs {
        let a1 = a0 + step;
        let (c0, s0) = (a0.cos(), a0.sin());
        let (c1, s1) = (a1.cos(), a1.sin());
        let p1x = cx + r * (c0 - k * s0);
        let p1y = cy + r * (s0 + k * c0);
        let p2x = cx + r * (c1 + k * s1);
        let p2y = cy + r * (s1 - k * c1);
        let p3x = cx + r * c1;
        let p3y = cy + r * s1;
        pb.cubic_to(p1x, p1y, p2x, p2y, p3x, p3y);
        a0 = a1;
    }
    pb.finish()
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

/// Returns true if the sparkline has visibly varying values (skipping scroll redraws on flat idle traces).
fn series_has_motion(values: &VecDeque<f32>) -> bool {
    let mut first: Option<f32> = None;
    for &v in values {
        if v.is_finite() {
            match first {
                None => first = Some(v),
                Some(f) if (v - f).abs() > 1e-3 => return true,
                _ => {}
            }
        }
    }
    false
}

#[inline]
fn lerp2(a: (f32, f32), b: (f32, f32), t: f32) -> (f32, f32) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

#[inline]
fn split_cubic_left(
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    t: f32,
) -> ((f32, f32), (f32, f32), (f32, f32), (f32, f32)) {
    let p01 = lerp2(p0, p1, t);
    let p12 = lerp2(p1, p2, t);
    let p23 = lerp2(p2, p3, t);
    let p012 = lerp2(p01, p12, t);
    let p123 = lerp2(p12, p23, t);
    let p0123 = lerp2(p012, p123, t);
    (p0, p01, p012, p0123)
}

#[inline]
fn split_cubic_right(
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    t: f32,
) -> ((f32, f32), (f32, f32), (f32, f32), (f32, f32)) {
    let p01 = lerp2(p0, p1, t);
    let p12 = lerp2(p1, p2, t);
    let p23 = lerp2(p2, p3, t);
    let p012 = lerp2(p01, p12, t);
    let p123 = lerp2(p12, p23, t);
    let p0123 = lerp2(p012, p123, t);
    (p0123, p123, p23, p3)
}

/// Draw a smooth monotone cubic Hermite (Fritsch–Carlson) area sparkline with seamless
/// sub-pixel horizontal scrolling and a glowing live trailing dot.
fn draw_sparkline(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    values: &VecDeque<f32>,
    min_v: f32,
    max_v: f32,
    scroll_frac: f32,
    color: (u8, u8, u8),
) {
    let n = values.len();
    if n < 3 || max_v <= min_v {
        return;
    }

    let first_valid = match values.iter().position(|v| v.is_finite()) {
        Some(idx) => idx,
        None => return,
    };
    let valid_len = n - first_valid;
    if valid_len < 2 {
        return;
    }

    let span = (max_v - min_v).max(1e-6);
    let scroll = scroll_frac.clamp(0.0, 1.0);
    // N-2 full intervals span [x, x+w]; slot 0 & slot N-1 act as smooth boundary lookahead.
    let step = w / (n - 2).max(1) as f32;
    let bottom = y + h - 1.5;
    let usable_h = (h - 4.0).max(1.0);

    let mut ys: Vec<f32> = Vec::with_capacity(valid_len);
    for idx in first_valid..n {
        let raw = values[idx];
        let norm = if raw.is_finite() {
            ((raw - min_v) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        ys.push(bottom - norm * usable_h);
    }

    // Secant slopes (dy per step) and overshoot-free harmonic monotone tangents
    let seg_count = valid_len - 1;
    let mut d: Vec<f32> = Vec::with_capacity(seg_count);
    for k in 0..seg_count {
        d.push(ys[k + 1] - ys[k]);
    }
    let mut m: Vec<f32> = vec![0.0; valid_len];
    m[0] = d[0];
    m[valid_len - 1] = d[seg_count - 1];
    for k in 1..seg_count {
        let d0 = d[k - 1];
        let d1 = d[k];
        if d0 * d1 > 0.0 {
            m[k] = (2.0 * d0 * d1) / (d0 + d1);
        }
    }

    let x_right = x + w;
    let mut segs: Vec<((f32, f32), (f32, f32), (f32, f32), (f32, f32))> =
        Vec::with_capacity(seg_count);

    for k in 0..seg_count {
        let i0 = first_valid + k;
        let x0 = x + (i0 as f32 - 1.0 - scroll) * step;
        let x3 = x0 + step;
        if x3 <= x + 1e-3 || x0 >= x_right - 1e-3 {
            continue;
        }
        let mut p0 = (x0, ys[k]);
        let mut p1 = (x0 + step / 3.0, ys[k] + m[k] / 3.0);
        let mut p2 = (x3 - step / 3.0, ys[k + 1] - m[k + 1] / 3.0);
        let mut p3 = (x3, ys[k + 1]);

        if p0.0 < x {
            let t = ((x - p0.0) / (p3.0 - p0.0).max(1e-6)).clamp(0.0, 1.0);
            (p0, p1, p2, p3) = split_cubic_right(p0, p1, p2, p3, t);
        }
        if p3.0 > x_right {
            let t = ((x_right - p0.0) / (p3.0 - p0.0).max(1e-6)).clamp(0.0, 1.0);
            (p0, p1, p2, p3) = split_cubic_left(p0, p1, p2, p3, t);
        }
        if (p3.0 - p0.0) > 1e-3 {
            segs.push((p0, p1, p2, p3));
        }
    }
    if segs.is_empty() {
        return;
    }

    // Area fill under smooth cubic curve
    let mut area_pb = PathBuilder::new();
    area_pb.move_to(segs[0].0.0, bottom);
    area_pb.line_to(segs[0].0.0, segs[0].0.1);
    for &(_, p1, p2, p3) in &segs {
        area_pb.cubic_to(p1.0, p1.1, p2.0, p2.1, p3.0, p3.1);
    }
    let last = segs[segs.len() - 1].3;
    area_pb.line_to(last.0, bottom);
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

    // Crisp anti-aliased cubic stroke
    let mut line_pb = PathBuilder::new();
    line_pb.move_to(segs[0].0.0, segs[0].0.1);
    for &(_, p1, p2, p3) in &segs {
        line_pb.cubic_to(p1.0, p1.1, p2.0, p2.1, p3.0, p3.1);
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

    // Glowing live dot at exact right edge of curve
    let (lx, ly) = last;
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
}

fn format_temps_compact(temps: &[f32]) -> Option<(String, f32)> {
    if temps.is_empty() {
        return None;
    }
    let max_t = temps.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let s = if temps.len() == 1 {
        format!("{:.0}°C", temps[0])
    } else if temps.len() == 2 {
        format!("{:.0}° / {:.0}°C", temps[0], temps[1])
    } else {
        format!("{max_t:.0}°C")
    };
    Some((s, max_t))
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
