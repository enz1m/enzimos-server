//! USB passthrough identity matching, live hot-plug XML generation, udev
//! event parsing, and per-VM session tracking with auto-reconnect.
//!
//! Everything here is pure so the reconnect state machine and udev event
//! parser are unit-tested without real USB hardware or libvirt.

use std::collections::BTreeMap;
use std::fmt::Write;

use enzimos_server_protocol::{UsbDevice, VmUsb, VmUsbAttachment};
use serde::{Deserialize, Serialize};

/// Unique matcher for a USB device.
///
/// Priority:
/// 1. `(vendor_id, product_id, serial)` when `serial` is non-empty (survives
///    plugging the same device into a different port).
/// 2. `(vendor_id, product_id, port)` when `port` is non-empty (disambiguates
///    identical serial-less devices by physical port).
/// 3. `(vendor_id, product_id)` for legacy entries without serial or port.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UsbMatcher {
    pub vendor_id: String,
    pub product_id: String,
    #[serde(default)]
    pub serial: String,
    #[serde(default)]
    pub port: String,
}

impl UsbMatcher {
    pub fn from_config(u: &VmUsb) -> Self {
        Self {
            vendor_id: u.vendor_id.clone(),
            product_id: u.product_id.clone(),
            serial: u.serial.clone(),
            port: u.port.clone(),
        }
    }

    pub fn from_device(d: &UsbDevice) -> Self {
        Self {
            vendor_id: d.vendor_id.clone(),
            product_id: d.product_id.clone(),
            serial: d.serial.clone(),
            port: d.port.clone(),
        }
    }

    /// Whether `dev` is the same physical device this matcher identifies.
    pub fn matches(&self, dev: &UsbDevice) -> bool {
        if self.vendor_id != dev.vendor_id || self.product_id != dev.product_id {
            return false;
        }
        if !self.serial.is_empty() {
            return dev.serial == self.serial;
        }
        if !self.port.is_empty() {
            return dev.port == self.port;
        }
        true
    }

    /// Whether two matchers refer to the same device identity.
    pub fn same_identity(&self, other: &Self) -> bool {
        if self.vendor_id != other.vendor_id || self.product_id != other.product_id {
            return false;
        }
        if !self.serial.is_empty() && !other.serial.is_empty() {
            return self.serial == other.serial;
        }
        if !self.port.is_empty() && !other.port.is_empty() {
            return self.port == other.port;
        }
        self.serial.is_empty()
            && other.serial.is_empty()
            && self.port.is_empty()
            && other.port.is_empty()
    }
}

/// Which plugged-in device each of a VM's USB entries gets, `None` for one
/// that isn't plugged in. Entries for identical devices get one each. `Err`
/// is the entry whose device can't be told: more identical devices are
/// plugged in than the VM is given.
pub fn assign<'a>(
    entries: &[VmUsb],
    plugged: &'a [UsbDevice],
) -> Result<Vec<Option<&'a UsbDevice>>, usize> {
    let exact = |u: &VmUsb| !u.serial.is_empty() || !u.port.is_empty();
    let mut out: Vec<Option<&UsbDevice>> = vec![None; entries.len()];
    // Those that name one device first, so the others don't get it.
    for named in [true, false] {
        for (i, want) in entries.iter().enumerate() {
            if exact(want) != named {
                continue;
            }
            let matcher = UsbMatcher::from_config(want);
            let free: Vec<&UsbDevice> = plugged
                .iter()
                .filter(|d| matcher.matches(d))
                .filter(|d| !out.iter().flatten().any(|t| std::ptr::eq(*t, *d)))
                .collect();
            let same = entries[i..]
                .iter()
                .filter(|o| UsbMatcher::from_config(o) == matcher)
                .count();
            if free.len() > same {
                return Err(i);
            }
            out[i] = free.first().copied();
        }
    }
    Ok(out)
}

