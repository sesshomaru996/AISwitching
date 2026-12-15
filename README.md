# AISwitching

Ứng dụng Windows native (Rust + `egui`/`eframe`) giúp lưu trữ và chuyển đổi tài khoản đăng nhập cục bộ cho **Codex CLI**, **Claude Code** và **agy (Antigravity CLI)**.

## Thống kê

Mở **Thống kê** để lọc theo công cụ, hồ sơ, mô hình, dự án và ngày địa phương (hai đầu đều được tính). Tuần bắt đầu từ thứ Hai. Chọn chỉ số trên biểu đồ, rê chuột để xem giá trị, bấm tiêu đề bảng để sắp xếp. **Xuất CSV / JSON** ghi dữ liệu đã lọc theo kỳ và bốn chiều vào `%APPDATA%\AISwitching\stats-*`. File có tên hồ sơ và đường dẫn dự án, không có hội thoại; kiểm tra trước khi chia sẻ.

- Khi khởi động hoặc bấm **Làm mới**, luồng nền chỉ đọc log JSONL, tiếp tục từ offset đã lưu. `stats_index.json` trong cùng thư mục chứa đường dẫn, kích thước, mtime, trạng thái khử trùng và số liệu theo giờ kèm mốc số để tách kỳ quota. Chỉ mục không đọc được sẽ được dựng lại. Có thể xóa riêng chỉ mục khi đã đóng ứng dụng để quét lại từ đầu.
- Phiên được đếm một lần trong mỗi nhóm có hoạt động, không cộng số phiên giữa các nhóm. Claude tính riêng file subagent, loại tool result khỏi lượt người dùng và khử trùng ID trong từng file. Thời gian cộng theo từng log, bỏ khoảng cách trên 10 phút nên các phiên song song có thể chồng nhau.
- Codex dùng token_count cuối lượt, lấy chênh lệch tổng tích lũy hoặc last_token_usage, trừ cache đọc khỏi input. Reasoning không cộng thêm vào output. Không đọc archive nén hoặc DB. agy dùng transcript và workspace từ history; mô hình có thể không rõ, trường token thiếu hiện 0.
- Hồ sơ suy từ lần chuyển gần nhất của cùng công cụ tại thời điểm hoạt động; trước mốc đầu là không rõ. Phiên mở sẵn có thể vẫn dùng tài khoản cũ. Dưới hồ sơ, số liệu log cho cửa sổ 5 giờ / 7 ngày chỉ hiện khi biết kỳ reset và có dữ liệu ghép được; không phải phần trăm quota máy chủ.
- **Cài đặt → Bảng giá API** lưu trong `settings.json`, USD/triệu token cho input, output, cache đọc, cache ghi. Tiền tố dài nhất thắng. Giá API công khai chỉ là ước tính, có thể sai/cũ, không phải hóa đơn thuê bao. Thiếu giá cho token trong nhóm: không rõ (CSV trống, JSON null).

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

## Icon

Ảnh gốc: `assets/icon/aiswitching-master.png` (2048 × 2048). Để thay logo, cập nhật ảnh gốc, các PNG `aiswitching-{16,24,32,48,64,128,256}.png` và `aiswitching.ico` chứa đủ 7 cỡ trong cùng thư mục. Chạy lại `cargo test` và build release. Các ảnh được nhúng lúc biên dịch; không cần chép thư mục icon cạnh EXE hay cài windres.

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
5. Bấm **Chuyển** hoặc chọn hồ sơ ở menu khay. Cả hai đều kiểm tra tiến trình và phiên Running của đúng công cụ. Khi có hoạt động:
   - **Tắt hết tiến trình liên quan rồi chuyển**: xem tên, PID, trạng thái Running và thư mục phiên nếu biết. Xác nhận lần cuối trước khi đóng. Ứng dụng gửi WM_CLOSE tới cửa sổ thuộc PID đã xác minh, chờ tối đa 4 giây rồi buộc dừng tiến trình còn lại. CLI không có cửa sổ riêng có thể bị buộc dừng, mất dữ liệu chưa lưu. Không đóng cửa sổ terminal dùng chung, AISwitching, app-server hay daemon. Nếu không xác minh được PID, hãy tự đóng và thử lại. Chỉ chuyển sau khi quét lại thành công, vẫn dùng backup/rollback như trước.
   - **Chuyển nhưng tôi tự tắt để áp dụng**: chuyển ngay, sau đó khởi động lại phiên theo lời nhắc.
   - **Huỷ** (mặc định, hoặc Esc): không đóng tiến trình, không chuyển.
   - **Cài đặt → Ghi nhớ lựa chọn**: Hỏi mỗi lần (mặc định), Luôn tắt hết (vẫn xác nhận danh sách cuối) hoặc Luôn chuyển luôn. Áp dụng cả từ khay.
