#!/usr/bin/env python3
"""Rebuild Swarm's icon from one drawing.

The vector masters this writes are the source the rasteriser consumes:

    assets/icon/swarm.svg           full-bleed square, opaque
    assets/icon/swarm-rounded.svg   rounded square, transparent corners

macOS, iOS and the Android adaptive background mask a full-bleed square
themselves. Windows, Linux and the window icon use the rounded square,
which is the shape in the original artwork. Small sizes drop the orbit
arcs, and the smallest sizes thicken the cells, so the mark still reads
at 16, 32 and 48 px.

Needs, and does not run during a normal build (the files it writes are
committed):

    Python 3
    Pillow          Debian: python3-pil
    rsvg-convert    Debian: librsvg2-bin
    optipng         Debian: optipng

    python3 tools/generate-icons.py
    python3 tools/generate-icons.py --preview /path/to/preview.png

iOS: the AppIcon set is assets/icon/ios/Assets.xcassets. The iPhone
prototype (PR #4, branch cursor/ios-prototype-b539) does not compile it.
See the note printed at the end of a run.
"""

from __future__ import annotations

import argparse
import math
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[1]
ICON = ROOT / "assets" / "icon"

# Sampled from the artwork the icon replaces: orange #FC7C00, charcoal
# about #2E2F34. #FF7C00 is the same orange without the JPEG's rounding.
ORANGE = "#FF7C00"
BG = "#2E3034"
BG_RGB = (0x2E, 0x30, 0x34)
ORANGE_RGB = (0xFF, 0x7C, 0x00)

# Flat-top honeycomb. R is the centre-to-vertex distance of one cell.
# Seven cells: one in the middle, one above, one below, four on the diagonals.
FULL_R = 104.0
FULL_STROKE = 22.0
ORBIT_R = 340.0
DOT_R = 26.0
ARC_W = 12.0
# Clockwise from north, 120 degrees apart. The rotation is the one that
# sits closest to the three dots in the artwork: just left of the top
# cell, and one by each lower cell.
DOT_ANGLE = -6.0
CORNER_R = 180.0  # of the 1024 canvas; the artwork's corner is about this

CANVAS = 1024.0
CX = CY = CANVAS / 2


def hex_points(cx: float, cy: float, radius: float) -> list[tuple[float, float]]:
    pts = []
    for i in range(6):
        a = math.radians(i * 60)  # 0 is east; +y is down, so the top edge is flat
        pts.append((cx + radius * math.cos(a), cy + radius * math.sin(a)))
    return pts


def hex_path(cx: float, cy: float, radius: float) -> str:
    pts = hex_points(cx, cy, radius)
    body = " L ".join(f"{x:.2f},{y:.2f}" for x, y in pts)
    return f"M {body} Z"


def cell_centres(radius: float) -> list[tuple[float, float]]:
    dx = 1.5 * radius
    dy = math.sqrt(3) / 2 * radius
    vert = math.sqrt(3) * radius
    offsets = [
        (0.0, 0.0),
        (0.0, -vert),
        (0.0, vert),
        (-dx, -dy),
        (dx, -dy),
        (-dx, dy),
        (dx, dy),
    ]
    return [(CX + x, CY + y) for x, y in offsets]


def polar(radius: float, degrees: float) -> tuple[float, float]:
    a = math.radians(degrees)
    return CX + radius * math.sin(a), CY - radius * math.cos(a)


def arc_path(radius: float, start: float, end: float) -> str:
    x0, y0 = polar(radius, start)
    x1, y1 = polar(radius, end)
    delta = (end - start) % 360
    large = 1 if delta > 180 else 0
    # Sweep 1 is clockwise, which is the direction of the angles.
    return (
        f"M {x0:.2f},{y0:.2f} "
        f"A {radius:.2f},{radius:.2f} 0 {large} 1 {x1:.2f},{y1:.2f}"
    )


