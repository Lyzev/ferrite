# Security

Ferrite stores no secrets in `settings.json`: the Spotify refresh token lives in the OS
credential store (with an owner-only `0600` file fallback), and playback credentials are cached
by librespot under the cache directory. Signing out clears tokens and the account cache.

## Dependency advisory triage

Reviewed on 2026-12-16 against eight Dependabot alerts in `Cargo.lock` (all reviewed and
dismissed). None had a semver-compatible update (`cargo update -p <crate> --dry-run` reports
no newer versions for the pinned ranges). Both groups are accepted as tolerable risk for this
desktop client and should be revisited when librespot updates its dependencies.

### `rsa` 0.9.10 — GHSA-c38w-74pg-36hr / CVE-2023-49092 (medium, Marvin timing side channel)

- Pulled in by `librespot-core 0.8.0`, which pins `rsa = "0.9"`; the fix is in the
  semver-incompatible `rsa 0.10`.
- librespot uses `rsa` only for `RsaPublicKey::verify` against Spotify's fixed server
  handshake key (`core/src/connection/handshake.rs`). It never performs private-key
  operations, so the timing side channel cannot leak a secret key in Ferrite.

### `rustls` 0.22.4 / `rustls-webpki` 0.102.8 — seven advisories

- GHSA-w44r-93j7-qv28 (low), GHSA-c8m5-c952-6cm4 (medium), GHSA-h2v8-394m-p7vv (low),
  GHSA-82j2-j2ch-gfr8 (high), GHSA-xgp8-3hg3-c2mh (low), GHSA-965h-392x-2mh5 (low),
  GHSA-pwjx-qhcg-rvj4 (medium).
- These crates are pulled in only by `hyper-proxy2 0.1.0` -> `hyper-rustls 0.26` /
  `tokio-rustls 0.25`, the legacy proxy connector in `librespot-core`.
- Ferrite does not configure a librespot proxy. Direct connections use librespot's
  `hyper-rustls 0.27` stack with `rustls 0.23.49` and `rustls-webpki 0.103.17`, which are
  outside the affected ranges.