/// Renders a `<hostdev>` XML fragment for `virsh attach-device --live` or
/// `virsh detach-device --live`.
///
/// Using `<address bus='...' device='...'/>` targets the exact plugged-in
/// device even when two identical VID:PID devices are present on the host.
pub fn live_hostdev_xml(bus: u32, device: u32) -> String {
    let mut xml = String::new();
    let _ = writeln!(xml, "<hostdev mode='subsystem' type='usb' managed='yes'>");
    let _ = writeln!(xml, "  <source>");
    let _ = writeln!(xml, "    <address bus='{bus}' device='{device}'/>");
    let _ = writeln!(xml, "  </source>");
    let _ = writeln!(xml, "</hostdev>");
    xml
}

/// A parsed USB event from `udevadm monitor --udev --subsystem-match=usb --property`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UdevUsbEvent {
    /// `add` or `remove`.
    pub action: String,
    /// Sysfs port name (`1-4`, `1-4.2`).
    pub port: String,
    pub vendor_id: String,
    pub product_id: String,
    pub serial: String,
    pub bus: u32,
    pub device: u32,
}

/// Parses one property block from `udevadm monitor --udev --subsystem-match=usb --property`.
/// Ignores interface events (`DEVTYPE=usb_interface`) and hubs.
pub fn parse_udev_block(block: &str) -> Option<UdevUsbEvent> {
    let mut props: BTreeMap<&str, &str> = BTreeMap::new();
    for line in block.lines() {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            props.insert(k, v);
        }
    }
    let action = (*props.get("ACTION")?).to_owned();
    if action != "add" && action != "remove" {
        return None;
    }
    if props.get("DEVTYPE").copied() != Some("usb_device") {
        return None;
    }
    let devpath = *props.get("DEVPATH")?;
    let port = devpath.rsplit('/').next()?.to_owned();
    if port.is_empty() || port.contains(':') || port.starts_with("usb") {
        return None;
    }
    let vendor_id = props
        .get("ID_VENDOR_ID")
        .copied()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let product_id = props
        .get("ID_MODEL_ID")
        .copied()
        .unwrap_or_default()
        .to_ascii_lowercase();
    // On remove events, udev sometimes omits ID_VENDOR_ID/ID_MODEL_ID and only
    // provides PRODUCT=vid/pid/bcd.
    let (vendor_id, product_id) = if vendor_id.is_empty() || product_id.is_empty() {
        if let Some(prod) = props.get("PRODUCT") {
            let mut parts = prod.split('/');
            let v = parts
                .next()
                .and_then(|h| u16::from_str_radix(h, 16).ok())
                .map(|n| format!("{n:04x}"))
                .unwrap_or(vendor_id);
            let p = parts
                .next()
                .and_then(|h| u16::from_str_radix(h, 16).ok())
                .map(|n| format!("{n:04x}"))
                .unwrap_or(product_id);
            (v, p)
        } else {
            (vendor_id, product_id)
        }
    } else {
        (vendor_id, product_id)
    };
    let serial = props
        .get("ID_SERIAL_SHORT")
        .copied()
        .unwrap_or_default()
        .to_owned();
    let bus = props
        .get("BUSNUM")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let device = props
        .get("DEVNUM")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    Some(UdevUsbEvent {
        action,
        port,
        vendor_id,
        product_id,
        serial,
        bus,
        device,
    })
}

/// Action the host service should execute against libvirt in response to a
/// USB hot-plug / reconnect event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbAction {
    Attach {
        vm: String,
        bus: u32,
        device: u32,
        name: String,
    },
    Detach {
        vm: String,
        bus: u32,
        device: u32,
        name: String,
    },
}

/// Per-VM runtime session tracker for live USB attachments and auto-reconnect.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsbSessionState {
    pub vms: BTreeMap<String, Vec<VmUsbAttachment>>,
}

