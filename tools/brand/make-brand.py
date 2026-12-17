#!/usr/bin/env python3
"""Builds the enzimOS Server logo files from the enzimOS mark and wordmark.

usage: make-brand.py ARCHIVO_TTF MARK_SVG WORDMARK_SVG OUT_DIR

ARCHIVO_TTF is the Archivo variable font (SIL OFL), the wordmark's typeface.
"SERVER" is set in it at weight 600 and width 125 in tracked capitals, like
the desktop's release label. The outputs paint in currentColor, so the page
picks ink or paper; the favicon picks them itself from the colour scheme.
"""

import re
import sys
from pathlib import Path

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

INK = "#1C1C1C"
PAPER = "#F1F0EE"


def label_paths(font_path: str, text: str, cap: float, tracking: float):
    """Outlines of `text` with cap height `cap`, as (svg path, width)."""
    font = instantiateVariableFont(TTFont(font_path), {"wght": 600, "wdth": 125})
    glyphs = font.getGlyphSet()
    cmap = font.getBestCmap()
    cap_height = font["OS/2"].sCapHeight
    scale = cap / cap_height
    pen = SVGPathPen(glyphs)
    x = 0.0
    for i, ch in enumerate(text):
        name = cmap[ord(ch)]
        # Font units are y-up; flip onto the baseline at y = cap.
        glyphs[name].draw(TransformPen(pen, (scale, 0, 0, -scale, x, cap)))
        x += glyphs[name].width * scale
        if i < len(text) - 1:
            x += tracking * cap
    # Trailing side bearing of the last glyph is part of the advance; trim it.
    last = glyphs[cmap[ord(text[-1])]]
    font_bounds = font["glyf"][cmap[ord(text[-1])]]
    rsb = last.width - font_bounds.xMax if hasattr(font_bounds, "xMax") else 0
    return pen.getCommands(), x - rsb * scale


def mark_body(mark_svg: str) -> str:
    """The mark's mask and circle, painted in currentColor, ids made unique."""
    body = re.search(r"<defs>.*</svg>", mark_svg, re.S).group(0)[: -len("</svg>")]
    body = body.replace('fill="#1C1C1C"', 'fill="currentColor"')
    return body.replace("enz-mark", "enzs-mark")


def wordmark_paths(wordmark_svg: str) -> tuple[str, float, float]:
    """The wordmark's transform group (in currentColor) and its view size."""
    w, h = map(float, re.search(r'viewBox="0 0 ([\d.]+) ([\d.]+)"', wordmark_svg).groups())
    group = re.search(r"<g .*</g>", wordmark_svg, re.S).group(0)
    return group.replace('fill="#1C1C1C"', 'fill="currentColor"'), w, h


def svg(width: float, height: float, title: str, inner: str) -> str:
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width:.1f} {height:.1f}" '
        f'role="img"><title>{title}</title>{inner}</svg>\n'
    )


def main() -> None:
    font, mark_file, wordmark_file, out = sys.argv[1:5]
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    mark = mark_body(Path(mark_file).read_text())
    words, ww, wh = wordmark_paths(Path(wordmark_file).read_text())

    # The mark's circle spans 10..90 of its 100-unit box.
    # Stacked: mark over the wordmark over "SERVER", centred, the label's cap
    # height 0.46 of the wordmark's, as the installer's caption sits.
    label_cap = wh * 0.46
    label, lw = label_paths(font, "SERVER", label_cap, 0.6)
    width = ww
    mark_size = ww * 0.3
    gap = wh * 0.8
    y_word = mark_size * 0.9 + gap
    y_label = y_word + wh + wh * 0.6
    height = y_label + label_cap
    stacked = (
        f'<g transform="translate({(width - mark_size) / 2:.2f} {-mark_size * 0.1:.2f}) '
        f'scale({mark_size / 100:.4f})">{mark}</g>'
        f'<g transform="translate(0 {y_word:.2f})">{words}</g>'
        f'<path fill="currentColor" transform="translate({(width - lw) / 2:.2f} {y_label:.2f})" d="{label}"/>'
    )
    (out / "lockup-stacked.svg").write_text(svg(width, height, "enzimOS Server", stacked))

    # Horizontal: the mark, then the wordmark with "SERVER" under its left edge.
    label_cap = wh * 0.42
    label, lw = label_paths(font, "SERVER", label_cap, 0.55)
    rows = wh + wh * 0.5 + label_cap
    mark_size = rows / 0.8
    x_text = mark_size * 0.9 + wh * 0.35
    horizontal = (
        f'<g transform="translate({-mark_size * 0.1:.2f} {-mark_size * 0.1:.2f}) '
        f'scale({mark_size / 100:.4f})">{mark}</g>'
        f'<g transform="translate({x_text:.2f} 0)">{words}</g>'
        f'<path fill="currentColor" transform="translate({x_text:.2f} {wh * 1.5:.2f})" d="{label}"/>'
    )
    (out / "lockup-horizontal.svg").write_text(
        svg(x_text + max(ww, lw), rows, "enzimOS Server", horizontal)
    )

    # The favicon: the mark alone, ink on light schemes and paper on dark ones.
    favicon = (
        f"<style>svg{{color:{INK}}}@media (prefers-color-scheme:dark){{svg{{color:{PAPER}}}}}</style>"
        f'<g transform="translate(-10 -10) scale(1.25)">{mark}</g>'
    )
    (out / "favicon.svg").write_text(svg(100, 100, "enzimOS Server", favicon))


if __name__ == "__main__":
    main()
