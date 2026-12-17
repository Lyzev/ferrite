<p align="center">
  <img src="assets/benchmarks.svg" width="900" alt="Ferrite — a native Spotify client in Rust for Linux and Windows: 1395× EQ throughput, 0.15 s cold start, 0.36 ms frame CPU p95, 51.2 MB release binary">
</p>

# Ferrite

A native Spotify client in Rust on [Rune](https://github.com/anomalyco/rune) for Linux and
Windows (Windows builds are compile-tested in CI; runtime testing is still pending — treat
Windows as experimental). Browse your library, search, and play music on this machine or
control your other devices, with a built-in 10-band equalizer.

Ferrite is its own Spotify Connect device: local playback runs in-process via librespot, with
a 10-band graphic EQ (presets + custom curve editor + saved presets), loudness normalization,
gapless playback, and MPRIS media controls on Linux. Library lists, detail pages, and album
art are cached on disk and prefetched so browsing stays immediate.

<p align="center">
  <img src="assets/screenshot.png" width="900" alt="Ferrite main window: Home page with recently played tracks, album art, top artists, and the now-playing transport bar">
</p>

## Features

- Local playback as a Spotify Connect device (librespot) and remote control of other Connect
  devices from the Devices menu.
- Liked Songs, Playlists, Albums, Artists, Home, and Search, with a filter on Liked Songs.
- 10-band EQ (31 Hz–16 kHz) with presets, custom presets, preamp, bypass, and a draggable
  curve editor; loudness normalization (Auto/Track/Album) with pregain offset.
- Queue popover, queue editing, playlist creation, playlist pinning (pinned items appear in
  the sidebar), like/unlike, and track context menus.
- Synced lyrics panel with clickable time-seeking lines, active-line highlighting and
  auto-scroll (manual scrolling pauses follow until you jump back to the current line), a
  drag-resizable side panel, and a full-window lyrics mode (Esc exits; the top info bar and
  bottom transport/timeline auto-hide until pointer activity). An optional setting keeps the
  active line vertically centered. Full-window mode can smoothly transition between songs
  with configurable style (Fade, Slide, Blur) and speed, respecting Reduce Motion. Global and
  per-track lyric delay controls, optional blurred cover backdrop, cover art, active-line
  glow, and karaoke-style animated active lyrics are available from the panel and
  Settings → Lyrics. Timed interlude gaps render as markers. Lyrics come from LRCLIB, with
  NetEase Cloud Music and Lyrics.ovh fallbacks; cached locally.
- Keyboard shortcuts and media keys; MPRIS player on Linux. F11 (or Settings → General)
  toggles fullscreen and remembers the choice. Settings also offers a borderless
  window mode that fills the display while remaining draggable and resizable from its
  top handle and edges, Launch at login with a When launched at login mode (Normal,
  Minimized, or Background), and Run in background when closed (reopen Ferrite to show
  the hidden window again; on GNOME, the Quick Settings Background Apps list only
  includes Flatpak apps, so local-binary builds do not appear there).
  Mouse-wheel/trackpad scrolling over the volume controls adjusts the volume.
- Remembers the last browsing page and restores the previous local queue/track, shuffle and
  repeat state paused on launch when no other device is actively playing.
- A private local cache of library data, details, art, and lyrics to stay within Spotify's
  personal-tier API quotas, with bounded pruning of old/excess entries. No telemetry, analytics,
  or tracking; lyrics lookups go only to the sources listed below.

## Requirements

- A Spotify account with **Premium** (required for local playback).
- Your own Spotify developer app for Web API sign-in. Ferrite uses Authorization Code + PKCE
  and keeps its own tokens; there is no client secret involved.
- Linux: a desktop with Wayland or X11 and `libasound.so.2` (ALSA runtime library) for audio.

## Install

### AppImage (Linux x86_64)

```sh
chmod +x ferrite-linux-x86_64.AppImage
./ferrite-linux-x86_64.AppImage
```

The AppImage bundles Ferrite only; ensure your system has `libasound.so.2` installed
(`alsa-lib` on Fedora/Arch, `libasound2` on Debian/Ubuntu).

### Flatpak (Linux x86_64)

The release includes a single-file Flatpak bundle (`ferrite-linux-x86_64.flatpak`). It uses
the Freedesktop 26.08 runtime from Flathub and works on distributions with Flatpak installed:

```sh
flatpak remote-add --user --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
flatpak install --user ./ferrite-linux-x86_64.flatpak
flatpak run dev.ferrite.Ferrite
```

Ferrite's Flatpak has network, Wayland/X11, GPU, audio, MPRIS, and Secret Service (keyring)
access. Its config/cache live under `~/.var/app/dev.ferrite.Ferrite/`.

To build the bundle locally from source:

```sh
./flatpak/build.sh
```

### Tarball (Linux x86_64)

The release tarball uses FHS paths (`usr/bin`, `usr/share/applications`,
`usr/share/icons/hicolor/scalable/apps`). Extract and install per-user:

```sh
tar xzf ferrite-linux-x86_64.tar.gz
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/scalable/apps
cp ferrite-linux-x86_64/usr/bin/ferrite ~/.local/bin/
cp ferrite-linux-x86_64/usr/share/applications/dev.ferrite.Ferrite.desktop ~/.local/share/applications/
cp ferrite-linux-x86_64/usr/share/icons/hicolor/scalable/apps/dev.ferrite.Ferrite.svg ~/.local/share/icons/hicolor/scalable/apps/
update-desktop-database ~/.local/share/applications 2>/dev/null || true
gtk-update-icon-cache -f -t ~/.local/share/icons/hicolor 2>/dev/null || true
```

Make sure `~/.local/bin` is on your `PATH` (the desktop entry runs `ferrite`). On Fedora
Silverblue, placing the binary in `~/.local/bin` avoids layering packages.

### Windows (experimental)

Download `ferrite-windows-x86_64.zip`, extract it, and run `ferrite.exe`. The executable is
linked against the static MSVC runtime, so no separate Visual C++ redistributable is needed.
Windows runtime flows (Credential Manager, WASAPI audio, media keys) are not yet verified;
please report issues if you try it.

## Connect Spotify (one-time, ≈5 minutes)

Ferrite signs in through your own Spotify developer app:

1. Open <https://developer.spotify.com/dashboard> → **Create app** (for example, name it
   `Ferrite`).
