# RSearch (`fastfind`)

> **Trình tìm kiếm tệp NTFS siêu tốc & thanh lệnh tối giản cho Windows 11 — viết bằng Rust + Win32 API thuần.**  
> **Ultra-fast Windows 11 NTFS file search & native command launcher — written in pure Rust + Win32 API.**

[![Release v0.1](https://img.shields.io/badge/Release-v0.1-60CDFF?style=flat-square)](https://github.com/mohoiroi/RSearch/releases/tag/v0.1)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D4?style=flat-square)](https://github.com/mohoiroi/RSearch/releases/tag/v0.1)
[![Size](https://img.shields.io/badge/Portable-0.77%20MB-22C55E?style=flat-square)](https://github.com/mohoiroi/RSearch/releases/download/v0.1/RSearch-win64.zip)

[Hình ảnh / Screenshots](#screenshots) · [Tiếng Việt](#tiếng-việt) · [English](#english) · [Tải về / Download v0.1](https://github.com/mohoiroi/RSearch/releases/tag/v0.1)

---

<a id="screenshots"></a>
## Hình ảnh sản phẩm / Screenshots

| Thanh tìm kiếm tối giản (`Alt + Space`) | Tìm kiếm siêu tốc (65.041 kết quả trong 10.8 ms) |
| :---: | :---: |
| ![RSearch Compact Bar](docs/screenshots/hero-compact.png) | ![RSearch Instant Results](docs/screenshots/search-results.png) |

| Cài đặt Chung & Phím tắt | Tùy biến Giao diện, Màu chủ đề & Acrylic |
| :---: | :---: |
| ![RSearch General Settings](docs/screenshots/settings-general.png) | ![RSearch Appearance Settings](docs/screenshots/settings-appearance.png) |

---

<a id="tiếng-việt"></a>
## Tiếng Việt

### 1. Giới thiệu & Tác dụng

**RSearch** là công cụ tìm kiếm tệp và gọi ứng dụng tức thì dành cho Windows 10/11, được thiết kế để thay thế trải nghiệm chậm chạp, nặng nền của Windows Search mặc định.

Thay vì quét từng thư mục trên ổ cứng hay chạy dịch vụ đánh chỉ mục tốn CPU/đĩa như Windows Search, RSearch đọc trực tiếp bảng quản lý tệp **NTFS Master File Table (MFT)** và lắng nghe thay đổi thời gian thực qua **USN Journal**. Kết quả:
- **Gõ đến đâu, hiện kết quả đến đó** (chỉ vài mili-giây trên hàng trăm nghìn đến hàng triệu tệp).
- **Mở nhanh mọi thứ tại một chỗ** chỉ bằng `Alt + Space`: tệp, thư mục, ứng dụng, cài đặt Windows, máy tính, đổi đơn vị, tìm web.
- **Chạy nền êm ái**, gần như không tiêu tốn CPU hay pin khi ẩn xuống khay hệ thống.

---

### 2. Các chức năng tiêu biểu

- **Tìm kiếm thông minh & chuẩn tiếng Việt**
  - Tự động bỏ dấu tiếng Việt (`bao cao` tìm ra `Báo cáo tháng 12.pdf`).
  - Tìm theo **viết tắt / ranh giới từ**: gõ `vsc` → `Visual Studio Code.lnk`, `bct12` → `Báo cáo tháng 12.pdf`.
  - Hỗ trợ cú pháp lọc mạnh kiểu Everything: `ext:pdf`, `size:>10mb`, `dm:today`, `content:<từ khóa>`, `path:`, `sort:dm`, `sort:size`, `sort:name`, wildcard `*`/`?`, Regex (`Ctrl+R`) và phép toán Boolean (`|`, `!`).
  - Tự động hoàn thiện đường dẫn bằng `Tab` / `Shift+Tab`.
- **Launcher & Tiện ích tích hợp**
  - Mở nhanh ứng dụng Start Menu / UWP / Windows Settings song ngữ Việt – Anh.
  - Gõ `/` để gọi lệnh nhanh (`/mới`, `/nặng`, `/a-z`, `/cài đặt`, ...).
  - **Máy tính nhanh** `(1250 + 350) * 1.1`, **đổi đơn vị** (`150mb to gb`, `30 c sang f`), **xem trước màu** `#60CDFF`.
  - **Ghim mục yêu thích** (đổi thứ tự bằng `Alt+↑/↓`), mục **truy cập gần đây** (bật/tắt tùy ý) và **Bookmarks** lưu bộ lọc hay dùng.
- **Khung Xem trước (`Alt+P`) & Chọn nhiều tệp**
  - Xem trước trực tiếp ảnh (PNG/JPG/BMP/GIF/ICO/WebP/HEIC/PDF/Video thumbnail), văn bản/code (tự nhảy tới & tô sáng dòng khớp `content:`) và danh sách mục con của thư mục.
  - Kéo thả vạch ngăn cách để thay đổi độ rộng khung Xem trước; nhấp đúp để đặt lại tỷ lệ tự động.
  - **Chọn nhiều tệp** (`Ctrl+Click`, `Shift+Click`, `Ctrl+Shift+A`) để Copy, Cut, Xóa, Sao chép đường dẫn hoặc **Kéo thả hàng loạt** sang Explorer, Zalo, Discord...
- **Giao diện Windows 11 gốc & Animation mượt VSync**
  - Chế độ **Tối / Sáng / Tự động đồng bộ Windows** (`WM_SETTINGCHANGE`), kính mờ Acrylic, 5 màu chủ đề + chọn màu tùy chỉnh.
  - Bảng Cài đặt áp dụng ngay lập tức (không cần bấm Lưu), cuộn mượt và animation khóa trực tiếp vào VSync phần cứng (`DwmFlush`).
- **Tự động cập nhật gọn nhẹ (WinHTTP)**
  - Tự kiểm tra phiên bản mới từ GitHub Releases (có thể bật/tắt trong **Cài đặt → Thông tin**), tải và tự thay thế tệp `.exe` an toàn chỉ với 1 lần nhấn.

---

### 3. Điểm mạnh siêu nhẹ & Tối ưu tài nguyên

- **Thuần Rust + Win32 API**: Không dùng Electron, không WebView2, không Chromium, không cần cài thêm `.NET` hay runtime ngoài.
- **Dung lượng cực gọn**: Gói portable `RSearch-win64.zip` chỉ **~0.76 MB** (1 file chạy duy nhất `RSearch.exe` ~1.5 MB).
- **Tiết kiệm RAM tối đa**:
  - Toàn bộ tên tệp lưu gọn trong một vùng nhớ liền kề (**String Arena**), không lưu sẵn đường dẫn đầy đủ trong RAM mà chỉ ghép đường dẫn lười (**Lazy Path Resolve**) cho các dòng đang hiển thị.
  - Tự giải phóng backbuffer, cache xem trước và thu gọn Working Set khi ẩn xuống khay hệ thống.
- **~0% CPU khi nhàn rỗi**:
  - Theo dõi thay đổi ổ đĩa theo cơ chế hướng sự kiện (USN Journal), không polling liên tục.
  - Vòng lặp animation khóa VSync chỉ chạy đúng lúc có chuyển động rồi ngủ hoàn toàn trong `GetMessageW`.
- **100% cục bộ (Offline)**: Không gửi dữ liệu tìm kiếm lên mạng, không quảng cáo, không Bing spam.

---

### 4. So sánh RSearch với Windows Search

| Tiêu chí | RSearch (`fastfind`) | Windows Search mặc định |
| --- | --- | --- |
| **Tốc độ tìm kiếm** | **Tức thì (~1–10 ms)** trên hàng trăm nghìn – hàng triệu tệp | Chậm (vài giây đến hàng chục giây), hay quay vòng chờ |
| **Cách đánh chỉ mục** | Đọc trực tiếp **NTFS MFT + USN Journal** (vài giây đầu tiên) | Dịch vụ `SearchIndexer` quét đĩa nền nặng, hay gây 100% Disk |
| **CPU khi chạy nền (Idle)** | **~0% CPU** (ngủ hoàn toàn khi ẩn) | Thường xuyên chạy nền đánh chỉ mục & đồng bộ web |
| **Tiêu thụ RAM** | **Rất nhẹ** (String Arena + Lazy Path + tự xả RAM khi ẩn) | Cao hơn nhiều (nhiều tiến trình nền `SearchHost`, `SearchIndexer`, WebView) |
| **Tìm tiếng Việt & Viết tắt** | Không dấu tự nhiên + viết tắt (`vsc`, `bct12`) | Hạn chế, dễ sót kết quả nếu gõ thiếu dấu hoặc viết tắt |
| **Bộ lọc nâng cao** | `ext:`, `size:`, `dm:`, `content:`, `sort:`, Regex, Boolean | Rời rạc, khó nhớ, phản hồi chậm |
| **Xem trước & Chọn nhiều** | Xem trước ảnh/code/thư mục ngay cạnh + chọn & kéo thả nhiều tệp | Không hỗ trợ chọn nhiều tệp / kéo thả hàng loạt từ thanh tìm kiếm |
| **Quảng cáo / Gợi ý Bing** | **Không có** (100% tập trung vào tệp & lệnh của bạn) | Hay chèn kết quả web Bing, tin tức, gợi ý không liên quan |
| **Độ gọn & Cài đặt** | **0.76 MB Portable**, giải nén chạy ngay (tùy chọn Service nền không UAC) | Gắn cứng vào hệ điều hành |

---

### 5. Phím tắt chính

| Phím tắt | Chức năng |
| --- | --- |
| `Alt + Space` | Bật / ẩn thanh tìm kiếm (tùy chỉnh được trong Cài đặt) |
| `Ctrl + P` | Mở bảng Cài đặt |
| `Alt + P` | Bật / tắt khung Xem trước |
| `Space` / `F3` | Xem nhanh với QuickLook |
| `Tab` / `Shift + Tab` | Tự động hoàn thiện đường dẫn |
| `Alt + ↑ / ↓` | Đổi thứ tự mục ghim / duyệt lịch sử tìm kiếm |
| `Ctrl + Click` / `Shift + Click` | Chọn nhiều tệp để Copy / Cut / Xóa / Kéo thả hàng loạt |
| `Ctrl + Shift + A` | Chọn tất cả tệp kết quả |
| `Ctrl + Q` | Thoát hoàn toàn |

---

<a id="english"></a>
## English

### 1. Overview & Purpose

**RSearch** is a blazing-fast NTFS file search utility and command launcher for Windows 10/11, built to replace the sluggish, resource-heavy default Windows Search.

Instead of crawling folders or running heavy background disk indexers, RSearch reads the **NTFS Master File Table (MFT)** directly and tracks live filesystem changes via the **USN Journal**:
- **Search-as-you-type in milliseconds** across hundreds of thousands to millions of files.
- **Launch everything from one bar** (`Alt + Space`): files, folders, Start/UWP apps, Windows Settings, calculator, unit/color converter, and quick web lookups.
- **Whisper-quiet in the background** with ~0% idle CPU and minimal RAM footprint.

---

### 2. Core Features

- **Smart Search**: Accent-insensitive Vietnamese/Unicode folding, word-boundary acronym matching (`vsc` → `Visual Studio Code.lnk`, `bct12` → `Báo cáo tháng 12.pdf`), Everything-style filters (`ext:`, `size:`, `dm:`, `content:`, `path:`, `sort:dm`, `sort:size`, `sort:name`), wildcards, Regex (`Ctrl+R`), Boolean operators (`|`, `!`), and `Tab` path autocompletion.
- **Built-in Launcher**: Bilingual Windows Settings & Start Menu app search, slash commands (`/mới`, `/nặng`, `/a-z`, `/cài đặt`), instant calculator `(1250 + 350) * 1.1`, unit converter (`150mb to gb`, `30 c to f`), hex color preview `#60CDFF`, pinned favorites (`Alt+↑/↓`), recent items, and saved Bookmarks.
- **Resizable Preview Pane (`Alt+P`) & Multi-Select**: Live image/video/PDF thumbnails, text/code snippets (auto-jump & highlight `content:` matches), folder contents listing, draggable splitter, plus multi-select (`Ctrl+Click`, `Shift+Click`, `Ctrl+Shift+A`) for batch Copy, Cut, Delete, Copy Path, and Shell Drag & Drop.
- **Native Windows 11 UI**: Dark / Light / Auto Windows-synced themes (`WM_SETTINGCHANGE`), Acrylic backdrop, instant live-apply Settings, and hardware VSync-locked (`DwmFlush`) animations.
- **Built-in Auto-Updater**: Lightweight WinHTTP check against GitHub Releases (toggleable in **Settings → About**) with one-click atomic self-update.

---

### 3. Lightweight Architecture & Efficiency

- **Pure Rust + Win32 API**: Zero Electron, zero WebView2/Chromium, zero external runtime dependencies.
- **Tiny Footprint**: Portable package is only **~0.76 MB** (`RSearch.exe` ~1.5 MB).
- **Minimal RAM**: Compact **String Arena** storage + **Lazy Path Resolution** (only resolves full paths for visible rows) + automatic cache & Working Set trimming when hidden to tray.
- **~0% Idle CPU**: Event-driven USN Journal watcher and VSync animation loop that sleeps completely in `GetMessageW` when idle.
- **100% Local & Private**: No telemetry, no ads, no Bing web clutter.

---

### 4. RSearch vs. Windows Search

| Feature | RSearch (`fastfind`) | Default Windows Search |
| --- | --- | --- |
| **Search Speed** | **Instant (~1–10 ms)** across millions of files | Slow (seconds), frequent loading delays |
| **Indexing Engine** | Direct **NTFS MFT + USN Journal** | Heavy `SearchIndexer` background disk crawling |
| **Idle CPU** | **~0% CPU** when hidden | Periodic background indexing & web sync |
| **Memory Usage** | **Ultra-low** (String Arena + Lazy Resolve + idle trim) | High (`SearchHost`, `SearchIndexer`, WebView overhead) |
| **Acronym / Accent Folding** | Built-in (`vsc`, `bct12`, diacritic-insensitive) | Limited |
| **Power Filters** | `ext:`, `size:`, `dm:`, `content:`, `sort:`, Regex, Boolean | Limited & slow |
| **Preview & Multi-Select** | Resizable inline Preview + multi-file Drag & Drop | Not supported in Search flyout |
| **Web Clutter / Ads** | **None** | Mixed with Bing web results & suggestions |
| **Distribution** | **0.76 MB Portable** (+ optional no-UAC background Service) | Tied to OS |

---

### 5. Workspace & Build from Source

- `crates/core`: Standalone NTFS MFT/USN reader, String Arena index, and search engine.
- `crates/cli`: CLI benchmark tool for scan speed, RAM usage, and search testing.
- `crates/win32-gui`: Native Win32 desktop app (`RSearch.exe`) + background NTFS Windows Service.

```powershell
cargo check --workspace
cargo test --workspace
powershell -ExecutionPolicy Bypass -File .\scripts\package.ps1
```

Portable output is generated at `dist\RSearch\RSearch.exe` and `dist\RSearch-win64.zip`.
