# Interrupted writer epoch

This is a probe for the guarded M0 Dell harness. It requires the disposable
SPF image, a working run-probe.sh installation and a private m3/epoch directory
in the task store. Never run the guest scripts or the probe directly on a host.

Build the system service and its writer_epoch example with Cargo's dev profile
and features m0-guest. Stage the two executables as enzimos-server-system and
writer_epoch under m3/epoch while holding the fixture lock. Install M1-M3Epoch.sh
under dell/probes and m3epoch.py and m3epoch.sh under guest in the harness.
Run `TIMEOUT=950 bash run-probe.sh M1-M3Epoch` from the workstation harness.
Accept only final=0 with identical before/after host guards.

Each cut creates a new VM and uses the real storage service to create a two-leg
Safe home. The guest-only example commits and verifies the writer decision.
The guest then writes and syncs a witness directly. The host retains its hash,
unplugs one leg, waits for a pause in the watcher and stops all virtual CPUs.
It reconnects the original SCSI backend and resets the guest. The second case
injects failure at the incident write before pausing. Both require a new boot
ID, absence of the incident, read-only storage and rejected writes during
verification, a clean scrub and exact file contents after writable activation.

This checks the storage fence on returning matching replicas. SMB delivery,
repair of divergent legs and power removal require separate tests.
