use std::path::PathBuf;
use std::process::ExitCode;

use enzimos_server_system::apps;
use enzimos_server_system::query::Disks;
use enzimos_server_system::storage::state::StateFiles;
use enzimos_server_system::storage::{
    array, backups, burnin, cache, file_rights, groups, health, import, layout, pools, queries,
    release, replace, shares, smart, snapshots,
};
use enzimos_server_system::vms;
use enzimos_server_system::{BUS_NAME, OBJECT_PATH, Queries, Registry, Service, Store, update};

const USAGE: &str = "usage: enzimos-server-system [--state-dir DIR] [--allow-user NAME]... [--smart-pools UUID/SUBVOLID]\n       enzimos-server-system --initialize-smart-pools UUID/SUBVOLID\n       enzimos-server-system --smart-pool-rescue UUID/SUBVOLID POOL [--recovered]\n       enzimos-server-system --snapshot-tick-at UNIX_SECONDS\n       enzimos-server-system --update-recover | --update-boot-check | --update-preserve-trial\n       enzimos-server-system --burn-in DISK_ID DEVICE write|read";
const SNAPSHOT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5 * 60);

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// The uid of a local account, from the password database.
fn uid_of(name: &str) -> Option<u32> {
    nix::unistd::User::from_name(name)
        .ok()
        .flatten()
        .map(|user| user.uid.as_raw())
}

fn main() -> ExitCode {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--sync-smart-root")
    {
        use enzimos_server_system::storage::smart_pools::{SYNC_DONE, SYNC_FAILED};
        // The socket on stdout carries one request and one result at a time.
        // Stdin shares the writer's original file description and error cursor.
        let socket = std::io::stdout();
        while matches!(rustix::io::read(&socket, &mut [0u8]), Ok(1)) {
            if rustix::fs::syncfs(std::io::stdin()).is_err() {
                return ExitCode::from(SYNC_FAILED);
            }
            if rustix::io::write(&socket, &[SYNC_DONE]).is_err() {
                break;
            }
        }
        return ExitCode::from(SYNC_DONE);
    }
    serve()
}

