# Floating Tracks — Icon Composer source layers

These files translate the selected Float DAW icon direction into clean 1024 × 1024 SVG artwork. The import layers are square and intentionally unmasked. They contain no blur, shadow, gradient, opacity, or baked-in specular highlight so Icon Composer can supply those effects dynamically.

`FloatDAW-Floating-Tracks.icon` is the source of truth for the finished appearance. `icon-source.png` is its 1024 × 1024 Default appearance exported from Icon Composer and is the source used to generate the bundled application icons.

## Recommended Icon Composer structure

Import the numbered SVGs, then arrange them back-to-front in at most four groups:

1. **Background** — Set a native Icon Composer background to `#FBFAF8`. `00-background-optional.svg` is included only when a graphic background is preferable.
2. **Lower tracks** — `10-lilac-track.svg` and `20-blue-track.svg`.
3. **Middle tracks** — `30-sand-track.svg` and `40-sage-track.svg`.
4. **Lead track** — `50-terracotta-track.svg`.

`preview.svg` is a flattened visual reference only. Do not import it as an additional layer.

## Palette

- Pearl background: `#FBFAF8`
- Terracotta lead: `#B86F58`
- Sage: `#829C88`
- Sand: `#C8A866`
- Dusty blue: `#8DA3BF`
- Soft lilac: `#A79ABA`

## Icon Composer starting point

- Canvas/platform: macOS, 1024 × 1024.
- Keep all layers centered at x/y 0 and scale 100% for the first pass.
- Start with low translucency and restrained refraction on the lower and middle groups.
- Give the terracotta lead group the strongest edge definition; avoid making every layer equally glossy.
- Check Default, Dark, Clear, and Tinted appearances as well as the smallest preview sizes before committing.
- Let the system apply the rounded mask, shadows, and specular highlights.

## Updating the application icons

After changing the Icon Composer document:

1. Export the iOS/macOS Default appearance at 1024 pt, 1× as `icon-source.png`.
2. Generate icons into a temporary directory with `npm run tauri -- icon src-tauri/icons/icon-composer/floating-tracks/icon-source.png --output <temporary-directory>` from `apps/desktop`.
3. Copy only `32x32.png`, `64x64.png`, `128x128.png`, `128x128@2x.png`, `icon.png`, `icon.icns`, and `icon.ico` into `src-tauri/icons/`.
4. Build the macOS app bundle and confirm its `Contents/Resources/icon.icns` matches `src-tauri/icons/icon.icns`.
