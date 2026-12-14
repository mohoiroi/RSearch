# RSearch (`fastfind`)

> **Ultra-fast Windows 11 NTFS file search & native command launcher written in pure Rust + Win32 API.**  
> **Phần mềm tìm kiếm tệp NTFS siêu tốc & launcher tối giản cho Windows 11, viết bằng Rust + Win32 API thuần.**

[Tiếng Việt](#tiếng-việt) · [English](#english)

---

<a id="tiếng-việt"></a>
## Tiếng Việt

**RSearch** đọc trực tiếp **NTFS Master File Table (MFT)** và theo dõi thay đổi thời gian thực qua **USN Journal**, giúp tìm kiếm hàng triệu tệp trong vài mili-giây mà vẫn siêu nhẹ RAM và đạt **~0% CPU khi chạy nền**.

### Tính năng nổi bật

- **Quét NTFS siêu tốc**: Gọi trực tiếp `DeviceIoControl` (`FSCTL_ENUM_USN_DATA`, `FSCTL_READ_USN_JOURNAL`), lưu tên tệp trong String Arena tối ưu bộ nhớ và ghép đường dẫn lười (Lazy Path Resolve).
- **Giao diện Windows 11 mượt chuẩn VSync**:
  - Hỗ trợ chế độ **Tối / Sáng / Tự động theo Windows** (`WM_SETTINGCHANGE`), hiệu ứng kính mờ Acrylic, 5 màu chủ đề + màu tùy chỉnh.
  - Animation khóa trực tiếp vào VSync phần cứng (`DwmFlush`), tự động về **0% CPU** khi đứng yên.
- **Tìm kiếm thông minh**:
  - Không phân biệt dấu tiếng Việt, tìm theo viết tắt / ranh giới từ (`vsc` → `Visual Studio Code.lnk`, `bct12` → `Báo cáo tháng 12.pdf`).
  - Cú pháp lọc nâng cao kiểu Everything: `ext:`, `size:`, `dm:`, `content:`, `path:`, `sort:dm`, `sort:size`, `sort:name`, wildcard `*`/`?`, regex, và phép toán Boolean (`|`, `!`).
  - Tự động hoàn thiện đường dẫn bằng `Tab` / `Shift+Tab`.
- **Launcher đa năng**:
  - Gõ `/` cho lệnh nhanh (`/mới`, `/nặng`, `/a-z`, `/cài đặt`, ...).
  - Máy tính nhanh `(1250 + 350) * 1.1`, đổi đơn vị (`150mb to gb`, `30 c sang f`), xem trước màu `#60CDFF`.
  - Ghim mục yêu thích (`Alt+↑/↓` đổi thứ tự), mục truy cập gần đây và lưu bộ lọc (Bookmarks).
- **Khung Xem trước (`Alt+P`) & Chọn nhiều tệp**:
  - Xem trước ảnh (PNG/JPG/BMP/GIF/ICO/WebP/HEIC/PDF/Video thumbnail), văn bản/code (tự nhảy & tô sáng dòng khớp `content:`) và nội dung thư mục; kéo dãn độ rộng khung Xem trước trực tiếp bằng chuột.
  - Chọn nhiều tệp (`Ctrl+Click`, `Shift+Click`, `Ctrl+Shift+A`) để Copy, Cut, Xóa, Sao chép đường dẫn hoặc Kéo thả hàng loạt sang Explorer / Zalo / Discord.

### Phím tắt chính

| Phím tắt | Chức năng |
| --- | --- |
| `Alt + Space` | Bật / ẩn thanh tìm kiếm (tùy chỉnh trong Cài đặt) |
| `Ctrl + P` | Mở bảng Cài đặt |
| `Alt + P` | Bật / tắt khung Xem trước |
| `Space` / `F3` | Xem nhanh với QuickLook |
| `Tab` / `Shift + Tab` | Tự động hoàn thiện đường dẫn |
| `Alt + ↑ / ↓` | Đổi thứ tự mục ghim / duyệt lịch sử tìm kiếm |
| `Ctrl + Click` / `Shift + Click` | Chọn nhiều tệp để thao tác / kéo thả hàng loạt |
| `Ctrl + Shift + A` | Chọn tất cả tệp kết quả |
| `Ctrl + Q` | Thoát hoàn toàn |

---

<a id="english"></a>
## English

**RSearch** reads the **NTFS Master File Table (MFT)** directly and tracks live filesystem changes via the **USN Journal**, delivering millisecond search across millions of files with minimal RAM usage and **~0% idle CPU**.

### Key Features

- **Ultra-fast NTFS Indexing**: Uses direct Win32 `DeviceIoControl` (`FSCTL_ENUM_USN_DATA`, `FSCTL_READ_USN_JOURNAL`), compact String Arena storage, and lazy full-path resolution.
- **Native Windows 11 UI & VSync Animations**:
  - **Dark / Light / Auto (Windows sync)** themes (`WM_SETTINGCHANGE`), Acrylic backdrop, 5 accent presets + custom color picker.
  - Hardware VSync-locked animations (`DwmFlush`) that immediately sleep at **0% CPU** when idle.
- **Smart Search**:
  - Accent-insensitive Vietnamese/Unicode folding and word-boundary acronym matching (`vsc` → `Visual Studio Code.lnk`, `bct12` → `Báo cáo tháng 12.pdf`).
  - Everything-style filters: `ext:`, `size:`, `dm:`, `content:`, `path:`, `sort:dm`, `sort:size`, `sort:name`, `*`/`?` wildcards, regex, and Boolean operators (`|`, `!`).
  - Path autocompletion with `Tab` / `Shift+Tab`.
- **Built-in Command Launcher**:
  - Slash commands (`/mới`, `/nặng`, `/a-z`, `/cài đặt`, ...).
  - Instant calculator `(1250 + 350) * 1.1`, unit converter (`150mb to gb`, `30 c to f`), and hex color preview `#60CDFF`.
  - Pinned favorites (reorder with `Alt+↑/↓`), recent items, and saved search Bookmarks.
- **Resizable Preview Pane (`Alt+P`) & Multi-Select**:
  - Live thumbnails for images, videos, PDFs, syntax/text snippets (with `content:` match jump & highlight), and folder contents; drag the vertical splitter to resize.
  - Multi-select (`Ctrl+Click`, `Shift+Click`, `Ctrl+Shift+A`) for batch Copy, Cut, Delete, Copy Path, and Shell Drag & Drop.

### Workspace Architecture

- `crates/core`: Standalone NTFS reader (MFT + USN Journal), String Arena index, and search engine.
- `crates/cli`: CLI tool for scan/search/RAM benchmarking.
- `crates/win32-gui`: Pure Win32 native desktop app (`RSearch.exe`) + background NTFS Windows Service.

### Build from Source

```powershell
cargo check --workspace
cargo test --workspace
powershell -ExecutionPolicy Bypass -File .\scripts\package.ps1
```

Portable release output: `dist\RSearch\RSearch.exe` and `dist\RSearch-win64.zip`.
