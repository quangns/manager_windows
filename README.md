# Manager Windows – Dọn rác, giải phóng ổ C, tăng tốc Windows 10/11

[![Release](https://img.shields.io/github/v/release/quangns/manager_windows?label=phi%C3%AAn%20b%E1%BA%A3n)](https://github.com/quangns/manager_windows/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/quangns/manager_windows/total?label=l%C6%B0%E1%BB%A3t%20t%E1%BA%A3i)](https://github.com/quangns/manager_windows/releases)
![Windows 10/11 x64](https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-0078D6?logo=windows)
![Rust](https://img.shields.io/badge/Rust-Slint-B7410E?logo=rust)

**Manager Windows** là phần mềm miễn phí, chạy nền trên Windows 10/11, gom vào một app những việc thường phải dùng nhiều công cụ riêng:

- **Dọn file rác** định kỳ.
- **Giải phóng ổ C đầy**: chuyển data Zalo, Telegram, Chrome… sang ổ D mà app vẫn chạy bình thường.
- **Phân tích dung lượng ổ đĩa** kiểu TreeSize.
- **Chụp màn hình** kiểu Lightshot.
- **Ngủ đông app** và **ngủ đông tab trình duyệt** (Chrome, Cốc Cốc, Brave) không dùng, **ưu tiên CPU** cho app hay dùng, xử lý **file Excel nặng**.
- **Mini monitor** CPU / GPU / RAM / ổ đĩa luôn hiện trên cùng.
- **Kiểm tra sức khỏe máy**: cấu hình, độ chai pin, tình trạng ổ cứng (SMART), độ phân mảnh, màn hình xanh, đo tốc độ ổ.

Giao diện tiếng Việt và tiếng Anh, chế độ sáng/tối. Dữ liệu chỉ lưu trên máy, không gửi đi đâu.

> *English:* Manager Windows is a free all-in-one Windows 10/11 utility: junk file cleaner, disk space analyzer (TreeSize-style), "C: drive full" fixer that moves app data (Zalo, Telegram, Chrome…) to another drive via NTFS junctions, Lightshot-style screenshot tool with annotations, app hibernation, CPU priority booster, always-on-top window pinning and a transparent CPU/GPU/RAM overlay. [See the English summary](#english-summary).

**[⬇ Tải bản mới nhất](https://github.com/quangns/manager_windows/releases/latest)**

![Manager Windows – màn hình Tổng quan](docs/design/preview/overview-light.png)

## Mục lục

- [Tính năng](#tính-năng)
- [Tải về và cài đặt](#tải-về-và-cài-đặt)
- [Câu hỏi thường gặp](#câu-hỏi-thường-gặp)
- [Nguyên tắc an toàn](#nguyên-tắc-an-toàn)
- [Dành cho nhà phát triển](#dành-cho-nhà-phát-triển)
- [Hạn chế đã biết](#hạn-chế-đã-biết)
- [English summary](#english-summary)

## Tính năng

| Tính năng | Thay thế cho | Bản portable | Bản cài đặt |
|---|---|:-:|:-:|
| [Sức khỏe máy: cấu hình, pin, ổ cứng, hiệu năng](#sức-khỏe-máy-cấu-hình-pin-ổ-cứng-hiệu-năng) | CPU-Z, CrystalDiskInfo, CrystalDiskMark, BatteryInfoView, HWMonitor | ✔ (SMART ổ cứng cần chạy quyền Admin) | ✔ |
| [Dọn file rác định kỳ](#dọn-file-rác-tự-động) | CCleaner, Disk Cleanup | ✔ (phần của user) | ✔ (cả thư mục hệ thống) |
| [Gợi ý file nên xoá, tìm file trùng](#gợi-ý-dọn-file-và-tìm-file-trùng) | Duplicate Cleaner | ✔ | ✔ |
| [Phân tích dung lượng ổ đĩa](#phân-tích-dung-lượng-ổ-đĩa-kiểu-treesize) | TreeSize, WinDirStat | ✔ | ✔ |
| [Chuyển data app khỏi ổ C](#chuyển-data-zalo-telegram-chrome-sang-ổ-khác) | Tạo symlink thủ công | ✔ | ✔ |
| [Chụp màn hình, vẽ chú thích](#chụp-màn-hình-kiểu-lightshot) | Lightshot, Snipping Tool | ✔ | ✔ |
| [Ghim cửa sổ luôn trên cùng](#ghim-cửa-sổ-luôn-trên-cùng-và-mini-monitor) | PowerToys Always on Top | ✔ | ✔ |
| [Mini monitor CPU/GPU/RAM/ổ đĩa](#ghim-cửa-sổ-luôn-trên-cùng-và-mini-monitor) | Rainmeter, MSI Afterburner OSD | ✔ | ✔ |
| [Theo dõi tiến trình, ngủ đông app](#theo-dõi-tiến-trình-và-ngủ-đông-app) | Task Manager, Process Lasso | ✔ | ✔ |
| [Lịch sử tải: app nào làm máy nóng/treo](#lịch-sử-tải-app-nào-làm-máy-nóng-treo) | Reliability Monitor, Process Lasso | ✔ | ✔ |
| [Ngủ đông tab trình duyệt](#ngủ-đông-tab-trình-duyệt-chrome-cốc-cốc-brave) | The Great Suspender, Auto Tab Discard | ✔ (hỏi quyền Admin khi lưu) | ✔ |
| [Thống kê thời gian dùng app](#thống-kê-thời-gian-dùng-app-và-ưu-tiên-cpu) | ManicTime | ✔ (không đếm số lần mở) | ✔ |
| [Ưu tiên CPU, tăng tốc Excel nặng](#thống-kê-thời-gian-dùng-app-và-ưu-tiên-cpu) | Process Lasso | ✔ | ✔ (cả app chạy quyền admin) |

### Sức khỏe máy: cấu hình, pin, ổ cứng, hiệu năng

- **Điểm sức khỏe 0–100** kèm danh sách vấn đề, nặng nhất lên đầu, có nút mở đúng tab để xử lý.
- **Cấu hình máy:** hãng, model, số serial, CPU (nhân/luồng/xung), RAM (dung lượng, loại DDR, bus, số khe), card đồ hoạ (VRAM), màn hình, bo mạch chủ, BIOS, phiên bản Windows.
- **Pin laptop:** độ chai so với lúc mới (dung lượng thiết kế và dung lượng sạc đầy), số chu kỳ sạc, mức pin, thời gian dùng còn lại.
- **Ổ cứng:** loại (NVMe / SATA SSD / HDD), tình trạng Windows báo, nhiệt độ, độ mòn, số giờ đã chạy, lỗi đọc/ghi (SMART).
- **Đo độ phân mảnh** từng ổ, kèm lời khuyên theo loại ổ (HDD phân mảnh trên 10% nên chống phân mảnh, SSD thì không cần) và nút mở Tối ưu hóa ổ đĩa của Windows. Chỉ phân tích, không sắp xếp lại file. Bản cài đặt đo qua dịch vụ nền; bản portable hỏi quyền Admin khi bấm Đo.
- **Độ ổn định 30 ngày:** số lần màn hình xanh, tắt máy đột ngột, lỗi phần cứng (WHEA), lỗi ổ đĩa trong nhật ký Windows.
- **Nhiệt độ CPU / GPU** cập nhật mỗi 2 giây, kèm **danh sách app đang ngốn CPU / GPU** để biết cái gì làm nóng máy. Mini monitor cũng hiện nhiệt độ cạnh % CPU / GPU. Nhiệt độ GPU (NVIDIA, AMD) đọc được ngay; nhiệt độ CPU cần dịch vụ nền (bản cài đặt) hoặc chạy quyền Admin, và cần cài driver [PawnIO](https://github.com/namazso/PawnIO.Setup/releases) (miễn phí, có chữ ký số).
- **Hiệu năng:** CPU và RAM theo thời gian thực, thời gian chạy liên tục, số app khởi động cùng Windows, **đo tốc độ đọc/ghi ổ** (bỏ qua bộ nhớ đệm).
- **Sao chép báo cáo** dạng chữ để gửi thợ hoặc bộ phận IT. Chỉ đọc, không thay đổi gì trên máy.

### Dọn file rác tự động

- Dọn theo lịch:
  - file tạm (`%TEMP%`, `C:\Windows\Temp`);
  - cache Windows Update;
  - cache trình duyệt, Teams, Zalo;
  - dump lỗi, log cũ, Thùng rác.
- Luôn **chạy thử** trước để xem sẽ giải phóng bao nhiêu. Bấm "Xem file" ở từng mục và bỏ tick file muốn giữ.
- Mục nhạy cảm (cache Zalo, Teams, Thùng rác) bắt buộc phải xem trước khi dọn. Lịch dọn tự động luôn bỏ qua các mục này.
- Luật dọn nằm trong file `rules/cleanup-rules.json`, sửa được mà không cần build lại.

### Gợi ý dọn file và tìm file trùng

- Tìm:
  - file lâu không mở;
  - file lớn;
  - bộ cài cũ trong Downloads;
  - **file trùng nội dung** (so mã băm).
- Quét các thư mục cá nhân và **cả các ổ khác** (D:, E:…). Bỏ tick ổ nào không muốn quét; bấm "Dừng" để ngừng giữa chừng.
- Khi quét cả ổ, app bỏ qua thư mục Windows, thư mục game, phần mềm và data app đã chuyển sang ổ đó.
- App chỉ gợi ý, không bao giờ tự xoá. File bạn chọn xoá được chuyển vào Thùng rác.

### Phân tích dung lượng ổ đĩa (kiểu TreeSize)

- **Quét:** cả ổ (C:, D:…) hoặc một thư mục.
- **Cây thư mục:** xếp từ lớn đến bé, mỗi dòng có:
  - % so với thư mục cha;
  - số file, số thư mục con;
  - ngày sửa gần nhất.
- **Danh sách 500 file lớn nhất** trên toàn vùng quét.
- **Chuột phải:** mở trong Explorer, quét riêng thư mục, chuyển vào Thùng rác.
- **An toàn:** không đi vào junction/symlink nên không đếm trùng. Chặn xoá thư mục Windows, Program Files, thư mục người dùng.

### Chuyển data Zalo, Telegram, Chrome sang ổ khác

Cách xử lý **ổ C đầy do Zalo** và các app chỉ cho lưu vào ổ C:

- App chuyển thư mục data (Zalo, Telegram, Chrome/Edge, backup iPhone…) sang ổ D:.
- Ở đường dẫn cũ trên ổ C, app tạo một **junction (soft link)**. App kia vẫn thấy data "nằm ở ổ C" nên chạy bình thường, nhưng dung lượng thật nằm ở ổ D:.

Quy trình chuyển:

1. Kiểm tra trước khi chuyển: ổ đích phải là NTFS gắn trong, còn đủ chỗ.
2. Chép bằng robocopy, rồi so khớp số file và tổng dung lượng.
3. Giữ bản gốc để **Hoàn tác** khi cần. Bị ngắt giữa chừng (mất điện…) vẫn làm tiếp hoặc hoàn tác được.

Thêm app khác bằng cách khai báo trong `rules/app-profiles.json` ([hướng dẫn](#thêm-app-vào-danh-sách-chuyển-data)).

### Chụp màn hình kiểu Lightshot

Nhấn **`Ctrl+Alt+A`**: màn hình được đóng băng **đúng kích thước thật**, không thu nhỏ.

- **Chọn vùng:**
  - kéo chuột để khoanh vùng tự do, hoặc bấm vào một cửa sổ để chọn cả cửa sổ đó;
  - kéo 8 cạnh/góc để chỉnh kích thước, kéo bên trong để di chuyển vùng;
  - phím mũi tên dời vùng chọn 1 pixel.
- **Vẽ ngay trên màn hình:**
  - khung, elip, mũi tên, bút vẽ tự do;
  - tô sáng, **che kín** (bôi đen thông tin nhạy cảm), **đánh số thứ tự**;
  - 8 màu, 3 độ dày nét. Phím `1`–`7` đổi công cụ, giữ `Shift` để vẽ hình vuông/tròn hoặc mũi tên thẳng 45°.
- **Xuất ảnh:**
  - `Ctrl+C` / `Enter` sao chép;
  - `Ctrl+S` lưu PNG, `Ctrl+Shift+S` lưu thành file khác;
  - `Ctrl+Z` hoàn tác, `Esc` huỷ.
- **Phím tắt khác:** `Ctrl+Alt+W` chụp cửa sổ đang dùng, `Ctrl+Alt+F` chụp toàn màn hình. Mọi phím tắt đổi được trong tab **Công cụ**.

### Ghim cửa sổ luôn trên cùng và mini monitor

- **Ghim cửa sổ app khác luôn trên cùng (always on top):**
  - nhấn `Ctrl+Alt+T` khi đang ở cửa sổ cần ghim;
  - kéo tâm ngắm thả lên cửa sổ;
  - hoặc chọn trong danh sách cửa sổ đang mở.
- **Mini monitor** (`Ctrl+Alt+M`):
  - hiện CPU, GPU, RAM, ổ đĩa, luôn nằm trên cùng;
  - nền trong suốt hoặc khối màu tuỳ chọn (chỉnh độ đậm); chữ sáng/tối tự chọn theo nền và chế độ sáng/tối, hoặc tự đặt;
  - chọn chỉ số muốn hiện, xếp ngang hoặc dọc, 3 cỡ chữ;
  - khoá vị trí và cho chuột bấm xuyên qua.

### Theo dõi tiến trình và ngủ đông app

- **Theo dõi:** xem app nào chiếm CPU, RAM, ổ đĩa. Các tiến trình được gộp theo app và chia nhóm Ứng dụng / Chạy ngầm / Hệ thống.
- **Chẩn đoán máy lag:** khi CPU, RAM hoặc ổ đĩa quá tải, app chỉ ra app gây ra.
- **Ngủ đông app không dùng:**
  - App không dùng một thời gian thì bị tạm dừng để trả lại RAM/CPU. Bấm vào app là chạy tiếp đúng trạng thái cũ.
  - Không áp dụng cho app chat, mail, VPN, bộ gõ, app đang phát nhạc.
  - Có danh sách "không bao giờ cho ngủ": kéo tâm ngắm thả lên cửa sổ app (cửa sổ được tô khung để chọn đúng app, kể cả app Store/UWP và app đang treo).
- **Dọn dẹp:** end task, giải phóng RAM, tìm tiến trình sót/treo, và **app đã đóng cửa sổ nhưng vẫn chạy ngầm** (vd. Chrome còn hàng chục tiến trình con giữ RAM) — báo ngay ở tab Tiến trình, bấm một nút để dừng. Có thể tick **tự dừng** app chạy ngầm lâu không hoạt động và app đã đóng mà vẫn chạy (trừ danh sách "không bao giờ cho ngủ").

### Lịch sử tải: app nào làm máy nóng, treo

- **Ghi mỗi 10 giây** CPU, GPU, RAM, ổ đĩa, nhiệt độ và các app dùng nhiều CPU / RAM / thread nhất. Ghi xuống đĩa ngay nên máy treo phải tắt nguồn vẫn còn số liệu. Giữ 7 ngày, chỉ lưu trên máy.
- **Danh sách sự cố** kèm app dùng nhiều nhất ngay trước đó:
  - CPU ≥ 90%, RAM ≥ 92%, CPU ≥ 90 °C hoặc GPU ≥ 87 °C liên tục 30 giây;
  - một tiến trình mở từ 3.000 thread;
  - máy bị đơ rồi tự hồi, máy tắt đột ngột (treo, màn hình xanh, mất điện).
- **Biểu đồ:** bấm vào một thời điểm để xem app nào đang chạy nặng lúc đó. Có nút sao chép báo cáo.
- **Tự ngăn quá tải:** khi CPU quá tải hoặc máy quá nóng, app báo ở khay và tạm hạ ưu tiên app chạy nền gây ra, hết quá tải thì trả lại. Không bao giờ tự tắt app; không đụng cửa sổ đang dùng, app đang phát âm thanh, app ghim ưu tiên và danh sách "không bao giờ cho ngủ". RAM gần đầy hoặc app rò rỉ thread thì chỉ báo để bạn tự đóng app.
- Ngưỡng chỉnh ở mục `LoadHistory` trong `config.json`. Nhiệt độ CPU cần dịch vụ nền hoặc quyền Admin và driver PawnIO, như ở tab Sức khỏe máy.

### Ngủ đông tab trình duyệt (Chrome, Cốc Cốc, Brave)

Trình duyệt mở nhiều tab là thủ phạm ngốn RAM hàng đầu. Manager Windows bật **Memory Saver** có sẵn của trình duyệt bằng chính sách Windows:

- Tab nền lâu không dùng được trình duyệt **giải phóng bộ nhớ**; bấm vào tab là **tự tải lại**.
- Chọn mức tiết kiệm **Vừa / Cân bằng / Tối đa** (mức càng cao, tab càng sớm được cho ngủ).
- **Danh sách trang không bao giờ cho ngủ**: mặc định có Zalo web, Google Meet, Teams, Telegram web.
- Thẻ hiện trạng thái từng trình duyệt và RAM đang dùng.
- **An toàn:** chỉ ghi 3 mục chính sách cố định; không đè chính sách quản trị viên đã đặt. Tắt tính năng hoặc gỡ cài đặt sẽ xoá đúng những gì app đã đặt.

Bản cài đặt nhờ dịch vụ nền ghi chính sách; bản portable hỏi quyền Administrator (UAC) một lần mỗi khi bấm Lưu. Trình duyệt sẽ hiện dòng "Do tổ chức của bạn quản lý": đây là bình thường khi có chính sách.

### Thống kê thời gian dùng app và ưu tiên CPU

- **Thống kê:** thời gian dùng thật của từng app (không tính lúc máy rảnh), số lần mở, biểu đồ theo giờ.
- **Ưu tiên CPU:**
  - App dùng nhiều nhất hoặc app bạn ghim được ưu tiên CPU.
  - App nền (OneDrive, updater…) bị hạ ưu tiên và chạy chế độ tiết kiệm điện EcoQoS.
- **Excel nặng, chậm:**
  - App tự ưu tiên tài nguyên cho Excel.
  - App đọc file `.xlsx` để chỉ ra nguyên nhân: vùng dữ liệu "ma", quá nhiều style, hàm INDIRECT/OFFSET, liên kết ngoài, ảnh lớn, Office 32-bit… Mỗi nguyên nhân có hướng dẫn xử lý.

## Tải về và cài đặt

Tải ở mục **[Releases](https://github.com/quangns/manager_windows/releases/latest)**. Mỗi bản khoảng 9 MB, không cần cài thêm gì.

| Bản | File | Dùng khi |
|---|---|---|
| **Portable** | `ManagerWindows-<version>-win-x64-portable.zip` | Không muốn cài vào máy, không có quyền admin. Chỉ 1 file exe, chép vào đâu cũng chạy. |
| **Cài đặt** | `ManagerWindows-<version>-win-x64.zip` | Muốn đủ tính năng: dịch vụ nền dọn thư mục hệ thống, đếm số lần mở app, ưu tiên cả app chạy quyền admin. |

Kiểm tra file tải về bằng `SHA256SUMS.txt` đi kèm.

### Bản portable

1. Chép `ManagerWindows.App.exe` vào một thư mục riêng, ví dụ `D:\Tools\ManagerWindows\`.
2. Chạy file exe. Biểu tượng app nằm ở khay hệ thống.
3. Dữ liệu nằm trong thư mục `data` cạnh file exe. App mặc định không tự chạy cùng Windows; bật trong Cài đặt nếu cần.

Bản portable không dọn được `C:\Windows\Temp`, cache Windows Update và không đếm được số lần mở app, vì các việc này cần dịch vụ nền. Nếu đã chuyển data app sang ổ khác, hãy bấm **Hoàn tác** trước khi xoá thư mục portable.

### Bản cài đặt

```
ManagerWindows\
  ManagerWindows.App.exe     chạy app
  install.cmd                cài đặt / cập nhật (hỏi quyền admin)
  uninstall.cmd              gỡ cài đặt
  Huong-dan-su-dung.txt      hướng dẫn
  lib\                       dịch vụ nền, luật dọn rác, script cài/gỡ
```

1. **Cài đặt / cập nhật:** giải nén cả thư mục rồi chạy `install.cmd`.
   - App được cài vào `C:\Program Files\ManagerWindows` và đăng ký dịch vụ nền `ManagerWindowsService`.
   - Shortcut được tạo trong Start Menu.
2. **Gỡ cài đặt:** chạy `uninstall.cmd`. Mặc định data đã chuyển sang ổ khác được đưa về lại ổ C trước khi gỡ.
   - `uninstall.cmd -KeepRelocations`: giữ nguyên các thư mục đã chuyển.
   - `uninstall.cmd -RemoveData`: xoá luôn thống kê và cấu hình.

**Dung lượng và RAM:**
- App viết bằng Rust, không cần cài thêm nền tảng nào. File chương trình khoảng 20 MB, trình cài đặt nén thêm bằng NTFS (`compact /exe:lzx`).
- Phần chạy ngầm ở khay và cửa sổ là hai tiến trình riêng: đóng cửa sổ thì tiến trình giao diện thoát hẳn và trả lại toàn bộ RAM của nó.
- Lịch sử tải được nén và giữ 7 ngày (ước tính dưới 10 MB), log giữ 14 ngày.

**Nơi lưu dữ liệu:**
- `%LOCALAPPDATA%\ManagerWindows\`: cấu hình, thống kê, log. Đổi được trong **Cài đặt > Dữ liệu**.
- `%ProgramData%\ManagerWindows\`: dữ liệu của dịch vụ nền.

## Câu hỏi thường gặp

**Ổ C bị đầy, dọn thế nào nhanh nhất?**
Làm lần lượt:
1. Chạy **Dọn rác** (bấm chạy thử trước để xem giải phóng được bao nhiêu).
2. Mở tab **Dung lượng ổ đĩa**, quét ổ C để tìm thư mục chiếm chỗ nhiều nhất.
3. Nếu thủ phạm là data Zalo/Telegram/Chrome, dùng **Chuyển data app** để đưa sang ổ D.

**Chuyển data Zalo sang ổ D có mất tin nhắn không?**
Không. Data được chép đầy đủ và so khớp trước khi đổi. Zalo vẫn đọc ở đường dẫn cũ nhờ junction. Bản gốc được giữ lại để hoàn tác.

**Chụp màn hình có giống Lightshot không?**
Có: màn hình đóng băng, kéo thả vùng chọn tự do, thanh công cụ bám theo vùng chọn, vẽ ngay trên màn hình rồi `Ctrl+C` hoặc `Ctrl+S`. Ngoài ra có thêm che kín thông tin và đánh số thứ tự.

**Ngủ đông tab trình duyệt có làm mất nội dung đang gõ không?**
Trình duyệt không cho ngủ tab đang phát nhạc/video, đang dùng micro/camera hay đang có form chưa gửi. Tab đã ngủ thì bấm vào sẽ tải lại trang. Trang chat, họp trực tuyến nên để trong danh sách "không bao giờ cho ngủ".

**App có gửi dữ liệu ra ngoài không?**
Không. Mọi thống kê và cấu hình chỉ lưu trên máy của bạn.

**Ngủ đông app khác gì tắt app?**
App bị tạm dừng chứ không bị tắt, nên không mất dữ liệu đang làm. Bấm vào app trên taskbar là chạy tiếp. Nếu có app bị đứng, chuột phải biểu tượng ở khay hệ thống và chọn **"Đánh thức tất cả"**.

## Nguyên tắc an toàn

- **Dọn rác:**
  - Luôn có bước chạy thử.
  - Không đi theo junction/symlink.
  - Chặn luật trỏ vào gốc ổ, thư mục Windows, hồ sơ người dùng.
  - Ngay trước khi xoá, kiểm tra lại tuổi từng file; bỏ qua file đang mở.
- **Chuyển data:**
  - Đóng app trước khi chuyển; so khớp số file và dung lượng sau khi chép.
  - Lưu từng bước để làm tiếp hoặc hoàn tác.
  - Mỗi giờ kiểm tra junction còn trỏ đúng không.
  - Thư mục đích chỉ chủ tài khoản, SYSTEM và Administrators truy cập được.
- **Ưu tiên tài nguyên:**
  - Không bao giờ dùng mức Realtime.
  - Không đụng tiến trình hệ thống và phần mềm diệt virus.
  - Trả mức ưu tiên cũ khi tắt tính năng hoặc thoát app.
- **Dịch vụ nền:**
  - Named pipe chỉ cho người dùng đang đăng nhập, SYSTEM và Administrators kết nối.
  - Chỉ nhận một số lệnh cố định, không có lệnh nào nhận đường dẫn để xoá.

## Dành cho nhà phát triển

### Kiến trúc

```
ManagerWindows.App.exe (Rust, quyền người dùng)
 ├─ phần chạy ngầm ở khay: Win32 thuần, không nạp giao diện
 │   ├─ dọn rác phần của user, theo dõi cửa sổ đang dùng, lịch sử tải, ngủ đông, ưu tiên process
 │   └─ phím tắt, chụp màn hình, mini monitor, thông báo
 ├─ cửa sổ (cùng exe, chạy với --ui): giao diện Slint, chỉ sống khi cửa sổ đang mở
 └─ named pipe ──► ManagerWindows.Service.exe (Windows Service, quyền SYSTEM)
                    ├─ dọn rác hệ thống theo lịch (Windows\Temp, SoftwareDistribution, WER…)
                    ├─ đếm số lần mở app (WMI Win32_ProcessStartTrace)
                    ├─ đọc SMART, đo phân mảnh ổ cứng, nhiệt độ CPU
                    └─ đặt ưu tiên cho process chạy quyền admin
```

| Thư mục | Nội dung |
|---|---|
| `crates/mw-core` | Logic thuần, test được trên Linux: luật dọn, quét gợi ý, file trùng, chuyển data, thống kê (SQLite), ưu tiên, phân tích xlsx, cấu hình, bản dịch |
| `crates/mw-win` | Gọi Windows API: junction, Thùng rác, process, EcoQoS, cảm biến, WMI, named pipe, chụp màn hình, chính sách trình duyệt |
| `crates/service` | Dịch vụ nền |
| `crates/app` | `src/agent`: phần chạy ngầm; `src/ui` và `ui/*.slint`: cửa sổ |
| `lang/` | Chuỗi tiếng Việt và tiếng Anh |
| `rules/` | Luật dọn rác và hồ sơ thư mục data từng app (sửa được, không cần build lại) |

### Build và test

Build trên Linux cho Windows. Cần [Rust](https://rustup.rs) và MinGW-w64 (`apt install gcc-mingw-w64-x86-64`).

```bash
cargo test -p mw-core          # logic, chạy trên Linux
./scripts/build-release.sh     # → dist/: bản cài đặt, bản portable, SHA256SUMS.txt
```

- **Trên Windows:** `cargo test -p mw-win` thử junction, Thùng rác, ngủ đông, ưu tiên… trên máy thật; `cargo run -p app` để chạy app.
- **CI:** mỗi pull request được đóng gói, rồi cài và chạy thử trên máy Windows của GitHub (`scripts/windows-smoke.ps1`). Ảnh chụp từng tab nằm trong mục Artifacts của lần chạy.
- **Phát hành:** tăng `version` trong `Cargo.toml`, merge vào `main`, rồi chạy Actions > "Phát hành".
- **Giao diện:** theo hệ thống thiết kế trong [`docs/design/DESIGN.md`](docs/design/DESIGN.md), viết bằng [Slint](https://slint.dev). Font nhúng Be Vietnam Pro và JetBrains Mono (giấy phép OFL).

### Thêm app vào danh sách chuyển data

Thêm một mục vào `rules/app-profiles.json`:

```json
{
  "id": "myapp",
  "name": "My App",
  "processNames": [ "MyApp" ],
  "folders": [ "%APPDATA%\\MyApp" ],
  "notes": { "vi": "Ghi chú", "en": "Note" }
}
```

App không chạy được qua junction (Outlook, OneDrive, WSL…) thì đặt `"method": "Manual"` và ghi cách chuyển vào `notes`.

## Hạn chế đã biết

- **Thời gian dùng app:** tính theo cửa sổ đang dùng có thao tác phím/chuột. Xem video lâu không chạm chuột sẽ bị coi là máy rảnh sau 2 phút; chỉnh bằng `Usage.IdleSeconds` trong `config.json`.
- **Excel:**
  - File Excel mở từ SharePoint/OneDrive dạng URL không phân tích được.
  - File `.xls`/`.xlsb` chỉ có gợi ý chung.
- **Chuyển data:** junction chỉ hoạt động trên ổ NTFS gắn trong máy.
- **Nhiệt độ CPU:** đọc được trên Intel Core và AMD Ryzen. CPU khác dùng số ước lượng của Windows (ACPI) nếu có.
- **Chụp màn hình:** dựa vào API Windows. Hãy báo lỗi ở mục [Issues](https://github.com/quangns/manager_windows/issues) nếu gặp vấn đề trên máy của bạn.

## English summary

**Manager Windows** is a free, all-in-one system utility for **Windows 10 and Windows 11 (x64)**, with a Vietnamese/English UI:

- **PC health check:** 0–100 health score; full specs (CPU, RAM type/speed/slots, GPU with VRAM, motherboard, BIOS, serial); laptop battery wear and charge cycles; drive health, temperature, wear and power-on hours (SMART); per-drive fragmentation check; blue screens, unexpected shutdowns and hardware errors in the last 30 days; CPU/GPU temperatures with the apps using the most CPU/GPU (CPU temperature needs the PawnIO driver); live CPU/RAM, startup apps and a cache-bypassing drive speed test. One click copies a text report.
- **Junk file cleaner:** temp files, Windows Update cache, browser/Teams/Zalo cache, crash dumps. Scheduled cleaning, always with a dry run first.
- **Free up C: drive:**
  - **Disk space analyzer** like TreeSize/WinDirStat.
  - Large/old/duplicate file finder.
  - **Move app data to another drive** (Zalo, Telegram, Chrome, iPhone backups) using NTFS junctions, with one-click undo.
- **Screenshot tool like Lightshot:**
  - frozen full-size screen, free drag selection with resize handles;
  - draw on the screen: box, ellipse, arrow, pen, highlight, redact, step numbers;
  - copy or save to PNG.
- **Always on top:** pin any window.
- **Overlay:** transparent always-on-top CPU/GPU/RAM/disk monitor.
- **Performance:**
  - app hibernation (suspend unused apps, resume on click);
  - browser tab hibernation for Chrome, Cốc Cốc and Brave (turns on the built-in Memory Saver via Windows policies);
  - CPU priority boost for your most-used apps;
  - load history: which apps used the most CPU/RAM/threads before the PC overheated, froze or crashed, with automatic throttling of runaway background apps;
  - EcoQoS for background apps;
  - heavy Excel workbook analyzer.

Download the portable or installer build from **[Releases](https://github.com/quangns/manager_windows/releases/latest)**. All data stays on your PC.

---

**Từ khoá:** dọn rác máy tính, phần mềm dọn rác Windows 11, giải phóng ổ C, ổ C bị đầy, chuyển dữ liệu Zalo sang ổ D, phân tích dung lượng ổ cứng, chụp màn hình Windows, phần mềm chụp màn hình giống Lightshot, ngủ đông tab Chrome, giảm RAM trình duyệt, ghim cửa sổ luôn trên cùng, theo dõi CPU GPU RAM, tăng tốc Excel, tăng tốc máy tính.
