//! Chooses how the console kiosk renders: on the GPU, or on the CPU.
//!
//! Only GPUs with a Mesa hardware driver render reliably for an unprivileged
//! client. Others (server BMC graphics, virtual GPUs without 3D) make Mesa
//! allocate dumb buffers, which only the compositor may do, and the page
//! stays black. An administrator can force either path in the server
//! settings file.

use std::fmt;
use std::path::Path;

use serde::Deserialize;

/// The server settings file.
pub const SETTINGS: &str = "/etc/enzimos-server/server.toml";

/// Kernel drivers whose render nodes Mesa accelerates.
const ACCELERATED: &[&str] = &["i915", "xe", "amdgpu", "radeon", "nouveau"];

/// The `[console] rendering` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Setting {
    #[default]
    Auto,
    Gpu,
    Cpu,
}

/// The path the kiosk takes.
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

/// The kernel drivers behind the render nodes under `sys_class_drm`
/// (normally `/sys/class/drm`).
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

/// Decides the path and says why, for the log.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn drivers(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn auto_uses_the_gpu_only_with_a_mesa_hardware_driver() {
        assert_eq!(decide(Setting::Auto, &drivers(&["i915"])).0, Choice::Gpu);
        assert_eq!(
            decide(Setting::Auto, &drivers(&["amdgpu", "nvidia"])).0,
            Choice::Gpu
        );
        assert_eq!(decide(Setting::Auto, &drivers(&["nvidia"])).0, Choice::Cpu);
        assert_eq!(
            decide(Setting::Auto, &drivers(&["virtio-pci"])).0,
            Choice::Cpu
        );
        let (choice, why) = decide(Setting::Auto, &[]);
        assert_eq!(choice, Choice::Cpu);
        assert!(why.contains("none"), "{why}");
    }

    #[test]
    fn the_setting_overrides_detection() {
        assert_eq!(decide(Setting::Cpu, &drivers(&["i915"])).0, Choice::Cpu);
        assert_eq!(
            decide(Setting::Gpu, &drivers(&["virtio-pci"])).0,
            Choice::Gpu
        );
    }

    #[test]
    fn settings_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.toml");
        assert_eq!(read_setting(&path), (Setting::Auto, None));
        std::fs::write(&path, "[console]\nrendering = \"cpu\"\n").unwrap();
        assert_eq!(read_setting(&path), (Setting::Cpu, None));
        std::fs::write(&path, "# nothing set\n").unwrap();
        assert_eq!(read_setting(&path), (Setting::Auto, None));
        std::fs::write(&path, "[console]\nrendering = \"fast\"\n").unwrap();
        let (setting, problem) = read_setting(&path);
        assert_eq!(setting, Setting::Auto);
        assert!(problem.is_some());
    }

    #[test]
    fn drivers_come_from_render_nodes_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let driver = root.join("bus/pci/drivers/i915");
        std::fs::create_dir_all(&driver).unwrap();
        for node in ["renderD128", "card0"] {
            std::fs::create_dir_all(root.join(node).join("device")).unwrap();
            std::os::unix::fs::symlink(&driver, root.join(node).join("device/driver")).unwrap();
        }
        std::fs::create_dir_all(root.join("renderD129/device")).unwrap();
        assert_eq!(render_drivers(root), drivers(&["i915"]));
    }
}
