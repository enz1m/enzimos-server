//! The catalogue shipped in `catalogue/` loads whole: every app passes the
//! policy, has its logo, and its screenshots fit the limits.

use std::path::Path;

use enzimos_server_system::apps::catalogue::{
    MAX_SCREENSHOT_BYTES, MAX_SCREENSHOTS, local_catalogue,
};

#[test]
fn the_installed_catalogue_loads_every_app_with_its_logo() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../catalogue");
    let catalogue = local_catalogue(&dir).expect("catalogue");
    let folders = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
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
