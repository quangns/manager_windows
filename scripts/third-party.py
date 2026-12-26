#!/usr/bin/env python3
"""In giấy phép của mọi thư viện nằm trong file exe (build-release.sh ghép vào cuối Huong-dan-su-dung.txt).

Cách dùng: python3 scripts/third-party.py [target]
Đọc danh sách crate thật sự được link từ `cargo tree`, lấy toàn văn giấy phép trong mã nguồn đã tải của từng crate;
các bản giống hệt nhau chỉ in một lần.
"""
import json, pathlib, re, subprocess, sys

TARGET = sys.argv[1] if len(sys.argv) > 1 else "x86_64-pc-windows-gnu"
ROOT = pathlib.Path(__file__).resolve().parent.parent
RULE = "-" * 72


def cargo(*args):
    return subprocess.run(["cargo", *args], cwd=ROOT, check=True, capture_output=True, text=True).stdout


def texts(crate_dir):
    """Các file giấy phép của một crate. Crate cho chọn giữa nhiều giấy phép thì lấy MIT; Slint lấy giấy phép miễn phí bản quyền."""
    files = sorted(p for p in crate_dir.iterdir() if p.is_file() and re.match(r"(?i)(licen[cs]e|copying|notice)", p.name))
    files += sorted(p for p in (crate_dir / "LICENSES").glob("*") if p.is_file())
    chosen = [p for p in files if "royalty-free" in p.name.lower()] or [p for p in files if "mit" in p.name.lower()]
    return chosen or files


linked = set()
for package in ("app", "service"):
    out = cargo("tree", "-p", package, "--target", TARGET, "-e", "normal", "--prefix", "none", "--format", "{p}")
    linked |= {tuple(line.split()[:2]) for line in out.splitlines() if line.strip()}

meta = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", TARGET))
packages = sorted(
    (p for p in meta["packages"] if p["source"] and (p["name"], "v" + p["version"]) in linked),
    key=lambda p: (p["name"], p["version"]),
)

groups, missing = {}, []
for p in packages:
    found = texts(pathlib.Path(p["manifest_path"]).parent)
    label = f'{p["name"]} {p["version"]}'
    if not found:
        missing.append(f'{label}: {p["license"]}, {", ".join(p["authors"]) or "các tác giả / its authors"}, {p["repository"]}')
    for f in found:
        body = f.read_text(encoding="utf-8", errors="replace").strip()
        groups.setdefault(re.sub(r"\s+", " ", body), (body, []))[1].append(label)

PAWN = ROOT / "crates/mw-win/pawnio/LICENSE-LGPL-2.1.txt"
print("""Biểu tượng / icons: Fluent UI System Icons, (c) Microsoft Corporation, giấy phép MIT.
https://github.com/microsoft/fluentui-system-icons

Đọc nhiệt độ CPU / CPU temperature: các module PawnIO IntelMSR và AMDFamily17, dùng nguyên bản không sửa,
giấy phép LGPL-2.1 (toàn văn ở cuối file). Mã nguồn / source: https://github.com/namazso/PawnIO.Modules

SQLite: thuộc phạm vi công cộng / public domain. https://sqlite.org
""")
print(f"{len(packages)} thư viện Rust / Rust crates:\n")
for p in packages:
    print(f'  {p["name"]} {p["version"]}: {p["license"]}')
if missing:
    print("\nCrate không kèm file giấy phép, áp dụng giấy phép chuẩn ghi bên cạnh / no licence file shipped:\n")
    print("\n".join("  " + m for m in missing))
for body, names in groups.values():
    print(f'\n{RULE}\n{", ".join(names)}\n\n{body}')
print(f"\n{RULE}\nPawnIO.Modules\n\n{PAWN.read_text(encoding='utf-8').strip()}")
