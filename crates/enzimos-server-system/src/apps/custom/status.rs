//! The state of a custom app as a code the dashboard can translate.
use crate::automation;
use enzimos_server_apps::custom::refusal as shape;
use serde_json::{Value, json};

pub(super) const TOO_LARGE: &str = "Wrote too much outside its folders";

/// Refusals the dashboard puts into its own words.
pub(super) mod refusal {
    /// Around the port.
    pub const PORT_TAKEN: (&str, &str) = ("Host port ", " is already in use");
    pub const IMAGE_INVALID: &str = "Invalid image reference";
    pub const IMAGE_UNAVAILABLE: &str = "Public image or requested platform unavailable";
    pub const NOT_PUBLIC: &str = "Only public images are supported";
    pub const NO_PLATFORM: &str = "No linux/amd64 image";
    pub const WRONG_PLATFORM: &str = "Only linux/amd64 images are supported";
    pub const REGISTRY: &str = "Registry unavailable";
    pub const REGISTRY_WAITS: &str = "Registry asks to wait";
    pub const DOWNLOAD: &str = "Registry download failed or exceeded its limit";
    pub const REQUEST: &str = "Request failed";
    pub const READ: &str = "Registry read failed";
    pub const TOKEN: &str = "Registry token unavailable";
    pub const REDIRECTS: &str = "Too many registry redirects";
    pub const DIGEST: &str = "Image digest mismatch";
    pub const TOO_BIG: &str = "Image exceeds 8 GiB";
    pub const PASSWORDS: &str = "Enter all required secrets";
    pub const PASSWORD_LONG: &str = "Invalid secret";
    pub const ADDRESS_RANGE: &str = "Use an unused host address on this LAN";
    pub const ADDRESS_RESERVED: &str = "Address already reserved";
    pub const ADDRESS_CONFLICT: &str = "Address conflict or inconclusive LAN probe";
    pub const BRIDGE_MISSING: &str = "Configure and confirm the managed LAN bridge first";
    pub const BRIDGE_INACTIVE: &str = "Select an active managed LAN bridge";
    pub const BRIDGE_PORT: &str = "Unsupported LAN bridge port";
    pub const ACCESS_OFF: &str = "Full access is off. Enroll locally first.";
    pub const APPROVAL: &str = "Boot confirmation or app approval required";
    pub const REVISION_CHANGED: &str = "App revision changed. Reload and review.";
    pub const STATE_CHANGED: &str = "App state changed. Review again.";
    pub const REVIEW_EXPIRED: &str = "Review expired or changed";
    pub const PLACE_CHANGED: &str = "Storage or LAN changed. Review again.";
    pub const STORAGE_CHANGED: &str = "Storage identity changed, review again";
    /// Before the names.
    pub const DATA_SNAPSHOTS: &str = "Delete the other snapshots of this app's data first: ";
    pub const DATA_CHILDREN: &str = "Other storage is inside this app's data: ";
    pub const DATA_USED: &str = "Another app uses a folder inside this app's data: ";
    pub const DATA_HELD: &str = "Something still uses a snapshot of this app's data: ";
    pub const DATA_BACKUP: &str = "Wait for the backup of this app to finish";
    pub const DATA_COPIED: &str = "Retire replication of this app's data first";
    pub const DATA_OPEN: &str = "A folder of this app's data is open";
    pub const DATA_LEFT: &str = "The app data could not be deleted completely";
    pub const KEPT_GONE: &str = "The kept data is not there any more";
    pub const KEPT_USED: &str = "Something else uses the kept data";
    /// Before the names.
    pub const KEPT_FOLDERS: &str = "None of this app's folders is in the kept data: ";
    /// Before the size.
    pub const KEPT_LARGER: &str = "The kept data needs a higher limit: ";
    pub const NEW_APP: &str =
        "Use a new installation for another pool, LAN address or lower trust tier";
    pub const BUSY: &str = "Another app change is in progress";
    pub const POOL_UNKNOWN: &str = "Unknown pool";
    pub const POOL_NOT_MOUNTED: &str = "Pool not mounted";
    pub const POOL_WRONG: &str = "Wrong pool mounted";
    pub const POOL_CHANGED: &str = "Pool changed";
    pub const POOL_KIND: &str = "Use a ZFS or btrfs pool";
    pub const SHARE_UNKNOWN: &str = "Choose a managed share";
    pub const SHARE_UNAVAILABLE: &str = "Share is read-only or unavailable";
    pub const SERVER_FOLDER: &str = "Missing host path";
}

