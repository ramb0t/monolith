use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub display: DisplayConfig,
    pub sensors: SensorsConfig,
    pub rgb: RgbConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct RgbConfig {
    pub enabled: bool,
    pub default_profile: String,
    pub blank_on_lock: bool,
    pub smbus_adapter: String,
    pub dram_addresses: Vec<u16>,
    pub dled1: usize,
    pub dled2: usize,
    pub dled3: usize,
    pub update_hz: f32,
    pub dram_min_interval_s: f32,
    pub gamma: f32,
    pub brightness_exp: f32,
    pub ema_alpha: f32,
    pub cpu_cool_c: f32,
    pub cpu_hot_c: f32,
    pub gpu_cool_c: f32,
    pub gpu_hot_c: f32,
    pub ambient_cpu_start_c: f32,
    pub ambient_gpu_start_c: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DisplayConfig {
    pub drm_device: String,
    pub connector: String,
    pub rotation: u16,
    pub brightness: u8,
    pub fps: u32,
    pub fps_idle: u32,
    pub graph_fps: u32,
    pub active_threshold: f32,
    pub blank_on_lock: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SensorsConfig {
    pub cpu_label: String,
    pub gpu_label: String,
    pub eth_interface: String,
    pub cpu_fan: String,
    pub pump_fan: String,
    pub vrm_fan: String,
    pub case_fans: Vec<String>,
    pub vrm_temp: String,
    pub disk_mount: String,
    pub poll_ms: u64,
    pub history_push_ms: u64,
    pub history_size: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            display: DisplayConfig::default(),
            sensors: SensorsConfig::default(),
            rgb: RgbConfig::default(),
        }
    }
}

impl Default for RgbConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            default_profile: "ambient".into(),
            blank_on_lock: true,
            smbus_adapter: "SMBus PIIX4 adapter port 0 at 0b00".into(),
            dram_addresses: vec![0x71, 0x73],
            dled1: 24,
            dled2: 0,
            dled3: 24,
            update_hz: 12.0,
            dram_min_interval_s: 0.25,
            gamma: 2.0,
            brightness_exp: 1.35,
            ema_alpha: 0.18,
            cpu_cool_c: 52.0,
            cpu_hot_c: 88.0,
            gpu_cool_c: 44.0,
            gpu_hot_c: 78.0,
            ambient_cpu_start_c: 72.0,
            ambient_gpu_start_c: 60.0,
        }
    }
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            drm_device: "/dev/dri/by-path/pci-0000:11:00.0-card".into(),
            connector: "HDMI-A-3".into(),
            rotation: 180,
            brightness: 90,
            fps: 60,
            fps_idle: 30,
            graph_fps: 8,
            active_threshold: 15.0,
            blank_on_lock: true,
        }
    }
}

impl Default for SensorsConfig {
    fn default() -> Self {
        Self {
            cpu_label: "Ryzen 9 9950X3D".into(),
            gpu_label: "NVIDIA RTX 3060".into(),
            eth_interface: "enp8s0".into(),
            cpu_fan: "it8696/fan1".into(),
            pump_fan: "it8696/fan5".into(),
            vrm_fan: "it8696/fan2".into(),
            case_fans: vec![
                "it8696/fan3".into(),
                "it8696/fan4".into(),
                "it8696/fan6".into(),
            ],
            vrm_temp: "it8696/temp5".into(),
            disk_mount: "/".into(),
            poll_ms: 250,
            history_push_ms: 250,
            history_size: 240,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(s) => match toml::from_str::<Config>(&s) {
                Ok(mut c) => {
                    c.display.brightness = c.display.brightness.min(100);
                    c.display.fps = c.display.fps.clamp(1, 60);
                    c.display.fps_idle = c.display.fps_idle.clamp(1, c.display.fps);
                    c.display.graph_fps = c.display.graph_fps.min(c.display.fps);
                    c.display.active_threshold = c.display.active_threshold.clamp(0.0, 100.0);
                    c.sensors.poll_ms = c.sensors.poll_ms.clamp(100, 5000);
                    c.sensors.history_push_ms = c.sensors.history_push_ms.clamp(c.sensors.poll_ms, 5000);
                    c.sensors.history_size = c.sensors.history_size.clamp(30, 600);
                    c.rgb.dram_addresses.retain(|&a| (0x08..=0x77).contains(&a));
                    c.rgb.update_hz = c.rgb.update_hz.clamp(1.0, 30.0);
                    c.rgb.dram_min_interval_s = c.rgb.dram_min_interval_s.clamp(0.1, 5.0);
                    c.rgb.gamma = c.rgb.gamma.clamp(0.5, 4.0);
                    c.rgb.brightness_exp = c.rgb.brightness_exp.clamp(0.5, 4.0);
                    c.rgb.ema_alpha = c.rgb.ema_alpha.clamp(0.02, 1.0);
                    c
                }
                Err(e) => {
                    eprintln!("monolith: warning: failed to parse {}: {e}; using defaults", path.display());
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }
}
