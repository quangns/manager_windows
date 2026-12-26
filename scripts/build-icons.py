#!/usr/bin/env python3
"""Cắt font biểu tượng của app từ Fluent UI System Icons (Microsoft, giấy phép MIT) cho nhẹ: chỉ giữ biểu tượng app dùng.

Cần: pip install fonttools. Tải FluentSystemIcons-Regular.ttf và .json từ
https://github.com/microsoft/fluentui-system-icons/tree/main/fonts rồi chạy:
    python3 scripts/build-icons.py <thư mục chứa hai file>
Sinh ra: crates/app/assets/fonts/Icons.ttf, crates/app/ui/icons.slint, crates/app/src/ui/icons.rs
"""
import json
import pathlib
import sys

from fontTools import subset
from fontTools.ttLib import TTFont

NAMES = """home heart_pulse broom lightbulb data_pie folder_arrow_right clock data_usage history weather_moon flash
wrench_screwdriver settings checkmark_circle warning error_circle info search chevron_down chevron_up chevron_right
chevron_left dismiss document folder lock_closed pin pin_off delete temperature open more_horizontal link eye_off
arrow_clockwise copy screenshot target stop fire hard_drive battery_5 desktop checkmark arrow_up arrow_down keyboard gauge
desktop_pulse speaker_2 people table color play archive""".split()

root = pathlib.Path(__file__).resolve().parent.parent / "crates/app"
source = pathlib.Path(sys.argv[1])
codes = json.loads((source / "FluentSystemIcons-Regular.json").read_text())
wanted = [codes[f"ic_fluent_{n}_20_regular"] for n in NAMES]

font = TTFont(source / "FluentSystemIcons-Regular.ttf")
options = subset.Options(layout_features=[], name_IDs=[0, 1, 2, 3, 4, 5, 6], notdef_outline=True, hinting=False, glyph_names=False)
s = subset.Subsetter(options)
s.populate(unicodes=wanted)
s.subset(font)
glyphs = font.getBestCmap()
table = {0xE000 + i: glyphs[c] for i, c in enumerate(wanted)}
for t in font["cmap"].tables:
    t.cmap = dict(table)
for r in font["name"].names:
    if r.nameID in (1, 3, 4, 6):
        r.string = "MWIcons" if r.nameID == 6 else "MW Icons"
font.save(root / "assets/fonts/Icons.ttf")

head = "// Sinh bởi scripts/build-icons.py, không sửa tay.\n"
slint = "".join(f'    out property <string> {n.replace("_", "-")}: "\\u{{{0xE000 + i:x}}}";\n' for i, n in enumerate(NAMES))
(root / "ui/icons.slint").write_text(head + "export global Icons {\n" + slint + "}\n")
rust = "".join(f'pub const {n.upper()}: &str = "\\u{{{0xE000 + i:x}}}";\n' for i, n in enumerate(NAMES))
(root / "src/ui").mkdir(exist_ok=True)
(root / "src/ui/icons.rs").write_text(head + "#![allow(dead_code)]\n" + rust)
