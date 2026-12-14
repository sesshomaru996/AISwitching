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
2. Thêm tài khoản mới:
   - Bấm **Thêm tài khoản** để đăng nhập trực tiếp qua CLI chính thức trong thư mục tạm cô lập (không chạm phiên đang dùng; tài khoản mới được lưu ở trạng thái chưa kích hoạt cho tới khi bạn bấm **Chuyển**):
     - **Codex**: hỗ trợ đăng nhập qua trình duyệt (`codex login`, tự ép chế độ lưu `file`) hoặc **Đăng nhập bằng mã thiết bị** (`codex login --device-auth`, hiển thị URL + mã thiết bị trong giao diện), có nút **Hủy** (timeout 10 phút).
     - **Claude Code**: chạy `claude auth login` với `CLAUDE_CONFIG_DIR` tạm; nếu phiên bản CLI chưa hỗ trợ lệnh con này, ứng dụng sẽ mở cửa sổ `claude` riêng trong thư mục tạm để bạn gõ `/login`.
     - **agy**: giữ hướng dẫn đăng nhập trực tiếp bằng lệnh `agy` trong terminal rồi bấm **Lưu tài khoản hiện tại** (do Windows Credential Manager dùng chung).
   - Hoặc đăng nhập sẵn trong terminal (`codex login`, `claude` → `/login`, `agy`) rồi bấm **Lưu tài khoản hiện tại**.
     - Với **Codex**: hỗ trợ chế độ lưu `file`. Nếu `config.toml` đang đặt `cli_auth_credentials_store` là `keyring` hoặc `auto`, ứng dụng sẽ hiện nút **Chuyển Codex sang lưu file** (tự sao lưu `config.toml` trước khi sửa).
3. Lặp lại cho các tài khoản khác, hoặc dùng **Thêm endpoint thủ công** cho Codex / Claude Code.
4. Bấm **Sửa** trên thẻ hồ sơ để đổi tên, thêm **Ghi chú** và gắn **Nhãn màu**; dùng thanh tìm kiếm, lọc theo nhãn màu và sắp xếp theo **Dùng gần nhất** / **Quota còn nhiều** / **Tên A–Z**.
5. Khi muốn đổi tài khoản, bấm **Chuyển** ở hồ sơ tương ứng (hoặc chọn nhanh từ menu khay hệ thống). Nếu phát hiện tiến trình công cụ đang chạy, ứng dụng sẽ cảnh báo và hỏi **Chuyển vẫn tiếp tục**; sau khi chuyển xong sẽ hiện thông báo balloon và nhắc khởi động lại các phiên đang chạy.
6. Bấm **Kiểm tra quota** (hoặc **Kiểm tra tất cả**) để xem hạn mức còn lại theo yêu cầu.
   - Với **agy**: chỉ kiểm tra trực tiếp cho tài khoản đang đăng nhập (`agy usage --json`).
7. Bấm **Nhật ký** ở thanh trạng thái dưới cùng để xem 200 dòng log gần nhất (mọi token/JWT/API key đều được che tự động) hoặc bấm **Mở thư mục backup**.
8. Mở trang **Cài đặt** ở thanh bên trái để cấu hình:
   - **Tự kiểm tra quota** (mặc định tắt), chu kỳ **5 / 15 / 30 / 60 phút** (mặc định 15), phạm vi **Chỉ kiểm tra tài khoản đang dùng** / **Tất cả hồ sơ OAuth**, và **Cảnh báo khi còn dưới X%** (mặc định 15%).
   - **Đóng cửa sổ = thu xuống khay** (mặc định bật), **Khởi động thu nhỏ trong khay** (mặc định tắt) và **Chạy cùng Windows** (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, mặc định tắt).
   - **Xuất / Nhập kho mã hoá**: xuất toàn bộ hồ sơ ra tệp `.aiswitch` mã hoá bằng **AES-256-GCM + PBKDF2-HMAC-SHA256** với mật khẩu để chuyển sang máy khác.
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
- **V2-4 (Xong):** Nút **Thêm tài khoản** dùng CLI chính thức trong thư mục tạm cô lập cho Codex (`codex login` và `codex login --device-auth`, có hủy/timeout 10 phút) và Claude Code (`claude auth login` kèm fallback mở console `claude` để gõ `/login`); agy giữ hướng dẫn thủ công.
- **V2-5 (Xong):** Khay hệ thống Win32 (thu xuống khay khi đóng, menu chuyển nhanh từng công cụ có dấu kiểm & thông báo balloon, dòng quota 5h cập nhật gần nhất, tooltip tài khoản đang dùng, single-instance đưa cửa sổ hiện có lên trước, tùy chọn khởi động thu nhỏ và chạy cùng Windows).
- **V2-6 (Xong):** Thông báo balloon khi chuyển xong hoặc quota thấp; xuất/nhập kho mã hoá AES-256-GCM + PBKDF2-HMAC-SHA256; cảnh báo tiến trình đang chạy kèm **Chuyển vẫn tiếp tục**; ghi chú + nhãn màu; tìm kiếm/lọc/sắp xếp; bảng nhật ký 200 dòng che token và nút **Mở thư mục backup**.
- Tự chuyển khi hết quota là ý tưởng tương lai, hiện không được hỗ trợ.
