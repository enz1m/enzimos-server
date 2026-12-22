//! The state of a custom app as a code the dashboard can translate.
use serde_json::{Value, json};

pub(super) const TOO_LARGE: &str = "Wrote too much outside its folders";

/// Why the server refused an app or couldn't start it, for the dashboard to
/// put into words: a code, the part of the app and what it is about. `None`
/// for text that has no code.
fn reason(text: &str) -> Option<Value> {
    if let Some(folders) = text.strip_prefix(super::storage::RETAINED) {
        return Some(json!({"code":"data-exists","detail":folders}));
    }
    if let Some(port) = text
        .strip_prefix("Host port ")
        .and_then(|t| t.strip_suffix(" is already in use"))
    {
        return Some(json!({"code":"port-taken","detail":port}));
    }
    if let Some(registry) = text
        .strip_prefix("Confirm access to ")
        .and_then(|t| t.strip_suffix(" before review"))
    {
        return Some(json!({"code":"registry","detail":registry}));
    }
    if let Some(folders) = text.strip_prefix("map all declared image volumes before installing: ") {
        return Some(json!({"code":"folders-missing","detail":folders}));
    }
    let code = match text {
        "Use a public registry, repository and a tag or sha256 digest"
        | "Invalid image reference" => "image-name",
        "Public image or requested platform unavailable" | "Only public images are supported" => {
            "not-found"
        }
        "No linux/amd64 image" | "Only linux/amd64 images are supported" => "platform",
        "Registry unavailable"
        | "Registry download failed or exceeded its limit"
        | "Request failed"
        | "Registry read failed"
        | "Registry token unavailable"
        | "Too many registry redirects"
        | "Image digest mismatch" => "download",
        "Image exceeds 8 GiB" => "too-big",
        "Check the stack name, pool, storage limit and service count" => "basics",
        "Invalid service name, network combination or field count" => "too-many",
        "check memory, process, CPU and scratch limits" => "limits",
        "use explicit arguments and distinct environment names" => "settings",
        "invalid, reserved or duplicate published port" => "port",
        "invalid or overlapping mount destinations" => "folder-path",
        "select a share or a unique managed folder for each volume" => "folder-name",
        "Use an explicit device path" => "device",
        "Dependencies are missing or circular" => "dependencies",
        "Enter all required secrets" => "passwords",
        "Invalid secret" => "password-long",
        "LAN access needs a reserved address, exposure consent and no host publishing" => {
            "address-confirm"
        }
        "Use an unused host address on this LAN"
        | "Address already reserved"
        | "Address conflict or inconclusive LAN probe" => "address-taken",
        "Configure and confirm the managed LAN bridge first"
        | "Select an active managed LAN bridge"
        | "Unsupported LAN bridge port" => "address-network",
        "Full access is off" | "Full access is off. Enroll locally first." => "full-access-off",
        "Review again and use a fresh root authenticator code" => "wrong-code",
        "Boot confirmation or app approval required" => "approval",
        "App revision changed. Reload and review."
        | "App state changed. Review again."
        | "Review expired or changed"
        | "Storage or LAN changed. Review again."
        | "Storage identity changed, review again" => "changed",
        "Use a new installation for another pool, LAN address or lower trust tier" => "new-app",
        "Another app change is in progress" => "busy",
        "Unknown pool" | "Pool not mounted" | "Wrong pool mounted" | "Pool changed" => "pool",
        "Use a ZFS or btrfs pool" => "pool-kind",
        "Choose a managed share" | "Share is read-only or unavailable" => "share",
        "Missing host path" => "server-folder",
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
        "preparing" => "starting",
        "loading images" => "downloading",
        "stopped" => "stopped",
        TOO_LARGE => "too-large",
        "Full access revoked" => "access-off",
        "Interrupted start. Review again." => "interrupted",
        "Docker unavailable" | "Docker storage unavailable" => "docker",
        "Public image or requested platform unavailable" => "not-found",
        "Registry unavailable" | "Registry download failed or exceeded its limit" => "download",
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
        reason("web: map all declared image volumes before installing: /data"),
        Some(json!({"code":"folders-missing","service":"web","detail":"/data"}))
    );
    assert_eq!(refusal("Disk on fire: now".into()), "Disk on fire: now");
}
