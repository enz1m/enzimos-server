//! The state of a custom app as a code the dashboard can translate.
use serde_json::{Value, json};

pub(super) const TOO_LARGE: &str = "Wrote too much outside its folders";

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
    json!({"code":"failed","detail":text})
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
    assert_eq!(state("Pool changed", false)["detail"], "Pool changed");
}
