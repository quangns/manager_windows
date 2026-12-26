#!/usr/bin/env bash
# Đóng gói bản phát hành cho Windows x64 (chạy trên Linux).
# Cần: Rust (rustup) và MinGW-w64: apt install gcc-mingw-w64-x86-64
# Kết quả:
#   dist/ManagerWindows-<version>-win-x64.zip           bản cài đặt: bên ngoài chỉ có ManagerWindows.App.exe, install.cmd,
#                                                       uninstall.cmd, Huong-dan-su-dung.txt; dịch vụ nền, luật, script trong lib\
#   dist/ManagerWindows-<version>-win-x64-portable.zip  bản portable: CHỈ 1 file exe + file hướng dẫn
#   dist/SHA256SUMS.txt
# Bản portable là cùng mã nguồn App, build thêm cờ `portable` (dữ liệu nằm cạnh exe).
set -euo pipefail
cd "$(dirname "$0")/.."

TARGET=x86_64-pc-windows-gnu
OUT="${CARGO_TARGET_DIR:-target}/$TARGET/release"
VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
rustup target add "$TARGET" >/dev/null 2>&1 || true
rm -rf dist && mkdir -p dist

cargo test --locked -p mw-core

# Hướng dẫn = nội dung + toàn văn giấy phép font và thư viện; UTF-8 có BOM + CRLF để Notepad nào cũng đọc đúng tiếng Việt.
python3 scripts/third-party.py "$TARGET" > dist/third-party.txt
write_guide() {
  python3 - "$1" "$2" dist/third-party.txt crates/app/assets/fonts/OFL-BeVietnamPro.txt crates/app/assets/fonts/OFL-JetBrainsMono.txt <<'PY'
import sys
out, guide, third_party, *fonts = sys.argv[1:]
read = lambda p: open(p, encoding="utf-8").read().strip()
rule = "\n\n" + "-" * 72 + "\n"
text = read(guide)
text += ("\n\n\nGIẤY PHÉP / LICENSES\n====================\n"
         "Manager Windows phát hành theo giấy phép MIT, dùng các thành phần sau của bên thứ ba.\n"
         "Manager Windows is released under the MIT license and uses the third-party components below.\n\n"
         "Giao diện / user interface: Made with Slint, https://slint.dev\n"
         "Font: Be Vietnam Pro và JetBrains Mono, SIL Open Font License 1.1 (toàn văn bên dưới / full text below).\n")
text += read(third_party) + "".join(rule + read(f) for f in fonts) + "\n"
open(out, "w", encoding="utf-8-sig", newline="\r\n").write(text)
PY
}

# ---------- Bản cài đặt ----------
cargo build --locked --release --target "$TARGET" -p app -p service
INST=dist/ManagerWindows
mkdir -p "$INST/lib/rules"
cp "$OUT/mw-app.exe" "$INST/ManagerWindows.App.exe"
cp "$OUT/mw-service.exe" "$INST/lib/ManagerWindows.Service.exe"
cp rules/*.json "$INST/lib/rules/"
cp scripts/install.ps1 scripts/uninstall.ps1 "$INST/lib/"
cp scripts/install.cmd scripts/uninstall.cmd "$INST/"
write_guide "$INST/Huong-dan-su-dung.txt" scripts/Huong-dan-cai-dat.txt

# ---------- Bản portable ----------
cargo build --locked --release --target "$TARGET" -p app --features portable
PORT=dist/portable/ManagerWindows-Portable
mkdir -p "$PORT"
cp "$OUT/mw-app.exe" "$PORT/ManagerWindows.App.exe"
write_guide "$PORT/Huong-dan-su-dung.txt" scripts/Huong-dan-su-dung.txt

# Hai bản khác nhau đúng ở cờ portable: trùng nhau nghĩa là build nhầm.
if cmp -s "$INST/ManagerWindows.App.exe" "$PORT/ManagerWindows.App.exe"; then
  echo "LỖI: exe bản cài đặt và bản portable giống hệt nhau" >&2
  exit 1
fi

# File exe chỉ được dùng thư viện có sẵn của Windows (không kéo theo dll của MinGW).
for exe in "$INST/ManagerWindows.App.exe" "$INST/lib/ManagerWindows.Service.exe" "$PORT/ManagerWindows.App.exe"; do
  if x86_64-w64-mingw32-objdump -p "$exe" | grep -iE 'DLL Name: (libgcc|libstdc|libwinpthread)'; then
    echo "LỖI: $exe cần dll của MinGW" >&2
    exit 1
  fi
done

zipdir() { python3 -c "import shutil,sys; shutil.make_archive(sys.argv[1], 'zip', sys.argv[2], sys.argv[3])" "$1" "$2" "$3"; }
zipdir "dist/ManagerWindows-$VERSION-win-x64" dist ManagerWindows
zipdir "dist/ManagerWindows-$VERSION-win-x64-portable" dist/portable ManagerWindows-Portable
rm dist/third-party.txt
ls -lh dist/*.zip "$INST" "$INST/lib"
(cd dist && sha256sum ./*.zip > SHA256SUMS.txt && cat SHA256SUMS.txt)