def lock_markup(radius: float, scale: float, simple: bool = False) -> str:
    """Padlock in the centre cell. The body is the background colour, so
    the keyhole (drawn in the orange of the cell) reads as a cutout.
    `simple` drops the slot under the keyhole; at 16–32 px that slot is
    a smear, and a round hole still reads as a lock."""
    opening = math.sqrt(3) * radius
    body_w = opening * 0.62 * scale
    body_h = opening * 0.48 * scale
    body_r = body_w * 0.16
    shackle_outer = body_w * 0.66
    shackle_t = body_w * 0.155
    path_r = shackle_outer / 2 - shackle_t / 2
    total = path_r + shackle_t / 2 + body_h
    top = CY - total * 0.46
    body_top = top + path_r + shackle_t / 2
    body_left = CX - body_w / 2
    left = CX - path_r
    right = CX + path_r
    # Legs run a short way into the body so the arch meets it cleanly.
    shackle = (
        f"M {left:.2f},{body_top + shackle_t:.2f} "
        f"L {left:.2f},{body_top:.2f} "
        f"A {path_r:.2f},{path_r:.2f} 0 0 1 {right:.2f},{body_top:.2f} "
        f"L {right:.2f},{body_top + shackle_t:.2f}"
    )
    hole_r = body_w * (0.16 if simple else 0.13)
    hole_y = body_top + body_h * (0.46 if simple else 0.38)
    keyhole = f'<circle cx="{CX:.2f}" cy="{hole_y:.2f}" r="{hole_r:.2f}" fill="{ORANGE}"/>'
    if not simple:
        # A short tapered slot, not a spike. It overlaps the circle.
        stem_top = hole_y + hole_r * 0.30
        stem_bot = hole_y + hole_r * 1.70
        half_top = hole_r * 0.46
        half_bot = hole_r * 0.22
        keyhole += (
            f'<path fill="{ORANGE}" d="'
            f"M {CX - half_top:.2f},{stem_top:.2f} "
            f"L {CX + half_top:.2f},{stem_top:.2f} "
            f"L {CX + half_bot:.2f},{stem_bot:.2f} "
            f"L {CX - half_bot:.2f},{stem_bot:.2f} Z\"/>"
        )
    return (
        f'<rect x="{body_left:.2f}" y="{body_top:.2f}" width="{body_w:.2f}" height="{body_h:.2f}" '
        f'rx="{body_r:.2f}" fill="{BG}"/>'
        f'<path d="{shackle}" fill="none" stroke="{BG}" stroke-width="{shackle_t:.2f}" '
        f'stroke-linecap="butt" stroke-linejoin="round"/>'
        f"{keyhole}"
    )


def filled_mark() -> str:
    """16 px and 24 px. Outlines thinner than a pixel alias into a blot,
    so the cells are filled shapes with a charcoal gap between them and
    the orbit is left off."""
    tile = 172.0
    draw_r = tile * 0.74
    centres = cell_centres(tile)
    hexes = "\n      ".join(
        f'<path d="{hex_path(x, y, draw_r)}" fill="{ORANGE}"/>' for x, y in centres
    )
    return (
        f'<g id="hexes" fill="{ORANGE}" stroke="none">\n      {hexes}\n    </g>\n    '
        f'<g id="lock">\n      {lock_markup(draw_r, 0.92, simple=True)}\n    </g>'
    )


def mark_markup(mode: str) -> str:
    """mode is full, medium, small or tiny. Smaller modes use a heavier
    stroke and drop the parts that disappear when rasterised."""
    if mode == "full":
        radius, stroke, orbits = FULL_R, FULL_STROKE, "all"
        dot_r, arc_w, lock_scale, simple = DOT_R, ARC_W, 1.0, False
    elif mode == "medium":
        radius, stroke, orbits = 118.0, 38.0, "dots"
        dot_r, arc_w, lock_scale, simple = 34.0, 0.0, 1.12, False
    elif mode == "small":
        radius, stroke, orbits = 132.0, 52.0, "dots"
        dot_r, arc_w, lock_scale, simple = 40.0, 0.0, 1.16, True
    elif mode == "tiny":
        return filled_mark()
    else:
        raise ValueError(mode)

    centres = cell_centres(radius)
    fill = hex_path(*centres[0], radius)
    outlines = "\n      ".join(f'<path d="{hex_path(x, y, radius)}"/>' for x, y in centres)
    parts = [
        f'<path id="centre-fill" d="{fill}" fill="{ORANGE}" stroke="none"/>',
        f'<g id="hexes" fill="none" stroke="{ORANGE}" stroke-width="{stroke:.2f}" '
        f'stroke-linejoin="miter" stroke-miterlimit="4">\n      {outlines}\n    </g>',
        f'<g id="lock">\n      {lock_markup(radius, lock_scale, simple)}\n    </g>',
    ]
    if orbits in ("dots", "all"):
        dots = []
        arcs = []
        # Keep the dots outside the cells when a small size uses bigger cells.
        orbit = ORBIT_R * (radius / FULL_R)
        for i in range(3):
            angle = DOT_ANGLE + i * 120.0
            x, y = polar(orbit, angle)
            dots.append(f'<circle cx="{x:.2f}" cy="{y:.2f}" r="{dot_r:.2f}"/>')
            if orbits == "all":
                # A short arc each side of the dot, on the same circle,
                # with a gap so the dot stays separate.
                arcs.append(f'<path d="{arc_path(orbit, angle + 11, angle + 28)}"/>')
                arcs.append(f'<path d="{arc_path(orbit, angle - 28, angle - 11)}"/>')
        if arcs:
            parts.append(
                f'<g id="orbit-arcs" fill="none" stroke="{ORANGE}" stroke-width="{arc_w:.2f}" '
                f'stroke-linecap="round">\n      '
                + "\n      ".join(arcs)
                + "\n    </g>"
            )
        parts.append(
            f'<g id="orbit-dots" fill="{ORANGE}" stroke="none">\n      '
            + "\n      ".join(dots)
            + "\n    </g>"
        )
    return "\n    ".join(parts)


