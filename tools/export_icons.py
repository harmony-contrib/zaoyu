#!/usr/bin/env python3
"""Export the approved icon masters, sync runtime assets, and package the offline atlas.

Requires Pillow. Artwork is created with imagegen; this script applies approved
framing, resizes, generates full-bleed HarmonyOS launch screen motifs, and
packages the masters. Run: python3 tools/export_icons.py
"""

import base64
from collections import deque
import csv
from functools import lru_cache
import hashlib
import json
import math
from pathlib import Path
import shutil
import zipfile

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[1]
SUITE = ROOT / "branding/app-suite"
OUT = ROOT / "dist/branding"
SIZES = (1024, 512, 256, 128)

SPLASH_MOTIF_SIZE = 640
SPLASH_FILL_RATIO = 0.85
WINDOW_ICON_SIZE = 128
WINDOW_ICON_FILL_RATIO = 0.92
ISOLATED_SPECK_MAX_PIXELS = 16

START_WINDOW_PROFILE = {
    "startWindowBackgroundColor": "$color:start_window_background",
    "startWindowIllustration": "$media:start_window_icon",
    "startWindowType": "REQUIRED_SHOW",
    "startWindowColorModeType": "FOLLOW_APPLICATION",
}

OBSOLETE_MEDIA_FILES = (
    "layered_image.json",
    "icon_bg.png",
    "icon_fg.png",
    "start_window_bg.png",
    "start_window_brand.png",
)


def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n")


def write_csv(path, rows):
    with path.open("w", encoding="utf-8-sig", newline="") as handle:
        csv.writer(handle, lineterminator="\n").writerows(rows)


def data_url(path):
    return "data:image/png;base64," + base64.b64encode(path.read_bytes()).decode("ascii")


def parse_hex_rgb(hex_color):
    value = hex_color.lstrip("#")
    if len(value) != 6:
        raise ValueError(f"Expected 6-digit hex color, got {hex_color!r}")
    return (int(value[0:2], 16), int(value[2:4], 16), int(value[4:6], 16))


def color_dist(a, b):
    dr = a[0] - b[0]
    dg = a[1] - b[1]
    db = a[2] - b[2]
    return math.sqrt(dr * dr + dg * dg + db * db)