/// Why the server refused an app or couldn't start it, for the dashboard to
/// put into words: a code, the part of the app and what it is about. `None`
/// for text that has no code.
fn reason(text: &str) -> Option<Value> {
    for (words, code) in [
        (super::storage::RETAINED, "data-exists"),
        (refusal::DATA_SNAPSHOTS, "data-snapshots"),
        (refusal::DATA_CHILDREN, "data-children"),
        (refusal::DATA_USED, "data-used"),
        (refusal::DATA_HELD, "data-held"),
        (refusal::KEPT_FOLDERS, "kept-folders"),
        (refusal::KEPT_LARGER, "kept-larger"),
    ] {
        if let Some(names) = text.strip_prefix(words) {
            return Some(json!({"code":code,"detail":names}));
        }
    }
    if let Some(port) = text
        .strip_prefix(refusal::PORT_TAKEN.0)
        .and_then(|t| t.strip_suffix(refusal::PORT_TAKEN.1))
    {
        return Some(json!({"code":"port-taken","detail":port}));
    }
    if let Some(registry) = text
        .strip_prefix(shape::REGISTRY.0)
        .and_then(|t| t.strip_suffix(shape::REGISTRY.1))
    {
        return Some(json!({"code":"registry","detail":registry}));
    }
    if let Some(folders) = text.strip_prefix(shape::FOLDERS_MISSING) {
        return Some(json!({"code":"folders-missing","detail":folders}));
    }
    let code = match text {
        shape::IMAGE_NAME | refusal::IMAGE_INVALID => "image-name",
        refusal::IMAGE_UNAVAILABLE | refusal::NOT_PUBLIC => "not-found",
        refusal::NO_PLATFORM | refusal::WRONG_PLATFORM => "platform",
        refusal::REGISTRY
        | refusal::DOWNLOAD
        | refusal::REQUEST
        | refusal::READ
        | refusal::TOKEN
        | refusal::REDIRECTS
        | refusal::DIGEST => "download",
        refusal::REGISTRY_WAITS => "registry-waits",
        refusal::TOO_BIG => "too-big",
        shape::BASICS => "basics",
        shape::TOO_MANY => "too-many",
        shape::LIMITS => "limits",
        shape::SETTINGS => "settings",
        shape::PORT => "port",
        shape::FOLDER_PATH => "folder-path",
        shape::FOLDER_NAME => "folder-name",
        shape::DEVICE => "device",
        shape::DEPENDENCIES => "dependencies",
        refusal::PASSWORDS => "passwords",
        refusal::PASSWORD_LONG => "password-long",
        shape::ADDRESS_CONFIRM => "address-confirm",
        refusal::ADDRESS_RANGE | refusal::ADDRESS_RESERVED | refusal::ADDRESS_CONFLICT => {
            "address-taken"
        }
        refusal::BRIDGE_MISSING | refusal::BRIDGE_INACTIVE | refusal::BRIDGE_PORT => {
            "address-network"
        }
        automation::ACCESS_OFF | refusal::ACCESS_OFF => "full-access-off",
        automation::WRONG_CODE => "wrong-code",
        refusal::APPROVAL => "approval",
        refusal::REVISION_CHANGED
        | refusal::STATE_CHANGED
        | refusal::REVIEW_EXPIRED
        | refusal::PLACE_CHANGED
        | refusal::STORAGE_CHANGED => "changed",
        refusal::NEW_APP => "new-app",
        refusal::BUSY => "busy",
        refusal::DATA_BACKUP => "data-backup",
        refusal::DATA_COPIED => "data-copied",
        refusal::DATA_OPEN => "data-open",
        refusal::DATA_LEFT => "data-left",
        refusal::KEPT_GONE => "kept-gone",
        refusal::KEPT_USED => "kept-used",
        refusal::POOL_UNKNOWN
        | refusal::POOL_NOT_MOUNTED
        | refusal::POOL_WRONG
        | refusal::POOL_CHANGED => "pool",
        refusal::POOL_KIND => "pool-kind",
        refusal::SHARE_UNKNOWN | refusal::SHARE_UNAVAILABLE => "share",
        refusal::SERVER_FOLDER => "server-folder",
        _ => {
            let (service, rest) = text.split_once(": ")?;
            let mut found = reason(rest).filter(|_| enzimos_server_apps::custom::name(service))?;
            found["service"] = json!(service);
            return Some(found);
        }
    };
    Some(json!({"code":code}))
}

