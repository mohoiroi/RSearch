# AGENTS.md — Quy tắc bắt buộc cho dự án `fastfind`

`fastfind` là phần mềm tìm kiếm file siêu tốc trên Windows (tương tự Everything). Mọi agent làm việc trên repository này phải tuân thủ đầy đủ các quy tắc dưới đây.

## 1. Kiến trúc Cargo Workspace

- `crates/core`: Thư viện lõi đọc NTFS (MFT + USN Journal), quản lý chỉ mục và tìm kiếm. Độc lập hoàn toàn, không phụ thuộc UI.
- `crates/cli`: Ứng dụng dòng lệnh để đo tốc độ quét, đo RAM và kiểm thử tìm kiếm độc lập.
- `apps/gui`: Ứng dụng desktop dùng Tauri v2 + React + TypeScript + Tailwind CSS (chỉ khởi tạo ở giai đoạn sau; không tạo trước khi được yêu cầu).

## 2. Quy tắc Win32 API

- **Crate Win32**: Chỉ sử dụng `windows-sys` phiên bản `0.59`. Tuyệt đối KHÔNG dùng crate `windows` (`windows-rs`) để tránh lệch phiên bản API.
- **Quét ổ NTFS**: Bắt buộc gọi `DeviceIoControl` với `FSCTL_QUERY_USN_JOURNAL`, `FSCTL_ENUM_USN_DATA` và `FSCTL_READ_USN_JOURNAL`. Tuyệt đối KHÔNG dùng `std::fs::read_dir` hay `walkdir` để quét ổ NTFS.
- **Chuẩn hóa FRN**: Chuẩn hóa mọi File Reference Number (FRN) bằng mặt nạ 48-bit thấp (`frn & 0x0000_FFFF_FFFF_FFFF`). Thư mục gốc của ổ NTFS luôn có FRN là `5`.

## 3. Quy tắc tối ưu RAM & Hiệu năng

- **String Arena & cấu trúc Node**: Lưu toàn bộ tên file tập trung trong một string arena (`Vec<u8>`). Mỗi node chỉ giữ các trường cố định:
  - `frn: u64`
  - `parent_frn: u64`
  - `name_offset: u32`
  - `name_len: u16`
  - `flags: u16` (đánh dấu thư mục/file)
- **Ghép đường dẫn lười (Lazy Resolve)**: Chỉ ghép đường dẫn đầy đủ cho top N kết quả hiển thị. KHÔNG lưu sẵn đường dẫn đầy đủ (full path) trong bộ nhớ.

## 4. Quy tắc kiểm chứng của Agent

- **Build & Test**: Sau mỗi thay đổi code Rust, chạy `cargo check --workspace` và `cargo test --workspace`. Chỉ bàn giao khi cả hai lệnh pass hoàn toàn với 0 lỗi và 0 cảnh báo.
- **An toàn `unsafe`**: Mọi khối `unsafe` gọi Win32 đều phải kèm comment ngắn (ví dụ `// SAFETY: ...`) giải thích rõ điều kiện an toàn bộ nhớ.
