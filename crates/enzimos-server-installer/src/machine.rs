//! The computer that the installer runs on.

use std::path::Path;

use enzimos_server_protocol::StorageDisk;
use serde_json::Value;

use crate::engine::{self, Failure, Installed, Step};
use crate::keyboards::Keyboard;
use crate::plan::Plan;
use crate::session::{Machine, Power};

pub struct Computer {
    pub media: Value,
}

impl Machine for Computer {
    fn disks(&self) -> Result<Vec<(StorageDisk, bool)>, String> {
        engine::inventory()
    }

    fn install(&self, plan: &Plan, report: &dyn Fn(Step, u8)) -> Result<Installed, Failure> {
        engine::install(plan, &self.media, report)
    }

    fn keyboard(&self, keyboard: &'static Keyboard) {
        engine::console_keyboard(keyboard.console);
    }

    fn power(&self, action: Power) {
        engine::power(match action {
            Power::Restart => "reboot",
            Power::Off => "poweroff",
        });
    }

    fn log(&self, recovery_key: Option<&str>) -> String {
        engine::log_text(recovery_key)
    }

    fn has_tpm(&self) -> bool {
        Path::new("/dev/tpmrm0").exists()
    }
}
