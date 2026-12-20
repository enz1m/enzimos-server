//! Templates: the policy's accepts and rejects, and golden rendered output.

use std::collections::BTreeMap;

use enzimos_server_apps::{Install, catalogue, parse, policy, render};

const GALLERY: &str = include_str!("apps/gallery.toml");

fn install(gpu: bool) -> Install {
    Install {
        project: "enzimos-app-gallery".into(),
        time_zone: "Europe/Dublin".into(),
        web_url: "https://tower-gallery.local".into(),
        uid: 20100,
        gid: 961,
        storage: BTreeMap::from([
            ("photos".to_owned(), "/srv/pools/tank/photos".to_owned()),
            ("data".to_owned(), "/srv/pools/tank/app-gallery".to_owned()),
        ]),
        secrets: BTreeMap::from([("db".to_owned(), "generated-secret".to_owned())]),
        gpu: gpu.then_some(989),
        coral: Vec::new(),
        lan: None,
        web_port: Some(2283),
        web_loopback: false,
        ai_url: String::new(),
        ai_token: String::new(),
        ..Install::default()
    }
}

/// Compares with `tests/golden/NAME.json`; `UPDATE_GOLDEN=1` rewrites it.
fn golden(name: &str, value: &serde_json::Value) {
    let path = format!("{}/tests/golden/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let text = serde_json::to_string_pretty(value).unwrap() + "\n";
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        text, expected,
        "{name} differs from {path}; rerun with UPDATE_GOLDEN=1 after review"
    );
}

#[test]
fn environment_overrides_are_literal_in_compose() {
    let mut settings = install(false);
    settings
        .env_overrides
        .insert("LABEL".into(), "$USER ${HOME}".into());
    let compose = render(&parse(GALLERY).unwrap(), &settings).unwrap();
    assert_eq!(
        compose["services"]["server"]["environment"]["LABEL"],
        "$$USER $${HOME}"
    );
}

#[test]
fn the_sample_passes_and_renders() {
    let app = parse(GALLERY).unwrap();
    assert_eq!(policy::check(&app), Vec::<String>::new());
    let allowed = vec![
        "/srv/pools/tank/photos".to_owned(),
        "/srv/pools/tank/app-gallery".to_owned(),
    ];
    for gpu in [true, false] {
        let compose = render(&app, &install(gpu)).unwrap();
        assert_eq!(
            policy::check_rendered(&app, &compose, &allowed),
            Vec::<String>::new()
        );
        golden(if gpu { "gallery-gpu" } else { "gallery" }, &compose);
    }
    // The sample uses the server's AI, so it gets a token of its own.
    assert_eq!(
        enzimos_server_apps::render::secret_names(&app),
        ["ai-token", "db"]
    );
}

#[test]
fn ai_address_needs_the_ai_integration() {
    let uses_ai = GALLERY.replace(
        "PUBLIC_URL = \"{{web_url}}\" }",
        "PUBLIC_URL = \"{{web_url}}\", AI_URL = \"{{ai_url}}\", AI_KEY = \"{{ai_token}}\" }",
    );
    assert_ne!(uses_ai, GALLERY, "the sample sets PUBLIC_URL");
    let app = parse(&uses_ai).unwrap();
    assert_eq!(policy::check(&app), Vec::<String>::new());
    let mut install = install(false);
    install.ai_url = "http://host.docker.internal:8471/v1".into();
    install.ai_token = "token".into();
    let compose = render(&app, &install).unwrap().to_string();
    assert!(compose.contains("http://host.docker.internal:8471/v1"));
    assert!(compose.contains("host.docker.internal:host-gateway"));
    let without = parse(&uses_ai.replace("ai = true", "ai = false")).unwrap();
    assert!(
        policy::check(&without)
            .iter()
            .any(|e| e.contains("needs integrations.ai")),
        "{:?}",
        policy::check(&without)
    );
}

