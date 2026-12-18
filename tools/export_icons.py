#!/usr/bin/env python3
"""Export the approved icon masters, sync runtime assets, and package the offline atlas.

Requires Pillow. Artwork is created with imagegen; this script applies approved
framing, resizes, generates HarmonyOS Studio launch screens & layered icons, and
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

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont, ImageMath

ROOT = Path(__file__).resolve().parents[1]
SUITE = ROOT / "branding/app-suite"
OUT = ROOT / "dist/branding"
SIZES = (1024, 512, 256, 128)

STUDIO_BG_HEX = "#111316"
STUDIO_BG_RGB = (17, 19, 22)
IVORY_RGB = (246, 237, 215)
CAPTION_RGB = (142, 149, 160)
LAYERED_SAFE_ZONE = 0.66

START_WINDOW_PROFILE = {
    "startWindowBackgroundColor": "$color:start_window_background",
    "startWindowBackgroundImage": "$media:start_window_bg",
    "startWindowBackgroundImageFit": "Cover",
    "startWindowAppIcon": "$media:start_window_icon",
    "startWindowBrandingImage": "$media:start_window_brand",
    "startWindowType": "REQUIRED_SHOW",
    "startWindowColorModeType": "FOLLOW_APPLICATION",
}

START_WINDOW_COLOR = {
    "color": [
        {
            "name": "start_window_background",
            "value": STUDIO_BG_HEX,
        }
    ]
}

LAYERED_IMAGE_MANIFEST = {
    "layered-image": {
        "background": "$media:icon_bg",
        "foreground": "$media:icon_fg",
    }
}

# 4x4 Bayer threshold matrix normalized to [-0.5, +0.5) for smooth 8-bit gradients.
BAYER_4X4 = (
    (0, 8, 2, 10),
    (12, 4, 14, 6),
    (3, 11, 1, 9),
    (15, 7, 13, 5),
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


@lru_cache(maxsize=4)
def _glow_and_dither_maps(size):
    """Precompute float radial glow field and tiled 4x4 Bayer dither map."""
    grid = 256
    glow_small = Image.new("F", (grid, grid))
    cx, cy = 0.50, 0.43
    sigma_sq = 0.29 * 0.29
    peak = 0.145
    values = []
    for py in range(grid):
        ny = (py + 0.5) / grid
        dy = ny - cy
        dy2 = dy * dy
        for px in range(grid):
            nx = (px + 0.5) / grid
            dx = nx - cx
            d2 = dx * dx + dy2
            r = math.sqrt(d2)
            # Smoothly roll off to 0 near edges so corners match exact #111316.
            if r >= 0.72:
                w = 0.0
            else:
                t = max(0.0, min(1.0, (0.72 - r) / 0.24))
                edge_fade = t * t * (3.0 - 2.0 * t)
                w = peak * math.exp(-d2 / (2.0 * sigma_sq)) * edge_fade
            values.append(w)
    glow_small.putdata(values)
    glow = glow_small.resize((size, size), Image.Resampling.BICUBIC)

    tile = Image.new("F", (4, 4))
    tile.putdata([(BAYER_4X4[y][x] + 0.5) / 16.0 - 0.5 for y in range(4) for x in range(4)])
    dither = Image.new("F", (size, size))
    for ty in range(0, size, 4):
        for tx in range(0, size, 4):
            dither.paste(tile, (tx, ty))
    return glow, dither


def make_start_window_bg(bg_hex, size=1024):
    """Generate a 1024x1024 studio obsidian background with subtle brand radial glow."""
    glow, dither = _glow_and_dither_maps(size)
    brand = parse_hex_rgb(bg_hex)
    channels = []
    for base_c, brand_c in zip(STUDIO_BG_RGB, brand):
        delta = float(brand_c - base_c)
        base_f = float(base_c)
        ch = ImageMath.lambda_eval(
            lambda args, b=base_f, d=delta: args["convert"](
                args["min"](args["max"](b + d * args["glow"] + args["dither"], 0.0), 255.0),
                "L",
            ),
            glow=glow,
            dither=dither,
        )
        channels.append(ch)
    return Image.merge("RGB", tuple(channels))


@lru_cache(maxsize=8)
def _squircle_geometry(size=288, emblem=212, scale=4, center_y=140):
    """Build 4x-supersampled continuous-curvature squircle masks and soft shadow."""
    hi = size * scale
    hi_emblem = emblem * scale
    cx = hi // 2
    cy = center_y * scale
    half_outer = hi_emblem / 2.0
    half_inner = half_outer - 1.5 * scale

    def make_superellipse(radius):
        # Exploit 4-fold symmetry around the emblem center.
        span = int(math.ceil(radius)) + 2
        inv_r = 1.0 / radius
        quad = bytearray(span * span)
        for dy in range(span):
            yn = ((dy + 0.5) * inv_r) ** 5
            row = dy * span
            for dx in range(span):
                xn = ((dx + 0.5) * inv_r) ** 5
                if xn + yn <= 1.0:
                    quad[row + dx] = 255
        q_img = Image.frombytes("L", (span, span), bytes(quad))
        mask = Image.new("L", (hi, hi), 0)
        mask.paste(q_img, (cx, cy))
        mask.paste(q_img.transpose(Image.Transpose.FLIP_LEFT_RIGHT), (cx - span, cy))
        mask.paste(q_img.transpose(Image.Transpose.FLIP_TOP_BOTTOM), (cx, cy - span))
        mask.paste(
            q_img.transpose(Image.Transpose.FLIP_LEFT_RIGHT).transpose(Image.Transpose.FLIP_TOP_BOTTOM),
            (cx - span, cy - span),
        )
        return mask

    outer = make_superellipse(half_outer)
    inner = make_superellipse(half_inner)
    rim_mask = ImageChops.subtract(outer, inner)

    # Soft studio elevation shadow positioned below the squircle emblem.
    shadow_alpha = Image.new("L", (hi, hi), 0)
    shadow_alpha.paste(outer, (0, 6 * scale))
    shadow_alpha = shadow_alpha.filter(ImageFilter.GaussianBlur(radius=14 * scale))
    shadow_alpha = shadow_alpha.point(lambda p: int(round(p * 0.44)))
    shadow_layer = Image.new("RGBA", (hi, hi), (0, 0, 0, 0))
    shadow_layer.putalpha(shadow_alpha)

    # Warm ivory inner hairline rim (~18% alpha).
    rim_alpha = rim_mask.point(lambda p: int(round(p * 0.18)))
    rim_layer = Image.new("RGBA", (hi, hi), (*IVORY_RGB, 0))
    rim_layer.putalpha(rim_alpha)

    box = (cx - hi_emblem // 2, cy - hi_emblem // 2)
    return hi, hi_emblem, box, outer, shadow_layer, rim_layer


def make_start_window_icon(framed_1024, size=288):
    """Generate a 288x288 RGBA continuous-curvature squircle emblem with shadow and rim."""
    hi, hi_emblem, box, outer_mask, shadow_layer, rim_layer = _squircle_geometry(size=size)
    canvas = Image.new("RGBA", (hi, hi), (0, 0, 0, 0))
    canvas.alpha_composite(shadow_layer)

    art = framed_1024.convert("RGBA").resize((hi_emblem, hi_emblem), Image.Resampling.LANCZOS)
    art_layer = Image.new("RGBA", (hi, hi), (0, 0, 0, 0))
    art_layer.paste(art, box)
    art_layer.putalpha(outer_mask)
    canvas.alpha_composite(art_layer)
    canvas.alpha_composite(rim_layer)

    return canvas.resize((size, size), Image.Resampling.LANCZOS)


@lru_cache(maxsize=4)
def _load_font(kind, size):
    """Locate crisp CJK + Latin fonts on macOS (or Linux fallback)."""
    if kind == "title":
        candidates = (
            ("/System/Library/Fonts/PingFang.ttc", 2),
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 2),
            ("/System/Library/Fonts/STHeiti Medium.ttc", 1),
            ("/System/Library/Fonts/Supplemental/Arial Unicode.ttf", 0),
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Medium.ttc", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", 0),
        )
    elif kind == "caption":
        candidates = (
            ("/System/Library/Fonts/SFNS.ttf", 0),
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
            ("/System/Library/Fonts/STHeiti Light.ttc", 1),
            ("/System/Library/Fonts/Supplemental/Arial Unicode.ttf", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
        )
    else:
        candidates = (
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
            ("/System/Library/Fonts/Supplemental/Arial Unicode.ttf", 0),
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


def _draw_tracked_text(draw, center_x, y, text, font, fill, tracking):
    widths = [draw.textlength(ch, font=font) for ch in text]
    total = sum(widths) + tracking * max(0, len(text) - 1)
    cursor = center_x - total / 2.0
    for ch, ch_w in zip(text, widths):
        draw.text((cursor, y), ch, fill=fill, font=font)
        cursor += ch_w + tracking


def make_start_window_brand(en_name, zh_name, width=560, height=112):
    """Generate a 560x112 RGBA studio bottom wordmark with crisp CJK rendering."""
    scale = 2
    hi_w, hi_h = width * scale, height * scale
    canvas = Image.new("RGBA", (hi_w, hi_h), (0, 0, 0, 0))
    draw = ImageDraw.Draw(canvas)

    title = f"{en_name} · {zh_name}"
    title_font = _load_font("title", 58)
    bbox = draw.textbbox((0, 0), title, font=title_font)
    title_w = bbox[2] - bbox[0]
    title_h = bbox[3] - bbox[1]
    title_x = (hi_w - title_w) / 2.0 - bbox[0]
    title_y = 44 - bbox[1]
    draw.text((title_x, title_y), title, fill=(*IVORY_RGB, 235), font=title_font)

    caption = "ZAOYU CREATIVE SUITE"
    caption_font = _load_font("caption", 26)
    caption_y = int(44 + title_h + 26)
    _draw_tracked_text(
        draw,
        hi_w / 2.0,
        caption_y,
        caption,
        caption_font,
        (*CAPTION_RGB, 217),
        tracking=9.0,
    )
    return canvas.resize((width, height), Image.Resampling.LANCZOS)


def make_layered_icon(source, design, size=512):
    """Generate HarmonyOS layered icon (icon_bg.png + alpha-extracted icon_fg.png)."""
    brand_rgb = parse_hex_rgb(design["bg"])
    sampled_bg = sample_master_bg(source, brand_rgb)
    framing = design["framing"]
    layered_design = {
        **design,
        "framing": {
            "scale": float(framing["scale"]) * LAYERED_SAFE_ZONE,
            "x": float(framing["x"]) * LAYERED_SAFE_ZONE,
            "y": float(framing["y"]) * LAYERED_SAFE_ZONE,
        },
    }
    expanded = framed_icon(source, size, layered_design, pad_color=sampled_bg).convert("RGB")
    raw = expanded.tobytes()

    # Squared Euclidean thresholds in RGB space against the exact master background.
    bg_r, bg_g, bg_b = sampled_bg
    hard_bg_sq = 24 * 24
    fringe_max_sq = 68 * 68
    fringe_low = 18.0
    fringe_high = 68.0
    fringe_span = fringe_high - fringe_low

    visited = bytearray(size * size)
    queue = deque()

    def is_bg_pixel(idx):
        off = idx * 3
        dr = raw[off] - bg_r
        dg = raw[off + 1] - bg_g
        db = raw[off + 2] - bg_b
        return (dr * dr + dg * dg + db * db) <= hard_bg_sq

    for x in range(size):
        for idx in (x, (size - 1) * size + x):
            if not visited[idx] and is_bg_pixel(idx):
                visited[idx] = 1
                queue.append(idx)
    for y in range(1, size - 1):
        for idx in (y * size, y * size + (size - 1)):
            if not visited[idx] and is_bg_pixel(idx):
                visited[idx] = 1
                queue.append(idx)

    while queue:
        idx = queue.popleft()
        x = idx % size
        y = idx // size
        if x > 0:
            n = idx - 1
            if not visited[n] and is_bg_pixel(n):
                visited[n] = 1
                queue.append(n)
        if x + 1 < size:
            n = idx + 1
            if not visited[n] and is_bg_pixel(n):
                visited[n] = 1
                queue.append(n)
        if y > 0:
            n = idx - size
            if not visited[n] and is_bg_pixel(n):
                visited[n] = 1
                queue.append(n)
        if y + 1 < size:
            n = idx + size
            if not visited[n] and is_bg_pixel(n):
                visited[n] = 1
                queue.append(n)

    # Mythical-beast engravings use only ivory (#F6EDD7) and dark ink (#142B32), so any
    # enclosed pocket matching the flat background (e.g. between tail/legs) is also background.
    if design.get("theme") == "中国神话异兽":
        interior_bg_sq = 20 * 20
        for idx in range(size * size):
            if not visited[idx]:
                off = idx * 3
                dr = raw[off] - bg_r
                dg = raw[off + 1] - bg_g
                db = raw[off + 2] - bg_b
                if (dr * dr + dg * dg + db * db) <= interior_bg_sq:
                    visited[idx] = 1

    # Identify a 2-pixel fringe band bordering the transparent exterior for clean anti-aliasing.
    fringe = bytearray(size * size)
    for y in range(size):
        row = y * size
        y0 = max(0, y - 2)
        y1 = min(size - 1, y + 2)
        for x in range(size):
            idx = row + x
            if visited[idx]:
                continue
            off = idx * 3
            dr = raw[off] - bg_r
            dg = raw[off + 1] - bg_g
            db = raw[off + 2] - bg_b
            if (dr * dr + dg * dg + db * db) > fringe_max_sq:
                continue
            x0 = max(0, x - 2)
            x1 = min(size - 1, x + 2)
            touches_bg = False
            for ny in range(y0, y1 + 1):
                nrow = ny * size
                for nx in range(x0, x1 + 1):
                    if visited[nrow + nx]:
                        touches_bg = True
                        break
                if touches_bg:
                    break
            if touches_bg:
                fringe[idx] = 1

    out = bytearray(size * size * 4)
    for idx in range(size * size):
        if visited[idx]:
            continue
        off3 = idx * 3
        off4 = idx * 4
        r, g, b = raw[off3], raw[off3 + 1], raw[off3 + 2]
        if fringe[idx]:
            dist = math.sqrt((r - bg_r) ** 2 + (g - bg_g) ** 2 + (b - bg_b) ** 2)
            alpha = max(0.0, min(1.0, (dist - fringe_low) / fringe_span))
            if alpha <= 0.02:
                continue
            inv_a = 1.0 / max(alpha, 0.08)
            ur = int(round(max(0.0, min(255.0, (r - (1.0 - alpha) * bg_r) * inv_a))))
            ug = int(round(max(0.0, min(255.0, (g - (1.0 - alpha) * bg_g) * inv_a))))
            ub = int(round(max(0.0, min(255.0, (b - (1.0 - alpha) * bg_b) * inv_a))))
            out[off4] = ur
            out[off4 + 1] = ug
            out[off4 + 2] = ub
            out[off4 + 3] = int(round(alpha * 255.0))
        else:
            out[off4] = r
            out[off4 + 1] = g
            out[off4 + 2] = b
            out[off4 + 3] = 255

    icon_bg = Image.new("RGB", (size, size), brand_rgb)
    icon_fg = Image.frombytes("RGBA", (size, size), bytes(out))
    return icon_bg, icon_fg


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
            framed_1024 = None
            for size in SIZES:
                target = SUITE / "icons" / str(size) / app["filename"]
                target.parent.mkdir(parents=True, exist_ok=True)
                rendered = framed_icon(source, size, design)
                rendered.save(target, optimize=True)
                if size == 1024:
                    framed_1024 = rendered
            # Studio launch screen assets ($profile:start_window)
            write_json(entry_base / "profile/start_window.json", START_WINDOW_PROFILE)
            write_json(entry_base / "element/color.json", START_WINDOW_COLOR)
            make_start_window_bg(design["bg"]).save(media_dir / "start_window_bg.png", optimize=True)
            make_start_window_icon(framed_1024).save(media_dir / "start_window_icon.png", optimize=True)
            make_start_window_brand(app["en"], app["name"]).save(media_dir / "start_window_brand.png", optimize=True)
            # HarmonyOS layered app icon ($media:layered_image)
            icon_bg, icon_fg = make_layered_icon(source, design)
            icon_bg.save(media_dir / "icon_bg.png", optimize=True)
            icon_fg.save(media_dir / "icon_fg.png", optimize=True)
            write_json(media_dir / "layered_image.json", LAYERED_IMAGE_MANIFEST)
            runtime_count += 8
        large = SUITE / "icons/512" / app["filename"]
        shutil.copyfile(large, ROOT / f"AppScope/resources/base/media/{product}_icon.png")
        shutil.copyfile(large, media_dir / "app_icon.png")
        runtime_count += 2
        if config.get("nativeCrate"):
            shutil.copyfile(SUITE / "icons/128" / app["filename"], ROOT / f"branding/{product}-128.png")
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
