//! A made-up computer, to look at every page without a disk to erase. `ENZIMOS_DEMO` names what
//! is different: `no-disks`, `small-disks`, `swapped`, `locked`, `failure`, `late-failure`, `no-entry`,
//! `unknown-secure` or `no-tpm`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use enzimos_server_protocol::{Disk, DiskHealth, DiskRole, StorageDisk};

use crate::disk::Found;
use crate::engine::{Failure, Installed, Step};
use crate::keyboards::Keyboard;
use crate::plan::{Plan, Secret};
use crate::session::{Machine, Power, Session, Way};
use crate::texts::Text;
use crate::web::Web;

/// `--demo` shows the text installer. `--demo screen DIR` and `--demo web DIR` serve the built
/// pages in DIR: for the server's own screen at port 9443, for another computer at port 443.
pub fn run(args: &[String]) -> Result<(), String> {
    let machine = Arc::new(Demo::new());
    let [way, pages] = args else {
        return crate::text(machine, "/dev/tty");
    };
    let way = if way == "web" { Way::Web } else { Way::Screen };
    let session = Session::new(machine, way);
    session.look();
    let (web, screen) =
        Web::start(Arc::clone(&session), Path::new(pages), 443, 9443).map_err(|e| e.to_string())?;
    println!("{}/#setup={}", screen.origin, web.screen_token);
    let mut shown = String::new();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let sign = web.sign();
        let now = format!("{} {}", sign.addresses.join(" "), sign.code);
        if session.state().way == Way::Web && now != shown {
            println!("{now}");
            shown = now;
        }
    }
}

const KEY: &str = "EXAM-PLEK-EYNO-TREA-LEXA-MPLE";

pub struct Demo {
    case: String,
}

impl Demo {
    pub fn new() -> Self {
        Self {
            case: std::env::var("ENZIMOS_DEMO").unwrap_or_default(),
        }
    }
}

fn disk(
    (name, model, serial): (&str, &str, &str),
    gigabytes: u64,
    (transport, rotational): (&str, bool),
    role: DiskRole,
) -> Found {
    let pools = match &role {
        DiskRole::ZfsMember { pool, .. } => vec![pool.clone()],
        _ => vec![],
    };
    let locked = matches!(role, DiskRole::Unknown { .. });
    let mounted = role == DiskRole::System;
    let disk = Disk {
        name: name.into(),
        id: serial.into(),
        model: model.into(),
        serial: serial.into(),
        size_bytes: gigabytes * 1_000_000_000,
        rotational,
        transport: transport.into(),
        health: DiskHealth::Good,
        health_notes: vec![],
        temperature_celsius: None,
        power_on_hours: None,
        asleep: false,
        slot: None,
    };
    Found {
        disk: StorageDisk {
            disk,
            role,
            by_id: format!("/dev/disk/by-id/{name}"),
            identity_shared: false,
            silent: false,
        },
        mounted,
        sequence: "1".into(),
        seen: serial.into(),
        pools,
        locked,
    }
}

impl Machine for Demo {
    fn disks(&self) -> Result<Vec<Found>, String> {
        let nvme = ("nvme", false);
        let hdd = ("sata", true);
        let stick = disk(
            ("sdd", "SanDisk Ultra", "4C530001"),
            31,
            ("usb", false),
            DiskRole::System,
        );
        let files = |filesystem: &str, label: &str| DiskRole::PlainData {
            filesystem: filesystem.into(),
            label: label.into(),
        };
        let zfs = DiskRole::ZfsMember {
            pool: "tank".into(),
            guid: "1".into(),
            last_host: "truenas".into(),
        };
        Ok(match self.case.as_str() {
            "no-disks" => vec![],
            "small-disks" => vec![
                stick,
                disk(
                    ("sda", "TS8GMTS400", "D4312A7C"),
                    8,
                    ("sata", false),
                    DiskRole::Empty,
                ),
            ],
            _ => vec![
                disk(
                    ("nvme0n1", "Samsung SSD 980", "S64ANS0T41"),
                    500,
                    nvme,
                    DiskRole::Empty,
                ),
                disk(
                    ("nvme1n1", "WD Blue SN570", "21370Q80"),
                    1000,
                    nvme,
                    if self.case == "locked" {
                        DiskRole::Unknown {
                            reason: "encrypted".into(),
                        }
                    } else {
                        files("ntfs", "Windows")
                    },
                ),
                disk(
                    ("sda", "WDC WD40EFRX", "WD-WCC4N7TK"),
                    4000,
                    hdd,
                    zfs.clone(),
                ),
                disk(("sdb", "WDC WD40EFRX", "WD-WCC4N7RP"), 4000, hdd, zfs),
                stick,
            ],
        })
    }

    fn install(&self, plan: &Plan, report: &dyn Fn(Step, u8)) -> Result<Installed, Failure> {
        let steps = [
            (Step::Check, 0, 1),
            (Step::Disk, 1, 3),
            (Step::Encrypt, 3, 5),
            (Step::Copy, 5, 80),
            (Step::Settings, 80, 85),
            (Step::Boot, 85, 95),
            (Step::Protect, 95, 100),
        ];
        for (step, from, to) in steps {
            if !plan.encrypted && matches!(step, Step::Protect | Step::Encrypt) {
                continue;
            }
            for percent in from..to {
                report(step, percent);
                std::thread::sleep(Duration::from_millis(80));
                if self.case == "failure" && percent == 42 {
                    return Err(Failure {
                        step,
                        changed: true,
                        text: None,
                        recovery_key: None,
                        detail: "pacstrap failed: error: could not write to the disk (Input/output error)"
                            .into(),
                    });
                }
            }
        }
        let text = |key| Some(Text::new(key));
        match self.case.as_str() {
            "swapped" => {
                return Err(Failure {
                    step: Step::Check,
                    changed: false,
                    text: text("problem-disk-changed"),
                    recovery_key: None,
                    detail: String::new(),
                });
            }
            "late-failure" => {
                return Err(Failure {
                    step: Step::Protect,
                    changed: true,
                    text: text("failed-unfinished"),
                    recovery_key: Some(Secret(String::from(KEY).into())),
                    detail: "systemd-cryptenroll failed: Failed to seal to TPM2".into(),
                });
            }
            _ => {}
        }
        let secure = (self.case != "unknown-secure").then_some(true);
        Ok(Installed {
            recovery_key: plan.encrypted.then(|| String::from(KEY).into()),
            tpm: self.has_tpm(),
            secure,
            fingerprint: secure
                .map(|_| "3A:5F:0C:91:7E:42:D8:16:BB:20:6D:F4:88:1C:E3:57:A9:04:7B:62".into()),
            start_menu: (self.case == "no-entry").then(|| plan.start_menu.clone()),
        })
    }

    fn keyboard(&self, _: &'static Keyboard) {}

    fn power(&self, _: Power) {}

    fn log(&self, _: Option<&str>) -> String {
        "$ sfdisk --wipe always /dev/nvme0n1\n$ cryptsetup luksFormat --type luks2 /dev/nvme0n1p2\n\
         $ pacstrap -c -C /opt/enzimos-server/pacman.conf /mnt base linux\n\
         error: could not write to the disk (Input/output error)\n"
            .into()
    }

    fn has_tpm(&self) -> bool {
        self.case != "no-tpm"
    }
}
