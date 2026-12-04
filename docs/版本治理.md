# Twinny versioning

Twinny application releases follow [Semantic Versioning 2.0.0](https://semver.org/). The declared public compatibility surface is the documented CLI commands, flags and exit behavior; the user configuration and migration formats; documented Feishu commands and callbacks; and any protocol contract explicitly published for integrations. Changes to internal Rust crates do not by themselves change the application version.

## Current history and source of truth

- The latest published stable GitHub Release observed during this policy update is `0.1.2`, with the historical tag `v0.1.2`.
- Existing Git tags include stable `v0.1.0`–`v0.1.2`, prerelease tags for `0.1.3`/`0.1.4`, and `v1.0.0-alpha.N`; these remain historical records and are not renamed or reused.
- The npm registry currently reports `0.1.0` as `latest`; version `0.1.2` is not present there. GitHub and npm therefore have different latest stable versions and must be checked independently. These observations were verified on 2026-12-04.
- `package.json` currently declares `1.0.0`, the pending candidate target already recorded in the release recovery documentation. The `1.0.0-alpha.N` tags are prereleases, not a stable `1.0.0` release. Stable publication remains gated on runtime acceptance and an explicit, documented stable public API decision. This policy does not publish it or rewrite any previous release.
- Historical `v`-prefixed tags and releases remain unchanged. New application versions and Git tags omit the `v` prefix.
- `package.json.version` is the source version for the Twinny application. The build injects the selected SemVer into the runtime/CLI artifact; release packaging and the consistency check verify it. A future Tauri application manifest must be generated or checked against that same version. Independent workspace crates and third-party dependencies keep their own versions.
- Twinny's version is shown and reported separately from the detected Codex CLI/App Server version.

## Version increments

Before `1.0.0` is actually released, Twinny remains in the SemVer `0.y.z` initial development phase and its public API is not yet promised stable. For the declared public surface, use patch for backward-compatible fixes, and a higher minor development line for new functionality or an incompatible change; document migration requirements for incompatible changes. A Rust rewrite alone does not justify a major bump. Release `1.0.0` only after explicitly recording the stable public API boundary and passing release gates. After that release, incompatible changes require a major increment, compatible additions a minor increment, and compatible fixes a patch increment. Incrementing minor or major resets lower components to zero.

The project may publish `alpha.N`, `beta.N`, or `rc.N` prereleases when useful; prereleases are optional. Stable users track the `latest` channel and never receive prereleases. Beta users track `beta`; the existing candidate lane may publish Alpha/RC artifacts on `next`. Build metadata is accepted but does not affect ordering or trigger an update by itself.

Released version contents are immutable. A retry may verify and reuse an identical published artifact, but may not replace files or publish different content under the same SemVer. A corrected build receives a new version. Build metadata does not make a version outrank another version with the same core and prerelease identifiers.

## Package metadata and upgrades

The release workflow validates SemVer, injects the exact application version into the runtime, checks generated metadata, creates new Git tags without a prefix, and verifies package/release assets. Platform package fields must use the platform's native representation only where it preserves upgrade ordering. If a platform cannot represent the full SemVer, its mapping must be tested for prerelease-to-stable upgrades and downgrade prevention; truncating prerelease identifiers is forbidden. The current npm updater compares SemVer 2.0.0 identifiers and ignores build metadata.

## Platform installer validation

Windows EXE/MSI and Tauri installers are not yet implemented. When introduced, CI must test actual installation and upgrade paths from the previous candidate and stable versions, including prerelease-to-stable replacement and downgrade prevention. Package version-field mapping must not collapse `alpha.N`, `beta.N`, `rc.N`, or stable releases into conflicting installer versions. Stable-channel filtering is checked before download and installation; until those installers and tests exist, this remains an unmet acceptance item rather than a passed check.
