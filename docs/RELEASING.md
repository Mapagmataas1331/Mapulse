# Releases and updates

## Cutting a release

1. Bump `version` in `Cargo.toml` (and commit `Cargo.lock`), then push to `main`.
2. **Release** (`.github/workflows/release.yml`, `windows-latest`) sees a version without a release, then:
   - runs `cargo test` and `build.ps1` (app + Native AOT sensor helper);
   - creates the GitHub Release `vX.Y.Z` in this repo with `mapulse.exe`, `mapulse-sensord.exe`,
     `Mapulse-windows-x64.zip`, `SHA256SUMS` and `latest.toml`; notes are the commit subjects since the last tag;
   - mirrors the same files to the public repo **Mapagmataas1331/Mapulse-releases**.

Pushing a `vX.Y.Z` tag (matching `Cargo.toml`) or running the workflow by hand does the same and refreshes the assets
of an existing release. A push to `main` whose version already has a release does nothing. The workflow never commits
to this repo, so it adds no contributors.

## Why a public releases repo

This repo is private, so its release assets can't be downloaded without a GitHub token, which an app can't ship.
The release workflow therefore copies every release to `Mapulse-releases`, a public repo that holds no source:

1. Release pushes the files to a short-lived `incoming` branch there over SSH, using a write **deploy key**
   that works for that one repo only (secret `RELEASES_DEPLOY_KEY` here, public key under the releases repo's
   *Settings → Deploy keys*).
2. That repo's **Publish** workflow checks `SHA256SUMS`, creates the public release with its own `GITHUB_TOKEN`,
   and deletes the branch, so no binary stays in git history.

Stable links for the website and the README:

- `https://github.com/Mapagmataas1331/Mapulse-releases/releases/latest/download/Mapulse-windows-x64.zip`
- `https://github.com/Mapagmataas1331/Mapulse-releases/releases/latest/download/latest.toml` (update manifest)

If the secret is missing, the release is still created here and the job prints a warning.

## In-app updates (`src/update.rs`)

- **When:** 20 s after the window is first shown, then at most once a day, and only while the window is visible.
  Hidden or in the tray means no check. Turn it off in *Settings → About*; the tray's *Check for updates…* and
  *Check now* always work.
- **How:** one HTTPS GET of `latest.toml` through WinHTTP (system proxy, no extra crates), on a short-lived thread.
- **Confirm first:** a newer version shows a toast and an entry on *Settings → About*. Nothing is downloaded until
  you click *Download and install* and confirm. *Skip this version* silences it.
- **Install:** each changed file is downloaded to `*.new` and checked against the manifest's SHA-256. Then the running
  `mapulse.exe` is renamed to `mapulse.exe.old` (Windows allows that), the new file takes its name, and Mapulse
  restarts. The new process waits for the old one to exit and deletes the `.old` files. If a rename fails,
  everything is rolled back. `mapulse-sensord.exe` is only refreshed where it already exists. The service copy in
  `C:\Program Files\Mapulse` is updated by *Settings → Sensors → Repair / update*, which Mapulse offers by itself when
  the helper protocol changes.
- **State:** `%APPDATA%\Mapulse\update.toml` (auto on/off, last check, skipped version).
- If Mapulse sits in a folder it can't write to (for example Program Files), it says so and links the download page.
