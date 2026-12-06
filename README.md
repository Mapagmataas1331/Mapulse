# Mapulse website (`website` branch)

Product site for [Mapulse](https://github.com/Mapagmataas1331/Mapulse), live at **[pulse.ma.cyou](https://pulse.ma.cyou)**.
Same layout as PocketCam: this is the `website` branch of the Mapulse repo, served by GitHub Pages
(*Deploy from a branch* → `website` / `/ (root)`, custom domain `pulse.ma.cyou`, HTTPS enforced).
On the dev PC it is a worktree: `git worktree add ..\Mapulse-website website` → `M:\Projects\Mapulse-website`.

## Stack

Plain static files, no build step and no dependencies:

- `index.html`: the whole page (hero, features, efficiency, presets and screenshots, sensors, download, FAQ, footer).
- `assets/site.css`: the design, matching **ma.cyou** (Inter Variable + JetBrains Mono, the same oklch palette, glass
  surfaces, a quiet static sky in light and dark). Dark/light follows the shared `ma.theme` cookie.
- `assets/site.js`: theme toggle, reveal-on-scroll, the fan demo, the preset gallery, FAQ deep links and the download card.
- `assets/fonts/`: self-hosted Inter and JetBrains Mono woff2.
- `images/`: screenshots (lossless WebP), logo, icons and `og.png`. `tools/og/` re-renders `og.png`.
- `CNAME`, `.nojekyll`, `404.html`, `robots.txt`, `sitemap.xml`, `llms.txt`, `site.webmanifest`, `.well-known/security.txt`.

Run it locally with any static server from this folder, for example `python -m http.server 8099`.

## Download card

Nothing to edit per release. The button always links to
`https://github.com/Mapagmataas1331/Mapulse/releases/latest/download/Mapulse-windows-x64.zip`, and `assets/site.js`
fills in the version, date, size and SHA-256 from `https://api.github.com/repos/Mapagmataas1331/Mapulse/releases/latest`
(the same way PocketCam's site shows its latest tag). Until a release with that zip exists, the card shows
"Release coming soon". The app's own updater reads `latest.toml` from the same release.
