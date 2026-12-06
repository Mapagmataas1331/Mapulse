# mapulse-website

Product site for [Mapulse](https://mapulse.ma.cyou), a tiny hardware monitor for Windows. It lives at
**mapulse.ma.cyou**, next to [pocketcam.ma.cyou](https://pocketcam.ma.cyou).

## Stack

Plain static files, no build step and no dependencies, like `PocketCam-website`:

- `index.html`: the whole page (hero, features, efficiency, presets and screenshots, sensors, download, FAQ, footer).
- `assets/site.css`: the design, written to match **ma.cyou** (Inter Variable + JetBrains Mono, the same oklch palette at
  hue 262, glass surfaces, a quiet static sky in light and dark). Dark/light follows the shared `ma.theme` cookie, so a
  choice made on ma.cyou carries over.
- `assets/site.js`: theme toggle, reveal-on-scroll, the fan demo, the preset gallery, FAQ deep links and the download
  card. About 11 KB, no libraries. Animations pause when the tab or the section is off screen and respect
  `prefers-reduced-motion`.
- `assets/fonts/`: self-hosted Inter (latin, variable) and JetBrains Mono 400/500 woff2 from Fontsource.
- `images/`: screenshots as lossless WebP, the logo (`ma.svg` black, `ma-i.svg` white, from `M:\Files\Images`), icons and `og.png`.
- `latest.json`: the **update manifest** (see below).
- `CNAME`, `.nojekyll`, `404.html`, `robots.txt`, `sitemap.xml`, `llms.txt`, `site.webmanifest`, `.well-known/security.txt`.
- `tools/og/`: the template and instructions for re-rendering `images/og.png`.

Run it locally with any static server from the repo root, for example `python -m http.server 8099` or `npx serve`.

## Deploy (GitHub Pages, same as PocketCam-website)

The repo root is the site. `CNAME` (`mapulse.ma.cyou`) and `.nojekyll` are already here.

1. Create the GitHub repo (`Mapagmataas1331/mapulse-website`) and push `main`.
2. Settings → Pages → *Deploy from a branch* → `main` / `/ (root)`. Note: GitHub Pages on a **private** repo needs a paid
   plan (Pro/Team); on a free account the repo must be public. This repo holds no secrets, so public is fine.
3. DNS for `ma.cyou`: add `CNAME  mapulse  →  mapagmataas1331.github.io`, same as `pocketcam`.
4. Settings → Pages → tick *Enforce HTTPS* once the certificate is issued.

The ma.cyou main site itself runs on Cloudflare (Workers static assets); if you ever move this site there, serve the repo
root as the assets directory, and add the same `_headers` caching idea (long cache for `/assets/*` and `/images/*`).

## Update manifest and download: `/latest.json`

The download card reads `/latest.json` at runtime and only enables the button when the manifest says the release is real.
Until then the card shows "Release coming soon". The same file is meant for the in-app updater, so it is public, static and
served with `Access-Control-Allow-Origin: *` by GitHub Pages.

```json
{
  "schema": 1,
  "status": "released",
  "name": "Mapulse",
  "version": "0.9.0",
  "pub_date": "2026-12-20T10:00:00Z",
  "notes": "Short plain-text release notes.",
  "notes_url": "https://example.com/release-notes",
  "min_supported": "0.8.0",
  "platforms": {
    "windows-x86_64": {
      "url": "https://example.com/mapulse-0.9.0-windows-x64.zip",
      "asset": "mapulse-0.9.0-windows-x64.zip",
      "size": 4400000,
      "sha256": "…64 hex characters…"
    }
  }
}
```

- `status` is `"placeholder"` (current, button disabled) or `"released"`.
- `url` must be a public `https://` URL. **A private GitHub repo's release assets are not publicly downloadable**, so the
  binary has to be hosted somewhere public: a release on a public repo (for example this website repo), Cloudflare R2, or
  another server. Fill `url`, `asset`, `size` (bytes) and `sha256` from the release build.
- Anything containing `REPLACE` is treated as unset. The placeholders in the committed file are all `REPLACE_WITH_…`.
- A release job can regenerate this file and commit it to this repo (a fine-grained token with *Contents: write* on this
  repo only). Pages redeploys within a minute; the file is cached for about 10 minutes.

## Things to confirm before launch

- The efficiency numbers (about 0.4% of one CPU thread, about 13 MB RAM, near zero hidden) and the "measured on" footnote.
- The packaging described in the install steps (an unpacked `mapulse.exe`, no installer) and the SmartScreen FAQ entry.
- Screenshots are from v0.7/v0.8 builds; retake them when the UI changes (they are in `images/`).