def svg_document(rounded: bool, mode: str, clip: str | None = None, scale: float = 1.0) -> str:
    if rounded:
        background = (
            f'<rect id="background" width="1024" height="1024" rx="{CORNER_R:.0f}" fill="{BG}"/>'
        )
        desc = "Rounded square. Corners outside the curve are transparent."
    else:
        background = f'<rect id="background" width="1024" height="1024" fill="{BG}"/>'
        desc = "Full-bleed square. Platforms that mask the icon use this."
    transform = ""
    if scale != 1.0:
        transform = f' transform="translate(512,512) scale({scale:.4f}) translate(-512,-512)"'
    clip_attr = f' clip-path="url(#{clip})"' if clip else ""
    clip_def = ""
    if clip == "circle":
        clip_def = '<clipPath id="circle"><circle cx="512" cy="512" r="512"/></clipPath>'
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024" role="img">
  <title>Swarm</title>
  <desc>{desc}</desc>
  <defs>{clip_def}</defs>
  <g id="icon"{clip_attr}>
    {background}
    <g id="mark"{transform}>
    {mark_markup(mode)}
    </g>
  </g>
</svg>
"""


def foreground_svg() -> str:
    """Orange mark only, scaled into the Android adaptive safe zone
    (the centre 66 of the 108 dp canvas). The background layer is the
    charcoal, so the launcher's mask can be a circle, a squircle or a
    rounded square without cutting the cells or the dots."""
    outer = ORBIT_R + DOT_R
    safe = (66.0 / 108.0) * (CANVAS / 2)
    scale = (safe - 6.0) / outer
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
  <title>Swarm adaptive foreground</title>
  <g id="mark" transform="translate(512,512) scale({scale:.4f}) translate(-512,-512)">
    {mark_markup("full")}
  </g>
</svg>
"""


def require(tool: str) -> None:
    if shutil.which(tool) is None:
        sys.exit(f"{tool} is not on PATH. See the top of tools/generate-icons.py.")


