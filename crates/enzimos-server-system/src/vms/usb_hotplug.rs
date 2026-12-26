//! Live USB hot-plug and automatic reconnection for running VMs.
//!
//! Each running VM has a session set of tracked USB devices (both persistent
//! entries from `vm.json` and live-attached entries for the current run only).
//! When a tracked USB device disconnects and comes back on the host, the udev
//! monitor re-attaches it via `virsh attach-device --live` automatically. When
//! the VM stops, all live-attached entries are forgotten.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use enzimos_server_protocol::{UsbDevice, VmState, VmUsb, VmUsbAttachment};
use enzimos_server_vms::usb::{
    UsbAction, UsbMatcher, UsbSessionState, live_hostdev_xml, parse_udev_block,
};

use super::{RUNTIME_DIR, Vms, virsh, write_private};
use crate::operation::Refusal;

const SESSION_FILE: &str = "/run/enzimos-server-system/vms/usb-session.json";

/// Thread-safe holder for per-VM live USB sessions.
pub struct UsbHotplug {
    state: Mutex<UsbSessionState>,
}

impl Default for UsbHotplug {
    fn default() -> Self {
        let initial = std::fs::read(SESSION_FILE)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self {
            state: Mutex::new(initial),
        }
    }
}

impl UsbHotplug {
    fn persist(state: &UsbSessionState) {
        if std::fs::create_dir_all(RUNTIME_DIR).is_ok()
            && let Ok(bytes) = serde_json::to_vec_pretty(state)
        {
            let _ = write_private(SESSION_FILE, &bytes);
        }
    }

    pub fn on_vm_start(&self, vm: &str, persistent: &[VmUsb], plugged: &[UsbDevice]) {
        let mut s = self.state.lock().expect("usb session lock");
        s.on_vm_start(vm, persistent, plugged);
        Self::persist(&s);
    }

    pub fn on_vm_stop(&self, vm: &str) {
        let mut s = self.state.lock().expect("usb session lock");
        s.on_vm_stop(vm);
        Self::persist(&s);
    }

    pub fn prune_stopped(&self, running_vms: &[String]) {
        let mut s = self.state.lock().expect("usb session lock");
        let before = s.vms.len();
        s.prune_stopped(running_vms);
        if s.vms.len() != before {
            Self::persist(&s);
        }
    }

    pub fn attachments_for(&self, vm: &str) -> Vec<VmUsbAttachment> {
        self.state
            .lock()
            .expect("usb session lock")
            .attachments_for(vm)
    }

    pub fn owner_of(&self, dev: &UsbDevice) -> Option<String> {
        self.state
            .lock()
            .expect("usb session lock")
            .owner_of(dev)
            .map(str::to_owned)
    }

    pub fn has_tracked(&self) -> bool {
        !self.state.lock().expect("usb session lock").vms.is_empty()
    }
}

fn run_virsh_device(action: &str, vm: &str, bus: u32, device: u32) -> Result<(), Refusal> {
    std::fs::create_dir_all(RUNTIME_DIR)
        .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    let file = format!("{RUNTIME_DIR}/usb-{vm}-{bus}-{device}.xml");
    let xml = live_hostdev_xml(bus, device);
    write_private(&file, xml.as_bytes())?;
    let res = virsh("vm-usb-failed", &[action, vm, &file, "--live"]);
    let _ = std::fs::remove_file(&file);
    res.map(|_| ())
}

