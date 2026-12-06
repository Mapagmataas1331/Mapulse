# Open Graph image

`og.html` is the 1200×630 social card for mapulse.ma.cyou (same palette, fonts and wordmark as the site, plus the
real hero screenshot). The rendered file is `images/og.png`, referenced by `og:image` and `twitter:image` in `index.html`.

Re-render after changing the template or the screenshot (Chrome or Edge, from the repo root):

```sh
chrome --headless=new --hide-scrollbars --force-device-scale-factor=1 --window-size=1200,630 \
  --allow-file-access-from-files --screenshot=images/og.png "file://$PWD/tools/og/og.html"
```

On Windows, `msedge` works the same way with `--screenshot=%CD%\images\og.png "file:///%CD%/tools/og/og.html"`.
