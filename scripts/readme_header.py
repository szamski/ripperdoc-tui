# /// script
# requires-python = ">=3.10"
# dependencies = ["pillow"]
# ///
"""Renders the animated README header: docs/assets/header.apng (4 s loop) and header-still.png.

A dev tool, not a build dependency: `uv run scripts/readme_header.py` (or any Python with Pillow).
The art is the 116x10 half-block raster of crates/rip/src/tui/logo-golden.txt and the tagline is
`TAGLINE` of crates/rip/src/tui/logo.rs, so the header cannot drift from the terminal logo. The
frames follow the recipe of the TUI (logo.rs): a boot (scan bar, decode, RGB split settling), rest,
one burst of 9 frames (row slices, split with noise, scanline), rest; the still is the resting frame.
"""
import random
import re
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "docs" / "assets"
CW, CH, PAD = 7, 14, (24, 18)
N, ROWS = 116, 12
BG = (0x11, 0x11, 0x13)
COL = {"m": (0xFF, 0x3F, 0x86), "y": (0xFC, 0xEE, 0x0A), "c": (0x52, 0xBE, 0xDC),
       "g": (0x94, 0x94, 0x9F), "d": (0x5F, 0x5F, 0x6A), "w": (0xE2, 0xE2, 0xE7)}
FONTS = ["~/Library/Fonts/JetBrainsMonoNerdFont-Regular.ttf", "/System/Library/Fonts/Menlo.ttc",
         "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"]
BLANK = (" ", None, None)

tagline = re.search(r'TAGLINE: &str = "([^"]+)"', (ROOT / "crates/rip/src/tui/logo.rs").read_text()).group(1)
golden = (ROOT / "crates/rip/src/tui/logo-golden.txt").read_text().splitlines()
art = golden[1:11]  # the 116x10 block: digits t*3+b, 1 SHADE, 2 CORE


def base():
    g = [[BLANK] * N for _ in range(ROWS)]
    for r, row in enumerate(art):
        for i, ch in enumerate(row):
            t, b = divmod(int(ch), 3)
            ink = {1: "m", 2: "y"}
            if t and b and t == b:
                g[r][i] = ("█", ink[t], None)
            elif t and b:
                g[r][i] = ("▀", ink[t], ink[b])
            elif t:
                g[r][i] = ("▀", ink[t], None)
            elif b:
                g[r][i] = ("▄", ink[b], None)
    return g


def text(g, r, c, s, ink):
    for k, ch in enumerate(s):
        if c + k < N:
            g[r][c + k] = (ch, ink, None)


def shift(g, r, d):
    row = g[r]
    g[r] = ([BLANK] * d + row[: N - d]) if d > 0 else (row[-d:] + [BLANK] * -d)


def ghost(g, src, d, ink, rows=range(10)):
    for r in rows:
        for i in range(N):
            j = i - d
            if 0 <= j < N and src[r][j][0] != " " and g[r][i][0] == " ":
                g[r][i] = (src[r][j][0], ink, None)


