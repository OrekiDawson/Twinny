# Twinny desktop bootstrap

This is an early desktop host, not an Alpha release. It displays the version
returned by the native host; sessions, Twinny Core, Kody and release readiness
are not connected. The interface does not report review or release success.

On Windows x64, install Node.js, the stable Rust MSVC toolchain, Visual Studio
C++ build tools and WebView2. From a Visual Studio x64 developer prompt:

```text
cd desktop
npm ci
npm run tauri -- build --no-bundle
```

The executable is created in `src-tauri/target/release/`. This build does not
create an installer, bundle Codex, or validate installation, updates, signing,
or ordinary-user release acceptance. Those require separate implementation and
verification before shipping.
