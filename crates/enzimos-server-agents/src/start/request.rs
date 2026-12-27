//! The one line the harness sends. It picks from fixed command lines; it can't
//! add arguments, paths or environment.
use crate::clean::is_id;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    v: u8,
    #[serde(rename = "do")]
    pub action: Action,
    model: Option<String>,
    effort: Option<String>,
    thinking: Option<Thinking>,
    start: Option<Start>,
    session: Option<String>,
    from: Option<String>,
    last: Option<String>,
    kind: Option<Kind>,
}

/// The account to sign in with. Only Claude asks for it.
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Subscription,
    Console,
    Sso,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Chat,
    Status,
    Usage,
    SignIn,
    SignOut,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Thinking {
    Adaptive,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Start {
    Fresh,
    Resume,
    Fork,
}

const CODEX_OFF: &[&str] = &[
    "shell_tool",
    "unified_exec",
    "view_image",
    "apps",
    "plugins",
    "remote_plugin",
    "hooks",
    "multi_agent",
    "goals",
    "image_generation",
    "browser_use",
    "in_app_browser",
    "computer_use",
    "tool_suggest",
    "sleep_tool",
    "skill_mcp_dependency_install",
    "memories",
    "code_mode_host",
    "shell_snapshot",
    "workspace_dependencies",
];

pub fn parse(line: &[u8]) -> Option<Request> {
    let request: Request = serde_json::from_slice(line).ok()?;
    let word = |text: &Option<String>| {
        text.as_ref().is_none_or(|t| {
            t.len() <= 64
                && t.starts_with(|c: char| c.is_ascii_alphanumeric())
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._[]".contains(&b))
        })
    };
    let ids = [&request.session, &request.from, &request.last];
    (request.v == 1
        && word(&request.model)
        && word(&request.effort)
        && ids.iter().all(|id| id.as_deref().is_none_or(is_id)))
    .then_some(request)
}

/// The program's arguments, or nothing if the request doesn't fit the program.
pub fn arguments(program: &str, request: &Request, folder: &str) -> Option<Vec<String>> {
    if request.kind.is_some() && (program, request.action) != ("claude", Action::SignIn) {
        return None;
    }
    let gemini = format!("{folder}/.gemini");
    let fixed: Vec<&str> = match (program, request.action) {
        ("codex", _) => {
            let settings = [
                "analytics.enabled=false",
                "web_search=\"disabled\"",
                "agents.enabled=false",
                "project_doc_max_bytes=0",
                "sandbox_mode=\"read-only\"",
                "cli_auth_credentials_store=\"file\"",
            ];
            ["app-server"]
                .into_iter()
                .chain(settings.into_iter().flat_map(|s| ["-c", s]))
                .chain(CODEX_OFF.iter().flat_map(|f| ["--disable", f]))
                .collect()
        }
        ("claude", Action::SignIn) => vec![
            "auth",
            "login",
            match request.kind {
                None | Some(Kind::Subscription) => "--claudeai",
                Some(Kind::Console) => "--console",
                Some(Kind::Sso) => "--sso",
            },
        ],
        ("claude", Action::Status) => vec!["auth", "status", "--json"],
        ("claude", Action::SignOut) => vec!["auth", "logout"],
        ("claude", Action::Chat) => vec![
            "--print",
            "--output-format=stream-json",
            "--input-format=stream-json",
            "--verbose",
            "--include-partial-messages",
            "--thinking-display=summarized",
            "--permission-prompt-tool=stdio",
            "--permission-mode=default",
            "--setting-sources=",
            "--strict-mcp-config",
            "--tools=",
            "--disable-slash-commands",
            "--no-chrome",
            r#"--settings={"disableAllHooks":true,"showThinkingSummaries":true}"#,
        ],
        ("antigravity", Action::Usage) => vec!["usage", "--json"],
        ("antigravity", Action::SignIn) => vec![
            "acp",
            "--login",
            "--gemini-dir",
            &gemini,
            "--app-data-dir",
            "antigravity-cli",
        ],
        ("antigravity", _) => vec![
            "acp",
            "--gemini-dir",
            &gemini,
            "--app-data-dir",
            "antigravity-cli",
            "--agent",
            "enzimos",
            "--include-default-customizations=false",
            "--disable-telemetry",
        ],
        _ => return None,
    };
    let mut all: Vec<String> = fixed.into_iter().map(str::to_owned).collect();
    if program == "claude" && request.action == Action::Chat {
        all.extend(request.model.as_ref().map(|m| format!("--model={m}")));
        all.extend(request.effort.as_ref().map(|e| format!("--effort={e}")));
        all.extend(
            request
                .thinking
                .as_ref()
                .map(|Thinking::Adaptive| "--thinking=adaptive".into()),
        );
        let session = request.session.as_ref()?;
        match request.start? {
            Start::Fresh => all.push(format!("--session-id={session}")),
            Start::Resume => all.push(format!("--resume={session}")),
            Start::Fork => all.extend([
                format!("--resume={}", request.from.as_ref()?),
                format!("--resume-session-at={}", request.last.as_ref()?),
                "--fork-session".into(),
                format!("--session-id={session}"),
            ]),
        }
    }
    Some(all)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_claude_takes_a_kind_of_sign_in() {
        let sign_in = |program, kind| {
            let line = format!(r#"{{"v":1,"do":"sign-in"{kind}}}"#);
            super::arguments(program, &super::parse(line.as_bytes())?, "/x")?.pop()
        };
        assert_eq!(sign_in("claude", "").unwrap(), "--claudeai");
        assert_eq!(
            sign_in("claude", r#","kind":"subscription""#).unwrap(),
            "--claudeai"
        );
        assert_eq!(
            sign_in("claude", r#","kind":"console""#).unwrap(),
            "--console"
        );
        assert_eq!(sign_in("claude", r#","kind":"sso""#).unwrap(), "--sso");
        assert!(sign_in("claude", r#","kind":"--sso""#).is_none());
        assert!(sign_in("codex", r#","kind":"sso""#).is_none());
        assert!(sign_in("codex", "").is_some());
        assert!(sign_in("antigravity", r#","kind":"console""#).is_none());
    }
}
