# AISwitching

[English](README.md) · [Kiến trúc](docs/ARCHITECTURE.md) · [Lịch sử thay đổi](CHANGELOG.md)

![Biểu tượng AISwitching](assets/icon/aiswitching-128.png)

AISwitching là ứng dụng Windows giúp bạn lưu và chuyển tài khoản **Codex CLI**, **Claude Code** và **agy (Antigravity CLI)**. Bạn có thể chọn hồ sơ từ cửa sổ hoặc khay hệ thống, kiểm tra quota, xem phiên trên máy và ước tính chi phí sử dụng.

**Trước khi chuyển, hãy lưu công việc.** Ứng dụng thay đổi thông tin đăng nhập và cấu hình mà CLI sử dụng. Phiên đang chạy có thể vẫn dùng tài khoản cũ. Mỗi hồ sơ không phải là một môi trường làm việc riêng biệt.

```mermaid
flowchart LR
    A["Tài khoản CLI hiện tại"] --> C["Lưu thành hồ sơ"]
    B["Endpoint API tùy chỉnh"] --> C
    C --> D["Chuyển từ cửa sổ hoặc khay hệ thống"]
    D --> E["Mở phiên CLI mới"]
```

## Cài đặt trên Windows

Dùng Windows 10/11 x64. Tự cài các CLI chính thức cần quản lý và thêm vào `PATH`. Để biên dịch từ mã nguồn, cài Git và [Rust qua rustup](https://rustup.rs/), rồi chạy trong PowerShell:

```powershell
git clone https://github.com/sesshomaru996/AISwitching.git
cd AISwitching
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --release --locked
.\target\release\aiswitching.exe
```

Đặt `aiswitching.exe` ở thư mục cố định trước khi bật chạy cùng Windows. Biểu tượng và bản dịch được nhúng trong ứng dụng. Chạy bằng tài khoản Windows đã đăng nhập các CLI.

**Ngôn ngữ:** Mặc định là **English**. Trong **Settings → Language** (Cài đặt → Ngôn ngữ), chọn **English**, **Tiếng Việt** hoặc **Tự động**. Tự động chọn tiếng Việt khi ngôn ngữ vùng của người dùng Windows là tiếng Việt, tiếng Anh trong các trường hợp khác. Lựa chọn được lưu vào `settings.json` và áp dụng ngay cả cho tiêu đề và menu khay. Nội dung nhật ký cũ và đầu ra CLI không bị viết lại.

## Lưu và chuyển tài khoản

Nếu đã đăng nhập, chọn công cụ, bấm **Lưu tài khoản hiện tại** và kiểm tra tên gợi ý. Nếu chưa đăng nhập:

| Công cụ | Cách đăng nhập |
| --- | --- |
| Codex | Thêm tài khoản qua trình duyệt hoặc mã thiết bị, hoặc chạy `codex login` rồi lưu tài khoản hiện tại. Codex cần lưu thông tin đăng nhập dạng tệp. Nếu có tùy chọn chuyển từ `keyring`/`auto` sang `file`, ứng dụng sẽ sao lưu cấu hình trước khi đổi. Đăng nhập lại nếu cần. |
| Claude Code | Thêm tài khoản qua `claude auth login`. Nếu CLI không hỗ trợ lệnh này, nhập `/login` trong cửa sổ Claude riêng theo hướng dẫn. |
| agy | Lưu tài khoản cũ **trước khi** đăng nhập lại. Chạy `agy login` trong terminal, hoàn tất đăng nhập trên trình duyệt rồi bấm **Lưu tài khoản hiện tại**. Thao tác đăng nhập sẽ đổi tài khoản đang dùng trong CLI. |

**Nếu không lưu được agy:** Ứng dụng kiểm tra theo thứ tự: kho Windows Credential Manager `unified` (khi có tệp đánh dấu `antigravity-unified-session`), rồi đến mục Credential Manager kiểu cũ, và cuối cùng mới tới tệp token dự phòng cục bộ. Nếu mục trong Credential Manager bị lỗi đọc/giải mã, ứng dụng báo lỗi thay vì tự lùi về tệp cũ. Xem chi tiết trong hộp thoại báo lỗi khi lưu. Nếu phiên đang mở vẫn hiện tài khoản cũ, hãy lưu công việc rồi khởi động lại phiên đó. Thiếu email không đồng nghĩa với lỗi đăng nhập.

Luồng thêm tài khoản tích hợp của Codex và Claude dùng thư mục cấu hình tạm. Hồ sơ mới tạo theo cách này chưa được kích hoạt. Dùng ghi chú, nhãn màu, tìm kiếm hoặc lọc để phân biệt hồ sơ; sắp xếp theo tên, lần dùng gần nhất hoặc quota còn lại.

**Endpoint API:** Với Codex hoặc Claude Code, lưu cấu hình endpoint hiện tại hoặc thêm thủ công. Kiểm tra URL, mô hình và khóa trước khi chuyển vì CLI có thể gửi nội dung và thông tin xác thực đến máy chủ đó. Khi trở lại OAuth, ứng dụng gỡ các tùy chỉnh endpoint do mình quản lý. Biến môi trường bên ngoài vẫn có thể được ưu tiên.

Bấm **Chuyển** trên hồ sơ hoặc chọn từ khay hệ thống. Khi phát hiện hoạt động, bạn có thể hủy, chuyển rồi tự khởi động lại phiên, hoặc xem danh sách tiến trình và xác nhận đóng. Tiến trình chưa thoát có thể bị buộc dừng, gây mất dữ liệu chưa lưu. Nếu không xác minh được PID, hãy tự đóng CLI liên quan. Kiểm tra lại tài khoản trong **phiên CLI mới**.

## Theo dõi sử dụng

- **Quota:** Kiểm tra một hoặc tất cả hồ sơ đủ điều kiện. Tự kiểm tra mặc định tắt. Chọn tài khoản đang dùng hoặc tất cả hồ sơ OAuth, chu kỳ 5, 15, 30 hoặc 60 phút và ngưỡng cảnh báo. Nếu kiểm tra thất bại, ứng dụng giữ số liệu gần nhất và đánh dấu cũ ngay. Dữ liệu cũng được đánh dấu cũ sau một giờ hoặc khi đến kỳ đặt lại. Nếu hồ sơ không dùng đã hết hạn, hãy chuyển sang hồ sơ đó. Hướng dẫn màu vàng dành cho đăng nhập đang dùng; màu đỏ báo lỗi như mất mạng, HTTP 429 hoặc dữ liệu không hợp lệ.
  - **agy:** Chỉ kiểm tra hồ sơ đang dùng. Lệnh `agy usage --json` chạy ẩn tối đa 20 giây với đăng nhập thật để agy có thể tự làm mới. AISwitching đọc lại kho unified/legacy và chỉ lưu thay đổi khi xác minh được hồ sơ khớp.
  - **Claude Code:** Trong Cài đặt → Quota, `official_then_app` (mặc định) ưu tiên thông tin do Claude Code làm mới. Lệnh `auth status` chỉ xem trạng thái. Khi không có lệnh làm mới chính thức và token OAuth đang dùng đã hết hạn hoặc còn dưới hai phút, AISwitching có thể làm mới khi kiểm tra quota thủ công hoặc theo lịch. Hồ sơ không đang dùng và hồ sơ endpoint/API key không được tự làm mới. Chọn `official_only` để tắt bước ứng dụng tự làm mới, hoặc `off` để chỉ dùng bản đã lưu. Lựa chọn đã lưu được giữ nguyên.
  - App sao lưu thông tin đăng nhập và dữ liệu tài khoản bằng DPAPI. Bấm **Mở thư mục backup** trong Cài đặt để tìm bản sao. Claude Code không dùng chung khóa với ứng dụng nên việc làm mới đồng thời hoặc ghi file thất bại vẫn có thể khiến bạn phải đăng nhập lại. Nếu làm mới thất bại, hãy mở Claude Code một lần và đăng nhập lại nếu được yêu cầu trước khi kiểm tra quota.
- **Khay hệ thống:** Mặc định đóng cửa sổ chỉ thu ứng dụng xuống khay. Nhấp phải biểu tượng để xem quota, chuyển hồ sơ hoặc thoát. Điều chỉnh khởi động, hành vi khi đóng và thông báo trong Cài đặt.
- **Phiên:** Lọc theo công cụ, trạng thái hoặc từ khóa. Chọn phiên để xem dòng thời gian, mở thư mục dự án, sao chép lệnh tiếp tục nếu hỗ trợ hoặc xuất Markdown. Trạng thái chỉ là suy đoán. Log lớn có thể chỉ hiện phần gần nhất; agy thiếu bản ghi hội thoại có thể chỉ hiện thông tin tóm tắt. Xem [định dạng phiên](docs/SESSION_FORMATS.md).
- **Thống kê:** Lọc theo công cụ, hồ sơ, mô hình, dự án và ngày địa phương, tính cả hai đầu. Tuần bắt đầu thứ Hai. Bấm Làm mới để đọc thêm log. Tệp CSV/JSON trong `%APPDATA%\AISwitching\stats-*` chứa tên hồ sơ và đường dẫn dự án, không chứa hội thoại. Chỉnh bảng giá API trong Cài đặt (USD/triệu token, ưu tiên tiền tố mô hình dài nhất). Thiếu giá thì CSV để trống chi phí, JSON ghi `null`. Ước tính này **không phải** hóa đơn thuê bao hay quota máy chủ.

## Bảo mật và quyền riêng tư

Windows DPAPI bảo vệ bản chụp hồ sơ và bản sao lưu giao dịch trong `%APPDATA%\AISwitching`, **không mã hóa mọi tệp**. Thông tin mô tả hồ sơ, cài đặt, thống kê, tệp CLI và dữ liệu xuất có thể đọc được trên máy. Chức năng che bí mật có thể bỏ sót. Không chia sẻ thư mục dữ liệu, thông tin đăng nhập hay hội thoại gốc.

Để chuyển hồ sơ sang máy khác, dùng tính năng xuất/nhập kho mã hóa trong Cài đặt (`.aiswitch`, AES-256-GCM với PBKDF2-HMAC-SHA256). Dùng mật khẩu mạnh, riêng biệt và cất riêng. Chỉ nhập tệp đáng tin cậy. Xem [hướng dẫn báo lỗi bảo mật](SECURITY.md).

## Giới hạn đã biết

Chỉ hỗ trợ Windows và các định dạng lưu trữ CLI được mô tả trong tài liệu. Phiên bản CLI mới có thể thay đổi định dạng đăng nhập hoặc nhật ký. Việc chuyển tài khoản không di chuyển phiên đang chạy. Quota và thống kê lấy từ các nguồn khác nhau nên có thể không khớp.

## Chẩn đoán chỉ đọc

Trong PowerShell, chạy `.\aiswitching.exe --diagnose | Out-Host` để đợi bản báo cáo. Chương trình thoát với mã 0, không mở giao diện. Báo cáo liệt kê tên, kích thước và thời điểm sửa đổi (UTC) của các tệp Codex, Claude và agy, trạng thái/kích thước mục Credential Manager của agy, kho nguồn được chọn, trạng thái phân tích và email đã che (`a***@domain.com`). Chế độ này tuyệt đối không in token, không gọi mạng và không thay đổi đăng nhập.

Tệp rỗng `antigravity-unified-session` chỉ là dấu hiệu, không xác nhận tài khoản đang dùng. Tệp token cục bộ chỉ được dùng dự phòng khi cả hai kho Credential Manager đều không có và có thể thuộc tài khoản trước.

## Câu hỏi thường gặp và xử lý lỗi

**Vì sao vẫn là tài khoản cũ?** Khởi động lại CLI, kiểm tra thư mục cấu hình, biến môi trường và chế độ lưu tệp của Codex. Nếu không tìm thấy CLI, kiểm tra `PATH`, thoát hẳn AISwitching từ khay rồi mở lại.

**Vì sao không có quota?** Hồ sơ endpoint không có quota OAuth. Đăng nhập lại qua CLI chính thức nếu tài khoản hết hạn. Khi bị giới hạn tần suất, chờ trước khi thử lại. Ứng dụng không tự chuyển tài khoản khi hết quota.

**Vì sao thiếu thống kê?** Log có thể thiếu số token. Việc gán hồ sơ dựa vào lịch sử chuyển nên phiên trước mốc đầu có thể không rõ tài khoản. Để dựng lại chỉ mục hỏng, thoát hẳn ứng dụng rồi chỉ xóa `%APPDATA%\AISwitching\stats_index.json`.

**Chuyển không thành công thì sao?** Dừng các CLI đang ghi dữ liệu. Xem nhật ký và thư mục sao lưu từ thanh trạng thái. Nếu hoàn tác thất bại, giữ bản sao lưu và kiểm tra đăng nhập thực tế trước khi thử lại. Xóa hồ sơ không thu hồi thông tin xác thực ở phía nhà cung cấp.

## Đóng góp

Xem [CONTRIBUTING.md](CONTRIBUTING.md) để biết cách kiểm thử trên Windows, dịch giao diện, thêm công cụ và tạo dữ liệu giả lập.

Giấy phép: Chờ người duy trì quyết định.
