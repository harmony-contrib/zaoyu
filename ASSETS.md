# Application assets

## Current icon set

The [22-app icon set](branding/app-suite/README.md) is design edition 8, approved
on 2026-12-18 using the built-in imagegen tool. It includes 22 raster masters,
88 opaque RGB PNG exports (1024 / 512 / 256 / 128 px), and two preview sheets.

Edition 8 expands the suite from 18 to 22 apps by adding Beatrune (Kui / 夔),
Kineune (Qingluan / 青鸾), Cutrune (Zouwu / 驺吾), and Glyphune (movable type
and typographic specimen card / 活字与字格); generation metadata is recorded in
[generation/edition-08](branding/app-suite/generation/edition-08/). All 18
Edition 7 masters remain byte-for-byte unchanged (including Edition 7's Bifang
and four-legged Diting in [generation/edition-07](branding/app-suite/generation/edition-07/)
and the four earlier Office masters from edition 3). Office symbols retain their
smaller, complete layout. No upstream, ancient-art or modern character images
were supplied as inputs. The same ivory engraving language is used across the
suite.

[Mythology notes](branding/app-suite/mythology-notes.md) record the subjects,
pronunciations, application associations and textual reference sources.
Some silhouettes, including the Kunpeng transformation and Baize, are original
artistic interpretations rather than historical reconstructions. This describes
the design process, not legal clearance.

Exact prompts, subjects, colors, approved framing and master SHA-256 values are recorded in
[redesign-spec.json](branding/app-suite/redesign-spec.json),
[generation-prompts.txt](branding/app-suite/generation-prompts.txt) and
[names.json](branding/app-suite/names.json). Masters are raster PNGs, not editable
vectors or separated foreground/background layers. Exported icons retain full
square backgrounds; the preview gallery applies optional masks only for display.

## Runtime resources and exports

`python3 tools/export_icons.py` uses Pillow to crop and resize the full masters
using each design's approved `framing`, bake the composition into each PNG, and
synchronize all 22 product icons and entry icons, plus 21 Rust in-app marks:

- `AppScope/resources/base/media/<product>_icon.png` — 512 px opaque desktop icon.
- `entries/<product>/src/main/resources/base/media/app_icon.png` — 512 px opaque desktop icon.
- `entries/<product>/src/main/resources/base/media/start_window_icon.png` — 640 px transparent pure-motif launch screen illustration.
- `entries/<product>/src/main/resources/base/media/window_icon.png` — 128 px tightly framed transparent pure-motif window/Dock icon (`setMissionWindowIcon`) for all 22 applications.
- `branding/<product>-128.png` — 128 px transparent pure-motif window icon (identical to `window_icon.png`) embedded by the 21 editors with a native crate.

Names and bundle identities come from [config/apps.json](config/apps.json).
The supported devices remain `tablet` and `2in1`. Native applications need a
rebuild to consume changed embedded images.

The exporter also creates a standalone offline gallery at
`dist/branding/zaoyu-app-icons.html` and a ZIP of the gallery, icons, application
identity data and design records at `dist/branding/zaoyu-app-icons.zip`.

## Upstream attribution

No upstream ArtCraft logo is used as a HarmonyOS application icon or in-app mark.
Upstream application names are retained only for source attribution. The current
icons do not imply upstream endorsement. Upstream asset inventories remain in
`ASSETS.md` or `ATTRIBUTION.md` at the Git revisions pinned in Cargo.toml.
Software, icon and font license texts remain in `licenses/<upstream>/`.
