# Twinny versioning

Twinny application releases follow [Semantic Versioning 2.0.0](https://semver.org/). The declared public compatibility surface is the documented CLI commands, flags and exit behavior; the user configuration and migration formats; documented Feishu commands and callbacks; and any protocol contract explicitly published for integrations. Changes to internal Rust crates do not by themselves change the application version.

## Current history and source of truth

- The latest published stable GitHub Release observed during this policy update is `0.1.2`, with the historical tag `v0.1.2`.
- `package.json` currently declares `1.0.0`, the pending next stable release target already recorded in the release recovery documentation. Its stable publication remains gated on the required runtime acceptance. This policy does not publish it or rewrite any previous release.
- Historical `v`-prefixed tags and releases remain unchanged. New application versions and Git tags omit the `v` prefix.
- `package.json.version` is the source version for the Twinny application. The build injects the selected SemVer into the runtime/CLI artifact; release packaging and the consistency check verify it. A future Tauri application manifest must be generated or checked against that same version. Independent workspace crates and third-party dependencies keep their own versions.
- Twinny's version is shown and reported separately from the detected Codex CLI/App Server version.

## Version increments

Before `1.0.0` is actually released, Twinny remains in the SemVer `0.y.z` development phase. A Rust rewrite alone does not justify a major bump. For the declared public surface, use patch for backward-compatible fixes, minor for compatible additions, and a higher minor development line when an incompatible change is made before `1.0.0`; document migration requirements. After `1.0.0`, incompatible changes require a major increment, compatible additions a minor increment, and compatible fixes a patch increment. Incrementing minor or major resets lower components to zero.

The project may publish `alpha.N`, `beta.N`, or `rc.N` prereleases when useful; prereleases are optional. Stable users track the `latest` channel and never receive prereleases. Beta users track `beta`; the existing candidate lane may publish Alpha/RC artifacts on `next`. Build metadata is accepted but does not affect ordering or trigger an update by itself.

Released version contents are immutable. A retry may verify and reuse an identical published artifact, but may not replace files or publish different content under the same SemVer. A corrected build receives a new version. Build metadata does not make a version outrank another version with the same core and prerelease identifiers.

## Package metadata and upgrades

The release workflow validates SemVer, injects the exact application version into the runtime, checks generated metadata, creates new Git tags without a prefix, and verifies package/release assets. Platform package fields must use the platform's native representation only where it preserves upgrade ordering. If a platform cannot represent the full SemVer, its mapping must be tested for prerelease-to-stable upgrades and downgrade prevention; truncating prerelease identifiers is forbidden. The current npm updater compares SemVer 2.0.0 identifiers and ignores build metadata.

## Platform installer validation

When Windows EXE/MSI and Tauri installers are added, CI must test the actual upgrade path from the previous candidate and stable version, including prerelease-to-stable replacement and downgrade prevention. Package version-field mapping must not collapse `alpha.N`, `beta.N`, `rc.N`, or stable releases into conflicting installer versions. Stable-channel filtering is checked before download and installation.