/// Live-attaches a plugged-in USB device to a running VM for this run only.
pub fn attach_live(vms: &Vms, vm: &str, matcher: &UsbMatcher) -> Result<VmUsbAttachment, Refusal> {
    if vms.state(vm) != VmState::Running {
        return Err(Refusal(
            "vm-not-running",
            format!("{vm} is not running; start it first or add the device permanently while off"),
        ));
    }
    let configs = vms.configs();
    let plugged = vms.usb_devices(&configs);
    let matches: Vec<&UsbDevice> = plugged.iter().filter(|d| matcher.matches(d)).collect();
    let dev = match matches.as_slice() {
        [] => {
            return Err(Refusal(
                "device-not-found",
                format!(
                    "USB device {}:{} is not plugged in",
                    matcher.vendor_id, matcher.product_id
                ),
            ));
        }
        [one] => *one,
        many => {
            return Err(Refusal(
                "usb-ambiguous",
                format!(
                    "{} plugged-in devices match {}:{}; select a specific port",
                    many.len(),
                    matcher.vendor_id,
                    matcher.product_id
                ),
            ));
        }
    };
    if let Some(owner) = dev.used_by.iter().find(|owner| *owner != vm) {
        return Err(Refusal(
            "device-busy",
            format!("{} is assigned to {owner}", dev.name),
        ));
    }
    if let Some(why) = &dev.host_use {
        return Err(Refusal(
            "passthrough-refused",
            format!("{} cannot be given to a VM: {why}", dev.name),
        ));
    }
    if dev.bus == 0 || dev.device == 0 {
        return Err(Refusal(
            "device-not-found",
            format!("{} has no active USB bus address", dev.name),
        ));
    }
    reserve_disks(vms, vm)?;
    // Atomically reserve the device under the session lock before calling
    // virsh so concurrent attaches from two VMs cannot both succeed.
    let inserted_new = {
        let mut s = vms.usb_sessions.state.lock().expect("usb session lock");
        let inserted = s.try_reserve_live(vm, dev).map_err(|owner| {
            Refusal(
                "device-busy",
                format!("{} is currently attached to running VM {owner}", dev.name),
            )
        })?;
        UsbHotplug::persist(&s);
        inserted
    };
    if let Err(e) = run_virsh_device("attach-device", vm, dev.bus, dev.device) {
        let mut s = vms.usb_sessions.state.lock().expect("usb session lock");
        s.rollback_live_reservation(vm, dev, inserted_new);
        UsbHotplug::persist(&s);
        return Err(e);
    }
    let s = vms.usb_sessions.state.lock().expect("usb session lock");
    let att = s
        .attachments_for(vm)
        .into_iter()
        .find(|a| a.bus == dev.bus && a.device == dev.device)
        .unwrap_or(VmUsbAttachment {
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
    Ok(att)
}

/// Live-detaches a USB device from a running VM and stops auto-reconnecting it
/// for this run.
pub fn detach_live(vms: &Vms, vm: &str, matcher: &UsbMatcher) -> Result<(), Refusal> {
    if vms.state(vm) != VmState::Running {
        return Err(Refusal("vm-not-running", format!("{vm} is not running")));
    }
    {
        let mut state = vms.usb_sessions.state.lock().expect("usb session lock");
        let mut next = state.clone();
        if let Some(att) = next.record_detach(vm, matcher) {
            if att.connected {
                run_virsh_device("detach-device", vm, att.bus, att.device)?;
            }
            *state = next;
            UsbHotplug::persist(&state);
            return Ok(());
        }
    }
    // Fallback: device wasn't in our session map (e.g. attached before daemon
    // restart), try matching against plugged devices and detaching by bus/dev.
    let configs = vms.configs();
    let plugged = vms.usb_devices(&configs);
    if let Some(dev) = plugged.iter().find(|d| matcher.matches(d))
        && dev.bus > 0
        && dev.device > 0
    {
        run_virsh_device("detach-device", vm, dev.bus, dev.device)?;
        return Ok(());
    }
    Err(Refusal(
        "device-not-found",
        "that USB device is not attached to this VM".into(),
    ))
}

/// Reconciles tracked USB sessions with currently plugged host USB devices and
/// running VMs, executing any needed live attach/detach calls.
pub fn reconcile(vms: &Vms) {
    if !vms.usb_sessions.has_tracked() {
        return;
    }
    let Some(states) = vms.try_states() else {
        return;
    };
    let running: Vec<String> = states
        .into_iter()
        .filter(|(_, st)| matches!(st, VmState::Running | VmState::Paused))
        .map(|(n, _)| n)
        .collect();
    let configs = vms.configs();
    let plugged = vms.usb_devices(&configs);
    let actions = {
        let mut s = vms.usb_sessions.state.lock().expect("usb session lock");
        let a = s.reconcile(&plugged, &running);
        UsbHotplug::persist(&s);
        a
    };
    for action in actions {
        match action {
            UsbAction::Detach {
                vm,
                bus,
                device,
                name,
            } => {
                tracing::info!(%vm, %name, bus, device, "USB device unplugged; detaching from running VM");
                let _ = run_virsh_device("detach-device", &vm, bus, device);
            }
            UsbAction::Attach {
                vm,
                bus,
                device,
                name,
            } => {
                tracing::info!(%vm, %name, bus, device, "USB device reconnected; re-attaching to running VM");
                let lock = vms.guards.vm(&vm);
                let _held = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Err(e) = reserve_disks(vms, &vm)
                    .and_then(|_| run_virsh_device("attach-device", &vm, bus, device))
                {
                    tracing::warn!(%vm, %name, %e, "USB auto-reconnect failed; will retry");
                    let mut s = vms.usb_sessions.state.lock().expect("usb session lock");
                    s.mark_attach_failed(&vm, bus, device);
                    UsbHotplug::persist(&s);
                }
            }
        }
    }
}

/// Spawns the host udev USB monitor and periodic reconciliation safety loop.
pub fn spawn_monitor(vms: Vms) {
    // 1. udevadm monitor thread for instant USB add/remove detection.
    let udev_vms = vms.clone();
    std::thread::Builder::new()
        .name("vm-usb-udev".into())
        .spawn(move || {
            loop {
                if !Path::new("/sys/bus/usb/devices").exists() {
                    std::thread::sleep(Duration::from_secs(10));
                    continue;
                }
                let child = Command::new("udevadm")
                    .args(["monitor", "--udev", "--subsystem-match=usb", "--property"])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn();
                let Ok(mut child) = child else {
                    std::thread::sleep(Duration::from_secs(10));
                    continue;
                };
                if let Some(stdout) = child.stdout.take() {
                    let reader = BufReader::new(stdout);
                    let mut block = String::new();
                    for line in reader.lines().map_while(Result::ok) {
                        if line.trim().is_empty() {
                            if let Some(ev) = parse_udev_block(&block) {
                                tracing::debug!(
                                    action = %ev.action,
                                    port = %ev.port,
                                    vid = %ev.vendor_id,
                                    pid = %ev.product_id,
                                    "udev USB event"
                                );
                                // Short settle delay so sysfs attributes are populated.
                                if ev.action == "add" {
                                    std::thread::sleep(Duration::from_millis(200));
                                }
                                reconcile(&udev_vms);
                            }
                            block.clear();
                        } else {
                            block.push_str(&line);
                            block.push('\n');
                        }
                    }
                }
                let _ = child.wait();
                std::thread::sleep(Duration::from_secs(5));
            }
        })
        .ok();

    // 2. Periodic safety reconcile (prunes stopped VMs and catches missed events).
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let v = vms.clone();
            let _ = tokio::task::spawn_blocking(move || reconcile(&v)).await;
        }
    });
}

fn reserve_disks(vms: &Vms, vm: &str) -> Result<(), Refusal> {
    let (config, _) = vms.find(vm)?;
    super::disks::publish(&vms.storage, &config, || Ok(()))
}
