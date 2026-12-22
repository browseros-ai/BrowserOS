# BrowserOS neo DMG appearance

Background art for the mounted install disk image. The macOS packaging step feeds these to `dmgbuild`, which positions the real app icon and the Applications alias on top of the art and bakes the window layout into the image's `.DS_Store`.

## Files

| File | Size | Purpose |
| --- | --- | --- |
| `background.png` | 640 x 420 | 1x background, matches the DMG window content size |
| `background@2x.png` | 1280 x 840 | Retina variant, picked up automatically by `dmgbuild` |

## Layout contract

The icons are placed by the build, not drawn into the art. Keep the arrow and copy clear of these points so the real icons land on them:

- App icon center: `(165, 190)`
- Applications alias center: `(475, 190)`
- Window content: `640 x 420`, icon size `128`

The arrow is wider than the gap between the two icon zones, so it is placed against the icon art that Finder draws inside them. In a screenshot of the mounted 1x window, the app icon art ends at x `216` and the shadow of the Applications folder starts at x `412`. The arrow spans x `209` to `410`, so its first dot sits behind the app icon and its head ends before the folder.

If you change the art, keep both sizes in sync, keep the copy out of the two icon zones, and keep the arrowhead clear of the Applications folder art. The positions themselves live in `bos_build/steps/package/macos.py` (`DmgAppearance`); change them there and here together.

These are first-pass assets and are safe to replace with a designed version as long as the dimensions and the two icon zones stay the same.