def rasterise(svg: str, size: int, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile("w", suffix=".svg", delete=False) as handle:
        handle.write(svg)
        tmp = Path(handle.name)
    try:
        subprocess.run(
            ["rsvg-convert", "-w", str(size), "-h", str(size), "-o", str(dest), str(tmp)],
            check=True,
        )
    finally:
        tmp.unlink(missing_ok=True)
    subprocess.run(["optipng", "-quiet", "-o2", "-strip", "all", str(dest)], check=True)


def mode_for(size: int) -> str:
    if size <= 20:
        return "tiny"
    if size <= 32:
        return "small"
    if size <= 48:
        return "medium"
    return "full"


def flatten_rgb(path: Path) -> None:
    """Drop the alpha channel. iOS rejects a marketing icon that has one,
    and a full-bleed icon is opaque anyway."""
    image = Image.open(path).convert("RGB")
    image.save(path, "PNG")
    subprocess.run(["optipng", "-quiet", "-o2", "-strip", "all", str(path)], check=True)


def write_png(svg: str, size: int, dest: Path, opaque: bool) -> None:
    rasterise(svg, size, dest)
    if opaque:
        flatten_rgb(dest)


def write_ico(path: Path, pngs: list[tuple[int, bytes]]) -> None:
    count = len(pngs)
    offset = 6 + 16 * count
    header = struct.pack("<HHH", 0, 1, count)
    entries = b""
    blobs = b""
    for size, data in pngs:
        # 0 means 256 in a classic icon directory entry.
        side = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
        blobs += data
    path.write_bytes(header + entries + blobs)


def write_icns(path: Path, images: dict[int, bytes]) -> None:
    # type code, pixel size. Retina codes repeat a size under the name
    # macOS looks up for a 2x backing store (ic11 is 16 pt at 2x, and so on).
    codes = [
        (b"icp4", 16),
        (b"icp5", 32),
        (b"ic11", 32),
        (b"icp6", 64),
        (b"ic12", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic13", 256),
        (b"ic09", 512),
        (b"ic14", 512),
        (b"ic10", 1024),
    ]
    body = b""
    for code, size in codes:
        data = images[size]
        body += code + struct.pack(">I", 8 + len(data)) + data
    path.write_bytes(b"icns" + struct.pack(">I", 8 + len(body)) + body)


def save_master(path: Path, svg: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(svg)


IOS_IMAGES = [
    ("iphone", "2x", "20x20", 40, "icon-20@2x.png"),
    ("iphone", "3x", "20x20", 60, "icon-20@3x.png"),
    ("iphone", "2x", "29x29", 58, "icon-29@2x.png"),
    ("iphone", "3x", "29x29", 87, "icon-29@3x.png"),
    ("iphone", "2x", "40x40", 80, "icon-40@2x.png"),
    ("iphone", "3x", "40x40", 120, "icon-40@3x.png"),
    ("iphone", "2x", "60x60", 120, "icon-60@2x.png"),
    ("iphone", "3x", "60x60", 180, "icon-60@3x.png"),
    ("ipad", "1x", "20x20", 20, "icon-20.png"),
    ("ipad", "2x", "20x20", 40, "icon-20@2x.png"),
    ("ipad", "1x", "29x29", 29, "icon-29.png"),
    ("ipad", "2x", "29x29", 58, "icon-29@2x.png"),
    ("ipad", "1x", "40x40", 40, "icon-40.png"),
    ("ipad", "2x", "40x40", 80, "icon-40@2x.png"),
    ("ipad", "1x", "76x76", 76, "icon-76.png"),
    ("ipad", "2x", "76x76", 152, "icon-76@2x.png"),
    ("ipad", "2x", "83.5x83.5", 167, "icon-83.5@2x.png"),
    ("ios-marketing", "1x", "1024x1024", 1024, "icon-1024.png"),
]


def write_ios(by_size: dict[int, Path]) -> None:
    catalog = ICON / "ios" / "Assets.xcassets"
    appicon = catalog / "AppIcon.appiconset"
    if appicon.exists():
        shutil.rmtree(appicon)
    appicon.mkdir(parents=True)
    (catalog / "Contents.json").write_text(
        '{ "info" : { "author" : "xcode", "version" : 1 } }\n'
    )
    images = []
    seen: set[str] = set()
    for idiom, scale, size_pt, pixels, filename in IOS_IMAGES:
        if filename not in seen:
            shutil.copyfile(by_size[pixels], appicon / filename)
            seen.add(filename)
        images.append(
            "    {\n"
            f'      "idiom" : "{idiom}",\n'
            f'      "scale" : "{scale}",\n'
            f'      "size" : "{size_pt}",\n'
            f'      "filename" : "{filename}"\n'
            "    }"
        )
    (appicon / "Contents.json").write_text(
        "{\n"
        '  "images" : [\n' + ",\n".join(images) + "\n  ],\n"
        '  "info" : { "author" : "xcode", "version" : 1 }\n'
        "}\n"
    )


ANDROID_LEGACY = {
    "mipmap-mdpi": 48,
    "mipmap-hdpi": 72,
    "mipmap-xhdpi": 96,
    "mipmap-xxhdpi": 144,
    "mipmap-xxxhdpi": 192,
}
ANDROID_FOREGROUND = {
    "mipmap-mdpi": 108,
    "mipmap-hdpi": 162,
    "mipmap-xhdpi": 216,
    "mipmap-xxhdpi": 324,
    "mipmap-xxxhdpi": 432,
}


def write_android(rounded_svg: dict[str, str], circled_svg: dict[str, str]) -> None:
    res = ROOT / "android" / "res"
    # Only the icon resources live here. Wipe density folders this script
    # owns so a renamed size does not leave a stale PNG.
    if res.exists():
        for child in res.iterdir():
            if child.name.startswith("mipmap-") or child.name == "values":
                shutil.rmtree(child)
    values = res / "values"
    values.mkdir(parents=True)
    (values / "ic_launcher_colors.xml").write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<resources>\n"
        f'    <color name="ic_launcher_background">{BG}</color>\n'
        "</resources>\n"
    )
    fg = foreground_svg()
    for folder, size in ANDROID_LEGACY.items():
        mode = mode_for(size)
        dest = res / folder
        write_png(rounded_svg[mode], size, dest / "ic_launcher.png", opaque=False)
        write_png(circled_svg[mode], size, dest / "ic_launcher_round.png", opaque=False)
    for folder, size in ANDROID_FOREGROUND.items():
        write_png(fg, size, res / folder / "ic_launcher_foreground.png", opaque=False)
    anydpi = res / "mipmap-anydpi-v26"
    anydpi.mkdir(parents=True)
    adaptive = (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
        '    <background android:drawable="@color/ic_launcher_background"/>\n'
        '    <foreground android:drawable="@mipmap/ic_launcher_foreground"/>\n'
        "</adaptive-icon>\n"
    )
    (anydpi / "ic_launcher.xml").write_text(adaptive)
    (anydpi / "ic_launcher_round.xml").write_text(adaptive)


def render_preview(path: Path, samples: dict[str, Path]) -> None:
    """Sizes the window and dock actually use. 16, 32 and 48 are scaled
    up with nearest-neighbour so the pixels stay visible; the rest are
    shown at 256. A checker sits behind transparent corners."""
    order = ["16", "32", "48", "128", "256", "square", "adaptive"]
    pad = 24
    label_h = 28
    shown = 200
    width = pad + len(order) * (shown + pad)
    height = pad + label_h + shown + pad
    sheet = Image.new("RGB", (width, height), (236, 236, 239))
    draw = ImageDraw.Draw(sheet)
    try:
        font = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 18)
    except OSError:
        font = ImageFont.load_default()
    for index, label in enumerate(order):
        x = pad + index * (shown + pad)
        draw.text((x, 10), f"{label} px" if label.isdigit() else label, fill=(30, 30, 34), font=font)
        icon = Image.open(samples[label]).convert("RGBA")
        if icon.width <= 48:
            scale = max(1, shown // icon.width)
            icon = icon.resize((icon.width * scale, icon.height * scale), Image.Resampling.NEAREST)
        else:
            icon = icon.resize((shown, shown), Image.Resampling.LANCZOS)
        tile = Image.new("RGBA", icon.size, (0, 0, 0, 0))
        checker = ImageDraw.Draw(tile)
        box = max(4, icon.width // 16)
        for yy in range(0, icon.height, box):
            for xx in range(0, icon.width, box):
                colour = (255, 255, 255, 255) if (xx // box + yy // box) % 2 == 0 else (210, 210, 214, 255)
                checker.rectangle((xx, yy, xx + box - 1, yy + box - 1), fill=colour)
        composed = Image.alpha_composite(tile, icon)
        ox = x + (shown - composed.width) // 2
        oy = pad + label_h + (shown - composed.height) // 2
        sheet.paste(composed, (ox, oy))
    path.parent.mkdir(parents=True, exist_ok=True)
    sheet.save(path, "PNG")


def check_legibility(path: Path, minimum_orange: int) -> None:
    image = Image.open(path).convert("RGBA")
    orange = 0
    for pixel in image.getdata():
        r, g, b, a = pixel
        if a > 200 and r > 200 and g < 180 and r > g + 40:
            orange += 1
    if orange < minimum_orange:
        sys.exit(f"{path} has {orange} orange pixels; expected at least {minimum_orange}. The mark is not surviving this size.")


IOS_NOTE = """
iOS AppIcon set: assets/icon/ios/Assets.xcassets
The iPhone prototype is PR #4 (branch cursor/ios-prototype-b539), which
this tree does not build. To pick the icon up there:

  1. In ios/Info.plist add CFBundleIconName = AppIcon.
  2. In ios/project.yml, under the Swarm target sources, add
     ../assets/icon/ios/Assets.xcassets so Xcode compiles the catalog.
  3. In tools/build-ios.sh, after the .app directory is created and
     before it is signed, compile the catalog into the bundle. Use
     iphonesimulator or iphoneos to match the build:

       xcrun actool assets/icon/ios/Assets.xcassets \\
         --compile "$app" \\
         --platform iphonesimulator \\
         --minimum-deployment-target 16.0 \\
         --app-icon AppIcon \\
         --output-partial-info-plist "$app/PartialInfo.plist"
       /usr/libexec/PlistBuddy -c "Merge $app/PartialInfo.plist" "$app/Info.plist"
       rm -f "$app/PartialInfo.plist"

     actool writes Assets.car and the partial plist carries
     CFBundleIconName. Merge that into the bundle plist.
"""


def main() -> None:
    parser = argparse.ArgumentParser(description="Rebuild Swarm's icon assets.")
    parser.add_argument("--preview", type=Path, help="also write a size sheet to this path")
    args = parser.parse_args()
    for tool in ("rsvg-convert", "optipng"):
        require(tool)

    modes = ("tiny", "small", "medium", "full")
    square = {mode: svg_document(False, mode) for mode in modes}
    rounded = {mode: svg_document(True, mode) for mode in modes}
    circled = {mode: svg_document(False, mode, clip="circle") for mode in modes}
    save_master(ICON / "swarm.svg", square["full"])
    save_master(ICON / "swarm-rounded.svg", rounded["full"])

    linux = ICON / "linux"
    sizes = [16, 24, 32, 48, 64, 128, 256, 512, 1024]
    square_png: dict[int, Path] = {}
    rounded_png: dict[int, Path] = {}
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        for size in sizes:
            mode = mode_for(size)
            sq = tmp_path / f"square-{size}.png"
            rd = tmp_path / f"rounded-{size}.png"
            write_png(square[mode], size, sq, opaque=True)
            write_png(rounded[mode], size, rd, opaque=False)
            square_png[size] = sq
            rounded_png[size] = rd
        linux.mkdir(parents=True, exist_ok=True)
        for size, path in rounded_png.items():
            if size != 1024:
                shutil.copyfile(path, linux / f"{size}.png")
        # 1024 full-bleed as well, for anything that masks its own shape.
        shutil.copyfile(square_png[1024], linux / "1024.png")
        shutil.copyfile(rounded_png[256], ICON / "window.png")

        macos = ICON / "macos"
        macos.mkdir(parents=True, exist_ok=True)
        write_icns(macos / "swarm.icns", {size: square_png[size].read_bytes() for size in (16, 32, 64, 128, 256, 512, 1024)})

        windows = ICON / "windows"
        windows.mkdir(parents=True, exist_ok=True)
        ico_sizes = [16, 24, 32, 48, 64, 128, 256]
        write_ico(windows / "swarm.ico", [(size, rounded_png[size].read_bytes()) for size in ico_sizes])

        # iOS sizes that are not in the square set.
        ios_sizes = sorted({pixels for *_, pixels, _name in IOS_IMAGES})
        ios_files: dict[int, Path] = {}
        for size in ios_sizes:
            if size in square_png:
                ios_files[size] = square_png[size]
                continue
            dest = tmp_path / f"ios-{size}.png"
            write_png(square[mode_for(size)], size, dest, opaque=True)
            ios_files[size] = dest
        write_ios(ios_files)
        write_android(rounded, circled)

        for size, minimum in ((16, 12), (32, 40), (48, 80)):
            check_legibility(rounded_png[size], minimum)

        if args.preview:
            # Adaptive preview: foreground over the charcoal background.
            fg_path = tmp_path / "fg-256.png"
            rasterise(foreground_svg(), 256, fg_path)
            fg = Image.open(fg_path).convert("RGBA")
            base = Image.new("RGBA", (256, 256), BG_RGB + (255,))
            adaptive = Image.alpha_composite(base, fg)
            # Circle mask, the shape many Android launchers use.
            mask = Image.new("L", (256, 256), 0)
            ImageDraw.Draw(mask).ellipse((0, 0, 255, 255), fill=255)
            circled = Image.new("RGBA", (256, 256), (0, 0, 0, 0))
            circled.paste(adaptive, mask=mask)
            circled_path = tmp_path / "adaptive.png"
            circled.save(circled_path)
            render_preview(
                args.preview,
                {
                    "16": rounded_png[16],
                    "32": rounded_png[32],
                    "48": rounded_png[48],
                    "128": rounded_png[128],
                    "256": rounded_png[256],
                    "square": square_png[256],
                    "adaptive": circled_path,
                },
            )

    print("wrote", ICON)
    print(IOS_NOTE)


if __name__ == "__main__":
    main()
