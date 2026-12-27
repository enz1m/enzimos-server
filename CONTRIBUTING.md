# Contributing to enzimOS Server

Thank you for helping. Open an issue before starting a large change, so we can
agree on the approach first.

## Changes

- Keep each pull request to one feature or fix, with a short imperative
  commit subject.
- Run the checks in the [README](README.md#build-and-test) before you open
  it. Keep formatting changes limited to the lines you edit.
  Commit the regenerated files the build produces (API types, theme tokens and
  icons).
- Add tests for behaviour that protects data or a security boundary: storage
  operations, shares, backups, app policy, pairing and authentication.
- UI changes go through the component kit in `web/src/lib/ui/`, use the theme
  tokens, and must work in light and dark mode and at narrow widths. Add each
  new string to the English Fluent catalogue.

## Ground rules

- **Never lose data.** Anything that touches disks names the disks it may
  change and refuses all others. Imports of foreign storage stay read-only
  until the administrator adopts them.
- **Privileged work goes through `dev.enzim.ServerSystem1`.** The API runs
  unprivileged. Each privileged operation is a reviewed method with checked
  arguments, never a command line built from input.
- **App templates** belong in the `enzimos-server-apps` repository (not public
  yet), not here.
- Test with disposable disks, virtual machines and synthetic data, never
  with real data.

Contributions use the licence of the component you change. The default is
[MIT](LICENSE). The Samba module uses GPL-3.0-or-later.
