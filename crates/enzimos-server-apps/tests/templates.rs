//! Templates: the policy's accepts and rejects, and golden rendered output.

use std::collections::BTreeMap;

use enzimos_server_apps::{Install, parse, policy, render};

const GALLERY: &str = include_str!("apps/gallery.toml");

fn install(gpu: bool) -> Install {
    Install {
        project: "enzimos-app-gallery".into(),
        time_zone: "Europe/Dublin".into(),
        web_url: "https://demo1-gallery.local".into(),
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
    assert!(gpu_required.expansions(&old).is_empty());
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

    let mut bad_host = compose.clone();
    bad_host["services"]["server"]["network_mode"] = serde_json::json!("host");
    assert!(!policy::check_rendered(&app, &bad_host, &allowed).is_empty());

    let mut bad_dev = compose.clone();
    bad_dev["services"]["server"]["devices"] = serde_json::json!(["/dev/sda:/dev/sda"]);
    assert!(!policy::check_rendered(&app, &bad_dev, &allowed).is_empty());

    let bad_shm = with_coral.replace("shm_mb = 256", "shm_mb = 4096");
    assert!(!policy::check(&parse(&bad_shm).unwrap()).is_empty());
}

#[test]
fn only_new_texts_are_not_an_update() {
    let text = include_str!("apps/uptime-kuma.toml");
    let old = parse(text).unwrap();
    let changed = |from: &str, to: &str| {
        assert!(text.contains(from), "{from}");
        parse(&text.replacen(from, to, 1)).unwrap()
    };
    for (from, to) in [
        ("name = \"Uptime Kuma\"", "name = \"Kuma\""),
        ("Watches websites", "Looks at websites"),
        ("https://uptime.kuma.pet", "https://example.org"),
        ("[\"monitoring\", \"network\"]", "[\"monitoring\"]"),
    ] {
        assert!(changed(from, to).differs_only_in_texts(&old), "{from}");
    }
    for (from, to) in [
        ("version = \"2\"", "version = \"3\""),
        ("port = 3001", "port = 3002"),
        ("access = \"rw\"", "access = \"ro\""),
        ("TZ = \"{{time_zone}}\"", "TZ = \"{{secret:admin}}\""),
        ("@sha256:d4", "@sha256:d5"),
        (
            "[storage.data]",
            "[integrations]\nai = true\n\n[storage.data]",
        ),
    ] {
        assert!(!changed(from, to).differs_only_in_texts(&old), "{from}");
    }
}