impl UsbSessionState {
    /// Seeds a VM's session set when it starts from its persistent `VmConfig.usb`.
    pub fn on_vm_start(&mut self, vm: &str, persistent: &[VmUsb], plugged: &[UsbDevice]) {
        let mut entries = Vec::new();
        let found = assign(persistent, plugged).unwrap_or_else(|_| vec![None; persistent.len()]);
        for (want, found) in persistent.iter().zip(found) {
            entries.push(VmUsbAttachment {
                vendor_id: want.vendor_id.clone(),
                product_id: want.product_id.clone(),
                name: want.name.clone(),
                serial: if !want.serial.is_empty() {
                    want.serial.clone()
                } else {
                    found.map(|d| d.serial.clone()).unwrap_or_default()
                },
                port: if !want.port.is_empty() {
                    want.port.clone()
                } else {
                    found.map(|d| d.port.clone()).unwrap_or_default()
                },
                bus: found.map(|d| d.bus).unwrap_or(0),
                device: found.map(|d| d.device).unwrap_or(0),
                persistent: true,
                connected: found.is_some(),
                auto_reconnect: true,
            });
        }
        if entries.is_empty() {
            self.vms.remove(vm);
        } else {
            self.vms.insert(vm.to_owned(), entries);
        }
    }

    /// Forgets all live-attached and session-tracked USB devices when a VM stops.
    pub fn on_vm_stop(&mut self, vm: &str) {
        self.vms.remove(vm);
    }

    /// Prunes any VMs that are no longer in `running_vms`.
    pub fn prune_stopped(&mut self, running_vms: &[String]) {
        self.vms.retain(|vm, _| running_vms.contains(vm));
    }

    /// Returns which running VM (if any) currently holds `dev` in its session set.
    pub fn owner_of(&self, dev: &UsbDevice) -> Option<&str> {
        for (vm, list) in &self.vms {
            if list.iter().any(|a| {
                let m = UsbMatcher {
                    vendor_id: a.vendor_id.clone(),
                    product_id: a.product_id.clone(),
                    serial: a.serial.clone(),
                    port: a.port.clone(),
                };
                m.matches(dev)
            }) {
                return Some(vm.as_str());
            }
        }
        None
    }

    /// Atomically reserves a plugged-in USB device for `vm` before running
    /// `virsh attach-device`. Returns `Err(other_vm)` if another VM already
    /// holds the device, or `Ok(true)` if a new reservation entry was added
    /// (so callers can roll it back on `virsh` failure).
    pub fn try_reserve_live(&mut self, vm: &str, dev: &UsbDevice) -> Result<bool, String> {
        if let Some(owner) = self.owner_of(dev)
            && owner != vm
        {
            return Err(owner.to_owned());
        }
        let matcher = UsbMatcher::from_device(dev);
        let existed = self.vms.get(vm).is_some_and(|list| {
            list.iter().any(|a| {
                let m = UsbMatcher {
                    vendor_id: a.vendor_id.clone(),
                    product_id: a.product_id.clone(),
                    serial: a.serial.clone(),
                    port: a.port.clone(),
                };
                m.same_identity(&matcher)
            })
        });
        self.record_live_attach(vm, dev);
        Ok(!existed)
    }

    /// Rolls back a reservation created by [`Self::try_reserve_live`] when
    /// `virsh attach-device` fails.
    pub fn rollback_live_reservation(&mut self, vm: &str, dev: &UsbDevice, inserted_new: bool) {
        let matcher = UsbMatcher::from_device(dev);
        if inserted_new {
            let _ = self.record_detach(vm, &matcher);
        } else if let Some(list) = self.vms.get_mut(vm)
            && let Some(entry) = list.iter_mut().find(|a| {
                let m = UsbMatcher {
                    vendor_id: a.vendor_id.clone(),
                    product_id: a.product_id.clone(),
                    serial: a.serial.clone(),
                    port: a.port.clone(),
                };
                m.same_identity(&matcher)
            })
        {
            entry.connected = false;
        }
    }

