//! `rgb` — lightweight native CLI client for Monolith's integrated RGB worker.

use std::io::{IsTerminal, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

fn socket_path() -> PathBuf {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    PathBuf::from(base).join("monolith-rgb.sock")
}

fn send_cmd(cmd: &str) -> Result<String, String> {
    let sock = socket_path();
    let mut stream = UnixStream::connect(&sock).map_err(|_| {
        format!(
            "monolith RGB worker is not reachable at {} (check: systemctl --user status monolith)",
            sock.display()
        )
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    stream
        .write_all(format!("{cmd}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    let mut out = String::new();
    stream.read_to_string(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn swatch(hex: &str, tty: bool) -> String {
    if !tty || !hex.starts_with('#') || hex.len() != 7 {
        return hex.to_string();
    }
    let r = u8::from_str_radix(&hex[1..3], 16).unwrap_or(0);
    let g = u8::from_str_radix(&hex[3..5], 16).unwrap_or(0);
    let b = u8::from_str_radix(&hex[5..7], 16).unwrap_or(0);
    format!("\x1b[48;2;{r};{g};{b}m  \x1b[0m {hex}")
}

fn notify(title: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args([
            "-a",
            "RGB",
            "-t",
            "1800",
            "-h",
            "string:x-canonical-private-synchronous:monolith-rgb",
            title,
            body,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn print_help() {
    println!(
        "rgb — control Monolith ambient & reactive chassis RGB (v{})\n\n\
         Usage:\n  \
           rgb                                         Show live status & sensors\n  \
           rgb list                                    List profiles\n  \
           rgb ambient | monolith | telemetry | comfy | focus | night | off\n  \
           rgb next [--notify]                         Cycle profiles (good for a KDE shortcut)\n  \
           rgb toggle [--notify]                       Toggle off / last active profile\n  \
           rgb brightness <10-150|+N|-N>               Set or adjust brightness percent\n  \
           rgb dim | bright                            Step brightness -/+15%\n  \
           rgb preview <profile> [--hour H] [--cpu C] [--gpu G] [--load L] [--seconds N]\n  \
           rgb -V | --version                          Print version",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let mut do_notify = false;
    let mut pos: Vec<String> = Vec::new();
    let mut preview_opts: Vec<String> = Vec::new();

    let mut i = 0;
    while i < raw_args.len() {
        match raw_args[i].as_str() {
            "-V" | "--version" => {
                println!("rgb (monolith {})", env!("CARGO_PKG_VERSION"));
                return;
            }
            "-h" | "--help" => {
                print_help();
                return;
            }
            "--notify" => {
                do_notify = true;
                i += 1;
            }
            "--hour" | "--cpu" | "--gpu" | "--load" | "--seconds" => {
                let key = raw_args[i].trim_start_matches("--");
                if let Some(val) = raw_args.get(i + 1) {
                    preview_opts.push(format!("{key}={val}"));
                    i += 2;
                } else {
                    eprintln!("rgb: missing value for {}", raw_args[i]);
                    std::process::exit(2);
                }
            }
            other => {
                pos.push(other.to_string());
                i += 1;
            }
        }
    }

    let action = pos.first().map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| "status".into());
    let wire = match action.as_str() {
        "status" => "status".into(),
        "list" => "list".into(),
        "next" => "next".into(),
        "toggle" => "toggle".into(),
        "dim" => "brightness -0.15".into(),
        "bright" => "brightness +0.15".into(),
        "brightness" => match pos.get(1) {
            Some(v) => format!("brightness {v}"),
            None => {
                eprintln!("Usage: rgb brightness <10-150>");
                std::process::exit(2);
            }
        },
        "preview" => {
            let prof = pos.get(1).map(|s| s.as_str()).unwrap_or("ambient");
            if preview_opts.is_empty() {
                format!("preview {prof}")
            } else {
                format!("preview {prof} {}", preview_opts.join(" "))
            }
        }
        prof => format!("set {prof}"),
    };

    let resp = match send_cmd(&wire) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("rgb: {e}");
            std::process::exit(1);
        }
    };

    let mut lines = resp.lines();
    let first = lines.next().unwrap_or("");
    if !first.starts_with("OK") {
        eprintln!("rgb: {}", first.trim_start_matches("ERR").trim());
        std::process::exit(1);
    }

    if action == "status" {
        let tty = std::io::stdout().is_terminal();
        let mut profile = String::new();
        let mut preview = String::new();
        let mut brightness = 1.0f32;
        let mut time_s = String::new();
        let mut cpu_t = String::new();
        let mut gpu_t = String::new();
        let mut cpu_l = String::new();
        let mut gpu_l = String::new();
        let mut phase = String::new();
        let mut eff_b = 0.0f32;
        let mut swatches = Vec::new();
        let mut devices = Vec::new();

        for l in lines {
            if let Some((k, v)) = l.split_once('=') {
                match k {
                    "profile" => profile = v.into(),
                    "preview" => preview = v.into(),
                    "brightness" => brightness = v.parse().unwrap_or(1.0),
                    "time" => time_s = v.into(),
                    "cpu_temp_c" => cpu_t = v.into(),
                    "gpu_temp_c" => gpu_t = v.into(),
                    "cpu_load_pct" => cpu_l = v.into(),
                    "gpu_load_pct" => gpu_l = v.into(),
                    "phase" => phase = v.into(),
                    "effective_brightness" => eff_b = v.parse().unwrap_or(0.0),
                    "swatch" => {
                        if let Some((sk, sv)) = v.split_once(':') {
                            swatches.push(format!("{sk}={}", swatch(sv, tty)));
                        }
                    }
                    "device" => devices.push(v.to_string()),
                    _ => {}
                }
            }
        }
        let p_disp = if preview.is_empty() {
            profile
        } else {
            format!("{profile} (previewing {preview})")
        };
        println!("Profile:    {p_disp}  (brightness {:.0}%, backend=monolith)", brightness * 100.0);
        println!("Sensors:    CPU {cpu_t}°C ({cpu_l}%) | GPU {gpu_t}°C ({gpu_l}%) | Time {time_s}");
        let mut active_parts = vec![format!("phase={phase}"), format!("out={:.0}%", eff_b * 100.0)];
        active_parts.extend(swatches);
        println!("Active:     {}", active_parts.join("  "));
        if !devices.is_empty() {
            println!("Devices:    {}", devices.join(", "));
        }
        return;
    }

    if action == "list" {
        for l in lines {
            let parts: Vec<&str> = l.splitn(3, '|').collect();
            if parts.len() == 3 {
                println!(" {} {:<10} {}", parts[0], parts[1], parts[2]);
            }
        }
        return;
    }

    let rest = first.trim_start_matches("OK").trim();
    if action == "preview" {
        let mut it = rest.split_whitespace();
        let _ = it.next();
        let prof = it.next().unwrap_or("ambient");
        let secs = it.next().unwrap_or("8");
        println!("Previewing {prof} for {secs}s...");
    } else {
        let mut it = rest.split_whitespace();
        let prof = it.next().unwrap_or(&action);
        let brt = it.next().unwrap_or("100");
        let msg = format!("{prof} ({brt}%)");
        println!("RGB -> {msg}");
        if do_notify {
            notify("RGB Lighting", &msg);
        }
    }
}
