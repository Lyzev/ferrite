<p align="center">
  <img src="assets/ferrite.svg" width="128" height="128" alt="Ferrite icon">
</p>

<p align="center">
  <img src="assets/benchmarks.svg" width="860" alt="Ferrite benchmarks: 1395x realtime EQ throughput, 0.15s cold start, 0.36ms p95 frame CPU, 25.1MB AppImage (Ryzen 7 3700X, Dec 2026)">
</p>

# Ferrite

A native Spotify client in Rust on [Rune](https://github.com/anomalyco/rune) — browse your
library, search, and play music on this machine or control your other devices, with a
built-in 10-band equalizer (presets + custom). Windows and Linux.

**Status: 0.1.0 built, live-verified, and packaged** (Linux AppImage/tarball; Windows zip via CI). Ferrite is its own Spotify Connect device: local
playback (librespot, in-process) with a 10-band EQ (built-in + custom presets), plus
library/search browsing with disk-cached art and library lists. Play a track and it plays
*here*. See [PLAN.md](PLAN.md) for the full design, milestones, and spike results.

Local playback sign-in is separate from the Web API login above: the first time you play
a track, Ferrite opens your browser once for Spotify's consent (streaming scope) and caches
the credentials on disk — never prompts again. (Two logins total, both cached: Web API
refresh token in your OS keyring, playback credentials in `<cache_dir>/ferrite/librespot`.)

Keyboard: `Space` play/pause · `/` or `Ctrl+F` search · `N`/`P` next/previous · `S` shuffle ·
`R` repeat · `L` like current · media keys work everywhere (on Linux, Ferrite also publishes
an MPRIS player — GNOME/KDE media widgets and `playerctl` control it).

Desktop integration (Linux): copy `dev.ferrite.Ferrite.desktop` to
`~/.local/share/applications/` and `assets/ferrite.svg` to
`~/.local/share/icons/hicolor/scalable/apps/dev.ferrite.Ferrite.svg`, with the binary on
your `PATH` as `ferrite`. (The `rune bundle` AppImage/tarball does this for you.)

Note: Spotify's Personal tier has small per-endpoint daily quotas (the library endpoints we
use exhausted during one afternoon of testing; they reset on Spotify's timer, roughly daily).
Ferrite caches your profile, library lists, art, and like-states on disk to stay well inside
them — if a page ever shows a rate-limit line, it's that quota, and the cached copy takes
over on the next launch.

## Run

```sh
cargo run
```

Linux build-time deps: Rune needs `libxkbcommon` + `wayland-client` at runtime (present on
most distros). Building the local-playback engine (M3+) additionally needs ALSA headers
(`alsa-lib-devel` / `libasound2-dev`) on the *building* machine. Windows: MSVC toolchain.

## Connect Spotify (one-time, ≈5 minutes)

Ferrite signs in through your own Spotify developer app (Personal tier, Premium required,
max 5 authorized users — you by default):

1. <https://developer.spotify.com/dashboard> → **Create app** → name it `Ferrite`.
2. App **Settings** → **Redirect URIs** → add `http://127.0.0.1:8888/callback` → Save.
3. Copy the **Client ID** and paste it into Ferrite's login screen (or set
   `FERRITE_SPOTIFY_CLIENT_ID`). It stays on your device; there is no client secret.

Then **Connect Spotify** → approve in your browser → you're in. The refresh token is stored
in your OS credential store (Keychain/Credential Manager/Secret Service), never in a file
in plaintext settings.

## Develop

```sh
cargo test                                        # pure-logic unit tests (PKCE vector, encoding)
cargo run -- --snap out.png --scene library       # headless render, no display needed
cargo run -- --snap out.png --scene settings      # scenes: logged-out | library | settings
```

Layout: one binary crate, small files by concern (`main`, `state`, `view`, `api`, `auth`,
`store`, `theme`, `icons`, `widgets`; `player`/`eq`/`img`/`tracklist`/`mpris` arrive with
their milestones). Details and rationale: [PLAN.md](PLAN.md).
