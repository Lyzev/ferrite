<p align="center">
  <img src="assets/header.svg" width="900" alt="Ferrite — a native Spotify client in Rust for Linux and Windows">
</p>

# Ferrite

Ferrite is a native Spotify client in Rust built on [Rune](https://github.com/anomalyco/rune). It uses
librespot to play locally as its own Spotify Connect device and can control other Connect devices.
Linux is the primary platform; Windows support is experimental.

<p align="center">
  <img src="assets/screenshot.png" width="900" alt="Ferrite showing a Taylor Swift playlist with Style playing">
</p>

<p align="center">
  <img src="assets/lyrics-full.png" width="444" alt="Full-window lyrics mode with blurred cover backdrop and synced, highlighted lyrics">
  <img src="assets/lyrics-panel.png" width="444" alt="Playlist view with the synced lyrics side panel open">
</p>

## Features

- **Playback:** local Spotify Connect device via librespot, remote control of other Connect devices,
  gapless playback, loudness normalization (Auto/Track/Album with pregain), media keys, and MPRIS on
  Linux.
- **Library:** Home, Liked Songs with filtering, playlists (create, edit, pin), albums, artists,
  search, queue, track context menus, and like/unlike.
- **Equalizer:** 10-band EQ (31 Hz–16 kHz) with presets, custom presets, preamp, bypass, and a
  draggable curve editor.
- **Lyrics:** synced panel with clickable lines and a full-window mode with cover art, blurred
  backdrop, active-line glow, karaoke highlighting, per-track delay, and track-change transitions.
  Sources are LRCLIB, NetEase Cloud Music, and Lyrics.ovh.
- **Desktop:** F11 fullscreen, borderless window mode, launch at login (Normal, Minimized, or
  Background startup), run in background when closed, and mouse-wheel volume over the volume
  controls.
- **Session:** remembers the last page and restores the previous queue, track, shuffle, and repeat
  state paused.
- **Local-first:** library lists, detail pages, art, and lyrics are cached on disk with bounded
  pruning. No telemetry or analytics.

## Requirements

- Spotify account with **Premium** (required for local playback).
- Your own Spotify developer app for Web API sign-in. Ferrite uses Authorization Code + PKCE and
  stores its own tokens; there is no client secret.
- Linux: Wayland or X11 and `libasound.so.2` (ALSA runtime).

## Install

### AppImage (Linux x86_64)

```sh
chmod +x ferrite-linux-x86_64.AppImage
./ferrite-linux-x86_64.AppImage
```

The AppImage bundles Ferrite only. Install `libasound.so.2` (`alsa-lib` on Fedora/Arch,
`libasound2` on Debian/Ubuntu) if it is missing.

### Flatpak (Linux x86_64)

```sh
flatpak remote-add --user --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
flatpak install --user ./ferrite-linux-x86_64.flatpak
flatpak run dev.ferrite.Ferrite
```

The Flatpak uses the Freedesktop 26.08 runtime and has network, Wayland/X11, GPU, audio, MPRIS, and
Secret Service access. Config and cache live under `~/.var/app/dev.ferrite.Ferrite/`. To build the
bundle locally, run `./flatpak/build.sh`.

### Tarball (Linux x86_64)

```sh
tar xzf ferrite-linux-x86_64.tar.gz
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/scalable/apps
cp ferrite-linux-x86_64/usr/bin/ferrite ~/.local/bin/
cp ferrite-linux-x86_64/usr/share/applications/dev.ferrite.Ferrite.desktop ~/.local/share/applications/
cp ferrite-linux-x86_64/usr/share/icons/hicolor/scalable/apps/dev.ferrite.Ferrite.svg ~/.local/share/icons/hicolor/scalable/apps/
update-desktop-database ~/.local/share/applications 2>/dev/null || true
gtk-update-icon-cache -f -t ~/.local/share/icons/hicolor 2>/dev/null || true
```

The desktop entry runs `ferrite`, so keep `~/.local/bin` on your `PATH`.

### Windows (experimental)

Download `ferrite-windows-x86_64.zip`, extract it, and run `ferrite.exe`. It links against the static
MSVC runtime, so no Visual C++ redistributable is needed. Windows runtime flows (Credential Manager,
WASAPI audio, media keys) are not verified yet; please report issues.

## Connect Spotify

1. Open <https://developer.spotify.com/dashboard> and create an app (for example, `Ferrite`).
2. Under **Settings → Redirect URIs**, add `http://127.0.0.1:8888/callback` and save.
3. Paste the **Client ID** on Ferrite's login screen, or set `FERRITE_SPOTIFY_CLIENT_ID` in
   Ferrite's environment. The Client ID is public and not a secret.

Click **Connect Spotify** and approve in your browser. The refresh token is stored in the OS
credential store (Secret Service/keyring on Linux, Credential Manager on Windows). If no credential
store is available, Ferrite falls back to `<config_dir>/ferrite/token.json` with `0600` permissions
and creates the config directory as `0700`.

Local playback uses a second authorization: the first time you play a track, Ferrite opens your
browser once for Spotify playback/streaming consent (librespot's official client ID) and caches the
credentials under `<cache_dir>/ferrite/librespot`. Signing out removes the Web API token, playback
credentials, and account caches from this device.

## Keyboard shortcuts

| Key | Action |
| --- | --- |
| `Space` | Play / pause (or play the focused track row) |
| `Enter` | Play the focused track row |
| `/` | Open Search and focus its field |
| `Ctrl+F` / `Cmd+F` | Focus the Liked Songs or detail filter; otherwise open Search |
| `Alt+Left` | Go back from a detail page or the Equalizer |
| `Esc` | Exit full-window lyrics, or clear a filter (overlays take precedence) |
| `F11` | Toggle fullscreen |
| `N` / `P` | Next / previous track |
| `S` | Toggle shuffle |
| `R` | Cycle repeat |
| `L` | Like / unlike the current track (or the focused row) |
| Media keys | Play/pause, next, previous, stop |

Shortcuts are ignored while typing in a text field, except F11, media keys, and the filter/search
shortcuts. On Linux, Ferrite publishes an MPRIS player for GNOME/KDE media widgets and `playerctl`.

## Data and cache

- Settings: `<config_dir>/ferrite/settings.json`
- Credential-store fallback: `<config_dir>/ferrite/token.json` (mode `0600`)
- Cache: `<cache_dir>/ferrite/` for library lists, detail pages, art, lyrics (30 days), the paused
  session, librespot credentials, and a bounded librespot audio cache (256 MB). Old/excess detail and
  lyric entries and least-recently-written art are pruned on startup.
- `<config_dir>` is `~/.config` and `<cache_dir>` is `~/.cache` on Linux; `%APPDATA%` and
  `%LOCALAPPDATA%` on Windows.

Lyrics lookups send only the track title, artist, album, and duration (no account token) to
[lrclib.net](https://lrclib.net), then NetEase Cloud Music when no synced match is found, then
Lyrics.ovh for plain lyrics. The panel footer shows which source supplied the lyrics. Library
responses are cached to stay within Spotify's personal-tier API quotas; if a quota is reached, the
app shows a rate-limit message and keeps known data visible.

## Build from source

Prerequisites: Rust stable; on Windows, the MSVC toolchain and Windows SDK.

- Fedora: `sudo dnf install alsa-lib-devel libxkbcommon-devel wayland-devel pkgconf-pkg-config`
- Debian/Ubuntu: `sudo apt-get install libasound2-dev libxkbcommon-dev libwayland-dev pkg-config`
- Arch: `sudo pacman -S alsa-lib libxkbcommon wayland pkgconf`

```sh
cargo build --release --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all --check
```

`cargo build --release --locked` produces `target/release/ferrite`. Release bundles (AppImage,
Flatpak, tarball, Windows zip) are built by the `Release` workflow on `v*` tags and include a
`SHA256SUMS` file.

### Development scenes

Debug builds include headless fixture scenes for layout and regression checks (release builds do
not compile them):

```sh
cargo run -- --snap out.png --scene showcase
# scenes: logged-out | library | playing | paused | pending | search | devices |
#         account-menu | home | showcase | lyrics | lyrics-full | context-menu |
#         queue-popover | settings | create-playlist | eq | detail | detail-artist
```

Live scenes (`live-playlists`, `live-albums`, `live-artists`) require a stored token.

## Security

See [SECURITY.md](SECURITY.md) for dependency-advisory triage and risk notes.

## License

[GNU Affero General Public License v3.0](LICENSE). Ferrite is an independent project and is not affiliated with or endorsed by Spotify.
Spotify is a trademark of Spotify AB. Ferrite uses [Rune](https://github.com/anomalyco/rune) and
[librespot](https://github.com/librespot-org/librespot) under their respective licenses.
