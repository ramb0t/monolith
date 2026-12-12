//! Circadian, thermal/load-reactive, and fixed ambient lighting engine for lumen.
//!
//! Physical LED mapping on lumen:
//! - 2× ENE DRAM (8 LEDs each)              -> CPU thermal/load
//! - Digital LED 1 (24 LEDs, 2× 12-LED)     -> Bottom intake fans under GPU -> GPU thermal/load
//! - Digital LED 3 (24 LEDs):
//!     - [0..12]  CPU waterblock / VRM fan  -> CPU thermal/load
//!     - [12..24] 3× top rad (8) + rear (12)-> Smooth CPU/GPU blend
//! - Onboard Logo (1)                       -> GPU / accent
//! - Onboard Accent (1) & 12V (1)           -> Blend / accent

use crate::config::RgbConfig;
use crate::rgb::hw::Rgb;
use std::f32::consts::TAU;

pub const PROFILE_ORDER: [&str; 7] = [
    "ambient",
    "monolith",
    "telemetry",
    "comfy",
    "focus",
    "night",
    "off",
];

pub fn profile_description(name: &str) -> &'static str {
    match name {
        "ambient" => "Circadian warm ambient + gentle breath + subtle thermal shift under load",
        "monolith" => "Obsidian & emerald-teal theme matching the display (teal -> amber -> coral under load)",
        "telemetry" => "Functional thermal/load display (DRAM+VRM=CPU, bottom=GPU, rad/rear=blend)",
        "comfy" => "Cozy warm amber-to-terracotta gradient with ultra-gentle breathing",
        "focus" => "Clean low-glare studio warm-white to soft slate gradient (static)",
        "night" => "Ultra-dim dark-room candlelight ember (zero blue light, static)",
        "off" => "All RGB off",
        _ => "",
    }
}

pub fn is_valid_profile(name: &str) -> bool {
    PROFILE_ORDER.contains(&name)
}

/// Returns true if the profile is completely static (no breathing / thermal / circadian motion).
pub fn is_static_profile(name: &str) -> bool {
    matches!(name, "focus" | "night" | "off")
}

#[derive(Clone, Copy)]
struct F3(f32, f32, f32);

impl F3 {
    fn from_hex(h: &str) -> Self {
        let s = h.trim_start_matches('#');
        if s.len() != 6 {
            return F3(1.0, 0.5, 0.2);
        }
        let r = u8::from_str_radix(&s[0..2], 16).unwrap_or(255) as f32 / 255.0;
        let g = u8::from_str_radix(&s[2..4], 16).unwrap_or(128) as f32 / 255.0;
        let b = u8::from_str_radix(&s[4..6], 16).unwrap_or(32) as f32 / 255.0;
        F3(r, g, b)
    }

    fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        F3(
            self.0 + (other.0 - self.0) * t,
            self.1 + (other.1 - self.1) * t,
            self.2 + (other.2 - self.2) * t,
        )
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    a + (b - a) * t
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Apply chromaticity gamma first, then perceptual brightness scaling so dim
/// warm tones keep their amber hue instead of collapsing to pure red.
fn encode_led(c: F3, brightness: f32, gamma: f32, bexp: f32) -> Rgb {
    let b = brightness.clamp(0.0, 1.0).powf(bexp);
    if b <= 1e-4 {
        return [0, 0, 0];
    }
    let ch = |v: f32| -> u8 {
        ((v.clamp(0.0, 1.0).powf(gamma) * b) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [ch(c.0), ch(c.1), ch(c.2)]
}

pub fn rgb_hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn sample_gradient(stops: &[(f32, F3)], x: f32) -> F3 {
    if x <= stops[0].0 {
        return stops[0].1;
    }
    if x >= stops[stops.len() - 1].0 {
        return stops[stops.len() - 1].1;
    }
    for w in stops.windows(2) {
        let (p0, c0) = w[0];
        let (p1, c1) = w[1];
        if x >= p0 && x <= p1 {
            let t = if p1 > p0 { (x - p0) / (p1 - p0) } else { 0.0 };
            return c0.lerp(c1, smoothstep(t));
        }
    }
    stops[stops.len() - 1].1
}

struct CircadianKeyframe {
    hour: f32,
    brightness: f32,
    primary: &'static str,
    secondary: &'static str,
    accent: &'static str,
    label: &'static str,
}

const CIRCADIAN: [CircadianKeyframe; 6] = [
    CircadianKeyframe { hour: 0.0,  brightness: 0.28, primary: "#ff8228", secondary: "#d44a14", accent: "#e6621c", label: "late-night" },
    CircadianKeyframe { hour: 6.0,  brightness: 0.28, primary: "#ff8228", secondary: "#d44a14", accent: "#e6621c", label: "late-night" },
    CircadianKeyframe { hour: 8.5,  brightness: 0.54, primary: "#ffc074", secondary: "#ea804c", accent: "#ffa458", label: "morning" },
    CircadianKeyframe { hour: 12.0, brightness: 0.62, primary: "#ffc880", secondary: "#62abb0", accent: "#dca26e", label: "day" },
    CircadianKeyframe { hour: 17.5, brightness: 0.50, primary: "#ff9642", secondary: "#d4542a", accent: "#eb7432", label: "evening" },
    CircadianKeyframe { hour: 21.5, brightness: 0.32, primary: "#ff842c", secondary: "#cc4816", accent: "#e0601c", label: "nightfall" },
];

fn circadian_sample(hour: f32) -> (f32, F3, F3, F3, &'static str) {
    let mut h = hour.rem_euclid(24.0);
    if h < CIRCADIAN[0].hour {
        h += 24.0;
    }
    for i in 0..CIRCADIAN.len() {
        let a = &CIRCADIAN[i];
        let b = &CIRCADIAN[(i + 1) % CIRCADIAN.len()];
        let b_hour = if i + 1 < CIRCADIAN.len() { b.hour } else { b.hour + 24.0 };
        if h >= a.hour && h <= b_hour {
            let span = b_hour - a.hour;
            let t = if span > 0.0 { smoothstep((h - a.hour) / span) } else { 0.0 };
            let brt = lerp(a.brightness, b.brightness, t);
            let p = F3::from_hex(a.primary).lerp(F3::from_hex(b.primary), t);
            let s = F3::from_hex(a.secondary).lerp(F3::from_hex(b.secondary), t);
            let ac = F3::from_hex(a.accent).lerp(F3::from_hex(b.accent), t);
            let label = if t < 0.5 { a.label } else { b.label };
            return (brt, p, s, ac, label);
        }
    }
    let a = &CIRCADIAN[0];
    (a.brightness, F3::from_hex(a.primary), F3::from_hex(a.secondary), F3::from_hex(a.accent), a.label)
}

pub struct FrameOut {
    pub drams: Vec<Vec<Rgb>>,
    pub dled1: Vec<Rgb>,
    pub dled2: Vec<Rgb>,
    pub dled3: Vec<Rgb>,
    pub accent: Rgb,
    pub logo: Rgb,
    pub rgb12v: Rgb,
    pub phase: String,
    pub effective_brightness: f32,
    pub swatch_a_label: &'static str,
    pub swatch_a: Option<Rgb>,
    pub swatch_b_label: &'static str,
    pub swatch_b: Option<Rgb>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Phases {
    pub drift: f32,
    pub breath: f32,
    pub cpu: f32,
    pub gpu: f32,
}

pub fn render_frame(
    cfg: &RgbConfig,
    profile: &str,
    user_brightness: f32,
    phases: Phases,
    hour: f32,
    cpu_c: f32,
    gpu_c: f32,
    cpu_load: f32,
    gpu_load: f32,
    dram_counts: &[usize],
) -> FrameOut {
    let d1 = cfg.dled1;
    let d2 = cfg.dled2;
    let d3 = cfg.dled3;
    let gamma = cfg.gamma;
    let bexp = cfg.brightness_exp;

    if profile == "off" {
        return FrameOut {
            drams: dram_counts.iter().map(|&n| vec![[0, 0, 0]; n]).collect(),
            dled1: vec![[0, 0, 0]; d1],
            dled2: vec![[0, 0, 0]; d2],
            dled3: vec![[0, 0, 0]; d3],
            accent: [0, 0, 0],
            logo: [0, 0, 0],
            rgb12v: [0, 0, 0],
            phase: "off".into(),
            effective_brightness: 0.0,
            swatch_a_label: "",
            swatch_a: None,
            swatch_b_label: "",
            swatch_b: None,
        };
    }

    if profile == "ambient" {
        let (base_brt, prim, sec, acc, phase) = circadian_sample(hour);
        let cpu_heat = ((cpu_c - cfg.ambient_cpu_start_c)
            / (cfg.cpu_hot_c - cfg.ambient_cpu_start_c).max(1.0))
        .clamp(0.0, 1.0);
        let gpu_heat = ((gpu_c - cfg.ambient_gpu_start_c)
            / (cfg.gpu_hot_c - cfg.ambient_gpu_start_c).max(1.0))
        .clamp(0.0, 1.0);
        let heat = cpu_heat.max(gpu_heat);

        let hot_p = F3(1.0, 0.16, 0.08);
        let hot_s = F3(0.78, 0.06, 0.12);

        let cpu_p = prim.lerp(hot_p, smoothstep(cpu_heat) * 0.85);
        let cpu_s = sec.lerp(hot_s, smoothstep(cpu_heat) * 0.85);
        let gpu_p = prim.lerp(hot_p, smoothstep(gpu_heat) * 0.80);
        let gpu_s = sec.lerp(hot_s, smoothstep(gpu_heat) * 0.80);
        let fan_p = prim.lerp(hot_p, smoothstep(heat) * 0.55);
        let fan_s = sec.lerp(hot_s, smoothstep(heat) * 0.55);
        let acc_c = acc.lerp(hot_p, smoothstep(heat) * 0.65);

        let load = cpu_load.max(gpu_load);
        let amp = lerp(0.06, 0.12, load);
        let brt = (base_brt * user_brightness * lerp(1.0, 1.15, heat)).min(1.0);

        let drams = dram_counts
            .iter()
            .enumerate()
            .map(|(di, &n)| {
                let sp = di as f32 * 0.45;
                (0..n)
                    .map(|i| {
                        let u = i as f32 / (n.saturating_sub(1).max(1)) as f32;
                        let c = cpu_p.lerp(cpu_s, u);
                        let breath = 1.0 + amp * (phases.breath + u * 1.2 + sp).sin();
                        encode_led(c, brt * breath, gamma, bexp)
                    })
                    .collect()
            })
            .collect();

        // Bottom intake fans (2× 12-LED in series under GPU)
        let dled1 = (0..d1)
            .map(|i| {
                let fan_idx = (i / 12) as f32;
                let ang = TAU * ((i % 12) as f32 / 12.0) + fan_idx * 0.8;
                let mix = 0.5 + 0.5 * (ang + phases.drift).sin();
                let c = gpu_p.lerp(gpu_s, mix);
                let breath = 1.0 + amp * (phases.breath + fan_idx * 0.7).sin();
                encode_led(c, brt * breath, gamma, bexp)
            })
            .collect();

        let dled2 = vec![[0, 0, 0]; d2];

        // D_LED3: [0..12] CPU VRM waterblock, [12..24] 3× top rad + rear exhaust
        let dled3 = (0..d3)
            .map(|i| {
                let is_vrm = i < 12;
                let (p, s) = if is_vrm { (cpu_p, cpu_s) } else { (fan_p, fan_s) };
                let ang = TAU * ((i % 12) as f32 / 12.0) + if is_vrm { 0.0 } else { 1.4 };
                let mix = 0.5 + 0.5 * (ang + phases.drift).sin();
                let c = p.lerp(s, mix);
                let breath = 1.0 + amp * (phases.breath + if is_vrm { 0.3 } else { 1.2 }).sin();
                encode_led(c, brt * breath, gamma, bexp)
            })
            .collect();

        // Keep onboard single LEDs steady (no breathing) so IT5711 doesn't receive
        // frequent 0xCC 0x28 ApplyEffect commands, which briefly glitch the ARGB strips.
        let single = encode_led(acc_c, brt, gamma, bexp);

        return FrameOut {
            drams,
            dled1,
            dled2,
            dled3,
            accent: single,
            logo: single,
            rgb12v: single,
            phase: phase.into(),
            effective_brightness: brt,
            swatch_a_label: "primary",
            swatch_a: Some(encode_led(fan_p, brt, gamma, bexp)),
            swatch_b_label: "secondary",
            swatch_b: Some(encode_led(fan_s, brt, gamma, bexp)),
        };
    }

    if profile == "monolith" {
        // Matches Monolith's display palette: obsidian sea-teal -> #2ed4b0 emerald-teal -> #f2b242 amber -> #f05c56 coral
        let (circ_brt, _, _, _, phase) = circadian_sample(hour);
        let cpu_t =
            ((cpu_c - cfg.cpu_cool_c) / (cfg.cpu_hot_c - cfg.cpu_cool_c).max(1.0)).clamp(0.0, 1.0);
        let gpu_t =
            ((gpu_c - cfg.gpu_cool_c) / (cfg.gpu_hot_c - cfg.gpu_cool_c).max(1.0)).clamp(0.0, 1.0);
        let cpu_idx = (cpu_t * 0.75 + cpu_load.clamp(0.0, 1.0) * 0.25).clamp(0.0, 1.0);
        let gpu_idx = (gpu_t * 0.75 + gpu_load.clamp(0.0, 1.0) * 0.25).clamp(0.0, 1.0);
        let blend_idx = (cpu_idx * 0.55 + gpu_idx * 0.45).clamp(0.0, 1.0);
        let peak_idx = cpu_idx.max(gpu_idx);

        const PRIM_STOPS: [(f32, F3); 4] = [
            (0.00, F3(0.180, 0.831, 0.690)), // #2ed4b0 C_ACCENT emerald-teal
            (0.45, F3(0.320, 0.910, 0.780)), // bright mint-teal
            (0.72, F3(0.949, 0.698, 0.259)), // #f2b242 C_AMBER
            (1.00, F3(0.941, 0.361, 0.337)), // #f05c56 C_CORAL
        ];
        const SEC_STOPS: [(f32, F3); 4] = [
            (0.00, F3(0.095, 0.490, 0.435)), // deep obsidian sea-teal
            (0.45, F3(0.150, 0.680, 0.585)), // rich mid-teal
            (0.72, F3(0.760, 0.440, 0.140)), // deep amber
            (1.00, F3(0.780, 0.180, 0.160)), // deep crimson-coral
        ];

        let cpu_p = sample_gradient(&PRIM_STOPS, cpu_idx);
        let cpu_s = sample_gradient(&SEC_STOPS, cpu_idx);
        let gpu_p = sample_gradient(&PRIM_STOPS, gpu_idx);
        let gpu_s = sample_gradient(&SEC_STOPS, gpu_idx);
        let fan_p = sample_gradient(&PRIM_STOPS, blend_idx);
        let fan_s = sample_gradient(&SEC_STOPS, blend_idx);

        let load = cpu_load.max(gpu_load);
        let amp = lerp(0.05, 0.12, load);
        let brt = (circ_brt.max(0.28) * user_brightness * lerp(1.0, 1.15, peak_idx)).min(1.0);

        let drams = dram_counts
            .iter()
            .enumerate()
            .map(|(di, &n)| {
                let sp = di as f32 * 0.45;
                (0..n)
                    .map(|i| {
                        let u = i as f32 / (n.saturating_sub(1).max(1)) as f32;
                        let c = cpu_s.lerp(cpu_p, u);
                        let breath = 1.0 + amp * (phases.breath + u * 1.2 + sp).sin();
                        encode_led(c, brt * breath, gamma, bexp)
                    })
                    .collect()
            })
            .collect();

        // Bottom intake fans (2× 12-LED in series under GPU) -> GPU zone
        let dled1 = (0..d1)
            .map(|i| {
                let fan_idx = (i / 12) as f32;
                let ang = TAU * ((i % 12) as f32 / 12.0) + fan_idx * 0.8;
                let mix = 0.5 + 0.5 * (ang + phases.drift).sin();
                let c = gpu_p.lerp(gpu_s, mix);
                let breath = 1.0 + amp * (phases.breath + fan_idx * 0.7).sin();
                encode_led(c, brt * breath, gamma, bexp)
            })
            .collect();

        let dled2 = vec![[0, 0, 0]; d2];

        // D_LED3: [0..12] CPU waterblock/VRM -> CPU zone, [12..24] top rad + rear -> blend
        let dled3 = (0..d3)
            .map(|i| {
                let is_vrm = i < 12;
                let (p, s) = if is_vrm { (cpu_p, cpu_s) } else { (fan_p, fan_s) };
                let ang = TAU * ((i % 12) as f32 / 12.0) + if is_vrm { 0.0 } else { 1.4 };
                let mix = 0.5 + 0.5 * (ang + phases.drift).sin();
                let c = p.lerp(s, mix);
                let breath = 1.0 + amp * (phases.breath + if is_vrm { 0.3 } else { 1.2 }).sin();
                encode_led(c, brt * breath, gamma, bexp)
            })
            .collect();

        let blend_led = encode_led(fan_p, brt, gamma, bexp);
        let gpu_led = encode_led(gpu_p, brt, gamma, bexp);

        return FrameOut {
            drams,
            dled1,
            dled2,
            dled3,
            accent: blend_led,
            logo: gpu_led,
            rgb12v: blend_led,
            phase: format!("monolith/{phase}"),
            effective_brightness: brt,
            swatch_a_label: "cpu",
            swatch_a: Some(encode_led(cpu_p, brt, gamma, bexp)),
            swatch_b_label: "gpu",
            swatch_b: Some(gpu_led),
        };
    }

    if profile == "telemetry" {
        let (circ_brt, _, _, _, phase) = circadian_sample(hour);
        let brt = ((circ_brt * 1.05).max(0.18) * user_brightness).min(1.0);

        let cpu_t = ((cpu_c - cfg.cpu_cool_c) / (cfg.cpu_hot_c - cfg.cpu_cool_c).max(1.0)).clamp(0.0, 1.0);
        let gpu_t = ((gpu_c - cfg.gpu_cool_c) / (cfg.gpu_hot_c - cfg.gpu_cool_c).max(1.0)).clamp(0.0, 1.0);
        // Blend 75% thermal + 25% utilization so burst loads shift immediately while residual heat stays visible
        let cpu_idx = (cpu_t * 0.75 + cpu_load.clamp(0.0, 1.0) * 0.25).clamp(0.0, 1.0);
        let gpu_idx = (gpu_t * 0.75 + gpu_load.clamp(0.0, 1.0) * 0.25).clamp(0.0, 1.0);

        const CPU_STOPS: [(f32, F3); 4] = [
            (0.00, F3(0.30, 0.78, 0.80)), // soft teal
            (0.45, F3(0.95, 0.78, 0.35)), // warm amber
            (0.75, F3(1.00, 0.42, 0.14)), // hot orange
            (1.00, F3(1.00, 0.12, 0.10)), // crimson
        ];
        const GPU_STOPS: [(f32, F3); 4] = [
            (0.00, F3(0.34, 0.62, 0.92)), // cool sapphire
            (0.45, F3(0.64, 0.52, 0.88)), // lavender-indigo
            (0.75, F3(0.98, 0.48, 0.22)), // coral-amber
            (1.00, F3(1.00, 0.14, 0.16)), // crimson-rose
        ];
        let cpu_col = sample_gradient(&CPU_STOPS, cpu_idx);
        let gpu_col = sample_gradient(&GPU_STOPS, gpu_idx);

        let cpu_amp = lerp(0.04, 0.16, cpu_load);
        let gpu_amp = lerp(0.04, 0.16, gpu_load);

        let drams = dram_counts
            .iter()
            .map(|&n| {
                (0..n)
                    .map(|i| {
                        let u = i as f32 / (n.saturating_sub(1).max(1)) as f32;
                        // Subtle saturated depth along the DIMM without warm-white washout at high load
                        let deep = F3(cpu_col.0, cpu_col.1 * 0.75, cpu_col.2 * 0.75);
                        let c = cpu_col.lerp(deep, 0.18 * (1.0 - u));
                        let breath = 1.0 + cpu_amp * (phases.cpu + u * 1.4).sin();
                        encode_led(c, brt * breath, gamma, bexp)
                    })
                    .collect()
            })
            .collect();

        // Bottom intake fans -> GPU
        let dled1 = (0..d1)
            .map(|i| {
                let ang = TAU * ((i % 12) as f32 / 12.0);
                let breath = 1.0 + gpu_amp * (phases.gpu + ang).sin();
                encode_led(gpu_col, brt * breath, gamma, bexp)
            })
            .collect();

        let dled2 = vec![[0, 0, 0]; d2];

        // D_LED3: [0..12] CPU waterblock -> CPU, [12..24] rad/rear -> smooth blend
        let dled3 = (0..d3)
            .map(|i| {
                let ang = TAU * ((i % 12) as f32 / 12.0);
                if i < 12 {
                    let breath = 1.0 + cpu_amp * (phases.cpu + ang).sin();
                    encode_led(cpu_col, brt * breath, gamma, bexp)
                } else {
                    let mix = 0.5 + 0.5 * (ang + phases.drift).sin();
                    let c = cpu_col.lerp(gpu_col, mix);
                    let a = cpu_amp.max(gpu_amp) * 0.6;
                    let breath = 1.0 + a * (phases.breath + ang * 0.5).sin();
                    encode_led(c, brt * breath, gamma, bexp)
                }
            })
            .collect();

        let blend_c = encode_led(cpu_col.lerp(gpu_col, 0.5), brt, gamma, bexp);
        let gpu_c_led = encode_led(gpu_col, brt, gamma, bexp);

        return FrameOut {
            drams,
            dled1,
            dled2,
            dled3,
            accent: blend_c,
            logo: gpu_c_led,
            rgb12v: blend_c,
            phase: phase.into(),
            effective_brightness: brt,
            swatch_a_label: "cpu",
            swatch_a: Some(encode_led(cpu_col, brt, gamma, bexp)),
            swatch_b_label: "gpu",
            swatch_b: Some(gpu_c_led),
        };
    }

    // Fixed profiles: comfy, focus, night
    let (base_brt, p_hex, s_hex, a_hex, amp) = match profile {
        "focus" => (0.48, "#ffe0bc", "#6ea8be", "#c8bca8", 0.0),
        "night" => (0.20, "#ff8024", "#cc4410", "#e05c18", 0.0),
        _ => (0.42, "#ff8a34", "#c44420", "#e06228", 0.07), // comfy
    };
    let brt = (base_brt * user_brightness).min(1.0);
    let prim = F3::from_hex(p_hex);
    let sec = F3::from_hex(s_hex);
    let acc = F3::from_hex(a_hex);

    let drams = dram_counts
        .iter()
        .map(|&n| {
            (0..n)
                .map(|i| {
                    let u = i as f32 / (n.saturating_sub(1).max(1)) as f32;
                    let c = prim.lerp(sec, u);
                    let breath = if amp > 0.0 {
                        1.0 + amp * (phases.breath + u).sin()
                    } else {
                        1.0
                    };
                    encode_led(c, brt * breath, gamma, bexp)
                })
                .collect()
        })
        .collect();

    let render_strip = |n: usize| -> Vec<Rgb> {
        let ring = if n >= 12 && n % 12 == 0 { 12 } else { n.max(1) };
        (0..n)
            .map(|i| {
                let ang = TAU * ((i % ring) as f32 / ring as f32) + (i / ring) as f32 * 0.9;
                let mix = 0.5 + 0.5 * ang.cos();
                let c = prim.lerp(sec, mix);
                let breath = if amp > 0.0 {
                    1.0 + amp * (phases.breath + ang * 0.5).sin()
                } else {
                    1.0
                };
                encode_led(c, brt * breath, gamma, bexp)
            })
            .collect()
    };

    let acc_led = encode_led(acc, brt, gamma, bexp);

    FrameOut {
        drams,
        dled1: render_strip(d1),
        dled2: render_strip(d2),
        dled3: render_strip(d3),
        accent: acc_led,
        logo: acc_led,
        rgb12v: acc_led,
        phase: profile.into(),
        effective_brightness: brt,
        swatch_a_label: "primary",
        swatch_a: Some(encode_led(prim, brt, gamma, bexp)),
        swatch_b_label: "secondary",
        swatch_b: Some(encode_led(sec, brt, gamma, bexp)),
    }
}