def boot(ms, rng):
    g = base()
    if ms < 120:
        g = [[BLANK] * N for _ in range(ROWS)]
        g[5][2] = ("▌", "c", None)
        text(g, 11, 2, "> jacking in_", "g")
        return g
    if ms < 520:
        s = min((ms - 120) * 10 // 400, 9)
        for r in range(s, 10):
            g[r] = [BLANK] * N
        for i in range(2, N - 2):
            g[s][i] = ("▀", "c", None)
        for r in range(s + 1, 10):
            for i in range(N):
                if rng.random() < 0.05:
                    g[r][i] = (rng.choice("░▒"), "d", None)
        text(g, 11, 2, "> jacking in_", "g")
        return g
    if ms < 720:
        p = 0.35 * (720 - ms) / 200
        for r in range(10):
            for i in range(N):
                if g[r][i][0] != " " and rng.random() < p:
                    g[r][i] = (rng.choice("░▒▓"), "c", None)
        text(g, 11, 2, "> neural link_", "g")
        return g
    src = base()
    d = 2 if ms < 800 else 1
    ghost(g, src, -d, "c")
    ghost(g, src, d, "m")
    text(g, 11, 2, tagline, "g")
    return g


def burst(k, rng):
    src, g = base(), base()
    if k < 3:
        moves = {3: 3 - rng.randrange(2), 4: 3 - rng.randrange(2), 6: -(2 - rng.randrange(2))}
        moved = base()
        for r, d in moves.items():
            shift(g, r, d)
            shift(moved, r, d)
        ghost(g, moved, 1, "m", rows=list(moves))
    elif k < 6:
        shift(g, 4, 1)
        ghost(g, src, -1, "c")
        ghost(g, src, 1, "m")
        for r in range(10):
            for i in range(N):
                if g[r][i][0] == " " and rng.random() < 0.03:
                    g[r][i] = ("░", "m", None)
    for i in range(N):
        ch, fg, bg = g[k % 10][i]
        if ch != " ":
            g[k % 10][i] = (ch, "w", "w" if bg else None)
    text(g, 11, 2, tagline, "g")
    return g


def rest():
    g = base()
    text(g, 11, 2, tagline, "g")
    return g


def font():
    for f in FONTS:
        p = Path(f).expanduser()
        if p.exists():
            return ImageFont.truetype(str(p), 11)
    sys.exit("no monospace font found; add one to FONTS")


def render(g, f):
    w, h = N * CW + 2 * PAD[0], ROWS * CH + 2 * PAD[1]
    im = Image.new("RGB", (w, h), BG)
    d = ImageDraw.Draw(im)
    for r, row in enumerate(g):
        for i, (ch, fg, bg) in enumerate(row):
            x, y = PAD[0] + i * CW, PAD[1] + r * CH
            if bg:
                d.rectangle([x, y, x + CW - 1, y + CH - 1], fill=COL[bg])
            if ch == " " or not fg:
                continue
            c = COL[fg]
            if ch == "█":
                d.rectangle([x, y, x + CW - 1, y + CH - 1], fill=c)
            elif ch == "▀":
                d.rectangle([x, y, x + CW - 1, y + CH // 2 - 1], fill=c)
            elif ch == "▄":
                d.rectangle([x, y + CH // 2, x + CW - 1, y + CH - 1], fill=c)
            elif ch == "▌":
                d.rectangle([x, y, x + CW // 2 - 1, y + CH - 1], fill=c)
            elif ch in "░▒▓":
                a = {"░": 0.25, "▒": 0.5, "▓": 0.75}[ch]
                d.rectangle([x, y, x + CW - 1, y + CH - 1], fill=tuple(round(BG[k] + (c[k] - BG[k]) * a) for k in range(3)))
            else:
                d.text((x, y + 1), ch, font=f, fill=c)
    return im.convert("P", palette=Image.Palette.ADAPTIVE, colors=64)


def main():
    f = font()
    frames, durs = [], []
    for k in range(0, 880, 33):
        frames.append(render(boot(k, random.Random(k)), f))
        durs.append(33)
    durs[-1] += 880 - 33 * 27
    frames.append(render(rest(), f))
    durs.append(1720)
    for k in range(9):
        frames.append(render(burst(k, random.Random(1000 + k)), f))
        durs.append(33)
    frames.append(render(rest(), f))
    durs.append(4000 - sum(durs))
    OUT.mkdir(parents=True, exist_ok=True)
    frames[0].save(OUT / "header.apng", save_all=True, append_images=frames[1:], duration=durs,
                   loop=0, format="PNG", optimize=True)
    render(rest(), f).save(OUT / "header-still.png", optimize=True)
    print(f"{len(frames)} frames, {sum(durs)} ms, {(OUT / 'header.apng').stat().st_size // 1024} KB")


if __name__ == "__main__":
    main()
