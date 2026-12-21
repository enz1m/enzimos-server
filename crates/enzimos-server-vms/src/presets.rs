//! Starting points for new VMs. The dashboard fills its form from these and
//! the administrator can change anything before creating the VM.

use enzimos_server_protocol::{
    VmAutostart, VmCdrom, VmConfig, VmCpu, VmDisk, VmDiskBus, VmDiskSource, VmFirmware,
    VmImageFormat, VmMemory, VmNetwork, VmNetworkMode, VmNicModel, VmOs,
};

use crate::GIB;

/// The ISO the Windows preset attaches as a second drive when the library
/// has one: the virtio drivers, so the installer can see virtio disks.
pub fn is_virtio_driver_iso(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("virtio-win") && lower.ends_with(".iso")
}

/// Where the virtio-win driver ISO is published.
pub const VIRTIO_WIN_URL: &str =
    "https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/stable-virtio/virtio-win.iso";

/// A preset configuration. `pool` and `name` are filled in by the caller;
/// `install_iso` goes in the first drive, and for Windows a driver ISO in the
/// library goes in the second. With the drivers, Windows gets virtio disks
/// and network; without them, SATA and e1000e, which its installer knows.
pub fn preset(os: VmOs, name: &str, pool: &str, install_iso: &str, library: &[String]) -> VmConfig {
    let drivers = library.iter().find(|n| is_virtio_driver_iso(n)).cloned();
    let (firmware, tpm, sockets, cores, threads, memory, disk, bus, nic) = match os {
        VmOs::Windows11 => {
            let (bus, nic) = if drivers.is_some() {
                (VmDiskBus::Virtio, VmNicModel::Virtio)
            } else {
                (VmDiskBus::Sata, VmNicModel::E1000e)
            };
            (
                VmFirmware::UefiSecureBoot,
                true,
                1,
                2,
                2,
                8 * GIB,
                80 * GIB,
                bus,
                nic,
            )
        }
        VmOs::Linux => (
            VmFirmware::Uefi,
            false,
            1,
            2,
            1,
            4 * GIB,
            32 * GIB,
            VmDiskBus::Virtio,
            VmNicModel::Virtio,
        ),
        VmOs::Generic => (
            VmFirmware::Uefi,
            false,
            1,
            2,
            1,
            2 * GIB,
            20 * GIB,
            VmDiskBus::Sata,
            VmNicModel::E1000e,
        ),
    };
    let mut cdroms = vec![VmCdrom {
        iso: install_iso.to_owned(),
        sha256: String::new(),
        transfer: String::new(),
    }];
    if os == VmOs::Windows11
        && let Some(drivers) = drivers
    {
        cdroms.push(VmCdrom {
            iso: drivers,
            sha256: String::new(),
            transfer: String::new(),
        });
    }
    VmConfig {
        name: name.to_owned(),
        description: String::new(),
        uuid: String::new(),
        os,
        pool: pool.to_owned(),
        firmware,
        tpm,
        cpu: VmCpu {
            sockets,
            cores,
            threads,
            pinning: Vec::new(),
        },
        memory: VmMemory {
            max_bytes: memory,
            current_bytes: memory,
            balloon: os != VmOs::Windows11,
            hugepages: false,
        },
        disks: vec![VmDisk {
            id: "disk0".into(),
            bus,
            source: VmDiskSource::Volume {
                size_bytes: disk,
                format: VmImageFormat::Raw,
            },
        }],
        cdroms,
        networks: vec![VmNetwork {
            mode: VmNetworkMode::Nat,
            mac: String::new(),
            model: nic,
        }],
        pci: Vec::new(),
        mdev: Vec::new(),
        usb: Vec::new(),
        graphics: enzimos_server_protocol::VmGraphics::default(),
        shared_folders: Vec::new(),
        autostart: VmAutostart {
            enabled: false,
            order: 10,
            delay_seconds: 0,
        },
        template: false,
        console_loss_accepted: false,
        backup_schedule: None,
        created_at: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_meets_its_hardware_requirements() {
        let c = preset(VmOs::Windows11, "win11", "tank", "Win11.iso", &[]);
        assert_eq!(c.firmware, VmFirmware::UefiSecureBoot);
        assert!(c.tpm);
        // Windows 11 asks for two cores, 4 GB and 64 GB at least.
        assert!(c.cpu.sockets * c.cpu.cores * c.cpu.threads >= 2);
        assert!(c.memory.max_bytes >= 4 * GIB);
        assert!(
            matches!(c.disks[0].source, VmDiskSource::Volume { size_bytes, .. } if size_bytes >= 64 * GIB)
        );
        // Without drivers, devices its installer knows.
        assert_eq!(c.disks[0].bus, VmDiskBus::Sata);
        assert_eq!(c.networks[0].model, VmNicModel::E1000e);
        assert_eq!(c.cdroms.len(), 1);
    }

    #[test]
    fn windows_uses_virtio_with_the_driver_iso() {
        let library = vec!["ubuntu.iso".to_owned(), "virtio-win-0.1.285.iso".to_owned()];
        let c = preset(VmOs::Windows11, "win11", "tank", "Win11.iso", &library);
        assert_eq!(c.disks[0].bus, VmDiskBus::Virtio);
        assert_eq!(c.cdroms[1].iso, "virtio-win-0.1.285.iso");
    }

    #[test]
    fn linux_is_virtio_and_ballooned() {
        let c = preset(VmOs::Linux, "deb", "tank", "debian.iso", &[]);
        assert_eq!((c.firmware, c.tpm), (VmFirmware::Uefi, false));
        assert_eq!(c.disks[0].bus, VmDiskBus::Virtio);
        assert!(c.memory.balloon);
        assert_eq!(c.cdroms[0].iso, "debian.iso");
    }
}
