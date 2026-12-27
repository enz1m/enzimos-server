//! Chooses how the console kiosk renders: on the GPU, or on the CPU.

use std::fmt;
use std::path::Path;

use serde::Deserialize;

pub const SETTINGS: &str = "/etc/enzimos-server/server.toml";

/// Kernel drivers whose render nodes Mesa accelerates.
const ACCELERATED: &[&str] = &["i915", "xe", "amdgpu", "radeon", "nouveau"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Setting {
    #[default]
    Auto,
    Gpu,
    Cpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Gpu,
    Cpu,
}

impl fmt::Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Gpu => "gpu",
            Self::Cpu => "cpu",
        })
    }
}

#[derive(Debug, Default, Deserialize)]
struct Settings {
    #[serde(default)]
    console: Console,
}

#[derive(Debug, Default, Deserialize)]
struct Console {
    #[serde(default)]
    rendering: Setting,
}

/// Reads the setting. A missing file means `auto`; an unreadable or invalid
/// file also means `auto`, with the problem returned for the log.
pub fn read_setting(path: &Path) -> (Setting, Option<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Setting::Auto, None),
        Err(e) => return (Setting::Auto, Some(format!("{}: {e}", path.display()))),
    };
    match toml::from_str::<Settings>(&text) {
        Ok(settings) => (settings.console.rendering, None),
        Err(e) => (Setting::Auto, Some(format!("{}: {e}", path.display()))),
    }
}

/// The kernel drivers behind the render nodes under `sys_class_drm` (normally `/sys/class/drm`).
pub fn render_drivers(sys_class_drm: &Path) -> Vec<String> {
    let mut drivers: Vec<String> = std::fs::read_dir(sys_class_drm)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
        .filter_map(|entry| std::fs::canonicalize(entry.path().join("device/driver")).ok())
        .filter_map(|driver| driver.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    drivers.sort();
    drivers.dedup();
    drivers
}

pub fn decide(setting: Setting, drivers: &[String]) -> (Choice, String) {
    match setting {
        Setting::Gpu => (
            Choice::Gpu,
            "forced by [console] rendering = \"gpu\"".into(),
        ),
        Setting::Cpu => (
            Choice::Cpu,
            "forced by [console] rendering = \"cpu\"".into(),
        ),
        Setting::Auto => {
            let listed = if drivers.is_empty() {
                "none".into()
            } else {
                drivers.join(", ")
            };
            if let Some(driver) = drivers.iter().find(|d| ACCELERATED.contains(&d.as_str())) {
                (Choice::Gpu, format!("render node driver {driver}"))
            } else {
                (
                    Choice::Cpu,
                    format!(
                        "no render node with a Mesa hardware driver (render node drivers: {listed})"
                    ),
                )
            }
        }
    }
}
