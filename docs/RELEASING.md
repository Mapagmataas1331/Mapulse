# Releases and updates

Same layout as PocketCam: one public repo. `main` is the app, the `website` branch is
[pulse.ma.cyou](https://pulse.ma.cyou) (GitHub Pages, deployed from that branch), and releases live in this repo.

## Cutting a release

1. Bump `version` in `Cargo.toml` (and commit `Cargo.lock`), then push to `main`.
2. **Release** (`.github/workflows/release.yml`, `windows-latest`) sees a version without a release, then:
   - runs `cargo test` and `build.ps1` (app + Native AOT sensor helper);
   - creates the GitHub Release `vX.Y.Z` with `mapulse.exe`, `mapulse-sensord.exe`, `Mapulse-windows-x64.zip` (with `mapulse.scr`), `mapulse-linux-x86_64.tar.gz`, `mapulse-linux-aarch64.tar.gz` (built first by the `linux` job with cargo-zigbuild against glibc 2.28),
     `SHA256SUMS` and `latest.toml`; the notes are the commit subjects since the last tag.

A push to `main` or a tag whose version already has a release exits green and does nothing, so a second run from the same push (a version bump plus its tag) never shows as a failed check. To rebuild and replace the assets, run the workflow by hand. The workflow never commits, so it adds no contributors.

GitHub won't let the workflow token create a tag on a commit that itself changes `.github/workflows/`. If a version
bump comes in the same commit as a workflow change, push the tag yourself: `git tag vX.Y.Z && git push origin vX.Y.Z`.

## Stable links

The website and the README only use "latest" links, so nothing has to be edited per release:

- `https://github.com/Mapagmataas1331/Mapulse/releases/latest/download/Mapulse-windows-x64.zip` (download)
- `https://github.com/Mapagmataas1331/Mapulse/releases/latest/download/latest.toml` (in-app update manifest)
- `https://api.github.com/repos/Mapagmataas1331/Mapulse/releases/latest` (the site reads the version, date, size
  and SHA-256 from here, like PocketCam's site reads its tag)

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

## Website

`git worktree add ..\Mapulse-website website` (already set up on the dev PC at `M:\Projects\Mapulse-website`).
Commit and push the `website` branch; Pages redeploys within a minute.