/// Each edit to the sample breaks one rule.
#[test]
fn the_policy_rejects() {
    let digest = "a".repeat(64);
    let cases: &[(&str, &str, &str)] = &[
        (
            "an unpinned image",
            &format!("ghcr.io/example/gallery-server:v2.4.1@sha256:{digest}"),
            "ghcr.io/example/gallery-server:latest",
        ),
        (
            "a registry-less image",
            &format!("ghcr.io/example/gallery-server:v2.4.1@sha256:{digest}"),
            &format!("example/gallery-server@sha256:{digest}"),
        ),
        (
            "a capability that reaches the host",
            r#"capabilities = ["CHOWN","#,
            r#"capabilities = ["SYS_ADMIN", "CHOWN","#,
        ),
        (
            "an undeclared storage",
            r#"{ storage = "photos", target = "/photos" }"#,
            r#"{ storage = "documents", target = "/photos" }"#,
        ),
        (
            "a writable mount of read-only storage",
            "access = \"rw\"\nlabel = \"Photos folder\"",
            "access = \"ro\"\nlabel = \"Photos folder\"",
        ),
        (
            "a path that climbs out",
            r#"path = "upload""#,
            r#"path = "../../etc""#,
        ),
        (
            "the GPU without declaring it",
            "[devices]\ngpu = \"optional\"",
            "[devices]\ngpu = \"none\"",
        ),
        ("an unknown placeholder", "{{web_url}}", "{{home}}"),
        (
            "explicit root",
            r#"user = "{{uid}}:{{gid}}""#,
            r#"user = "0:0""#,
        ),
        (
            "an unknown dependency",
            r#"depends_on = ["db"]"#,
            r#"depends_on = ["cache"]"#,
        ),
        (
            "an unknown key",
            "manual_migrations = true",
            "manual_migrations = true\nprivileged = true",
        ),
        (
            "host network without a reason",
            "[integrations]",
            "[network.host]\nservice = \"server\"\nreason = \"x\"\n\n[integrations]",
        ),
    ];
    for (what, from, to) in cases {
        assert!(GALLERY.contains(from), "{what}: the sample has no {from:?}");
        let text = GALLERY.replacen(from, to, 1);
        let rejected = match parse(&text) {
            Err(_) => true,
            Ok(app) => !policy::check(&app).is_empty(),
        };
        assert!(rejected, "accepted {what}");
    }
}

#[test]
fn rendered_files_are_checked_again() {
    let app = parse(GALLERY).unwrap();
    let allowed = vec![
        "/srv/pools/tank/photos".to_owned(),
        "/srv/pools/tank/app-gallery".to_owned(),
    ];
    let good = render(&app, &install(true)).unwrap();
    let tamper = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut compose = good.clone();
        edit(&mut compose);
        policy::check_rendered(&app, &compose, &allowed)
    };
    assert!(!tamper(&|c| c["services"]["server"]["privileged"] = true.into()).is_empty());
    assert!(!tamper(&|c| c["services"]["server"]["network_mode"] = "host".into()).is_empty());
    assert!(
        !tamper(&|c| c["services"]["db"]["cap_add"] = serde_json::json!(["NET_ADMIN"])).is_empty()
    );
    assert!(
        !tamper(&|c| c["services"]["server"]["volumes"][0]["source"] = "/etc".into()).is_empty()
    );
    assert!(
        !tamper(&|c| c["services"]["server"]["volumes"][0]["source"] =
            "/srv/pools/tank/photos-other".into())
        .is_empty()
    );
    assert!(
        !tamper(&|c| c["services"]["server"]["devices"] = serde_json::json!(["/dev/sda"]))
            .is_empty()
    );
    assert!(
        !tamper(&|c| c["services"]["server"]["image"] = "docker.io/evil/x@sha256:00".into())
            .is_empty()
    );
    assert!(!tamper(&|c| c["services"]["extra"] = serde_json::json!({"image": "x"})).is_empty());
    assert!(
        !tamper(&|c| c["services"]["server"]
            .as_object_mut()
            .unwrap()
            .remove("security_opt")
            .map(drop)
            .unwrap_or(()))
        .is_empty()
    );
}

#[test]
fn permission_expansion_on_update() {
    let old = parse(GALLERY).unwrap().permissions();
    let same = parse(&GALLERY.replace("2.4.1", "2.5.0"))
        .unwrap()
        .permissions();
    assert!(old.expansions(&same).is_empty());
    let wider = parse(&GALLERY.replace(
        r#"capabilities = ["CHOWN","#,
        r#"capabilities = ["KILL", "CHOWN","#,
    ))
    .unwrap()
    .permissions();
    let kill = enzimos_server_apps::schema::Expansion {
        kind: "capability".into(),
        value: "KILL".into(),
    };
    assert_eq!(old.expansions(&wider), [kill]);
    let gpu_required = parse(&GALLERY.replace("gpu = \"optional\"", "gpu = \"required\""))
        .unwrap()
        .permissions();
    let gpu = enzimos_server_apps::schema::Expansion {
        kind: "gpu".into(),
        value: "required".into(),
    };
    assert_eq!(old.expansions(&gpu_required), [gpu]);
    // Narrowing needs no consent.
    assert!(gpu_required.expansions(&old).is_empty());
}