def sample_master_bg(source, fallback_rgb):
    """Estimate the exact flat background RGB of a master from its border pixels."""
    w, h = source.size
    step = max(1, w // 64)
    samples = []
    for x in range(0, w, step):
        samples.append(source.getpixel((x, 0)))
        samples.append(source.getpixel((x, h - 1)))
    for y in range(0, h, step):
        samples.append(source.getpixel((0, y)))
        samples.append(source.getpixel((w - 1, y)))
    near = [px for px in samples if color_dist(px, fallback_rgb) <= 36.0]
    if not near:
        return fallback_rgb
    rs = sorted(px[0] for px in near)
    gs = sorted(px[1] for px in near)
    bs = sorted(px[2] for px in near)
    mid = len(near) // 2
    return (rs[mid], gs[mid], bs[mid])


def framed_icon(source, size, design, *, pad_color=None):
    """Bake the approved CSS translate(x%, y%) scale(s) into a square PNG.

    Translation is relative to the unscaled icon frame, with a centered origin.
    Keep fractional crop coordinates and sample directly from the full master.
    A translated source can expose a thin strip of the preview's background.
    """
    framing = design["framing"]
    scale, x, y = (float(framing[key]) for key in ("scale", "x", "y"))
    if not all(math.isfinite(value) for value in (scale, x, y)) or scale <= 0:
        raise ValueError(f"Invalid icon framing: {framing}")
    width, height = source.size
    left = (0.5 - (0.5 + x / 100) / scale) * width
    top = (0.5 - (0.5 + y / 100) / scale) * height
    right, bottom = left + width / scale, top + height / scale
    padding = (max(0, math.ceil(-left)), max(0, math.ceil(-top)),
               max(0, math.ceil(right - width)), max(0, math.ceil(bottom - height)))
    if any(padding):
        pad_left, pad_top, pad_right, pad_bottom = padding
        fill = pad_color if pad_color is not None else design["bg"]
        canvas = Image.new("RGB", (width + pad_left + pad_right, height + pad_top + pad_bottom), fill)
        canvas.paste(source, (pad_left, pad_top))
        source = canvas
        left, right = left + pad_left, right + pad_left
        top, bottom = top + pad_top, bottom + pad_top
    return source.resize((size, size), Image.Resampling.LANCZOS, box=(left, top, right, bottom))


def _quad_bezier(p0, p1, p2, steps=36):
    pts = []
    for i in range(steps + 1):
        t = i / steps
        u = 1.0 - t
        pts.append((
            u * u * p0[0] + 2.0 * u * t * p1[0] + t * t * p2[0],
            u * u * p0[1] + 2.0 * u * t * p1[1] + t * t * p2[1],
        ))
    return pts


def _complete_motrune_wingtips(source, sampled_bg):
    """Complete the three feather tips of 06-motion.png that touch the master border.

    The Edition 07 master itself remains byte-for-byte untouched; this extension
    applies only when extracting the un-cropped splash screen illustration so no
    straight canvas clip appears against the full-bleed background.
    """
    w, h = source.size
    pad_t, pad_r = 40, 110
    canvas = Image.new("RGB", (w + pad_r, h + pad_t), sampled_bg)
    canvas.paste(source, (0, pad_t))

    px0, py0 = 800, 0
    pw, ph = (w + pad_r) - px0, 340
    hi = canvas.crop((px0, py0, px0 + pw, py0 + ph)).resize((pw * 2, ph * 2), Image.Resampling.LANCZOS)
    draw = ImageDraw.Draw(hi)
    ink = (18, 41, 63)
    ivory = (252, 240, 211)

    def pt(gx, gy):
        return ((gx - px0) * 2.0, (gy + pad_t - py0) * 2.0)

    def draw_feather(upper_curve, lower_curve, inner_upper=None, inner_lower=None):
        outer = [pt(x, y) for x, y in upper_curve] + [pt(x, y) for x, y in reversed(lower_curve)]
        draw.polygon(outer, fill=ink)
        if inner_upper and inner_lower:
            inner = [pt(x, y) for x, y in inner_upper] + [pt(x, y) for x, y in reversed(inner_lower)]
            draw.polygon(inner, fill=ivory)

    # Top rear-wing feather tip (master x=854..865 at y=0).
    draw_feather(
        _quad_bezier((853.8, 2.0), (859.0, -5.5), (863.0, -11.5), 24),
        _quad_bezier((865.2, 2.0), (865.0, -4.5), (863.0, -11.5), 24),
    )

    # Upper right primary feather (master y=96..174 at x=1253).
    f1_tip = (1330.0, 34.0)
    f1_itip = (1314.0, 50.5)
    draw_feather(
        _quad_bezier((1246.0, 100.5), (1292.0, 69.0), f1_tip, 36),
        _quad_bezier((1246.0, 180.0), (1306.0, 130.0), f1_tip, 36),
        _quad_bezier((1248.0, 107.5), (1286.0, 81.0), f1_itip, 36),
        _quad_bezier((1248.0, 171.0), (1294.0, 126.0), f1_itip, 36),
    )

    # Second right primary feather (master y=187..250 at x=1253).
    f2_tip = (1319.0, 136.0)
    f2_itip = (1303.0, 151.0)
    draw_feather(
        _quad_bezier((1246.0, 191.0), (1288.0, 166.0), f2_tip, 36),
        _quad_bezier((1246.0, 255.0), (1296.0, 212.0), f2_tip, 36),
        _quad_bezier((1248.0, 197.5), (1280.0, 177.0), f2_itip, 36),
        _quad_bezier((1248.0, 246.5), (1286.0, 208.0), f2_itip, 36),
    )

    patch = hi.resize((pw, ph), Image.Resampling.LANCZOS)
    canvas.paste(patch, (px0, py0))
    # Restore original master interior pixels up to x=w-2, y>=pad_t+1 so the join is seamless.
    canvas.paste(source.crop((0, 1, w - 1, h)), (0, pad_t + 1))
    return canvas


def _drop_isolated_specks(visited, w, h, max_pixels=ISOLATED_SPECK_MAX_PIXELS):
    """Mark disconnected tiny foreground specks (e.g. single corner noise pixels) as background."""
    seen = bytearray(w * h)
    for start in range(w * h):
        if visited[start] or seen[start]:
            continue
        component = []
        queue = deque([start])
        seen[start] = 1
        while queue:
            idx = queue.popleft()
            component.append(idx)
            x = idx % w
            y = idx // w
            y0 = max(0, y - 1)
            y1 = min(h - 1, y + 1)
            x0 = max(0, x - 1)
            x1 = min(w - 1, x + 1)
            for ny in range(y0, y1 + 1):
                nrow = ny * w
                for nx in range(x0, x1 + 1):
                    nidx = nrow + nx
                    if not visited[nidx] and not seen[nidx]:
                        seen[nidx] = 1
                        queue.append(nidx)
        if len(component) <= max_pixels:
            for idx in component:
                visited[idx] = 1


def _extract_motif_icon(source, design, *, size, fill_ratio, drop_isolated_specks=False):
    """Extract the complete un-cropped motif onto a transparent RGBA square canvas.

    Uses outer flood-fill (plus enclosed background pockets on mythical-beast masters)
    and nearest-foreground color-projection alpha matting so dark ink outlines remain
    solid and anti-aliased fringes composite cleanly with zero halo.
    """
    brand_rgb = parse_hex_rgb(design["bg"])
    sampled_bg = sample_master_bg(source, brand_rgb)
    if design["product"] == "motrune":
        source = _complete_motrune_wingtips(source, sampled_bg)
    src = source.convert("RGB")
    w, h = src.size
    raw = src.tobytes()
    bg_r, bg_g, bg_b = sampled_bg

    # Keep background tolerance safely below the distance to dark ink #142B32
    # (critical for deep teal/navy backgrounds like nodune #244D4A).
    ink_dist = color_dist(sampled_bg, (20, 43, 50))
    hard_bg = min(20.0, max(12.0, ink_dist * 0.34))
    hard_bg_sq = hard_bg * hard_bg

    visited = bytearray(w * h)
    queue = deque()

    def is_bg_pixel(idx):
        off = idx * 3
        dr = raw[off] - bg_r
        dg = raw[off + 1] - bg_g
        db = raw[off + 2] - bg_b
        return (dr * dr + dg * dg + db * db) <= hard_bg_sq

    for x in range(w):
        for idx in (x, (h - 1) * w + x):
            if not visited[idx] and is_bg_pixel(idx):
                visited[idx] = 1
                queue.append(idx)
    for y in range(1, h - 1):
        for idx in (y * w, y * w + (w - 1)):
            if not visited[idx] and is_bg_pixel(idx):
                visited[idx] = 1
                queue.append(idx)

    while queue:
        idx = queue.popleft()
        x = idx % w
        y = idx // w
        if x > 0:
            n = idx - 1
            if not visited[n] and is_bg_pixel(n):
                visited[n] = 1
                queue.append(n)
        if x + 1 < w:
            n = idx + 1
            if not visited[n] and is_bg_pixel(n):
                visited[n] = 1
                queue.append(n)
        if y > 0:
            n = idx - w
            if not visited[n] and is_bg_pixel(n):
                visited[n] = 1
                queue.append(n)
        if y + 1 < h:
            n = idx + w
            if not visited[n] and is_bg_pixel(n):
                visited[n] = 1
                queue.append(n)

    # Mythical-beast engravings use only parchment-ivory and dark ink, so any
    # enclosed pocket matching the flat background (between limbs/tails) is background.
    if design.get("theme") == "中国神话异兽":
        interior_bg_sq = (hard_bg * 0.90) ** 2
        for idx in range(w * h):
            if not visited[idx]:
                off = idx * 3
                dr = raw[off] - bg_r
                dg = raw[off + 1] - bg_g
                db = raw[off + 2] - bg_b
                if (dr * dr + dg * dg + db * db) <= interior_bg_sq:
                    visited[idx] = 1

    if drop_isolated_specks:
        _drop_isolated_specks(visited, w, h)

    # Identify a 1-pixel fringe band (8-connected) bordering transparent pixels so thin
    # 2-3px strokes (e.g. whiskers) retain solid core pixels while edges anti-alias cleanly.
    fringe = bytearray(w * h)
    for y in range(h):
        row = y * w
        y0 = max(0, y - 1)
        y1 = min(h - 1, y + 1)
        for x in range(w):
            idx = row + x
            if visited[idx]:
                continue
            x0 = max(0, x - 1)
            x1 = min(w - 1, x + 1)
            touches_bg = False
            for ny in range(y0, y1 + 1):
                nrow = ny * w
                for nx in range(x0, x1 + 1):
                    if visited[nrow + nx]:
                        touches_bg = True
                        break
                if touches_bg:
                    break
            if touches_bg:
                fringe[idx] = 1

    ink_rgb = (20, 43, 50)
    ivory_rgb = (246, 237, 215)
    iv_x, iv_y, iv_z = ivory_rgb[0] - bg_r, ivory_rgb[1] - bg_g, ivory_rgb[2] - bg_b
    iv_norm = math.sqrt(iv_x * iv_x + iv_y * iv_y + iv_z * iv_z) or 1.0
    ik_x, ik_y, ik_z = ink_rgb[0] - bg_r, ink_rgb[1] - bg_g, ink_rgb[2] - bg_b
    ik_norm = math.sqrt(ik_x * ik_x + ik_y * ik_y + ik_z * ik_z) or 1.0

    out = bytearray(w * h * 4)
    xmin, ymin, xmax, ymax = w, h, -1, -1
    for y in range(h):
        row = y * w
        for x in range(w):
            idx = row + x
            if visited[idx]:
                continue
            off3 = idx * 3
            off4 = idx * 4
            r, g, b = raw[off3], raw[off3 + 1], raw[off3 + 2]
            if fringe[idx]:
                cx, cy, cz = r - bg_r, g - bg_g, b - bg_b
                c_norm = math.sqrt(cx * cx + cy * cy + cz * cz)
                best_f = None
                best_d2 = 999
                for rad in (1, 2, 3):
                    ry0, ry1 = max(0, y - rad), min(h - 1, y + rad)
                    rx0, rx1 = max(0, x - rad), min(w - 1, x + rad)
                    for ny in range(ry0, ry1 + 1):
                        nrow = ny * w
                        for nx in range(rx0, rx1 + 1):
                            nidx = nrow + nx
                            if not visited[nidx] and not fringe[nidx]:
                                d2 = (nx - x) ** 2 + (ny - y) ** 2
                                if d2 < best_d2:
                                    no = nidx * 3
                                    cand = (raw[no], raw[no + 1], raw[no + 2])
                                    vx, vy, vz = cand[0] - bg_r, cand[1] - bg_g, cand[2] - bg_b
                                    if (cx * vx + cy * vy + cz * vz) > 0:
                                        best_f = cand
                                        best_d2 = d2
                    if best_f is not None:
                        break
                if best_f is None:
                    # Thin 1-2px un-outlined stroke (e.g. Yinglong's ivory whisker or Cutrune's dark whiskers):
                    # pick whichever canonical engraving tone (ivory vs dark ink) aligns with (C - bg).
                    iv_cos = (cx * iv_x + cy * iv_y + cz * iv_z) / (iv_norm * max(c_norm, 1.0))
                    ik_cos = (cx * ik_x + cy * ik_y + cz * ik_z) / (ik_norm * max(c_norm, 1.0))
                    best_f = ivory_rgb if iv_cos >= ik_cos else ink_rgb
                fr, fg_, fb = best_f
                vx, vy, vz = fr - bg_r, fg_ - bg_g, fb - bg_b
                denom = vx * vx + vy * vy + vz * vz
                if denom < 16:
                    alpha = 1.0
                else:
                    alpha = max(0.0, min(1.0, (cx * vx + cy * vy + cz * vz) / denom))
                if alpha <= 0.03:
                    continue
                out[off4] = fr
                out[off4 + 1] = fg_
                out[off4 + 2] = fb
                out[off4 + 3] = int(round(alpha * 255.0))
            else:
                out[off4] = r
                out[off4 + 1] = g
                out[off4 + 2] = b
                out[off4 + 3] = 255
            if x < xmin:
                xmin = x
            if x > xmax:
                xmax = x
            if y < ymin:
                ymin = y
            if y > ymax:
                ymax = y

    rgba = Image.frombytes("RGBA", (w, h), bytes(out))
    pad = 2
    crop_box = (max(0, xmin - pad), max(0, ymin - pad), min(w, xmax + 1 + pad), min(h, ymax + 1 + pad))
    cropped = rgba.crop(crop_box)
    cw, ch = cropped.size
    target_max = int(round(size * fill_ratio))
    scale = target_max / max(cw, ch)
    nw = max(1, int(round(cw * scale)))
    nh = max(1, int(round(ch * scale)))
    resized = cropped.resize((nw, nh), Image.Resampling.LANCZOS)
    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    canvas.paste(resized, ((size - nw) // 2, (size - nh) // 2))
    return canvas


def make_start_window_icon(source, design, size=SPLASH_MOTIF_SIZE, fill_ratio=SPLASH_FILL_RATIO):
    """Extract the complete un-cropped motif onto a transparent RGBA splash canvas."""
    return _extract_motif_icon(source, design, size=size, fill_ratio=fill_ratio, drop_isolated_specks=False)


def make_window_icon(source, design, size=WINDOW_ICON_SIZE, fill_ratio=WINDOW_ICON_FILL_RATIO):
    """Extract a tightly framed transparent RGBA pure-motif icon for system titlebar and Dock."""
    return _extract_motif_icon(source, design, size=size, fill_ratio=fill_ratio, drop_isolated_specks=True)


def start_window_color(bg_hex):
    return {
        "color": [
            {
                "name": "start_window_background",
                "value": bg_hex,
            }
        ]
    }


@lru_cache(maxsize=4)
def _load_font(kind, size):
    """Locate crisp CJK + Latin fonts on macOS (or Linux fallback)."""
    candidates = (
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
        ("/System/Library/Fonts/Supplemental/Arial Unicode.ttf", 0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Medium.ttc", 0),
        ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
    )
    for path, index in candidates:
        if Path(path).is_file():
            try:
                return ImageFont.truetype(path, size, index=index)
            except OSError:
                try:
                    return ImageFont.truetype(path, size)
                except OSError:
                    continue
    return ImageFont.load_default(size=size)


def previews(apps, edition):
    """Contact sheets for checking approved art, without altering icon pixels."""
    def font(size):
        return _load_font("preview", size)

    beast_count = sum(1 for a in apps if a.get("theme") == "中国神话异兽")
    office_count = len(apps) - beast_count
    overview_rows = math.ceil(len(apps) / 6)
    sheet = Image.new("RGB", (1800, max(1280, 190 + overview_rows * 342 + 64)), "#F4F1EA")
    draw = ImageDraw.Draw(sheet)
    draw.text((66, 38), "ZAOYU / 造隅", fill="#17231E", font=font(42))
    draw.text(
        (66, 104),
        f"{beast_count} MYTHICAL BEASTS / {office_count} OFFICE TOOLS · EDITION {edition:02}",
        fill="#647269",
        font=font(21),
    )
    draw.text((1260, 55), "HarmonyOS · tablet / 2in1", fill="#647269", font=font(22))
    draw.line((66, 154, 1734, 154), fill="#D7D7CE", width=2)
    for i, app in enumerate(apps):
        x, y = 66 + (i % 6) * 284, 190 + (i // 6) * 342
        icon = Image.open(SUITE / app["images"]["512"]).convert("RGB").resize((212, 212), Image.Resampling.LANCZOS)
        mask = Image.new("L", (212, 212))
        ImageDraw.Draw(mask).rounded_rectangle((0, 0, 211, 211), radius=46, fill=255)
        sheet.paste(icon, (x, y), mask)
        draw.text((x, y + 227), app["en"], fill="#17231E", font=font(28))
        draw.text((x, y + 266), app["name"], fill="#647269", font=font(21))
        draw.text((x, y + 298), app["symbol"], fill="#647269", font=font(17))
    sheet.save(SUITE / "overview.png", optimize=True)

    study_rows = math.ceil(len(apps) / 3)
    sheet = Image.new("RGB", (1500, max(1510, 148 + study_rows * 220 + 42)), "#F4F1EA")
    draw = ImageDraw.Draw(sheet)
    draw.text((50, 30), "ZAOYU / SIZE & MASK STUDY", fill="#17231E", font=font(34))
    draw.text((50, 83), "128 px circle  /  64 px rounded  /  48 px rounded  /  32 px square", fill="#647269", font=font(20))
    for i, app in enumerate(apps):
        x, y = 50 + (i % 3) * 490, 148 + (i // 3) * 220
        draw.text((x, y), app["en"] + " · " + app["symbol"], fill="#17231E", font=font(21))
        icon = Image.open(SUITE / app["images"]["512"]).convert("RGB")
        for size, dx, circle in ((128, 0, True), (64, 152, False), (48, 242, False), (32, 316, False)):
            small = icon.resize((size, size), Image.Resampling.LANCZOS)
            mask = Image.new("L", (size, size), 255 if size == 32 else 0)
            md = ImageDraw.Draw(mask)
            if circle:
                md.ellipse((0, 0, size - 1, size - 1), fill=255)
            elif size != 32:
                md.rounded_rectangle((0, 0, size - 1, size - 1), radius=size // 5, fill=255)
            sheet.paste(small, (x + dx, y + 45 + (128 - size) // 2), mask)
    sheet.save(SUITE / "size-and-mask-preview.png", optimize=True)


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    spec = json.loads((SUITE / "redesign-spec.json").read_text())
    names = json.loads((SUITE / "names.json").read_text())
    catalog = {a["id"]: a for a in json.loads((ROOT / "config/apps.json").read_text())["apps"]}
    designs = {a["product"]: a for a in spec["apps"]}
    assert set(designs) == set(catalog), "Every application must have a design"
    assert len(names["apps"]) == len(catalog) and {a["product_slug"] for a in names["apps"]} == set(catalog)
    apps = []
    runtime_count = 0
    for app in names["apps"]:
        product = app["product_slug"]
        design, config = designs[product], catalog[product]
        master = SUITE / "icons/masters" / app["filename"]
        app.pop("animal", None)
        assert hashlib.sha256(master.read_bytes()).hexdigest() == design["master_sha256"], master
        entry_base = ROOT / config["entry"] / "src/main/resources/base"
        media_dir = entry_base / "media"
        media_dir.mkdir(parents=True, exist_ok=True)
        for obsolete in OBSOLETE_MEDIA_FILES:
            (media_dir / obsolete).unlink(missing_ok=True)
        with Image.open(master) as source:
            assert source.width == source.height and source.width >= 1024, master
            assert source.convert("RGBA").getchannel("A").getextrema() == (255, 255), master
            source = source.convert("RGB")
            app.update(master_size=list(source.size), master_sha256=hashlib.sha256(master.read_bytes()).hexdigest(),
                       bg=design["bg"], accent="#F6EDD7", motif=design["motif"], symbol=design["symbol"],
                       integrationStatus=config["status"], designVersion=spec["version"],
                       assetEdition=design["assetEdition"], theme=design["theme"],
                       pronunciation=design["pronunciation"], rationale=design["rationale"],
                       framing=design["framing"], features=design["features"], composition=design["composition"],
                       style="mythic-engraving" if design["theme"] == "中国神话异兽" else "engraved-atelier")
            for size in SIZES:
                target = SUITE / "icons" / str(size) / app["filename"]
                target.parent.mkdir(parents=True, exist_ok=True)
                rendered = framed_icon(source, size, design)
                rendered.save(target, optimize=True)
            # Minimal full-bleed brand-color launch screen ($profile:start_window)
            write_json(entry_base / "profile/start_window.json", START_WINDOW_PROFILE)
            write_json(entry_base / "element/color.json", start_window_color(design["bg"]))
            make_start_window_icon(source, design).save(media_dir / "start_window_icon.png", optimize=True)
            # Transparent pure-motif runtime window/Dock icon (setMissionWindowIcon)
            window_icon_path = media_dir / "window_icon.png"
            make_window_icon(source, design).save(window_icon_path, optimize=True)
            runtime_count += 4
        large = SUITE / "icons/512" / app["filename"]
        shutil.copyfile(large, ROOT / f"AppScope/resources/base/media/{product}_icon.png")
        shutil.copyfile(large, media_dir / "app_icon.png")
        runtime_count += 2
        if config.get("nativeCrate"):
            shutil.copyfile(window_icon_path, ROOT / f"branding/{product}-128.png")
            runtime_count += 1
        apps.append({"id": product, "n": app["n"], "en": app["en"], "name": app["name"],
                     "bundleName": config["bundleName"], "purpose": app["purpose"], "category": app["category"],
                     "symbol": app["symbol"], "bg": app["bg"], "upstream": app["old"],
                     "theme": app["theme"], "pronunciation": app["pronunciation"], "rationale": app["rationale"],
                     "features": app["features"], "composition": app["composition"],
                     "description": f"{app['name']}面向鸿蒙平板与 2in1，提供{app['purpose']}功能。",
                     "images": {str(s): f"icons/{s}/{app['filename']}" for s in SIZES}})
    names.update(date=spec["date"], repositoryEdition=spec["version"], designVersion=spec["version"], style=spec["style"])
    write_json(SUITE / "names.json", names)
    rows = [["序号", "原应用", "中文名称", "英文名称（单词式造词）", "词根", "命名联想", "英文包名 bundleName",
             "包名状态", "集成状态", "用途", "分类", "图标路径", "主色", "强调色", "图案", "读音", "设计联想", "辨识特征", "构图"]]
    rows += [[a["n"], a["old"], a["name"], a["en"], a["name_root"], a["name_rationale"], a["bundleName"],
              "工程配置，未核验商店注册", a["integrationStatus"], a["purpose"], a["category"], a["icon"], a["bg"], a["accent"], a["symbol"], a["pronunciation"], a["rationale"], a["features"], a["composition"]] for a in names["apps"]]
    write_csv(SUITE / "names.csv", rows)
    bundles = json.loads((SUITE / "bundle-names.json").read_text())
    bundles["repositoryEdition"] = spec["version"]
    for app in bundles["apps"]:
        app["integrationStatus"] = catalog[app["nameEn"].lower()]["status"]
    write_json(SUITE / "bundle-names.json", bundles)
    write_csv(SUITE / "bundle-names.csv", [["original_app", "app_name_zh", "app_name_en", "name_root", "bundle_name", "status", "integration_status"]] +
              [[a["originalApp"], a["nameZh"], a["nameEn"], a["nameRoot"], a["bundleName"], bundles["status"], a["integrationStatus"]] for a in bundles["apps"]])
    (SUITE / "bundle-names.txt").write_text(f"ZAOYU / APPLICATION IDENTITIES — {spec['date']}\nDevices: tablet, 2in1\n\n" +
        "\n".join(f"{a['n']:02}. {a['name']} | {a['en']}\n    {a['bundleName']}\n    {a['purpose']}\n" for a in apps))
    prompts = [f"造隅全系列图标 / 第 {spec['version']} 版 / {spec['date']} / 内置 imagegen", spec["generationMethod"]]
    for app in spec["apps"]:
        prompts += [f"\n{app['product']} / {app['filename']} / asset edition {app['assetEdition']}",
                    f"Framing: {json.dumps(app['framing'])}", f"Features: {app['features']}",
                    f"Image inputs: {app['imageInputs']}", app["generationPrompt"]]
        if app.get("initialGenerationPrompt"):
            prompts += ["Initial generation before refinement:", app["initialGenerationPrompt"]]
    (SUITE / "generation-prompts.txt").write_text("\n\n".join(prompts) + "\n")
    beast_count = sum(1 for a in apps if a.get("theme") == "中国神话异兽")
    office_count = len(apps) - beast_count
    template = (ROOT / "tools/icon-gallery.html").read_text()
    template = template.replace("__DESIGN_EDITION__", f"{spec['version']:02}").replace("__DESIGN_VERSION__", str(spec["version"]))
    template = template.replace("__DESIGN_DATE__", spec["date"].replace("-", "."))
    template = template.replace("__APP_COUNT__", str(len(apps))).replace("__PNG_COUNT__", str(len(apps) * len(SIZES)))
    template = template.replace("__BEAST_COUNT__", str(beast_count)).replace("__OFFICE_COUNT__", str(office_count))
    render = lambda data: template.replace("__APP_DATA__", json.dumps(data, ensure_ascii=False).replace("</", "<\\/"))
    (SUITE / "index.html").write_text(render(apps))
    standalone = [{**a, "images": {s: data_url(SUITE / path) for s, path in a["images"].items()}} for a in apps]
    html = OUT / "zaoyu-app-icons.html"
    html.write_text(render(standalone))
    previews(apps, spec["version"])
    fields = ["中文名称", "英文名称", "包名", "用途", "简介草稿", "设备", "图案", "读音", "设计联想"]
    listing_rows = [fields] + [[a["name"], a["en"], a["bundleName"], a["purpose"], a["description"], "tablet / 2in1", a["symbol"], a["pronunciation"], a["rationale"]] for a in apps]
    write_csv(OUT / "app-listing.csv", listing_rows)
    write_json(OUT / "app-listing.json", [{k: v for k, v in a.items() if k != "images"} for a in apps])
    with zipfile.ZipFile(OUT / "zaoyu-app-icons.zip", "w", zipfile.ZIP_DEFLATED) as archive:
        for name in (html.name, "app-listing.csv", "app-listing.json"):
            archive.write(OUT / name, name)
        for app in apps:
            for size, path in app["images"].items():
                archive.write(SUITE / path, f"icons/{app['id']}/{app['id']}-{size}.png")
        for name in ("overview.png", "size-and-mask-preview.png", "redesign-spec.json", "generation-prompts.txt", "mythology-notes.md"):
            archive.write(SUITE / name, name)
        for path in sorted((SUITE / "generation").rglob("*")):
            if path.is_file():
                archive.write(path, str(path.relative_to(SUITE)))
    print(f"Exported {len(apps)} framed masters, {len(apps) * len(SIZES)} PNGs, {runtime_count} runtime resources.")
    print(f"Standalone HTML: {html} ({html.stat().st_size / 1024**2:.1f} MiB)")
    print(f"Package: {OUT / 'zaoyu-app-icons.zip'}")


if __name__ == "__main__":
    main()
