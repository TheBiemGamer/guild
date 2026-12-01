# Development

Guild is built with Tauri 2, Svelte 5 + TypeScript, and Rust.

## Build from source

You need [Node.js](https://nodejs.org) 24 or later, [Rust](https://rustup.rs) stable (edition 2024), and the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for your OS. On Windows that is WebView2 and the MSVC build tools. On Linux it is WebKitGTK 4.1, the AppIndicator library and librsvg; on Debian or Ubuntu:

```bash
sudo apt install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev patchelf build-essential
```

On Arch: `webkit2gtk-4.1 libayatana-appindicator librsvg xdotool base-devel`. At runtime Linux also needs `python3` (the Linux builds of Legendary and gogdl run on it), `xdg-open`, and a Secret Service provider such as GNOME Keyring or KWallet for the saved secrets. Windows games run through `umu-run` (from PATH, or downloaded in Settings or by the first Play that needs it) and a Proton build: GE-Proton in Steam's `compatibilitytools.d`, Steam's own Proton, or GE-Proton and Proton-CachyOS installed from Settings → Wine; with none, Play installs the newest GE-Proton. Gamescope, MangoHud and GameMode (`gamescope`, `mangohud`, `gamemoderun` on PATH) wrap Windows and native games when switched on in Settings → Wine or a game's Launch options. Epic, GOG and Amazon Windows games also get the environment variables Heroic's [known fixes](https://github.com/Heroic-Games-Launcher/known-fixes) list for them (by store id, cached for a day; not its winetricks verbs). Each game gets its own Wine prefix under `<data>/prefixes/<copy key>`; uninstalling a game keeps it unless the owner ticks the option to remove it, since its saves live there. Settings → Wine lists and removes prefixes. The pinned umu-launcher version and hash are in `src-tauri/src/wine.rs`.

```bash
npm install
npm run tauri dev                       # run in development
npm run tauri build -- --no-bundle      # release build: src-tauri/target/release/Guild.exe (Guild on Linux)
npm run tauri build                     # installer on Windows, AppImage and .deb on Linux (needs the signing key, see Releasing)
```

## Checks

Every commit must pass these:

```bash
npm run check                                        # svelte-check + tsc
npm test                                             # frontend unit tests
npm run format:check                                 # prettier (npm run format to fix)
cd src-tauri && cargo fmt --check                    # rustfmt (cargo fmt to fix)
cd src-tauri && cargo test                           # Rust tests
cd src-tauri && cargo clippy --all-targets -- -D warnings
cd src-tauri && cargo deny check                    # licenses, advisories, sources (also in CI)
```

The scroll benchmark runs against the release build:

```bash
pwsh scripts/bench.ps1 4000
pwsh scripts/bench.ps1 15000
```

It passes with 0-2 frames slower than 1.5× the median frame time.

### Snapshot tests

Some Rust tests compare their output with a saved snapshot, using [insta](https://insta.rs). These tests cover what the store tools print (Legendary, gogdl and Nile, parsed from the files in `src-tauri/tests/fixtures/`) and the JSON the commands send to the UI. Snapshots live in `snapshots/` folders next to the code, as `.snap` files. Paths, times and versions in them are replaced with placeholders like `[path]`.

When a change alters a snapshot, `cargo test` fails and writes the new output next to the old one as a `.snap.new` file. To accept the new output:

```bash
cd src-tauri && cargo insta review              # if cargo-insta is installed: step through each change
cd src-tauri && INSTA_UPDATE=always cargo test  # without it: overwrite the snapshots
git diff -- '*.snap'                            # then read what changed
```

On PowerShell, set the variable first with `$env:INSTA_UPDATE='always'`. Commit the changed `.snap` files with the code. In review, a changed command snapshot means the UI now gets different JSON, so `src/lib/bindings.ts` and the UI code that reads it may need changes too.

## Game Journal locally

A debug build can log in to a Game Journal on your own machine (`http://localhost` on any port); release builds accept only `https://` servers. A debug build keeps its own log-in, apart from a release build's.

1. Run Game Journal from its repo (`docker compose up -d postgres redis`, then `pnpm dev`, on port 3000), with a test account such as the seeded `smoke2@example.com`.
2. In Guild, open Settings → Accounts → Game Journal → Options, set the server to `http://localhost:3000`, and log in. The browser opens the server's `/device` page with the code filled in.

The ignored live tests run against such a server on port 3100 with a session token of a test account:

```bash
cd src-tauri && GAMEJOURNAL_LIVE=http://localhost:3100 GAMEJOURNAL_LIVE_TOKEN=<token> cargo test -- --ignored live_push_pull_and_regroup live_journal_and_reviews_between_two_pcs
```

Never point them at a real account: they write statuses, journal entries and reviews.

## Code layout

```
src/                  Svelte UI (App.svelte, src/lib/*)
src-tauri/src/        Rust backend
  commands/           Tauri commands (library, game page, settings)
  library/            store integrations (steam.rs, epic.rs, gog.rs, amazon.rs, custom.rs)
  cache/              SQLite cache, migrations, art cache
  entries.rs          merges store copies into one card
  gamesdb.rs          GOG GamesDB lookups (Steam ↔ Epic, GOG and Amazon)
  igdb.rs             how long to beat
scripts/              benchmark and frontend tests
PRODUCT.md            who Guild is for and what it must stay
DESIGN.md             visual design system: tokens, components, rules
CLAUDE.md             rules for AI coding agents working in this repo
```

`src/lib/bindings.ts` holds the commands and the types they send, generated with tauri-specta from the commands listed in `bindings()` in `src-tauri/src/main.rs`. A new command needs `#[specta::specta]` under `#[tauri::command]`, and the types it takes or returns need `specta::Type`. A debug build rewrites the file at startup; to regenerate it without starting the app:

```bash
cd src-tauri && cargo test bindings
```

`cargo test` fails while the file is stale (and rewrites it), so commit it with the Rust change. `src/lib/api.ts` only adds what needs logic on top: remembered answers, cover batching, asset URLs and pickers.

The database is `library.sqlite`. Schema changes are new migration steps in `src-tauri/src/cache/db.rs`.

## Flatpak

`packaging/flatpak/` holds a manifest for local test builds. It unpacks an AppImage built from your checkout onto the GNOME runtime, which has WebKitGTK. You need `flatpak` and `flatpak-builder`, and the runtime from Flathub:

```bash
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user flathub org.gnome.Platform//51 org.gnome.Sdk//51 org.freedesktop.Platform.Compat.i386//26.08 org.flatpak.Builder
npm run tauri build -- --bundles appimage --config '{"bundle":{"createUpdaterArtifacts":false}}'
cp src-tauri/target/release/bundle/appimage/Guild_*_amd64.AppImage packaging/flatpak/Guild.AppImage
cd packaging/flatpak
flatpak-builder --user --install --force-clean --repo=repo build-dir cloud.biem.guild.yml
flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo repo guild.flatpak cloud.biem.guild
flatpak run --command=flatpak-builder-lint org.flatpak.Builder manifest cloud.biem.guild.yml
```

Install the bundle on another PC with `flatpak install --user guild.flatpak` (it fetches the runtime from Flathub) and start it with `flatpak run cloud.biem.guild`. A bundle has no remote, so Flatpak doesn't fetch the 32-bit extensions Windows games need; install them once with `flatpak install --user flathub org.freedesktop.Platform.Compat.i386//26.08 org.freedesktop.Platform.GL32.default//26.08` (on NVIDIA, the `GL32.nvidia-*` that matches the driver instead of `GL32.default`). In a Flatpak, Guild doesn't check for updates, asks the desktop portal's Background interface to start it on login (the desktop may ask first), and it trusts Steam's `RunningAppID` without checking for the Steam process, which the sandbox can't see. For MangoHud and gamescope, install their Flathub extensions: `flatpak install --user flathub org.freedesktop.Platform.VulkanLayer.MangoHud//26.08 org.freedesktop.Platform.VulkanLayer.gamescope//26.08`; GameMode needs only the `gamemoded` daemon on the host. It reads Steam folders and installs to `~/Games`, `/mnt`, `/media` and `/run/media`; give it other folders with `flatpak override --user --filesystem=<path> cloud.biem.guild`.

## Releasing

Pushing a `v*` tag runs `.github/workflows/release.yml`: it runs the checks, builds the Windows NSIS installer and the Linux AppImage and `.deb` (on Ubuntu 22.04, so the AppImage runs on older glibc), signs the installer and the AppImage for the updater, and publishes a GitHub release with `latest.json`. A last job writes `latest.json` with both the `windows-x86_64` and `linux-x86_64-appimage` entries. The `.deb` doesn't auto-update: its update check finds no entry for it. The installed app checks `releases/latest/download/latest.json` for updates. Running the workflow by hand only builds and signs, and keeps the files as workflow artifacts.

### One-time setup

1. Create the updater signing key and choose a password:

   ```powershell
   npm run tauri signer generate -- -w "$env:USERPROFILE\.tauri\game-launcher.key"
   ```

2. Back up the key file and its password somewhere safe. Without them, installed copies can't be updated: they only accept updates signed with this key.
3. In the GitHub repository, under **Settings → Secrets and variables → Actions**, add `TAURI_SIGNING_PRIVATE_KEY` (the content of the `.key` file) and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
4. Paste the content of `game-launcher.key.pub` into `plugins.updater.pubkey` in `src-tauri/tauri.conf.json` and commit it. Until then, installer builds stop with "Missing comment in public key".

### Each release

1. `npm run bump X.Y.Z` sets the version in `package.json`, `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock` and `packaging/aur/PKGBUILD` (`pkgver`, with `pkgrel` back to 1).
2. Add a `## X.Y.Z, YYYY-MM-DD` section to `CHANGELOG.md`, with `### New`, `### Changed` or `### Fixed` groups of `- ` lines. It becomes the release notes and what the app shows before updating.
3. Commit, then tag and push the tag:

   ```bash
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```

For the AUR package, once the release is out, run `updpkgsums` and `makepkg --printsrcinfo > .SRCINFO` there, and push both files to the `guild-bin` AUR repository.

The workflow stops if the tag, `package.json` and `Cargo.toml` versions differ, or if `CHANGELOG.md` has no section for the version.

### Local installer builds

`npm run tauri build` signs the updater files, so it needs `TAURI_SIGNING_PRIVATE_KEY` (and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`) set. To build an installer without the key:

```powershell
npm run tauri build -- --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

`npm run tauri build -- --no-bundle` and the scroll benchmark don't need the key.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).
