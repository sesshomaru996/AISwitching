# AISwitching

Ứng dụng Windows native (Rust + `egui`/`eframe`) giúp lưu trữ và chuyển đổi tài khoản đăng nhập cục bộ cho **Codex CLI**, **Claude Code** và **agy (Antigravity CLI)**.

## Yêu cầu & Cách build

- Windows 10/11 (x64)
- Rust toolchain `stable-x86_64-pc-windows-gnu` (không cần Visual Studio / MSVC)

```powershell
# Chạy unit test (chỉ dùng thư mục tạm, Credential Manager & Registry giả lập)
cargo test

# Build bản release
cargo build --release
```

File thực thi sau khi build nằm tại: `target\release\aiswitching.exe`.

## Cách dùng

1. Mở `aiswitching.exe` (mặc định chỉ đọc trạng thái cài đặt & đăng nhập hiện tại của 3 công cụ, không sửa gì khi khởi động; đảm bảo chỉ chạy một phiên bản nhờ single-instance mutex).
2. Đăng nhập một tài khoản trong terminal bằng `codex login`, `claude` → `/login`, hoặc `agy`, sau đó bấm **Lưu tài khoản hiện tại**.
   - Với **Codex**: hỗ trợ chế độ lưu `file`. Nếu `config.toml` đang đặt `cli_auth_credentials_store` là `keyring` hoặc `auto`, ứng dụng sẽ hiện nút **Chuyển Codex sang lưu file** (tự sao lưu `config.toml` trước khi sửa).
3. Lặp lại cho các tài khoản khác, hoặc dùng **Thêm endpoint thủ công** cho Codex / Claude Code.
4. Khi muốn đổi tài khoản, bấm **Chuyển** ở hồ sơ tương ứng (hoặc chọn nhanh từ menu khay hệ thống) rồi khởi động lại các phiên Codex / Claude / agy đang chạy.
5. Bấm **Kiểm tra quota** (hoặc **Kiểm tra tất cả**) để xem hạn mức còn lại theo yêu cầu.
   - Với **agy**: chỉ kiểm tra trực tiếp cho tài khoản đang đăng nhập (`agy usage --json`).
6. Mở trang **Cài đặt** ở thanh bên trái để cấu hình:
   - **Tự kiểm tra quota** (mặc định tắt), chu kỳ **5 / 15 / 30 / 60 phút** (mặc định 15), phạm vi **Chỉ kiểm tra tài khoản đang dùng** / **Tất cả hồ sơ OAuth**, và **Cảnh báo khi còn dưới X%** (mặc định 15%).
   - **Đóng cửa sổ = thu xuống khay** (mặc định bật), **Khởi động thu nhỏ trong khay** (mặc định tắt) và **Chạy cùng Windows** (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, mặc định tắt).
   - Mọi cài đặt được lưu tại `%APPDATA%\AISwitching\settings.json`.

## Cơ chế & Cảnh báo an toàn

- **Mã hoá snapshot bằng Windows DPAPI**: mọi snapshot hồ sơ (`%APPDATA%\AISwitching\profiles\<id>\snapshot.dpapi`) và bản sao lưu (`%APPDATA%\AISwitching\backups\`) đều được mã hoá gắn với tài khoản Windows hiện tại (`CryptProtectData`), không lưu token dạng văn bản thuần trên đĩa.
- **Write-back chống hỏng token xoay vòng**: trước khi chuyển từ hồ sơ A sang B, nếu phiên đăng nhập hiện tại vẫn khớp A, ứng dụng sẽ chụp lại token mới nhất vào A để tránh mất hiệu lực refresh token.
- **Sao lưu, ghi nguyên tử & hoàn tác**: mọi thao tác ghi đều tạo bản sao lưu có dấu thời gian (giữ tối đa 10 bản mỗi công cụ), ghi file tạm rồi thay thế nguyên tử (`MoveFileExW`), và tự hoàn tác nếu có bước nào lỗi.
- **Kiểm tra quota chỉ đọc**: chỉ gọi HTTPS GET tới endpoint chính chủ (`chatgpt.com`, `api.anthropic.com`) hoặc chạy `agy usage --json`; tuyệt đối không làm mới/xoay vòng token, tự bỏ qua hồ sơ có token hết hạn, backoff khi lỗi và tạm dừng 30 phút cho công cụ gặp HTTP 429.
- **Lưu ý bảo mật**: dữ liệu hồ sơ vẫn phụ thuộc vào quyền truy cập tài khoản Windows của bạn; không chia sẻ thư mục `%APPDATA%\AISwitching\`.

## Trạng thái SPEC v2

- **V2-1 (Xong):** Tự đặt tên và lưu thông tin nhận dạng khi lưu phiên hiện tại; hỏi cập nhật khi phát hiện trùng.
- **V2-2 (Xong):** Lưu cấu hình API endpoint Codex hoặc Claude hiện tại hoặc **Thêm endpoint thủ công**; che API key trên giao diện; merge/cleanup khi chuyển đổi giữa OAuth và endpoint với backup/rollback.
- **V2-3 (Xong):** Trang **Cài đặt** với lưu trữ `%APPDATA%\AISwitching\settings.json`, bộ lập lịch nền (chu kỳ 5/15/30/60 phút, phạm vi tài khoản đang dùng hoặc tất cả hồ sơ OAuth, bỏ qua token hết hạn, backoff lỗi, tạm dừng 30 phút khi HTTP 429) và cảnh báo ngưỡng quota thấp.
- **V2-4 & V2-6:** Chưa triển khai.
- **V2-5 (Xong):** Khay hệ thống Win32 (thu xuống khay khi đóng, menu chuyển nhanh từng công cụ có dấu kiểm & thông báo balloon, dòng quota 5h cập nhật gần nhất, tooltip tài khoản đang dùng, single-instance đưa cửa sổ hiện có lên trước, tùy chọn khởi động thu nhỏ và chạy cùng Windows).
- Tự chuyển khi hết quota là ý tưởng tương lai, hiện không được hỗ trợ.
