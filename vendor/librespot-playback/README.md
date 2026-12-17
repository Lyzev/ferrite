# librespot-playback (vendored)

Copied from `librespot-org/librespot` at workspace commit
`15e02e86c72d96dd39d548e3749f00abe39ffdde` (MIT, see `LICENSE`).

Local patch: `Player::set_normalisation(...)` (and the corresponding
`PlayerCommand::SetNormalisation`) updates loudness-normalisation settings on a
running player without rebuilding it, recomputing the current track's gain and
resetting the limiter envelope. Ferrite uses this so changing Normalize loudness
in Settings takes effect immediately instead of tearing down Spirc (which caused
seconds of audio silence on every change).

When bumping the pinned librespot commit, re-copy `playback/` from the new
checkout and re-apply this small change (see `src/player.rs`, search for
`SetNormalisation`).
