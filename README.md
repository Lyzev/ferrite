![Ferrite](assets/header.svg)

# Ferrite

A native Spotify client in Rust on [Rune](https://github.com/anomalyco/rune) for Linux and Windows.
Local playback runs through librespot as its own Spotify Connect device; Ferrite can also control
other Connect devices. Linux is the primary platform; Windows builds are experimental.

![Ferrite playing a Taylor Swift playlist](assets/screenshot.png)

| Full-window lyrics | Lyrics panel |
| :-: | :-: |
| ![Full-window lyrics](assets/lyrics-full.png) | ![Synced lyrics side panel](assets/lyrics-panel.png) |

## Install

Requirements: Spotify Premium, your own Spotify developer app, and on Linux `libasound.so.2`
(`alsa-lib` on Fedora/Arch, `libasound2` on Debian/Ubuntu).

### AppImage (Linux)

```sh
chmod +x ferrite-linux-x86_64.AppImage
./ferrite-linux-x86_64.AppImage
```

### Flatpak (Linux)

```sh
flatpak remote-add --user --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
flatpak install --user ./ferrite-linux-x86_64.flatpak
flatpak run dev.ferrite.Ferrite
```

### Tarball (Linux)

```sh
tar xzf ferrite-linux-x86_64.tar.gz
install -Dm755 ferrite-linux-x86_64/usr/bin/ferrite ~/.local/bin/ferrite
install -Dm644 ferrite-linux-x86_64/usr/share/applications/dev.ferrite.Ferrite.desktop ~/.local/share/applications/dev.ferrite.Ferrite.desktop
install -Dm644 ferrite-linux-x86_64/usr/share/icons/hicolor/scalable/apps/dev.ferrite.Ferrite.svg ~/.local/share/icons/hicolor/scalable/apps/dev.ferrite.Ferrite.svg
```

Make sure `~/.local/bin` is on your `PATH`.

### Windows

Download `ferrite-windows-x86_64.zip` and run `ferrite.exe`. Windows support is experimental and
runtime flows are not verified yet.

## Spotify setup

1. Create an app at <https://developer.spotify.com/dashboard>.
2. Add `http://127.0.0.1:8888/callback` as a redirect URI.
3. Paste the Client ID into Ferrite, or set `FERRITE_SPOTIFY_CLIENT_ID`.
4. Click **Connect Spotify** and approve access.

The refresh token is stored in the OS keyring, or `<config_dir>/ferrite/token.json` with `0600`
permissions if no keyring is available. Local playback asks once for Spotify streaming consent via
librespot and caches it under `<cache_dir>/ferrite/librespot`. Signing out removes stored tokens and
account data.

## Build

Prerequisites: Rust stable; on Windows, the MSVC toolchain and Windows SDK.

- Fedora: `sudo dnf install alsa-lib-devel libxkbcommon-devel wayland-devel pkgconf-pkg-config`
- Debian/Ubuntu: `sudo apt-get install libasound2-dev libxkbcommon-dev libwayland-dev pkg-config`
- Arch: `sudo pacman -S alsa-lib libxkbcommon wayland pkgconf`

```sh
cargo build --release --locked
cargo test --locked
```

## Data

Settings live in `<config_dir>/ferrite` and cached data in `<cache_dir>/ferrite` (`~/.config` and
`~/.cache` on Linux; `%APPDATA%` and `%LOCALAPPDATA%` on Windows). Ferrite has no telemetry. Lyrics
lookups send only the track title, artist, album, and duration to LRCLIB, NetEase Cloud Music, and
Lyrics.ovh.

## License

Ferrite is free software under the [GNU Affero General Public License v3.0](LICENSE): you may
run it for any purpose, study and modify the source, and redistribute copies or modified
versions under the same license, making source available when modified versions are offered over
a network. Ferrite is not affiliated with or endorsed by Spotify. Rune and librespot are used
under their respective licenses.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).
