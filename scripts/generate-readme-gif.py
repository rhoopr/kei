#!/usr/bin/env python3
"""Generate assets/sync-example.gif for README.md.

Renders a sample interactive terminal session of `kei sync`, `tree`, and
`kei status` using the exact friendly-mode narration and status output.

Requires Pillow (`pip install pillow`) and DejaVu Sans Mono.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

# Terminal geometry
COLS = 88
ROWS = 22
FONT_SIZE = 17
TITLE_FONT_SIZE = 14
LINE_HEIGHT = 24
PAD_X = 24
PAD_Y = 18
TITLEBAR_H = 42
BORDER = 1

# Warm charcoal palette harmonized with assets/logo.png
BG = (28, 27, 24)
TITLEBAR_BG = (37, 35, 30)
DIVIDER = (52, 49, 43)
BORDER_COL = (66, 62, 54)
TITLE_FG = (155, 148, 134)

FG = (234, 228, 215)
FG_BRIGHT = (247, 243, 234)
FG_MUTED = (152, 145, 132)
FG_TREE = (114, 108, 97)
PROMPT_DIR = (216, 206, 188)
ACCENT = (217, 138, 78)
GREEN = (126, 198, 153)
DIR_BLUE = (138, 184, 230)

DOT_RED = (224, 108, 96)
DOT_YELLOW = (229, 181, 103)
DOT_GREEN = (126, 198, 153)

FONT_CANDIDATES = [
    (
        Path("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"),
        Path("/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf"),
    ),
    (
        Path("/usr/share/fonts/TTF/DejaVuSansMono.ttf"),
        Path("/usr/share/fonts/TTF/DejaVuSansMono-Bold.ttf"),
    ),
    (
        Path("/Library/Fonts/DejaVuSansMono.ttf"),
        Path("/Library/Fonts/DejaVuSansMono-Bold.ttf"),
    ),
    (
        Path("/System/Library/Fonts/Menlo.ttc"),
        Path("/System/Library/Fonts/Menlo.ttc"),
    ),
]

Color = tuple[int, int, int]
Span = tuple[str, Color, bool]  # (text, color, bold)


def load_fonts() -> tuple[
    ImageFont.FreeTypeFont, ImageFont.FreeTypeFont, ImageFont.FreeTypeFont
]:
    for reg_path, bold_path in FONT_CANDIDATES:
        if reg_path.is_file() and bold_path.is_file():
            reg = ImageFont.truetype(str(reg_path), FONT_SIZE)
            bold = ImageFont.truetype(str(bold_path), FONT_SIZE)
            title = ImageFont.truetype(str(reg_path), TITLE_FONT_SIZE)
            return reg, bold, title
    checked = ", ".join(str(reg) for reg, _ in FONT_CANDIDATES)
    raise FileNotFoundError(
        f"Could not find a supported monospace font (checked: {checked})"
    )


def prompt_spans(cmd: str = "") -> list[Span]:
    spans: list[Span] = [
        ("~/backup", PROMPT_DIR, True),
        (" $ ", ACCENT, True),
    ]
    if cmd:
        spans.append((cmd, FG_BRIGHT, False))
    return spans


def wrap_line(spans: list[Span], cols: int = COLS) -> list[list[Span]]:
    """Wrap a styled line at terminal column width."""
    if not spans:
        return [[]]
    rows: list[list[Span]] = [[]]
    col = 0
    for text, color, bold in spans:
        idx = 0
        while idx < len(text):
            avail = cols - col
            if avail <= 0:
                rows.append([])
                col = 0
                avail = cols
            chunk = text[idx : idx + avail]
            rows[-1].append((chunk, color, bold))
            col += len(chunk)
            idx += len(chunk)
    return rows


@dataclass
class TerminalState:
    lines: list[list[Span]]
    cursor_col: int | None = None
    cursor_visible: bool = False

    def visible_rows(self) -> tuple[list[list[Span]], int | None]:
        wrapped: list[list[Span]] = []
        for ln in self.lines:
            wrapped.extend(wrap_line(ln, COLS))
        if len(wrapped) <= ROWS:
            cursor_row = len(wrapped) - 1 if self.cursor_col is not None else None
            return wrapped, cursor_row
        sliced = wrapped[-ROWS:]
        cursor_row = ROWS - 1 if self.cursor_col is not None else None
        return sliced, cursor_row


def render_frame(
    state: TerminalState,
    font_reg: ImageFont.FreeTypeFont,
    font_bold: ImageFont.FreeTypeFont,
    font_title: ImageFont.FreeTypeFont,
    char_w: float,
    img_w: int,
    img_h: int,
) -> Image.Image:
    img = Image.new("RGB", (img_w, img_h), BG)
    draw = ImageDraw.Draw(img)

    # Outer 1px border
    draw.rectangle([0, 0, img_w - 1, img_h - 1], outline=BORDER_COL, width=BORDER)

    # Title bar
    draw.rectangle(
        [BORDER, BORDER, img_w - 1 - BORDER, TITLEBAR_H - 1],
        fill=TITLEBAR_BG,
    )
    draw.line(
        [(BORDER, TITLEBAR_H), (img_w - 1 - BORDER, TITLEBAR_H)],
        fill=DIVIDER,
        width=1,
    )

    # Window control dots
    dot_y = TITLEBAR_H // 2
    dot_r = 6
    for i, color in enumerate([DOT_RED, DOT_YELLOW, DOT_GREEN]):
        cx = 22 + i * 22
        draw.ellipse([cx - dot_r, dot_y - dot_r, cx + dot_r, dot_y + dot_r], fill=color)

    # Title text
    title = "~/backup"
    title_w = font_title.getlength(title)
    draw.text(
        ((img_w - title_w) / 2, (TITLEBAR_H - TITLE_FONT_SIZE) / 2 - 1),
        title,
        font=font_title,
        fill=TITLE_FG,
    )

    # Terminal lines
    visible, cursor_row = state.visible_rows()
    base_y = TITLEBAR_H + PAD_Y
    for r, spans in enumerate(visible):
        x = float(PAD_X)
        y = base_y + r * LINE_HEIGHT
        for text, color, bold in spans:
            font = font_bold if bold else font_reg
            draw.text((x, y), text, font=font, fill=color)
            x += len(text) * char_w

    # Block cursor
    if state.cursor_visible and cursor_row is not None and state.cursor_col is not None:
        cx = PAD_X + state.cursor_col * char_w
        cy = base_y + cursor_row * LINE_HEIGHT + 1
        draw.rectangle(
            [cx, cy, cx + char_w - 1, cy + LINE_HEIGHT - 4],
            fill=ACCENT,
        )

    return img


def build_script() -> list[tuple[TerminalState, int]]:
    """Return list of (TerminalState, duration_ms)."""
    frames: list[tuple[TerminalState, int]] = []
    history: list[list[Span]] = []

    def push_frame(
        current_line: list[Span] | None,
        duration_ms: int,
        cursor_col: int | None = None,
        cursor_visible: bool = False,
    ) -> None:
        lines = list(history)
        if current_line is not None:
            lines.append(current_line)
        frames.append(
            (
                TerminalState(
                    lines=lines,
                    cursor_col=cursor_col,
                    cursor_visible=cursor_visible,
                ),
                duration_ms,
            )
        )

    def idle_blink(duration_ms: int) -> None:
        prompt_len = len("~/backup $ ")
        elapsed = 0
        on = True
        step = 540
        while elapsed < duration_ms:
            dt = min(step, duration_ms - elapsed)
            push_frame(prompt_spans(), dt, cursor_col=prompt_len, cursor_visible=on)
            elapsed += dt
            on = not on

    def type_command(
        cmd: str, char_ms: int = 100, pause_before_enter_ms: int = 360
    ) -> None:
        prefix_len = len("~/backup $ ")
        for i in range(1, len(cmd) + 1):
            partial = cmd[:i]
            push_frame(
                prompt_spans(partial),
                char_ms,
                cursor_col=prefix_len + i,
                cursor_visible=True,
            )
        push_frame(
            prompt_spans(cmd),
            pause_before_enter_ms,
            cursor_col=prefix_len + len(cmd),
            cursor_visible=True,
        )
        history.append(prompt_spans(cmd))

    def emit_line(spans: list[Span], pause_ms: int) -> None:
        history.append(spans)
        push_frame(None, pause_ms)

    def emit_lines_burst(lines: list[list[Span]], pause_ms: int) -> None:
        history.extend(lines)
        push_frame(None, pause_ms)

    # Opening pause on clean prompt
    idle_blink(1050)

    # Scene 1: kei sync
    type_command("kei sync", char_ms=105, pause_before_enter_ms=380)
    push_frame(None, 420)

    emit_line([("✓", GREEN, True), (" Authenticated as you@example.com", FG, False)], 650)
    emit_line([("✓", GREEN, True), (" Listed 1 library", FG, False)], 600)
    emit_line([("Listing the whole library; this can take a while", FG_MUTED, False)], 950)
    emit_line([("Read 640 library entries so far", FG_MUTED, False)], 950)
    emit_line([("Saving 1206 files", FG, False)], 850)
    emit_line([("Saved 312 of 1206 files (1.8 GB downloaded)", FG_MUTED, False)], 1050)
    emit_line([("Saved 794 of 1206 files (4.6 GB downloaded)", FG_MUTED, False)], 1050)
    emit_line([("Saved 1148 of 1206 files (6.7 GB downloaded)", FG_MUTED, False)], 1000)
    emit_line(
        [
            ("✓", GREEN, True),
            (" Sync complete: downloaded 1206 files, 1206 saved in total", FG_BRIGHT, True),
        ],
        350,
    )

    history.append([])
    idle_blink(2200)

    # Scene 2: sample of the resulting photos/ folder
    type_command("tree -F photos | head -12", char_ms=85, pause_before_enter_ms=360)
    tree_lines: list[list[Span]] = [
        [("photos/", DIR_BLUE, True)],
        [("├── ", FG_TREE, False), ("2024/", DIR_BLUE, True)],
        [("│   └── ", FG_TREE, False), ("05/", DIR_BLUE, True)],
        [("│       └── ", FG_TREE, False), ("04/", DIR_BLUE, True)],
        [("│           ├── ", FG_TREE, False), ("IMG_2045.JPG", FG, False)],
        [("│           └── ", FG_TREE, False), ("IMG_2046.JPG", FG, False)],
        [("├── ", FG_TREE, False), ("Lisbon 2024/", DIR_BLUE, True)],
        [("│   ├── ", FG_TREE, False), ("IMG_2041.HEIC", FG, False)],
        [("│   ├── ", FG_TREE, False), ("IMG_2042.HEIC", FG, False)],
        [("│   ├── ", FG_TREE, False), ("IMG_2042_edited.JPG", FG, False)],
        [("│   ├── ", FG_TREE, False), ("IMG_2043.HEIC", FG, False)],
        [("│   └── ", FG_TREE, False), ("IMG_2043_HEVC.MOV", FG, False)],
    ]
    emit_lines_burst(tree_lines, 320)

    history.append([])
    idle_blink(3800)

    # Scene 3: kei status
    type_command("kei status", char_ms=100, pause_before_enter_ms=360)
    status_lines: list[list[Span]] = [
        [
            (
                (
                    "Backup record: last sync completed and no copy is recorded as owed, "
                    "failed or kept from an iCloud update"
                ),
                FG_BRIGHT,
                False,
            )
        ],
        [("  Scope: whole library", FG, False)],
        [
            (
                (
                    "  Based on kei's records only. It does not check iCloud for photos "
                    "kei has not seen, or check the files on disk "
                    "(`kei verify --checksums` does that)."
                ),
                FG_MUTED,
                False,
            )
        ],
        [],
        [("Last sync started:   2026-06-14 09:12:04 -07:00", FG, False)],
        [
            (
                (
                    "Last sync finished:  2026-06-14 09:15:38 -07:00 "
                    "(complete; 1206 downloaded, 0 failed)"
                ),
                FG,
                False,
            )
        ],
        [],
        [("Backup:", FG_BRIGHT, True)],
        [("  Saved:            1206", FG, False)],
        [("  Owed:             0", FG, False)],
        [("  Failed:           0", FG, False)],
        [("  Locally modified: 0", FG, False)],
    ]
    emit_lines_burst(status_lines, 320)

    history.append([])
    idle_blink(13000)

    return frames


def generate_gif(output_path: Path) -> None:
    output_path.parent.mkdir(parents=True, exist_ok=True)

    font_reg, font_bold, font_title = load_fonts()
    char_w = font_reg.getlength("M")
    img_w = round(COLS * char_w) + 2 * PAD_X
    img_h = TITLEBAR_H + ROWS * LINE_HEIGHT + 2 * PAD_Y

    script = build_script()
    pil_frames: list[Image.Image] = []
    durations: list[int] = []

    for state, dur in script:
        img = render_frame(
            state, font_reg, font_bold, font_title, char_w, img_w, img_h
        )
        pil_frames.append(img)
        durations.append(dur)

    # Identify key scenes for the shared palette sample
    sample_indices = {0, len(pil_frames) - 2}
    for idx, (state, _) in enumerate(script):
        if any("Sync complete" in "".join(s[0] for s in ln) for ln in state.lines):
            sample_indices.add(idx)
            break
    for idx, (state, _) in enumerate(script):
        if any("IMG_2043_HEVC.MOV" in "".join(s[0] for s in ln) for ln in state.lines):
            sample_indices.add(idx)
            break

    # Build a shared 256-color palette with explicit swatches for small accents
    # so green checkmarks and window dots keep exact colors after quantization.
    ordered_samples = sorted(sample_indices)
    swatch_h = 40
    mosaic = Image.new("RGB", (img_w, img_h * len(ordered_samples) + swatch_h), BG)
    for i, s_idx in enumerate(ordered_samples):
        mosaic.paste(pil_frames[s_idx], (0, i * img_h))
    swatch_draw = ImageDraw.Draw(mosaic)
    swatches = [
        BG,
        TITLEBAR_BG,
        DIVIDER,
        BORDER_COL,
        TITLE_FG,
        FG,
        FG_BRIGHT,
        FG_MUTED,
        FG_TREE,
        PROMPT_DIR,
        ACCENT,
        GREEN,
        DIR_BLUE,
        DOT_RED,
        DOT_YELLOW,
        DOT_GREEN,
    ]
    sw_w = max(1, img_w // len(swatches))
    y0 = img_h * len(ordered_samples)
    for i, col in enumerate(swatches):
        swatch_draw.rectangle([i * sw_w, y0, (i + 1) * sw_w, y0 + swatch_h], fill=col)
    palette_img = mosaic.quantize(
        colors=256, method=Image.Quantize.FASTOCTREE, dither=Image.Dither.NONE
    )

    quantized = [
        f.quantize(palette=palette_img, dither=Image.Dither.NONE) for f in pil_frames
    ]

    quantized[0].save(
        output_path,
        save_all=True,
        append_images=quantized[1:],
        duration=durations,
        loop=0,
        optimize=True,
    )

    total_s = sum(durations) / 1000.0
    size_kb = output_path.stat().st_size / 1024.0
    print(
        f"Wrote {output_path} ({img_w}x{img_h}, {len(quantized)} frames, "
        f"{total_s:.1f}s, {size_kb:.1f} KB)"
    )


def main() -> None:
    repo_root = Path(__file__).resolve().parent.parent
    default_output = repo_root / "assets" / "sync-example.gif"

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output",
        type=Path,
        default=default_output,
        help=f"Output GIF path (default: {default_output})",
    )
    args = parser.parse_args()
    generate_gif(args.output)


if __name__ == "__main__":
    main()
