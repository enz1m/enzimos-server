//! Catalogues from newer publishers: each app stands or falls on its own.

use enzimos_server_apps::catalogue::{Catalogue, File, entry};
use serde_json::{Value, json};

const GALLERY: &str = include_str!("apps/gallery.toml");

fn app(id: &str, template: &str, change: impl FnOnce(&mut Value)) -> (Value, (File, Vec<u8>)) {
    let good = GALLERY.replace("id = \"gallery\"", &format!("id = \"{id}\""));
    let (_, listed) = entry(good.as_bytes(), None, Vec::new()).unwrap();
    let mut listed = serde_json::to_value(listed).unwrap();
    let body = template
        .replace("id = \"gallery\"", &format!("id = \"{id}\""))
        .into_bytes();
    let file = File::of(&body);
    listed["template"] = serde_json::to_value(&file).unwrap();
    change(&mut listed);
    (listed, (file, body))
}

#[test]
fn an_app_this_server_cannot_use_affects_only_itself() {
    let unknown_value = GALLERY.replace("gpu = \"optional\"", "gpu = \"shared\"");
    let (apps, mut files): (Vec<Value>, Vec<_>) = [
        app("usable", GALLERY, |a| {
            a["rating"] = json!(5);
            a["categories"] = json!(["photos", "hologram"]);
        }),
        app("format", GALLERY, |a| a["format"] = json!(2)),
        app("permission", GALLERY, |a| {
            a["permissions"]["usb"] = json!(true)
        }),
        app("capability", GALLERY, |a| {
            a["permissions"]["capabilities"] = json!(["SYS_ADMIN"]);
        }),
        app("value", &unknown_value, |_| ()),
        app("path", GALLERY, |a| {
            a["template"]["sha256"] = json!("../../etc")
        }),
        app("missing", GALLERY, |_| ()),
        app("bad", GALLERY, |a| a["id"] = json!("Bad Id")),
    ]
    .into_iter()
    .unzip();
    files.remove(6);
    let mut apps = apps;
    apps.push(json!("not an app"));
    apps.push(apps[0].clone());
    let body = json!({"schema": 9, "sequence": 7, "apps": apps, "news": []}).to_string();

    let mut catalogue = Catalogue::read(body.as_bytes()).unwrap();
    catalogue.check_templates(|file| {
        files
            .iter()
            .find(|(f, _)| f == file)
            .map(|(_, body)| body.clone())
    });

    let usable: Vec<_> = catalogue.apps.iter().map(|a| a.id.as_str()).collect();
    let newer: Vec<_> = catalogue.newer.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(usable, ["usable"]);
    assert_eq!(catalogue.apps[0].categories, ["photos"]);
    assert_eq!(
        newer,
        ["format", "permission", "capability", "path", "value"]
    );
    assert_eq!(catalogue.unavailable, ["missing"]);
}
