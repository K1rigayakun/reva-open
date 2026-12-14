# REVA for Windows

REVA is a Windows 11 desktop assistant in development. This repository starts with the native Tauri host, Svelte interface, layout engine, motion library and feature registry. Registry entries describe the planned product. They do not imply that a feature is available.

## Voice preview

[Set up voice and Alt + R + V](docs/VOICE.md) before compiling to enable the native voice adapter. The optional local wake phrase is Hey Reva. See [how the assistant handles consent](docs/KEBIJAKAN-TINDAKAN.md).

## Run from source

Use Windows 11, WebView2, Visual Studio Build Tools with the Windows SDK and C++ tools, a current stable Rust MSVC toolchain, Node.js and the pnpm version pinned in package.json.

```powershell
pnpm install --frozen-lockfile
pnpm check
pnpm exec vitest run
pnpm build
cd src-tauri
cargo test --locked
cargo run --locked --release
```

The release build embeds the local frontend. The Windows host is required for native window behavior. A browser preview cannot establish Windows behavior.

## Project status and rights

This is a development snapshot. It contains no personal credentials, meeting recordings or private workspace history. Use synthetic data when evaluating new features.

Copyright © 2026 REVA contributors. No public license has been granted for this code yet. Third-party components retain their respective licenses. The application uses [Tauri](https://tauri.app), [Svelte](https://svelte.dev), [Vite](https://vite.dev) and [Anime.js](https://animejs.com). Dependency versions are recorded in the lockfiles.