#[tokio::main]
async fn serve() -> ExitCode {
    if enzimos_server_system::disable_dumps().is_err() {
        return ExitCode::FAILURE;
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let mut state_dir = PathBuf::from("/var/lib/enzimos-server-system");
    let mut users = Vec::new();
    let mut smart_mount = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--stop-smart-workloads" => {
                enzimos_server_system::storage::smart_pools::app_folders::thaw_parity();
                enzimos_server_system::storage::smart_pools::release_arrays();
                enzimos_server_system::storage::smart_pools::keep::leave_safe();
                return match enzimos_server_system::storage::smart_pools::workloads::cleanup() {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        tracing::error!(%e,"Smart workload withdrawal failed");
                        ExitCode::FAILURE
                    }
                };
            }
            "--leave-unfinished-checksums" => {
                use enzimos_server_system::storage::smart_pools::checksums;
                return match checksums::leave_unfinished() {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        tracing::warn!(%e, "the next start reads more than it has to");
                        ExitCode::FAILURE
                    }
                };
            }
            "--vpn-docker" => {
                return match enzimos_server_system::vpn::docker_started() {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("{e}");
                        ExitCode::FAILURE
                    }
                };
            }
            "--network-recover" => {
                return match enzimos_server_system::network::recover_boot() {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("{e}");
                        ExitCode::FAILURE
                    }
                };
            }
            "--update-preserve-trial" => {
                return match update::preserve_trial() {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("{e}");
                        ExitCode::FAILURE
                    }
                };
            }
            "--update-recover" => {
                return match update::recover() {
                    Ok(outcome) => {
                        if let Some(outcome) = outcome {
                            println!("returned to the restore point: {outcome:?}");
                        }
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        ExitCode::FAILURE
                    }
                };
            }
            // From docker.service: let VM traffic through Docker's
            // forwarding policy again after Docker (re)starts.
            "--vm-forwarding" => {
                vms::sync_forwarding_system();
                return ExitCode::SUCCESS;
            }
            // From docker.service, before Docker starts.
            "--clean-after-docker-crash" => {
                enzimos_server_system::apps::runtime::clean_after_crash();
                return ExitCode::SUCCESS;
            }
            // At boot: prints the ids of the pools that ZFS must not open, and
            // opens those of them whose newest copy is there.
            "--pools-to-leave" | "--open-older-pools" => {
                use enzimos_server_system::storage::{silent, zfs_older};
                let state = StateFiles::system();
                let done = if arg == "--pools-to-leave" {
                    zfs_older::not_at_boot(&state)
                        .map(|ids| ids.iter().for_each(|guid| println!("{guid}")))
                } else {
                    silent::recall();
                    zfs_older::open_at_boot(&state)
                };
                return match done {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("{}: {}", e.0, e.1);
                        ExitCode::FAILURE
                    }
                };
            }
            "--remove-mirror-units" => {
                return match enzimos_server_system::storage::mirror::remove_units() {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("{e}");
                        ExitCode::FAILURE
                    }
                };
            }
            // Required by boot-complete.target: the system counts as started
            // once the dashboard and previously working updater answer.
            "--update-boot-check" => {
                update::wait_until_healthy().await;
                return ExitCode::SUCCESS;
            }
            "--check-channel" => {
                return match update::check_channel() {
                    Ok(check) => {
                        println!("{}", serde_json::json!(check));
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        ExitCode::FAILURE
                    }
                };
            }
            "--unlock-pools" => {
                let state = StateFiles::system();
                enzimos_server_system::storage::closed::protect(&state);
                enzimos_server_system::storage::silent::recall_or_look();
                return match enzimos_server_system::storage::pool_crypto::unlock_all_at_boot(&state)
                {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("{}: {}", e.0, e.1);
                        ExitCode::FAILURE
                    }
                };
            }
            _ => {}
        }
        match (arg.as_str(), args.next()) {
            ("--smart-folder-check" | "--smart-folder-stop", Some(id)) => {
                use enzimos_server_system::storage::smart_pools::readiness;
                let result = if arg == "--smart-folder-check" {
                    readiness::check(&id)
                } else {
                    readiness::withdraw(&id)
                };
                return match result {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("{e}");
                        ExitCode::FAILURE
                    }
                };
            }
            ("--smart-pool-rescue", Some(spec)) => {
                use enzimos_server_system::storage::smart_pools;
                let (Ok(mount), Some(pool)) = (smart_pools::backend::mount(&spec), args.next())
                else {
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                };
                let result = match (args.next().as_deref(), args.next()) {
                    (None, None) => smart_pools::Store::rescue(mount, &pool),
                    (Some("--recovered"), None) => smart_pools::Store::recovered(mount, &pool),
                    _ => return ExitCode::from(2),
                };
                return match result {
                    Ok(areas) => {
                        for area in areas.into_iter().filter(|a| a.readable) {
                            println!("{}", smart_pools::activation::path(&pool, &area.id));
                        }
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        ExitCode::FAILURE
                    }
                };
            }
            ("--smart-pools" | "--initialize-smart-pools", Some(spec)) => {
                use enzimos_server_system::storage::smart_pools;
                let Ok(mount) = smart_pools::backend::mount(&spec) else {
                    eprintln!("expected storage filesystem UUID/subvolume ID");
                    return ExitCode::from(2);
                };
                if arg == "--initialize-smart-pools" {
                    return match smart_pools::Store::initialize(mount) {
                        Ok(_) => ExitCode::SUCCESS,
                        Err(e) => {
                            eprintln!("{e}");
                            ExitCode::FAILURE
                        }
                    };
                }
                smart_mount = Some(mount);
            }
            ("--state-dir", Some(dir)) => state_dir = dir.into(),
            ("--allow-user", Some(user)) => users.push(user),
            ("--burn-in", Some(_)) => {
                let a: Vec<String> = std::env::args().skip(2).collect();
                if a.len() != 3 {
                    eprintln!("{USAGE}");
                    std::process::exit(2);
                }
                std::process::exit(burnin::run_cli(&a[0], &a[1], &a[2]));
            }
            // Runs the snapshot schedule once as if it were that time: for
            // administrators and tests. The running service is not involved.
            ("--snapshot-tick-at", Some(at)) => {
                let Ok(at) = at.parse::<i64>() else {
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                };
                println!("{}", snapshots::tick(&StateFiles::system(), at));
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let mut allowed = Vec::new();
    for user in &users {
        match uid_of(user) {
            Some(uid) => allowed.push(uid),
            None => {
                eprintln!("no such user: {user}");
                return ExitCode::FAILURE;
            }
        }
    }
    if state_dir == std::path::Path::new("/var/lib/enzimos-server-system")
        && let Err(e) = update::reset::finish(smart_mount.clone())
    {
        tracing::error!(%e,"factory reset cleanup failed");
        return ExitCode::FAILURE;
    }
    let now = unix_now();
    let store = match Store::open(&state_dir.join("operations"), now) {
        Ok(store) => store,
        Err(e) => {
            eprintln!("{}: {e}", state_dir.display());
            return ExitCode::FAILURE;
        }
    };
    enzimos_server_system::storage::silent::recall();
    enzimos_server_system::storage::smart_pools::release_arrays();
    std::thread::spawn(enzimos_server_system::storage::silent::watch);
    if let Some(mount) = smart_mount.clone() {
        use enzimos_server_system::storage::smart_pools;
        enzimos_server_system::storage::inventory::protect_smart(mount.clone());
        // Before the first folder is there, so that no program writes to one
        // with an old limit for long.
        let watched = mount.clone();
        std::thread::spawn(move || smart_pools::keep::watch(&watched));
        let watched = mount.clone();
        std::thread::spawn(move || smart_pools::silent_disk::watch(&watched));
        if smart_pools::readiness::writer_build()
            && let Err(e) = smart_pools::writers::cohort::start(mount.clone())
        {
            tracing::warn!(%e,"Smart SMB admission unavailable");
        }
        let result = smart_pools::Store::open(mount).and_then(|mut s| {
            s.sweep_staging();
            // Reconstruct per pool so a quarantined pool does not block healthy pools.
            let recon = s.reconstruct_ledger()?;
            for (pool, reason) in &recon.parity_quarantined_pools {
                tracing::warn!(%pool, %reason, "Smart pool parity sets quarantined; Stage A homes remain eligible");
            }
            for pool in s.enrolled_pools()? {
                if let Some(reason) = recon.quarantined_pools.get(&pool) {
                    tracing::error!(%pool, %reason, "Smart pool quarantined by boot admission check");
                    continue;
                }
                if let Err(e) = s.forget_removed_homes(&pool, &StateFiles::system()) {
                    tracing::warn!(%pool,%e,"could not clear removed storage");
                }
                if let Err(e) = s
                    .rollback_enrollment(&pool)
                    .and_then(|_| s.activate_at_start(&pool))
                {
                    tracing::warn!(%pool,%e,"Smart pool offline");
                } else if let Err(e) = s.resume_access_change(&pool) {
                    tracing::warn!(%pool,%e,"interrupted access change not settled");
                }
            }
            if let Err(e) = s.reconstruct_ledger() {
                tracing::error!(%e, "post-activation Smart pool admission ledger reconstruction failed");
            }
            Ok(())
        });
        if let Err(e) = result {
            tracing::warn!(%e,"Smart storage unavailable");
        }
    }
    if state_dir == std::path::Path::new("/var/lib/enzimos-server-system") {
        std::thread::spawn(enzimos_server_system::recovery_key::recover);
    }
    let storage = StateFiles::system();
    if state_dir == std::path::Path::new("/var/lib/enzimos-server-system")
        && let Err(e) = release::clean_units(&storage)
    {
        tracing::warn!(%e,"unfinished array mounts");
    }
    enzimos_server_system::files::recover_staged_restores(&storage);
    enzimos_server_system::files::uploads::recover(storage.clone());
    let apps = apps::Apps::system(storage.clone());
    let vms = vms::Vms::system(storage.clone());
    vms::disks::remember_soon(&storage);
    let registry = Registry::default()
        .with(pools::PoolCreate {
            state: storage.clone(),
        })
        .with(pools::DatasetCreate {
            state: storage.clone(),
        })
        .with(enzimos_server_system::storage::adopt::PoolImport {
            state: storage.clone(),
        })
        .with(import::ImportReadOnly {
            state: storage.clone(),
        })
        .with(import::ImportRelease {
            state: storage.clone(),
        })
        .with(array::ImportAdopt {
            state: storage.clone(),
        })
        .with(array::ArrayParitySet {
            state: storage.clone(),
        })
        .with(health::CheckSchedule {
            state: storage.clone(),
        })
        .with(health::CheckNow {
            state: storage.clone(),
        })
        .with(health::DismissNotRestored {
            state: storage.clone(),
        })
        .with(replace::DiskReplace {
            state: storage.clone(),
        })
        .with(enzimos_server_system::storage::mirror::UseDisks {
            state: storage.clone(),
        })
        .with(enzimos_server_system::storage::mirror::OpenReadOnly {
            state: storage.clone(),
        })
        .with(enzimos_server_system::storage::mirror::CloseReadOnly {
            state: storage.clone(),
        })
        .with(layout::PoolAdd {
            state: storage.clone(),
        })
        .with(layout::PoolAttach {
            state: storage.clone(),
        })
        .with(enzimos_server_system::storage::erase::DiskErase {
            state: storage.clone(),
        })
        .with(layout::PoolRemoveDevice {
            state: storage.clone(),
        })
        .with(layout::PoolDestroy {
            state: storage.clone(),
            apps: apps.clone(),
        })
        .with(cache::CacheAdopt {
            state: storage.clone(),
        })
        .with(file_rights::Open {
            state: storage.clone(),
        })
        .with(file_rights::Undo {
            state: storage.clone(),
        })
        .with(release::ArrayRelease {
            state: storage.clone(),
            apps: apps.clone(),
        })
        .with(burnin::Start {
            state: storage.clone(),
        })
        .with(burnin::Stop)
        .with(smart::TestNow {
            state: storage.clone(),
        })
        .with(enzimos_server_system::network::Change)
        .with(enzimos_server_system::vpn::SettingsSet)
        .with(enzimos_server_system::vpn::PeerRemove)
        .with(enzimos_server_system::power_settings::SettingsSet {
            state: storage.clone(),
        })
        .with(smart::SettingsSet {
            state: storage.clone(),
        })
        .with(shares::ShareSet {
            state: storage.clone(),
        })
        .with(shares::ShareRemove {
            state: storage.clone(),
        })
        .with(groups::GroupSet {
            state: storage.clone(),
        })
        .with(groups::GroupRemove {
            state: storage.clone(),
        })
        .with(snapshots::PolicySet {
            state: storage.clone(),
        })
        .with(apps::AppInstall(apps.clone()))
        .with(enzimos_server_system::config_backup::RestoreRetry(
            apps.clone(),
        ))
        .with(apps::AppUpdate(apps.clone()))
        .with(apps::AppUpdatePolicySet(apps.clone()))
        .with(apps::AppMove(apps.clone()))
        .with(apps::AppConfigure(apps.clone()))
        .with(enzimos_server_system::power::SystemPower(apps.clone()))
        .with(apps::AppRemove(apps.clone()))
        .with(apps::AppControl(apps.clone()))
        .with(apps::AppsWebPorts(apps.clone()))
        .with(snapshots::DatasetChange {
            state: storage.clone(),
        })
        .with(shares::SmbOptions {
            state: storage.clone(),
        })
        .with(snapshots::SnapshotCreate {
            state: storage.clone(),
        })
        .with(backups::BackupsSetup {
            state: storage.clone(),
        })
        .with(update::SystemUpdate(std::sync::Arc::new(apps.clone())))
        .with(update::SystemRollback(std::sync::Arc::new(apps.clone())))
        .with(update::UpdateSource)
        .with(vms::ops::VmCreate(vms.clone()))
        .with(vms::ops::VmUpdate(vms.clone()))
        .with(vms::ops::VmPower(vms.clone()))
        .with(vms::ops::VmDelete(vms.clone()))
        .with(vms::ops::VmSnapshot(vms.clone()))
        .with(vms::ops::VmSnapshotRollback(vms.clone()))
        .with(vms::ops::VmSnapshotDelete(vms.clone()))
        .with(vms::ops::VmClone(vms.clone()))
        .with(vms::ops::VmBackupNow(vms.clone()))
        .with(vms::ops::VmBackupRestore(vms.clone()))
        .with(vms::ops::VmBackupDelete(vms.clone()))
        .with(vms::ops::VmLibrarySetup(vms.clone()))
        .with(vms::ops::VmBootOptions(vms.clone()))
        .with(vms::ops::VmUsbAttach(vms.clone()))
        .with(vms::ops::VmUsbDetach(vms.clone()))
        .with(vms::ops::VmImport(vms.clone()))
        .with(vms::ops::VmMediaDelete(vms.clone()))
        .with(vms::disks::VmDiskFree(vms.clone()));
    let console = vms::console::Console::new(vms.clone(), allowed.clone());
    let (registry, queries) = enzimos_server_system::storage::smart_pools::backend::register(
        registry,
        Queries::default(),
        &storage,
        smart_mount.clone(),
    );
    let smart_status = queries.get("smart-pool-status");
    let (service, worker) = Service::new(store, registry, allowed);
    let service = service
        .with_smart_mount(smart_mount.clone())
        .with_storage(storage.clone())
        .with_apps(apps.clone())
        .with_vms(vms.clone())
        .with_queries(
            queries
                .with(Disks)
                .with(queries::Storage {
                    state: storage.clone(),
                })
                .with(queries::SharesServed {
                    state: storage.clone(),
                })
                .with(health::NotRestored {
                    state: storage.clone(),
                })
                .with(queries::TimeZone)
                .with(enzimos_server_system::boot::BootSecurity)
                .with(update::UpdateStatus)
                .with(update::UpdateCheck)
                .with(apps::AppsQuery(apps.clone()))
                .with(apps::custom::Summary)
                .with(apps::DetailsQuery(apps.clone()))
                .with(apps::IconQuery(apps.clone()))
                .with(apps::ScreenshotQuery(apps.clone()))
                .with(enzimos_server_system::power::LogsQuery)
                .with(burnin::List)
                .with(enzimos_server_system::config_backup::CheckQuery(
                    apps.clone(),
                ))
                .with(enzimos_server_system::config_backup::StatusQuery)
                .with(enzimos_server_system::network::NetworkQuery)
                .with(enzimos_server_system::network::BridgesQuery)
                .with(enzimos_server_system::vpn::VpnQuery)
                .with(enzimos_server_system::automation::FailuresQuery)
                .with(enzimos_server_system::ups::StatusQuery(
                    std::sync::Arc::new(enzimos_server_system::ups::Store::system()),
                ))
                .with(enzimos_server_system::diagnostics::DiagnosticsQuery {
                    state: storage.clone(),
                    smart_status,
                })
                .with(smart::DetailsQuery {
                    state: storage.clone(),
                })
                .with(enzimos_server_system::power_settings::SettingsQuery {
                    state: storage.clone(),
                })
                .with(smart::SettingsQuery {
                    state: storage.clone(),
                })
                .with(apps::containers::Usage::new(apps.clone()))
                .with(apps::FirstLogin(apps.clone()))
                .with(apps::LogsQuery(apps.clone()))
                .with(apps::AiTokensQuery(apps.clone()))
                .with(queries::Snapshots {
                    state: storage.clone(),
                })
                .with(queries::EncryptionPrepare)
                .with(queries::EncryptionConfirm)
                .with(queries::EncryptionPurgeSession)
                .with(queries::PoolUnlock {
                    state: storage.clone(),
                    apps: apps.clone(),
                })
                .with(queries::PoolResealTpm {
                    state: storage.clone(),
                })
                .with(queries::PoolSetPassphrase {
                    state: storage.clone(),
                })
                .with(queries::PoolReplaceKey {
                    state: storage.clone(),
                })
                .with(queries::ArrayKey {
                    state: storage.clone(),
                })
                .with(queries::PoolRotateKey {
                    state: storage.clone(),
                })
                .with(enzimos_server_system::storage::keyed::ImportKey {
                    state: storage.clone(),
                })
                .with(queries::ReplicationRestoreEncrypted {
                    state: storage.clone(),
                })
                .with(vms::queries::VmsQuery(vms.clone()))
                .with(vms::queries::VmQuery(vms.clone()))
                .with(vms::queries::HostQuery(vms.clone()))
                .with(vms::queries::ComputerCheckQuery(vms.clone()))
                .with(vms::queries::StatsQuery(vms.clone()))
                .with(vms::queries::LogsQuery(vms.clone()))
                .with(vms::queries::MediaQuery(vms.clone())),
        );
    // A UPS shutdown that was on its way before a restart is back in hand
    // before anything can change the UPS settings.
    enzimos_server_system::ups::load_pending(&enzimos_server_system::ups::Store::system());
    if state_dir == std::path::Path::new("/var/lib/enzimos-server-system")
        && let Err(e) = enzimos_server_system::ups::migrate_users()
    {
        tracing::warn!(%e,"UPS permission migration failed");
    }
    let automation_ready = state_dir == std::path::Path::new("/var/lib/enzimos-server-system")
        && matches!(
            tokio::task::spawn_blocking(enzimos_server_system::automation::reconcile).await,
            Ok(Ok(()))
        );
    // Before anybody can ask for a new run.
    enzimos_server_system::cloud::clean_up();
    let built = zbus::connection::Builder::system()
        .serve_at(OBJECT_PATH, service)
        .serve_at(OBJECT_PATH, console)
        .name(BUS_NAME)
        .build()
        .await;
    let connection = match built {
        Ok(connection) => connection,
        Err(e) => {
            eprintln!("cannot join the system bus: {e}");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!("serving {BUS_NAME}");
    enzimos_server_system::storage::smart_pools::keep::start_clearing();
    if let Some(mount) = smart_mount.clone() {
        tokio::spawn(async move {
            loop {
                let m = mount.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    enzimos_server_system::storage::smart_pools::activation::resume_fast_mirrors(m)
                })
                .await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        });
    }
    if state_dir == std::path::Path::new("/var/lib/enzimos-server-system") {
        tokio::task::spawn_blocking(|| {
            if let Err(e) = enzimos_server_system::ssh::reconcile() {
                tracing::warn!("SSH unavailable: {e}");
            }
            if let Err(e) = enzimos_server_system::rooms::reconcile() {
                tracing::warn!("Agent programs unavailable: {e}");
            }
        });
    }
    if let Some(watch) = smart_mount.clone() {
        tokio::spawn(async move {
            loop {
                let mount = watch.clone();
                let result = tokio::task::spawn_blocking(move || {
                    enzimos_server_system::storage::smart_pools::activation::watch(mount)
                })
                .await;
                if !result.as_ref().is_ok_and(|status| {
                    enzimos_server_system::storage::smart_pools::news("", "loss-watch", status)
                        .is_none()
                }) {
                    tracing::warn!(?result, "Smart loss fence needs attention");
                }
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        });
    }
    if let Some(watch) = smart_mount.clone() {
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                let mount = watch.clone();
                if let Err(e) = tokio::task::spawn_blocking(move || {
                    enzimos_server_system::storage::smart_pools::workloads::watch(mount)
                })
                .await
                {
                    tracing::error!(%e,"Smart workload watchdog failed");
                }
            }
        });
    }
    if smart_mount.is_some() {
        let apps = apps.clone();
        tokio::spawn(async move {
            loop {
                let apps = apps.clone();
                let resumed = tokio::task::spawn_blocking(move || apps.resume_smart()).await;
                if !matches!(resumed, Ok(Ok(()))) {
                    tracing::debug!(?resumed, "apps on Smart Pools not checked");
                }
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        });
    }
    {
        let (mount, state) = (smart_mount.clone(), storage.clone());
        std::thread::spawn(move || {
            enzimos_server_system::storage::error_time::watch(mount.as_ref(), &state)
        });
    }
    let smart_mount_shutdown = smart_mount.clone();
    let scheduled = storage.clone();
    let maintenance_task = smart_mount.map(|mount| {
        tokio::spawn(async move {
            // Folders that a power cut closed wait for the first round.
            let mut pause = 10;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(pause)).await;
                pause = 60;
                let (mount, state) = (mount.clone(), scheduled.clone());
                let result = tokio::task::spawn_blocking(move || {
                    use enzimos_server_system::storage::{now, smart_pools};
                    let kept = smart_pools::pool_check::maintain(&mount, now());
                    smart_pools::schedule::tick(&mount, &state, now()).and(kept)
                })
                .await;
                let told = result.as_ref().is_ok_and(|result| {
                    enzimos_server_system::storage::smart_pools::news("", "all", result).is_none()
                });
                if !told {
                    tracing::warn!(?result, "Smart maintenance deferred");
                }
            }
        })
    });
    // Before anything opens a pool, or its apps would stay off.
    {
        let storage = storage.clone();
        let _ = tokio::task::spawn_blocking(move || enzimos_server_system::resume::look(&storage))
            .await;
    }
    {
        let (storage, apps) = (storage.clone(), apps.clone());
        std::thread::spawn(move || release::watch(&storage, &apps));
    }
    // Imports do not survive a reboot (they live under /run); bring the
    // Samba configuration in line with that, after the name is claimed.
    {
        let storage = storage.clone();
        let apps = apps.clone();
        let vms = vms.clone();
        tokio::task::spawn_blocking(move || {
            enzimos_server_system::storage::pools::reconnect(&storage);
            enzimos_server_system::cloud::clean_up_snapshots(&apps, &vms);
            enzimos_server_system::config_backup::on_start(&storage, &apps);
        });
    }
    {
        let storage = storage.clone();
        std::thread::spawn(move || enzimos_server_system::storage::unreadable::watch(&storage));
    }
    // After an update or a return to the restore point, start the apps that were running before
    // it. Guard apps' web ports again (nftables rules do not survive a restart). The VPN's
    // forwarding rules don't survive a restart.
    tokio::task::spawn_blocking(|| {
        if let Err(e) = enzimos_server_system::vpn::refresh() {
            tracing::error!(%e,"VPN unavailable")
        }
    });
    // Disks forget their standby timer when they lose power.
    {
        let storage = storage.clone();
        tokio::task::spawn_blocking(move || {
            enzimos_server_system::power_settings::apply_spin_down(&storage, true);
        });
    }
    {
        let apps = apps.clone();
        tokio::spawn(async move {
            let first = apps.clone();
            let _ = tokio::task::spawn_blocking(move || {
                update::finish_restart();
                apps::guard_host_ports(&first);
                apps::backup::settle_all(&first);
            })
            .await;
            // Docker or a pool can still be starting.
            let mut failed_last_round = std::collections::BTreeSet::new();
            for pause in [5, 10, 20, 40, 80, 120, 120, 120, 120, 120] {
                let apps = apps.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let done =
                        update::start_apps(&mut failed_last_round, |id| apps.start_checked(id));
                    (done, failed_last_round)
                })
                .await;
                let Ok((false, failed)) = result else {
                    break;
                };
                failed_last_round = failed;
                tokio::time::sleep(std::time::Duration::from_secs(pause)).await;
            }
        });
    }
    if state_dir == std::path::Path::new("/var/lib/enzimos-server-system") {
        tokio::task::spawn_blocking(shares::prepare_samba_databases);
        tokio::spawn(async {
            loop {
                let sharing = shares::sharing(&StateFiles::system());
                if let Err(e) = enzimos_server_system::network::discovery::refresh(sharing) {
                    tracing::warn!(%e,"discovery");
                }
                if let Err(e) = enzimos_server_system::network::maintain_bridge().await {
                    tracing::warn!(%e,"bridge rule");
                }
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            }
        });
        tokio::spawn(async {
            loop {
                if let Err(e) = enzimos_server_system::network::recover_expired().await {
                    tracing::warn!(%e,"network recovery");
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
    }
    if state_dir == std::path::Path::new("/var/lib/enzimos-server-system") {
        let apps = apps.clone();
        tokio::spawn(apps::catalogue::keep_current(move || apps.client()));
    }
    if automation_ready {
        tokio::spawn(async {
            loop {
                let _ =
                    tokio::task::spawn_blocking(enzimos_server_system::replication::expire_leases)
                        .await;
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
        tokio::spawn(async move {
            loop {
                let _ =
                    tokio::task::spawn_blocking(enzimos_server_system::replication::watch).await;
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        });
        tokio::spawn(async {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                let _ = tokio::task::spawn_blocking(apps::custom::watch_sizes).await;
            }
        });
        tokio::spawn(async move {
            loop {
                let _ = tokio::task::spawn_blocking(apps::custom::supervise).await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        });
    }
    if automation_ready {
        let (apps, vms) = (apps.clone(), vms.clone());
        tokio::spawn(async move {
            loop {
                let (apps, vms) = (apps.clone(), vms.clone());
                let _ = tokio::task::spawn_blocking(move || {
                    enzimos_server_system::resume::start(&apps, &vms);
                })
                .await;
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        });
    }
    vms::jobs::spawn(&vms);
    let worker = tokio::spawn(worker.run(connection.clone()));
    tokio::spawn(async move {
        if !automation_ready {
            tracing::warn!("Automation scheduling disabled because reconciliation failed");
            return;
        }
        loop {
            let _ = tokio::task::spawn_blocking(enzimos_server_system::automation::tick).await;
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        }
    });
    tokio::spawn(async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let _ = tokio::task::spawn_blocking(enzimos_server_system::automation::terminal::reap)
                .await;
        }
    });
    tokio::spawn(async {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            interval.tick().await;
            enzimos_server_system::storage::encryption::PENDING_SECRETS.sweep_expired();
        }
    });
    let mounts = storage.clone();
    tokio::spawn(async move {
        let mut tick = 0u8;
        loop {
            let state = mounts.clone();
            let run_mounts = tick == 0;
            tick = (tick + 1) % 3;
            let _ = tokio::task::spawn_blocking(move || {
                enzimos_server_system::storage::closed::look(&state);
                enzimos_server_system::storage::array::follow_disks(&state);
                enzimos_server_system::storage::mirror::check(&state);
                enzimos_server_system::resume::look(&state);
                enzimos_server_system::storage::pools::reconnect(&state);
                enzimos_server_system::storage::zfs_return::look(&state);
                enzimos_server_system::storage::array::open_left(&state);
                if run_mounts {
                    vms::disks::remember_soon(&state);
                    enzimos_server_system::storage::mounts::reconnect(&state);
                    shares::retry(&state);
                }
            })
            .await;
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        }
    });
    let schedule = tokio::spawn(async move {
        let mut interval = tokio::time::interval(SNAPSHOT_INTERVAL);
        loop {
            interval.tick().await;
            let storage = storage.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let apps = apps::Apps::system(storage.clone());
                apps::backup::settle_all(&apps);
                apps::backup::tick(&apps, unix_now());
                snapshots::tick(&storage, unix_now());
                shares::expire_recycle(&storage, unix_now());
                health::tick(&storage, unix_now());
                smart::tick(&storage, unix_now());
                enzimos_server_system::storage::layout::reconcile_members(&storage);
                enzimos_server_system::power_settings::apply_spin_down(&storage, false);
                // Docker may have started since: its chains need the VPN's rules.
                if let Err(e) = enzimos_server_system::vpn::refresh() {
                    tracing::error!(%e,"VPN unavailable")
                }
            })
            .await;
        }
    });
    let ups_watch = tokio::spawn(async move {
        let store = enzimos_server_system::ups::Store::system();
        let store = std::sync::Arc::new(store);
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
        loop {
            interval.tick().await;
            let store = store.clone();
            let _ = tokio::task::spawn_blocking(move || {
                enzimos_server_system::ups::tick(&store, unix_now())
            })
            .await;
        }
    });
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("install SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = sigterm.recv() => {}
    }
    enzimos_server_system::storage::smart_pools::writers::cohort::begin_stop();
    enzimos_server_system::storage::smart_pools::release_arrays();
    vms::jobs::stopping();
    let _turn = if enzimos_server_system::update::scheduled_restart_queued() {
        None
    } else {
        tokio::time::timeout(
            std::time::Duration::from_secs(60),
            apps::backup::CHANGE.lock(),
        )
        .await
        .ok()
    };
    worker.abort();
    schedule.abort();
    ups_watch.abort();
    if let Some(task) = maintenance_task {
        task.abort();
    }
    if let Some(mount) = smart_mount_shutdown {
        let _ = tokio::task::spawn_blocking(move || {
            enzimos_server_system::storage::smart_pools::writers::cohort::shutdown(mount);
        })
        .await;
    }
    std::process::exit(0)
}
