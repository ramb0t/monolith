use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub display: DisplayConfig,
    pub sensors: SensorsConfig,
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
    pub disk_mount: String,
    pub poll_ms: u64,
    pub history_size: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            display: DisplayConfig::default(),
            sensors: SensorsConfig::default(),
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
            cpu_fan: "it8628/fan1".into(),
            disk_mount: "/".into(),
            poll_ms: 250,
            history_size: 120,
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
                    c.display.active_threshold = c.display.active_threshold.clamp(0.0, 100.0);
                    c.sensors.poll_ms = c.sensors.poll_ms.clamp(100, 5000);
                    c.sensors.history_size = c.sensors.history_size.clamp(30, 600);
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
