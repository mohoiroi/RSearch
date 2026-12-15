# <img src="docs/logo.png" alt="RSearch" width="34" align="absmiddle" /> RSearch

> **Trình tìm kiếm tệp NTFS siêu tốc & thanh lệnh tối giản cho Windows 11 — viết bằng Rust + Win32 API thuần.**  
> **Ultra-fast Windows 11 NTFS file search & native command launcher — written in pure Rust + Win32 API.**

[![Release v0.2.3](https://img.shields.io/badge/Release-v0.2.3-60CDFF?style=flat-square)](https://github.com/mohoiroi/RSearch/releases/tag/v0.2.3)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D4?style=flat-square)](https://github.com/mohoiroi/RSearch/releases/tag/v0.2.3)
[![Size](https://img.shields.io/badge/Portable-0.79%20MB-22C55E?style=flat-square)](https://github.com/mohoiroi/RSearch/releases/download/v0.2.3/RSearch-win64.zip)

[Tiếng Việt](#tiếng-việt) · [English](#english)  
[Tải về / Download](https://github.com/mohoiroi/RSearch/releases/tag/v0.2.3)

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
  - Xem trước trực tiếp ảnh (PNG/JPG/BMP/GIF/ICO/WebP/HEIC/PDF/Video thumbnail), văn bản/code (tô màu cú pháp cơ bản, tự nhảy tới & tô sáng dòng khớp `content:`), mục lục kho nén `.zip`/`.jar` và danh sách mục con của thư mục.
  - Sao chép ảnh đang xem trước thẳng vào Clipboard bằng `Ctrl+Shift+I`; kéo thả vạch ngăn cách để đổi độ rộng khung Xem trước.
  - **Chọn nhiều tệp** (`Ctrl+Click`, `Shift+Click`, `Ctrl+Shift+A`) để Copy, Cut, Xóa, Sao chép đường dẫn hoặc **Kéo thả hàng loạt** sang Explorer, Zalo, Discord...
- **Giao diện Windows 11 gốc & Animation mượt VSync**
  - Chế độ **Tối / Sáng / Tự động đồng bộ Windows** (`WM_SETTINGCHANGE`), kính mờ Acrylic, 5 màu chủ đề + chọn màu tùy chỉnh.
  - Bảng Cài đặt áp dụng ngay lập tức (ghi nguyên tử kèm tự khôi phục `.bak`, hỗ trợ **Chế độ Portable** khi đặt `portable.txt` cạnh `RSearch.exe`), cuộn mượt và animation khóa VSync (`DwmFlush`).
- **Tự động cập nhật gọn nhẹ (WinHTTP + SHA-256)**
  - Tự kiểm tra phiên bản mới từ GitHub Releases (có thể bật/tắt trong **Cài đặt → Thông tin**), xác thực toàn vẹn SHA-256, thay thế tệp `.exe` an toàn và tự khởi chạy lại bản mới chỉ với 1 lần nhấn.

---

### 3. Điểm mạnh siêu nhẹ & Tối ưu tài nguyên

- **Thuần Rust + Win32 API**: Không dùng Electron, không WebView2, không Chromium, không cần cài thêm `.NET` hay runtime ngoài.
- **Dung lượng cực gọn**: Gói portable `RSearch-win64.zip` chỉ **0.77 MB** (1 file chạy duy nhất `RSearch.exe` **1.57 MB**).
- **Tiết kiệm RAM tối đa**:
  - Toàn bộ tên tệp lưu gọn trong một vùng nhớ liền kề (**String Arena**), không lưu sẵn đường dẫn đầy đủ trong RAM mà chỉ ghép đường dẫn lười (**Lazy Path Resolve**) cho các dòng đang hiển thị.
  - Tự giải phóng backbuffer, cache xem trước và thu gọn Working Set khi ẩn xuống khay hệ thống.
- **~0% CPU khi nhàn rỗi**:
  - Theo dõi thay đổi ổ đĩa theo cơ chế hướng sự kiện (USN Journal), không polling liên tục.
  - Vòng lặp animation khóa VSync chỉ chạy đúng lúc có chuyển động rồi ngủ hoàn toàn trong `GetMessageW`.
- **100% cục bộ (Offline)**: Không gửi dữ liệu tìm kiếm lên mạng, không quảng cáo, không Bing spam.

---

### 4. So sánh RSearch với Windows Search

> *Đo thực tế trên cùng một máy Windows 11 với ~920.000 tệp NTFS (ổ `C:` & `D:`).*

| Tiêu chí | RSearch | Windows Search mặc định |
| --- | --- | --- |
| **RAM khi chạy nền (Working Set)** | **~1.2 – 2.5 MB** (`0.7 MB` GUI + `0.5 MB` Service) | **~198 MB** (`125 MB` `SearchHost` + `42 MB` `SearchIndexer` + `31 MB` `SearchProtocolHost`) |
| **Tốc độ tìm kiếm (~920k tệp)** | **1 – 11 ms** (`65.041` kết quả `.png` trong `10.8 ms`, thu hẹp `< 0.5 ms`) | **1.000 – 15.000+ ms** (1–15+ giây khi quét toàn ổ, dễ bỏ sót thư mục chưa index) |
| **Thời gian lập chỉ mục toàn ổ** | **~1 – 3 giây** (đọc trực tiếp NTFS MFT; `< 0.2 giây` khi tải từ cache) | **Vài phút – hàng giờ** (`SearchIndexer` quét đệ quy, mặc định chỉ index một số thư mục) |
| **CPU khi chạy nền (Idle)** | **0.0% CPU** (0 timer định kỳ khi ẩn, ngủ hoàn toàn trong `GetMessageW`) | **0.5 – 15% CPU** từng đợt khi lập chỉ mục nền & đồng bộ nội dung web |
| **Dung lượng cài đặt & CSDL** | **0.77 MB** portable zip (`1.57 MB` `.exe`), không cần runtime | CSDL `Windows.edb` thường phình **500 MB – 5+ GB** + phụ thuộc WebView2 (~200+ MB) |
| **Phạm vi quét mặc định** | **100% toàn bộ ổ NTFS** (mọi thư mục, cập nhật thời gian thực qua USN Journal) | Giới hạn thư mục người dùng; cần thêm thủ công để quét ổ phụ |
| **Tìm tiếng Việt & Viết tắt** | Không dấu tự nhiên + viết tắt (`vsc`, `bct12`) | Dễ sót kết quả khi gõ thiếu dấu hoặc viết tắt |
| **Bộ lọc, Xem trước & Chọn nhiều** | `ext:`, `size:`, `dm:`, `content:`, `sort:`, Regex, Boolean + Preview kéo dãn + chọn & kéo thả nhiều tệp | Không hỗ trợ chọn nhiều tệp / kéo thả hàng loạt từ thanh tìm kiếm |
| **Lưu lượng mạng / Quảng cáo** | **0 byte** khi tìm kiếm (100% cục bộ, không Bing/quảng cáo) | Gửi truy vấn lên Bing & chèn gợi ý web mặc định |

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
- **Tiny Footprint**: Portable package is only **0.77 MB** (`RSearch.exe` **1.57 MB**).
- **Minimal RAM**: Compact **String Arena** storage + **Lazy Path Resolution** (only resolves full paths for visible rows) + automatic cache & Working Set trimming when hidden to tray.
- **~0% Idle CPU**: Event-driven USN Journal watcher and VSync animation loop that sleeps completely in `GetMessageW` when idle.
- **100% Local & Private**: No telemetry, no ads, no Bing web clutter.

---

### 4. RSearch vs. Windows Search

> *Measured on the same Windows 11 PC indexing ~920,000 NTFS files (`C:` & `D:`).*

| Metric | RSearch | Default Windows Search |
| --- | --- | --- |
| **Idle RAM (Working Set)** | **~1.2 – 2.5 MB** (`0.7 MB` GUI + `0.5 MB` Service) | **~198 MB** (`125 MB` `SearchHost` + `42 MB` `SearchIndexer` + `31 MB` `SearchProtocolHost`) |
| **Search Latency (~920k files)** | **1 – 11 ms** (`65,041` `.png` matches in `10.8 ms`, incremental `< 0.5 ms`) | **1,000 – 15,000+ ms** (1–15+ seconds on full-drive queries, often incomplete) |
| **Full-Drive Initial Indexing** | **~1 – 3 s** (direct NTFS MFT read; `< 0.2 s` warm boot from cache) | **Minutes – hours** (`SearchIndexer` recursive crawl; user libraries only by default) |
| **Idle CPU Usage** | **0.0% CPU** (0 periodic timers when hidden; sleeps in `GetMessageW`) | **0.5 – 15% spikes** during background indexing & cloud sync |
| **Disk Footprint & Index DB** | **0.77 MB** portable zip (`1.57 MB` `.exe`), zero runtime | `Windows.edb` commonly **500 MB – 5+ GB** + WebView2 runtime (~200+ MB) |
| **Default Coverage** | **100% of all NTFS drives** (live USN Journal tracking) | Limited to user folders unless manually configured |
| **Acronym / Accent Folding** | Built-in (`vsc`, `bct12`, diacritic-insensitive) | Limited |
| **Filters, Preview & Multi-Select** | `ext:`, `size:`, `dm:`, `content:`, `sort:`, Regex, Boolean + resizable Preview + multi-file Drag & Drop | No multi-select or batch Drag & Drop from Search flyout |
| **Network / Web Clutter** | **0 bytes** during search (100% local, zero Bing ads) | Sends keystrokes to Bing & mixes web results by default |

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
