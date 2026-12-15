# enzimOS Server

enzimOS Server is the server edition of enzimOS. It uses the desktop's
installer, update path and recovery, and replaces the desktop session with a
web dashboard. The dashboard is served on the local network and shown full
screen on the server's own console. A paired enzimOS desktop gets backups, AI
offload, server shares in Files and notifications.

This repository holds the product plan, the web UI, the server API and system
service, and the desktop link agent.

Status: planning. See the [product plan](docs/plan.html).

## Layout

| Path | Contents |
| --- | --- |
| `crates/enzimos-server-api` | HTTPS API and host of the web UI |
| `crates/enzimos-server-protocol` | API types; the web UI's TypeScript types are generated from them |
| `crates/enzimos-server-cli` | Command-line administration |
| `crates/enzimos-server-system` | Root service `dev.enzim.ServerSystem1` that performs reviewed operations |
| `tools/theme-export` | Exports the enzUI theme as CSS custom properties |
| `web/` | The web UI (Svelte and TypeScript) |

## Build and test

Requires Linux, Rust 1.95 or newer, Node.js 26 and `dbus-daemon` for the
private-bus tests.

```sh
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cd web && npm ci && npm run check && npm run build
```

The component kit in `web/src/lib/ui/` mirrors the enzUI widgets; `web/kit.html`
shows every component for design review (append `?theme=light` or
`?theme=dark`), and `web/demo.html` shows the real pages with sample data
(`?screen=setup|login|code|overview`). Neither is installed.

UI strings live in Fluent catalogues under `web/src/lib/i18n/`.

`cargo test` regenerates the TypeScript API types in
`web/src/lib/api/generated/`. After moving the enzUI pin in
`tools/theme-export/Cargo.toml`, run
`cargo run -p enzimos-server-theme-export` to regenerate
`web/src/lib/theme/tokens.css` (including colours enzUI widgets derive at runtime) and the icons listed in
`web/src/lib/icons/names.txt`. CI fails when either is stale.

Run the API with the built UI:

```sh
cargo run -p enzimos-server-api -- --ui-dir web/dist
```
