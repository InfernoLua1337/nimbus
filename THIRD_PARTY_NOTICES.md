# Third-party notices and distribution checklist

Nimbus-authored code: GPL-3.0-only (based on Rustsound, also GPL-3.0-only). See LICENSE and COPYRIGHT. Third-party dependencies and assets are not relicensed by this declaration.

## Bundled fonts

The app embeds Golos Text and Unbounded TTF files in `crates/rc-app/assets/fonts/`. Before distributing binary builds, verify and ship the exact upstream copyright notices and SIL Open Font License 1.1 texts for each font family. Do not claim ownership of them.

- Golos Text — Paratype (SIL Open Font License 1.1).
- Unbounded — Studio Koto / NaN (SIL Open Font License 1.1).
- OFL: https://openfontlicense.org/

Windows Segoe UI is loaded from the user's own Windows installation, not distributed here.

## Rust dependencies and other assets

Dependency versions are recorded in Cargo.lock. Before a binary release, inspect all direct/transitive dependency licenses (for example via cargo metadata and a license-audit tool), verify compatibility and include required license texts and attribution in the release. A complete dependency license audit was not performed. Verify authorship and redistribution rights for supplied logos and icons. SoundCloud and provider trademarks belong to their owners. No affiliation is implied.
