# App icon

The lowercase s drawn as a bowing butler, chosen on 2026-12-18.

| File | What it is |
|---|---|
| `steward-mark.svg` | the mark alone, navy on transparent |
| `steward-icon.svg` | the mark in off-white on a full navy rounded square: Windows and Linux |
| `steward-icon-macos.svg` | the same on Apple's icon grid, with its margin: macOS |
| `png/steward-N.png` | `steward-icon.svg` at N pixels, for Linux packages and the `.ico` |
| `png/macos/steward-N.png` | `steward-icon-macos.svg` at N pixels, for the `.icns` |
| `steward.ico` | `png/` up to 256 pixels; embedded in `steward-gui.exe` and used by the Windows installers |
| `steward.icns` | `png/macos/`; used by the macOS app |

The mark was traced from a raster drawing with vtracer-cli 1.0.0. Each PNG was rendered with
headless Edge, which opens no window, from a small HTML page that places the SVG at N by N
pixels (`<img src="file:///…/steward-icon.svg" width="N" height="N">` in a body without
margin). Headless Edge keeps a minimum window width, so the SVG opened directly is centred in
a wider page and the N by N screenshot cuts it.

```sh
msedge --headless --disable-gpu --hide-scrollbars --default-background-color=00000000 \
  --force-device-scale-factor=1 --window-size=N,N --screenshot=<out.png> file:///<page.html>
```

Sizes: 16, 24, 32, 48, 64, 128, 256 and 512 from `steward-icon.svg`; 16, 32, 64, 128, 256, 512
and 1024 from `steward-icon-macos.svg`. Then `cargo run -p xtask -- icons --dir
crates/steward-gui/icons` packs the PNGs into `steward.ico` and `steward.icns`.