    /// Marks an entry as disconnected when an automatic reconnect attach fails
    /// so the UI shows "Waiting to reconnect" and the next reconcile retries.
    pub fn mark_attach_failed(&mut self, vm: &str, bus: u32, device: u32) {
        if let Some(list) = self.vms.get_mut(vm) {
            for entry in list.iter_mut() {
                if entry.bus == bus && entry.device == device {
                    entry.connected = false;
                }
            }
        }
    }

    /// Records a live-attached USB device for a running VM (for this run only).
    pub fn record_live_attach(&mut self, vm: &str, dev: &UsbDevice) {
        let list = self.vms.entry(vm.to_owned()).or_default();
        let matcher = UsbMatcher::from_device(dev);
        if let Some(existing) = list.iter_mut().find(|a| {
            let m = UsbMatcher {
                vendor_id: a.vendor_id.clone(),
                product_id: a.product_id.clone(),
                serial: a.serial.clone(),
                port: a.port.clone(),
            };
            m.same_identity(&matcher)
        }) {
            existing.bus = dev.bus;
            existing.device = dev.device;
            existing.port = dev.port.clone();
            existing.connected = true;
            existing.auto_reconnect = true;
            return;
        }
        list.push(VmUsbAttachment {
            vendor_id: dev.vendor_id.clone(),
            product_id: dev.product_id.clone(),
            name: dev.name.clone(),
            serial: dev.serial.clone(),
            port: dev.port.clone(),
            bus: dev.bus,
            device: dev.device,
            persistent: false,
            connected: true,
            auto_reconnect: true,
        });
    }

    /// Removes a USB device from a running VM's session set (explicit detach:
    /// will NOT auto-reconnect during this run).
    pub fn record_detach(&mut self, vm: &str, matcher: &UsbMatcher) -> Option<VmUsbAttachment> {
        let list = self.vms.get_mut(vm)?;
        let idx = list.iter().position(|a| {
            let m = UsbMatcher {
                vendor_id: a.vendor_id.clone(),
                product_id: a.product_id.clone(),
                serial: a.serial.clone(),
                port: a.port.clone(),
            };
            m.same_identity(matcher)
        })?;
        let removed = list.remove(idx);
        if list.is_empty() {
            self.vms.remove(vm);
        }
        Some(removed)
    }

    /// Reconciles the session state against the currently plugged-in host USB
    /// devices and running VMs. Returns libvirt attach/detach actions to run.
    pub fn reconcile(&mut self, plugged: &[UsbDevice], running_vms: &[String]) -> Vec<UsbAction> {
        self.prune_stopped(running_vms);
        let mut actions = Vec::new();

        for (vm, list) in &mut self.vms {
            for entry in list.iter_mut() {
                let matcher = UsbMatcher {
                    vendor_id: entry.vendor_id.clone(),
                    product_id: entry.product_id.clone(),
                    serial: entry.serial.clone(),
                    port: entry.port.clone(),
                };
                let mut matches = plugged.iter().filter(|d| matcher.matches(d));
                let found = matches.next();
                let available = |dev: &UsbDevice| {
                    dev.host_use.is_none() && dev.used_by.iter().all(|owner| owner == vm)
                };
                if matches.next().is_some() {
                    continue;
                }
                match (entry.connected, found) {
                    // Device was connected, now unplugged: mark disconnected
                    // and ask libvirt to clean up the stale hostdev.
                    (true, None) => {
                        let old_bus = entry.bus;
                        let old_dev = entry.device;
                        entry.connected = false;
                        if old_bus > 0 && old_dev > 0 {
                            actions.push(UsbAction::Detach {
                                vm: vm.clone(),
                                bus: old_bus,
                                device: old_dev,
                                name: entry.name.clone(),
                            });
                        }
                    }
                    // Device was connected, still present, but bus/device changed
                    // (fast unplug/replug between polls): detach old, attach new!
                    (true, Some(dev))
                        if entry.auto_reconnect
                            && (entry.bus != dev.bus || entry.device != dev.device) =>
                    {
                        if entry.bus > 0 && entry.device > 0 {
                            actions.push(UsbAction::Detach {
                                vm: vm.clone(),
                                bus: entry.bus,
                                device: entry.device,
                                name: entry.name.clone(),
                            });
                        }
                        if available(dev) {
                            entry.bus = dev.bus;
                            entry.device = dev.device;
                            entry.port = dev.port.clone();
                            actions.push(UsbAction::Attach {
                                vm: vm.clone(),
                                bus: dev.bus,
                                device: dev.device,
                                name: entry.name.clone(),
                            });
                        } else {
                            entry.connected = false;
                        }
                    }
                    // Device was disconnected and has come back: auto-reconnect!
                    (false, Some(dev)) if entry.auto_reconnect && available(dev) => {
                        entry.bus = dev.bus;
                        entry.device = dev.device;
                        entry.port = dev.port.clone();
                        entry.connected = true;
                        actions.push(UsbAction::Attach {
                            vm: vm.clone(),
                            bus: dev.bus,
                            device: dev.device,
                            name: entry.name.clone(),
                        });
                    }
                    _ => {}
                }
            }
        }
        actions
    }