2. In the app's **Settings** → **Redirect URIs**, add `http://127.0.0.1:8888/callback` → Save.
3. Copy the **Client ID** and paste it on Ferrite's login screen, or set
   `FERRITE_SPOTIFY_CLIENT_ID` in Ferrite's environment. The Client ID is a public identifier,
   not a secret.

Click **Connect Spotify** and approve in your browser. The refresh token is stored in your OS
credential store (Secret Service/keyring on Linux, Credential Manager on Windows). If no
credential store is available (common on minimal Linux desktops), Ferrite falls back to
`<config_dir>/ferrite/token.json` with owner-only permissions (`0600`) and creates the config
directory as `0700`.

**Local playback uses a second authorization.** The first time you play a track, Ferrite opens
your browser once for Spotify's playback/streaming consent (using librespot's official client
ID) and caches those credentials under `<cache_dir>/ferrite/librespot`. After that, playback
starts without another prompt. Two logins total, both cached.

Signing out from the account menu or Settings removes the Web API token, playback credentials,
and account caches from this device.

## Keyboard shortcuts

| Key | Action |
| --- | --- |
| `Space` | Play / pause (or play the focused track row) |
| `Enter` | Play the focused track row |
| `/` | Open Search and focus its field |
| `Ctrl+F` / `Cmd+F` | Focus the filter on Liked Songs or a playlist/album detail page; otherwise open Search |
| `Alt+Left` | Go back from a playlist/album/artist detail page or the Equalizer page |
| `Esc` | Exit full-window lyrics, or clear the Liked Songs/detail filter (overlays handle `Esc` first) |
| `F11` | Toggle fullscreen |
| `N` / `P` | Next / previous track |
| `S` | Toggle shuffle |
| `R` | Cycle repeat |
| `L` | Like / unlike the current track (or the focused row) |
| Media keys | Play/pause, next, previous, stop |

Most shortcuts are ignored while typing in a text field; F11, media keys, and the
filter/search shortcuts still work there. On Linux, Ferrite publishes an MPRIS player so
GNOME/KDE media widgets and `playerctl` can control it.

## Data and cache

- Settings: `<config_dir>/ferrite/settings.json`
- Credential-store fallback: `<config_dir>/ferrite/token.json` (mode `0600`)
- Cache: `<cache_dir>/ferrite/` — library lists, cached detail pages, album art, cached lyrics,
  the paused playback session, librespot credentials, and a bounded librespot audio cache
  (256 MB). Old/excess detail and lyrics entries and least-recently-written art are pruned on
  startup; librespot's audio cache has its own 256 MB cap.
- `<config_dir>` is `~/.config` and `<cache_dir>` is `~/.cache` on Linux; `%APPDATA%` and
  `%LOCALAPPDATA%` on Windows.

When the lyrics panel is opened, Ferrite looks up the current track by title, artist, album, and
duration (no account token or personal data is sent): first the free open
[lrclib.net](https://lrclib.net) database, then NetEase Cloud Music when no synced match is
found, and finally Lyrics.ovh for plain lyrics. Results are cached locally for 30 days, and the
panel footer shows which source supplied them.

Spotify's personal tier has small per-endpoint daily quotas. Ferrite caches lists, details, and
art to reduce requests; known data stays visible while a refresh is in progress, and a
rate-limit message explains when a quota is reached.

## Build from source

Prerequisites (Rust stable; on Windows, MSVC toolchain + Windows SDK):

- Fedora: `sudo dnf install alsa-lib-devel libxkbcommon-devel wayland-devel pkgconf-pkg-config`
- Debian/Ubuntu: `sudo apt-get install libasound2-dev libxkbcommon-dev libwayland-dev pkg-config`
- Arch: `sudo pacman -S alsa-lib libxkbcommon wayland pkgconf`
- Runtime on Linux: `libasound.so.2` (`alsa-lib` / `libasound2`)

```sh
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
```

`cargo build --release` produces `target/release/ferrite`. Release bundles (AppImage, Flatpak,
tarball, Windows zip) are built by the `Release` workflow on version tags (`v*`) and attach a
`SHA256SUMS` file to the GitHub release.

### Development scenes

Debug builds include headless fixture scenes for layout and regression checks (release builds
do not compile them):

```sh
cargo run -- --snap out.png --scene library
# scenes: logged-out | library | playing | paused | pending | search | devices |
#         account-menu | home | showcase | lyrics | context-menu | queue-popover |
#         settings | create-playlist | eq | detail | detail-artist
```

Live scenes (`live-playlists`, `live-albums`, `live-artists`) require a stored token.

## Security

See [SECURITY.md](SECURITY.md) for the current dependency-advisory triage and risk notes.

## License

[GNU Affero General Public License v3.0](LICENSE). Ferrite is an independent project and is not affiliated with or endorsed by
Spotify. Spotify is a trademark of Spotify AB. It uses [Rune](https://github.com/anomalyco/rune)
and [librespot](https://github.com/librespot-org/librespot) under their respective licenses.