6. Bấm **Kiểm tra quota** (hoặc **Kiểm tra tất cả**) để xem hạn mức còn lại theo yêu cầu.
   - Kết quả gần nhất được ghi nguyên tử vào `%APPDATA%\AISwitching\quota_cache.json` theo công cụ và ID hồ sơ, không lưu token. Ứng dụng đọc lại khi mở; chuyển hồ sơ không mất kết quả, xóa hồ sơ sẽ xóa cache tương ứng.
   - Thẻ hồ sơ, thẻ công cụ và menu khay hiện giờ kiểm tra. Nhãn **cũ** xuất hiện sau hơn một giờ hoặc khi đã tới mốc reset. Lỗi mạng, 401/403 hoặc 429 được ghi kèm thời điểm lỗi, không thay thế quota tốt trước đó.
   - Nhấp phải biểu tượng khay để xem hồ sơ đang dùng và quota 5h nếu có. Bấm dòng đầu trong menu con để kiểm tra lại; **●** là hồ sơ đang dùng, **○** là hồ sơ khác. Nhãn dài được rút gọn còn tối đa 48 ký tự.
   - Với **agy**: chỉ kiểm tra trực tiếp cho tài khoản đang đăng nhập (`agy usage --json`).
7. Bấm **Nhật ký** ở thanh trạng thái dưới cùng để xem 200 dòng log gần nhất (mọi token/JWT/API key đều được che tự động) hoặc bấm **Mở thư mục backup**.
8. Mở tab **Phiên** ở thanh bên trái để theo dõi các phiên chạy của Codex, Claude Code và agy:
   - Danh sách phiên tự làm mới mỗi **3 giây** trên worker thread (chỉ mở tệp log ở chế độ đọc chia sẻ, đọc tối đa 2 MB cuối cho tệp lớn, chịu lỗi dòng hỏng, che toàn bộ token/API key/Bearer/`sk-...`/JWT trước khi hiển thị).
   - Phát hiện trạng thái **Đang chạy** / **Tạm nghỉ** / **Đã kết thúc** từ lock/PID tiến trình ẩn cửa sổ và thời gian sửa đổi log (trong 2 phút = Đang chạy, trong 30 phút = Tạm nghỉ); tự gắn tên hồ sơ tài khoản dựa trên lịch sử chuyển trong kho.
   - Xem thống kê tổng phiên và token đã dùng (theo công cụ và theo hồ sơ) ở đầu tab; lọc theo từ khoá, công cụ, trạng thái.
   - Chọn một phiên để xem dòng thời gian bên phải (phân màu theo loại sự kiện, gập sẵn **Suy luận** và **Kết quả công cụ**, tự cuộn xuống cuối khi đang chạy kèm nút **Dừng cuộn**), cùng các nút **Mở thư mục dự án**, **Sao chép lệnh tiếp tục** (`codex resume <id>` / `claude --resume <id>`), và **Xuất Markdown** (che bí mật).
   - Với **agy**: đọc đầy đủ qua `transcript.jsonl` khi có; các phiên cũ/chỉ có `.db` Protobuf hiển thị phần trạng thái/metadata và ghi rõ `"agy: chỉ xem được trạng thái/nhật ký"`.
   - Nhận thông báo qua khay hệ thống khi phiên **Đang chạy** chuyển sang **Đã kết thúc** hoặc nghi treo (log không đổi quá 10 phút); cảnh báo trước khi chuyển tài khoản nếu công cụ đang có phiên chạy.
9. Mở trang **Cài đặt** ở thanh bên trái để cấu hình:
   - **Tự kiểm tra quota** (mặc định tắt), chu kỳ **5 / 15 / 30 / 60 phút** (mặc định 15), phạm vi **Chỉ kiểm tra tài khoản đang dùng** / **Tất cả hồ sơ OAuth**, và **Cảnh báo khi còn dưới X%** (mặc định 15%).
   - **Đóng cửa sổ = thu xuống khay** (mặc định bật), **Khởi động thu nhỏ trong khay** (mặc định tắt), **Chạy cùng Windows** (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, mặc định tắt), và **Thông báo khay hệ thống khi phiên kết thúc hoặc nghi treo (>10 phút)** (mặc định bật).
   - **Xuất / Nhập kho mã hoá**: xuất toàn bộ hồ sơ ra tệp `.aiswitch` mã hoá bằng **AES-256-GCM + PBKDF2-HMAC-SHA256** với mật khẩu để chuyển sang máy khác.
   - Mọi cài đặt được lưu tại `%APPDATA%\AISwitching\settings.json`.

