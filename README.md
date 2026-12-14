# AISwitching

Ứng dụng Windows native (Rust + `egui`/`eframe`) giúp lưu trữ và chuyển đổi tài khoản đăng nhập cục bộ cho **Codex CLI**, **Claude Code** và **agy (Antigravity CLI)**.

## Yêu cầu & Cách build

- Windows 10/11 (x64)
- Rust toolchain `stable-x86_64-pc-windows-gnu` (không cần Visual Studio / MSVC)

```powershell
# Chạy unit test (chỉ dùng thư mục tạm và Credential Manager giả lập)
cargo test

# Build bản release
cargo build --release
```

File thực thi sau khi build nằm tại: `target\release\aiswitching.exe`.

## Cách dùng

1. Mở `aiswitching.exe` (mặc định chỉ đọc trạng thái cài đặt & đăng nhập hiện tại của 3 công cụ, không sửa gì khi khởi động).
2. Đăng nhập một tài khoản trong terminal bằng `codex login`, `claude` → `/login`, hoặc `agy`, sau đó bấm **Lưu tài khoản hiện tại**.
   - Với **Codex**: v1 hỗ trợ chế độ lưu `file`. Nếu `config.toml` đang đặt `cli_auth_credentials_store` là `keyring` hoặc `auto`, ứng dụng sẽ hiện nút **Chuyển Codex sang lưu file** (tự sao lưu `config.toml` trước khi sửa).
3. Lặp lại cho các tài khoản khác.
4. Khi muốn đổi tài khoản, bấm **Chuyển** ở hồ sơ tương ứng rồi khởi động lại các phiên Codex / Claude / agy đang chạy.
5. Bấm **Kiểm tra quota** (hoặc **Kiểm tra tất cả**) để xem hạn mức còn lại theo yêu cầu (tự chọn, không tự động polling).
   - Với **agy**: chỉ kiểm tra trực tiếp cho tài khoản đang đăng nhập (`agy usage --json`).

## Cơ chế & Cảnh báo an toàn

- **Mã hoá snapshot bằng Windows DPAPI**: mọi snapshot hồ sơ (`%APPDATA%\AISwitching\profiles\<id>\snapshot.dpapi`) và bản sao lưu (`%APPDATA%\AISwitching\backups\`) đều được mã hoá gắn với tài khoản Windows hiện tại (`CryptProtectData`), không lưu token dạng văn bản thuần trên đĩa.
- **Write-back chống hỏng token xoay vòng**: trước khi chuyển từ hồ sơ A sang B, nếu phiên đăng nhập hiện tại vẫn khớp A, ứng dụng sẽ chụp lại token mới nhất vào A để tránh mất hiệu lực refresh token.
- **Sao lưu, ghi nguyên tử & hoàn tác**: mọi thao tác ghi đều tạo bản sao lưu có dấu thời gian (giữ tối đa 10 bản mỗi công cụ), ghi file tạm rồi thay thế nguyên tử (`MoveFileExW`), và tự hoàn tác nếu có bước nào lỗi.
- **Không hiển thị / không ghi log token**: kiểm tra quota chỉ gọi HTTPS GET chỉ đọc tới endpoint chính chủ (`chatgpt.com`, `api.anthropic.com`) hoặc chạy `agy usage --json`, tuyệt đối không làm mới/xoay vòng token.
- **Lưu ý bảo mật**: dữ liệu hồ sơ vẫn phụ thuộc vào quyền truy cập tài khoản Windows của bạn; không chia sẻ thư mục `%APPDATA%\AISwitching\`.

## Tr?ng th?i SPEC v2

- L?u t?i kho?n hi?n t?i t? ??t t?n theo email khi c? v? h?i c?p nh?t n?u tr?ng; th?ng tin h? s? ???c tr?ch xu?t t? d? li?u ??ng nh?p.
- C?c t?nh n?ng c?n l?i c?a SPEC v2 (endpoint, l?ch ki?m tra quota, khay h? th?ng, ??ng nh?p c?ch ly v? c?c c?i ti?n b? sung) ch?a ho?n th?nh.
- T? chuy?n khi h?t quota l? ? t??ng t??ng lai, hi?n kh?ng ???c h? tr?.