#[test]
fn catalogue_entries_match_their_package() {
    let (_, entry) = catalogue::entry(GALLERY.as_bytes(), None).unwrap();
    assert_eq!(entry.target, "app-gallery.toml");
    assert!(catalogue::verify(&entry, GALLERY.as_bytes()).is_ok());
    let changed = GALLERY.replace("Photos and videos", "Photos and video");
    assert!(catalogue::verify(&entry, changed.as_bytes()).is_err());
    let list = catalogue::Catalogue {
        schema: 1,
        sequence: 7,
        apps: vec![entry.clone()],
    };
    assert!(list.validate().is_ok());
    let older = catalogue::Catalogue {
        sequence: 6,
        ..list.clone()
    };
    assert!(older.follows(&list).is_err());
    assert!(list.follows(&older).is_ok());
    let twice = catalogue::Catalogue {
        apps: vec![entry.clone(), entry],
        ..list
    };
    assert!(twice.validate().is_err());
}

#[test]
fn closed_web_ports_publish_on_loopback_only() {
    let app = parse(GALLERY).unwrap();
    let mut closed = install(false);
    closed.web_loopback = true;
    let compose = render(&app, &closed).unwrap();
    let ports: Vec<&serde_json::Value> = compose["services"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|s| s["ports"].as_array().into_iter().flatten())
        .collect();
    // The web port moves to loopback; LAN protocol ports stay on the network.
    assert!(!ports.is_empty());
    for port in ports {
        let loopback = port["host_ip"] == "127.0.0.1";
        assert_eq!(loopback, port["published"] == "2283", "{port}");
    }
    let open = render(&app, &install(false)).unwrap();
    assert!(!open.to_string().contains("host_ip"));
}

#[test]
fn coral_shm_and_macvlan_policy_are_enforced() {
    let with_coral = GALLERY
        .replace("[devices]\ngpu = \"optional\"", "[devices]\ngpu = \"optional\"\ncoral = \"optional\"")
        .replace("gpu = true", "gpu = true\ncoral = true\nshm_mb = 256")
        .replace(
            "[integrations]",
            "[network.macvlan]\nservice = \"server\"\nreason = \"Dedicated LAN address on enzimos-lan for local mDNS discovery without host networking.\"\n\n[integrations]",
        );
    let app = parse(&with_coral).unwrap();
    assert!(policy::check(&app).is_empty(), "{:?}", policy::check(&app));

    let mut inst = install(false);
    inst.coral = vec!["/dev/apex_0".into(), "/dev/bus/usb/001/002".into()];
    inst.lan = Some(enzimos_server_apps::render::LanAttachment {
        network: "enzimos-mac-0123456789abcdef".into(),
        address: "192.168.1.55".into(),
    });
    let compose = render(&app, &inst).unwrap();
    let allowed = vec![
        "/srv/pools/tank/photos".to_owned(),
        "/srv/pools/tank/app-gallery".to_owned(),
    ];
    assert!(
        policy::check_rendered(&app, &compose, &allowed).is_empty(),
        "{:?}",
        policy::check_rendered(&app, &compose, &allowed)
    );
    assert_eq!(compose["services"]["ml"]["shm_size"], "256m");
    assert_eq!(
        compose["services"]["ml"]["devices"],
        serde_json::json!([
            "/dev/apex_0:/dev/apex_0",
            "/dev/bus/usb/001/002:/dev/bus/usb/001/002"
        ])
    );
    assert_eq!(
        compose["services"]["server"]["networks"]["lan"]["ipv4_address"],
        "192.168.1.55"
    );
    assert_eq!(
        compose["networks"]["lan"]["name"],
        "enzimos-mac-0123456789abcdef"
    );

    // Host networking is still rejected on a macvlan app.
    let mut bad_host = compose.clone();
    bad_host["services"]["server"]["network_mode"] = serde_json::json!("host");
    assert!(!policy::check_rendered(&app, &bad_host, &allowed).is_empty());

    // Undeclared / arbitrary device nodes are rejected even with coral enabled.
    let mut bad_dev = compose.clone();
    bad_dev["services"]["server"]["devices"] = serde_json::json!(["/dev/sda:/dev/sda"]);
    assert!(!policy::check_rendered(&app, &bad_dev, &allowed).is_empty());

    // Out-of-range shm_mb is rejected by policy::check.
    let bad_shm = with_coral.replace("shm_mb = 256", "shm_mb = 4096");
    assert!(!policy::check(&parse(&bad_shm).unwrap()).is_empty());
}