    pub fn attachments_for(&self, vm: &str) -> Vec<VmUsbAttachment> {
        self.vms.get(vm).cloned().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(vid: &str, pid: &str, port: &str, serial: &str, bus: u32, device: u32) -> UsbDevice {
        UsbDevice {
            vendor_id: vid.into(),
            product_id: pid.into(),
            name: format!("Device {vid}:{pid}"),
            port: port.into(),
            serial: serial.into(),
            bus,
            device,
            speed: "480".into(),
            driver: String::new(),
            host_use: None,
            used_by: Vec::new(),
            live_vm: None,
        }
    }

    #[test]
    fn identical_devices_go_in_together_or_need_a_port() {
        let want = |port: &str| VmUsb {
            vendor_id: "18d1".into(),
            product_id: "4ee7".into(),
            name: "Phone".into(),
            serial: String::new(),
            port: port.into(),
        };
        let plugged = [
            dev("18d1", "4ee7", "1-1", "", 1, 4),
            dev("18d1", "4ee7", "1-2", "", 1, 5),
        ];
        let ports = |entries: &[VmUsb]| {
            assign(entries, &plugged).map(|a| {
                a.iter()
                    .map(|d| d.map(|d| d.port.clone()))
                    .collect::<Vec<_>>()
            })
        };
        let port = |p: &str| Some(p.to_owned());
        assert_eq!(
            ports(&[want(""), want("")]),
            Ok(vec![port("1-1"), port("1-2")])
        );
        assert_eq!(
            ports(&[want(""), want("1-1")]),
            Ok(vec![port("1-2"), port("1-1")])
        );
        assert_eq!(
            ports(&[want(""), want(""), want("")]),
            Ok(vec![port("1-1"), port("1-2"), None])
        );
        assert_eq!(ports(&[want("")]), Err(0));
    }

    #[test]
    fn live_attach_auto_reconnects_and_forgets_on_stop() {
        let mut session = UsbSessionState::default();
        let running = vec!["ha".to_owned()];
        let dongle = dev("10c4", "ea60", "1-6", "ZIG123", 1, 8);

        // Live-attach to running VM:
        session.record_live_attach("ha", &dongle);
        assert_eq!(session.owner_of(&dongle), Some("ha"));
        assert!(!session.attachments_for("ha")[0].persistent);
        assert!(session.attachments_for("ha")[0].connected);

        // Unplug device:
        let actions = session.reconcile(&[], &running);
        assert_eq!(
            actions,
            vec![UsbAction::Detach {
                vm: "ha".into(),
                bus: 1,
                device: 8,
                name: dongle.name.clone(),
            }]
        );
        assert!(!session.attachments_for("ha")[0].connected);

        // Plug back in on a different port & new devnum -> auto-reattaches!
        let dongle_back = dev("10c4", "ea60", "2-3", "ZIG123", 2, 11);
        let mut blocked = dongle_back.clone();
        blocked.host_use = Some("Cannot check disks".into());
        assert!(
            session
                .reconcile(std::slice::from_ref(&blocked), &running)
                .is_empty()
        );
        blocked.host_use = None;
        blocked.used_by.push("other".into());
        assert!(session.reconcile(&[blocked], &running).is_empty());
        let actions = session.reconcile(std::slice::from_ref(&dongle_back), &running);
        assert_eq!(
            actions,
            vec![UsbAction::Attach {
                vm: "ha".into(),
                bus: 2,
                device: 11,
                name: dongle.name.clone(),
            }]
        );
        assert!(session.attachments_for("ha")[0].connected);
        assert_eq!(session.attachments_for("ha")[0].device, 11);

        // VM stops -> live-attached device is forgotten!
        session.on_vm_stop("ha");
        assert!(session.attachments_for("ha").is_empty());
        assert_eq!(session.owner_of(&dongle_back), None);

        // Even if VM starts again without persistent config, device does NOT reattach:
        let actions = session.reconcile(&[dongle_back], &running);
        assert!(actions.is_empty());
    }

    #[test]
    fn explicit_detach_stops_auto_reconnect() {
        let mut session = UsbSessionState::default();
        let running = vec!["vm1".to_owned()];
        let stick = dev("0781", "5583", "2-1", "SANDISK1", 2, 3);
        session.record_live_attach("vm1", &stick);
        let removed = session.record_detach("vm1", &UsbMatcher::from_device(&stick));
        assert!(removed.is_some());
        let actions = session.reconcile(&[stick], &running);
        assert!(actions.is_empty());
    }

    #[test]
    fn two_vm_reservation_prevents_double_claim_and_rolls_back_on_failure() {
        let mut session = UsbSessionState::default();
        let dongle = dev("10c4", "ea60", "1-6", "ZIG99", 1, 8);

        let inserted = session.try_reserve_live("vm-a", &dongle).unwrap();
        assert!(inserted);
        // Second VM is rejected while vm-a holds the reservation.
        assert_eq!(
            session.try_reserve_live("vm-b", &dongle).unwrap_err(),
            "vm-a"
        );
        // If virsh attach-device fails for vm-a, rollback frees the device for vm-b.
        session.rollback_live_reservation("vm-a", &dongle, inserted);
        assert_eq!(session.owner_of(&dongle), None);
        assert!(session.try_reserve_live("vm-b", &dongle).is_ok());
    }

    #[test]
    fn failed_reconnect_marks_disconnected_and_retries() {
        let mut session = UsbSessionState::default();
        let running = vec!["ha".to_owned()];
        let dongle = dev("10c4", "ea60", "1-6", "ZIG1", 1, 5);
        session.record_live_attach("ha", &dongle);
        // Unplug:
        let _ = session.reconcile(&[], &running);
        assert!(!session.attachments_for("ha")[0].connected);
        // Replug on new bus/devnum -> reconcile emits Attach:
        let back = dev("10c4", "ea60", "1-6", "ZIG1", 1, 9);
        let actions = session.reconcile(std::slice::from_ref(&back), &running);
        assert_eq!(actions.len(), 1);
        // Simulate virsh attach-device failure:
        session.mark_attach_failed("ha", 1, 9);
        assert!(!session.attachments_for("ha")[0].connected);
        // Next reconcile retries Attach!
        let retry = session.reconcile(&[back], &running);
        assert_eq!(
            retry,
            vec![UsbAction::Attach {
                vm: "ha".into(),
                bus: 1,
                device: 9,
                name: dongle.name,
            }]
        );
    }
}