/// A refusal as the dashboard gets it: `custom-app: {code, service, detail}`.
pub(super) fn refusal(text: String) -> String {
    match reason(&text) {
        Some(reason) => format!("custom-app: {reason}"),
        None => text,
    }
}

/// `text` is the status kept with the app. Unknown text is a failure whose
/// own words are the only explanation there is.
pub(super) fn state(text: &str, cleaning_up: bool) -> Value {
    if cleaning_up {
        return json!({"code":"stopping"});
    }
    let code = match text {
        "healthy" | "running · readiness unknown" => "running",
        "preparing" | "starting" => "starting",
        "loading images" => "downloading",
        "stopped" => "stopped",
        TOO_LARGE => "too-large",
        "Full access revoked" => "access-off",
        "Interrupted start. Review again." => "interrupted",
        "Docker unavailable" | "Docker storage unavailable" => "docker",
        refusal::IMAGE_UNAVAILABLE => "not-found",
        refusal::REGISTRY | refusal::DOWNLOAD => "download",
        refusal::REGISTRY_WAITS => "registry-waits",
        _ => return failure(text),
    };
    json!({"code":code})
}

fn failure(text: &str) -> Value {
    if let Some((service, reason)) = text.split_once(": ") {
        if let Some(exit) = reason.strip_prefix("service exited") {
            let exit = exit
                .strip_prefix(" (code ")
                .and_then(|e| e.strip_suffix(')'))
                .and_then(|e| e.parse::<i64>().ok());
            return json!({"code":"exited","service":service,"exit":exit});
        }
        if matches!(
            reason,
            "health check failed" | "service failed health check"
        ) {
            return json!({"code":"not-ready","service":service});
        }
    }
    match reason(text) {
        Some(reason) => json!({"code":"failed","reason":reason}),
        None => json!({"code":"failed","detail":text}),
    }
}

#[test]
fn every_kept_status_has_a_code() {
    let code = |text| state(text, false)["code"].clone();
    assert_eq!(code("healthy"), "running");
    assert_eq!(code("running · readiness unknown"), "running");
    assert_eq!(code("loading images"), "downloading");
    assert_eq!(code(TOO_LARGE), "too-large");
    assert_eq!(code(refusal::REGISTRY_WAITS), "registry-waits");
    assert_eq!(state("healthy", true)["code"], "stopping");
    let exited = super::runtime::format_exit_error("web", &json!({"Running":false,"ExitCode":100}));
    assert_eq!(
        state(&exited, false),
        json!({"code":"exited","service":"web","exit":100})
    );
    let unhealthy = super::runtime::format_exit_error("web", &json!({"Running":true}));
    assert_eq!(code(&unhealthy), "not-ready");
    assert_eq!(state("Pool changed", false)["reason"]["code"], "pool");
    assert_eq!(state("Something else", false)["detail"], "Something else");
}

#[test]
fn a_refusal_names_the_part_and_what_it_is_about() {
    let retained = format!("{}config, books", super::storage::RETAINED);
    assert_eq!(
        reason(&retained),
        Some(json!({"code":"data-exists","detail":"config, books"}))
    );
    assert_eq!(
        reason(&format!("web: {}/data", shape::FOLDERS_MISSING)),
        Some(json!({"code":"folders-missing","service":"web","detail":"/data"}))
    );
    assert_eq!(refusal("Disk on fire: now".into()), "Disk on fire: now");
}