### Email agy

Tên hồ sơ là tên gợi ý lúc lưu và có thể đổi thủ công. Nhãn, thẻ công cụ, danh sách và khay ưu tiên email trong `id_token`, sau đó email trong payload hoặc bản sao cục bộ khớp refresh token, dòng xác thực OAuth thành công của `server_oauth.go` trong `%USERPROFILE%\.gemini\antigravity-cli\cli.log` kể từ lúc ghi bản sao, cuối cùng là email đã lưu trong thông tin, nhãn hoặc tên hồ sơ. Không suy đoán email từ nội dung hội thoại hay liên kết hồ sơ chỉ dựa vào dấu “Đang dùng”. Email suy ra từ log/tên chỉ dùng hiển thị, không dùng để ghi đè credential hay suy ra gói dịch vụ. Hồ sơ cũ được chuẩn hoá trong bộ nhớ khi nạp, lưu cùng giao dịch kho tiếp theo.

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
- **V2-5 (Xong):** Khay hệ thống Win32 (thu xuống khay khi đóng, menu chuyển nhanh từng công cụ có tiền tố ●/○ & thông báo balloon, dòng quota 5h cập nhật gần nhất, tooltip tài khoản đang dùng, single-instance đưa cửa sổ hiện có lên trước, tùy chọn khởi động thu nhỏ và chạy cùng Windows).
- **V2-6 (Xong):** Thông báo balloon khi chuyển xong hoặc quota thấp; xuất/nhập kho mã hoá AES-256-GCM + PBKDF2-HMAC-SHA256; hộp thoại chuyển tài khoản khi có tiến trình đang chạy; ghi chú + nhãn màu; tìm kiếm/lọc/sắp xếp; bảng nhật ký 200 dòng che token và nút **Mở thư mục backup**.
- Tự chuyển khi hết quota là ý tưởng tương lai, hiện không được hỗ trợ.

## Trạng thái SPEC v3

- **V3-1 (Xong):** Module `src/sessions/{mod,codex,claude,agy,process}.rs` parse thuần JSONL/registry/history về `SessionEvent` & `SessionSummary` (chịu lỗi dòng hỏng, đọc 2 MB cuối cho file lớn, mở chế độ đọc chia sẻ không giữ khóa).
- **V3-2 (Xong):** Phát hiện phiên đang chạy qua ToolHelp/Win32 ẩn cửa sổ + lock file + ngưỡng mtime log (<=2 phút `Running`, <=30 phút `Idle`).
- **V3-3 (Xong):** Hàm `redact()` che token, API key, Bearer, `Basic`, `sk-...`, JWT trước khi hiển thị và xuất Markdown.
- **V3-4 (Xong):** Bảng lịch sử chuyển tài khoản (`switch_history` trong `profiles.json`) tự ghi khi chuyển/kích hoạt và gắn tên hồ sơ theo mốc thời gian phiên.
- **V3-5 (Xong):** Tab **Phiên** tiếng Việt: danh sách tự làm mới 3 giây trên worker thread, tìm kiếm & lọc, dòng thời gian phân màu theo loại, gập thinking/tool output, tự cuộn + nút **Dừng cuộn**, nút **Mở thư mục dự án**, **Sao chép lệnh tiếp tục**, **Xuất Markdown**.
- **V3-6 (Xong):** Thống kê tổng số phiên và token đã dùng theo công cụ và theo hồ sơ ở đầu tab **Phiên**.
- **V3-7 (Xong):** Thông báo khay hệ thống khi phiên `Running` chuyển sang `Finished` hoặc log không đổi quá 10 phút (nghi treo), kèm tùy chọn bật/tắt trong **Cài đặt**.
- **V3-8 (Xong):** Cảnh báo trước khi chuyển tài khoản kết hợp cả tiến trình đang chạy và phiên `Running` hiện có.
- **V3-9 (Xong):** Hỗ trợ `agy` đọc đầy đủ qua `transcript.jsonl` và fallback metadata khi thiếu transcript với nhãn `"agy: chỉ xem được trạng thái/nhật ký"`.
- **V3-10 (Xong):** Cập nhật `README.md` và bổ sung mục `SPEC v3` vào `SPEC.md`.
