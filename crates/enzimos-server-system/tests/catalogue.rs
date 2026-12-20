//! The catalogue shipped in `catalogue/` loads whole: every app passes the
//! policy, has its logo, and its screenshots fit the limits.

use std::path::Path;

use enzimos_server_system::apps::catalogue::{
    MAX_SCREENSHOT_BYTES, MAX_SCREENSHOTS, local_catalogue,
};

#[test]
fn the_installed_catalogue_loads_every_app_with_its_logo() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../catalogue");
    let errors: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|d| d.path().join("app.toml"))
        .filter(|p| p.is_file())
        .filter_map(|p| {
            enzimos_server_apps::catalogue::entry(&std::fs::read(&p).unwrap(), None)
                .err()
                .map(|e| format!("{}: {e}", p.display()))
        })
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let catalogue = local_catalogue(&dir).expect("catalogue");
    // The apps the store must offer: an empty or partly missing catalogue
    // fails here, not only a broken one.
    for id in [
        "calibre-web",
        "changedetection",
        "cloudflared",
        "deluge",
        "drawio",
        "excalidraw",
        "freshrss",
        "gotify",
        "heimdall",
        "it-tools",
        "jackett",
        "lidarr",
        "mosquitto",
        "nzbget",
        "pyload-ng",
        "registry",
        "sabnzbd",
        "thelounge",
        "transmission",
        "zigbee2mqtt",
        "actual-budget",
        "adguard-home",
        "audiobookshelf",
        "bazarr",
        "frigate",
        "gitea",
        "gluetun",
        "grafana",
        "home-assistant",
        "homepage",
        "immich",
        "jellyfin",
        "jellyseerr",
        "kopia",
        "linkding",
        "mealie",
        "navidrome",
        "nextcloud",
        "ntfy",
        "open-webui",
        "paperless-ngx",
        "pihole",
        "plex",
        "prometheus",
        "prowlarr",
        "qbittorrent",
        "radarr",
        "scrypted",
        "sonarr",
        "stirling-pdf",
        "syncthing",
        "tailscale",
        "uptime-kuma",
        "vaultwarden",
    ] {
        assert!(
            catalogue.apps.iter().any(|a| a.id == id),
            "{id} is missing from the catalogue"
        );
    }
    let ha = catalogue
        .apps
        .iter()
        .find(|a| a.id == "home-assistant")
        .expect("home-assistant");
    assert!(
        !ha.permissions.host_network && ha.permissions.macvlan,
        "Home Assistant must use macvlan, never host networking"
    );
    let frigate = catalogue
        .apps
        .iter()
        .find(|a| a.id == "frigate")
        .expect("frigate");
    assert_eq!(
        frigate.permissions.gpu,
        enzimos_server_apps::schema::GpuUse::Optional
    );
    assert_eq!(
        frigate.permissions.coral,
        enzimos_server_apps::schema::GpuUse::Optional
    );
    let folders = std::fs::read_dir(&dir)
        .expect("the catalogue folder")
        .map(|e| e.expect("a catalogue entry"))
        .filter(|e| e.path().is_dir())
        .count();
    assert_eq!(catalogue.apps.len(), folders, "an app was left out");
    for app in &catalogue.apps {
        assert!(app.icon.is_some(), "{} has no logo", app.id);
        let icon = std::fs::read_to_string(dir.join(&app.id).join("icon.svg")).unwrap();
        assert!(!icon.to_lowercase().contains("<script"), "{}", app.id);
        let shots: Vec<_> = std::fs::read_dir(dir.join(&app.id).join("screenshots"))
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        assert!(shots.len() <= MAX_SCREENSHOTS, "{}", app.id);
        for shot in shots {
            let size = shot.metadata().unwrap().len();
            assert!(
                size > 0 && size <= MAX_SCREENSHOT_BYTES,
                "{:?}",
                shot.path()
            );
            assert_eq!(shot.path().extension().unwrap(), "webp");
        }
    }
}
