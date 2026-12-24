# AI Center

[English](README.md) · [Kiến trúc](docs/ARCHITECTURE.md) · [Lịch sử thay đổi](CHANGELOG.md)

![Biểu tượng AI Center](assets/icon/aiswitching-128.png)

AI Center là ứng dụng Windows giúp bạn lưu và chuyển tài khoản **Codex CLI**, **Claude Code** và **Antigravity (CLI: `agy`)**. Bạn có thể chọn hồ sơ từ cửa sổ hoặc khay hệ thống, kiểm tra quota, xem phiên trên máy và ước tính chi phí sử dụng.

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
.\target\release\ai-center.exe
```

Đặt `ai-center.exe` ở thư mục cố định trước khi bật chạy cùng Windows. Biểu tượng và bản dịch được nhúng trong ứng dụng. Chạy bằng tài khoản Windows đã đăng nhập các CLI.

**Ngôn ngữ:** Mặc định là **English**. Trong **Settings → General → Language** (Cài đặt → Chung → Ngôn ngữ), chọn **English**, **Tiếng Việt** hoặc **Tự động**. Tự động chọn tiếng Việt khi ngôn ngữ vùng của người dùng Windows là tiếng Việt, tiếng Anh trong các trường hợp khác. Lựa chọn được lưu vào `settings.json` và áp dụng ngay cả cho tiêu đề và menu khay. Nội dung nhật ký cũ và đầu ra CLI không bị viết lại.

## Kiểm tra tài khoản và endpoint

- **Antigravity**: khi kiểm tra quota tài khoản đang dùng, app ưu tiên gói do CLI báo. Nếu thiếu, app đối chiếu tài khoản đang dùng và đọc gói Antigravity từ một phiên ACP trống của CLI, không gửi prompt. Kết quả được lưu trong bộ nhớ tối đa một giờ. Gói Cloud Code không đại diện cho gói Google AI. Không suy đoán gói từ quota hay các gói được phép đăng ký.
- **Codex / Claude → Kiểm tra endpoint**: dùng trong biểu mẫu thêm endpoint hoặc trên hồ sơ đã lưu khi tắt chế độ riêng tư. Chỉ dùng URL tin cậy (HTTPS hoặc HTTP loopback). App gửi khóa đến URL này để lấy danh sách model và đối chiếu với yêu cầu không khóa. Không theo chuyển hướng hay chạy model. Dấu + chỉ danh sách chưa đầy đủ. Bấm model để điền vào biểu mẫu hoặc đổi model của hồ sơ đã lưu. Nếu hồ sơ đang dùng, app cập nhật cả cấu hình CLI trên máy. Dùng nút sao chép nếu chỉ cần mã model. Khi mở Hạn mức và tắt chế độ riêng tư, app kiểm tra endpoint đang dùng mỗi 5 phút mà không gửi khóa. HTTP 401 cho biết máy chủ có phản hồi, không kết luận khóa đã lưu bị lỗi.

## Điều hướng

**Hạn mức** hiển thị song song hạn mức 5 giờ và hạn mức tuần. Trục 7 ngày đánh dấu lúc đặt lại hạn mức tuần. Với Antigravity, ứng dụng chỉ dùng các hạn mức đang bật trong nhóm đầu tiên có dữ liệu để cảnh báo, dự báo và đề xuất chuyển tài khoản. Các nhóm khác chỉ để tham khảo trong phần chi tiết. Hãy kiểm tra lại nếu dữ liệu cũ chưa phân nhóm.

Thanh bên mở Hạn mức, Phiên, Thống kê, Truy cập từ xa và Cài đặt. Chọn tài khoản để xem chi tiết và mở menu **Thêm**. Nhấn Alt+← để quay lại. Trong Ctrl+K, dùng ↑/↓ để chọn, Enter để thực hiện và Esc để đóng.

Trong Cài đặt, **Chung** có chế độ riêng tư và thu gọn; **Hạn mức và lịch → Quy tắc chuyển tài khoản** có chiến lược và danh sách cho phép; **Thông báo** có cảnh báo phiên; **Dữ liệu** có nhật ký hoạt động, bản sao lưu và giá API.

Thống kê mặc định hiển thị 7 ngày qua. Chọn Tổng token, Phiên hoặc Quy đổi API để đổi biểu đồ. Giá trị API là ước tính, không phải hóa đơn. Mở Lọc để chọn tài khoản, mô hình hoặc dự án. Mở menu cạnh Xuất CSV để xuất JSON. Xem biểu đồ so sánh hai kỳ trong Chi tiết.

## Bắt đầu từ Hạn mức

- **Hạn mức → Nhập tài khoản trên máy** đọc một lần thông tin đăng nhập hiện tại của Codex, Claude Code và Antigravity, không hỏi tên. Ứng dụng thêm hoặc cập nhật tài khoản OAuth xác định được danh tính, kể cả khi đã hết hạn. Hồ sơ đã lưu trữ vẫn nằm trong mục lưu trữ. Ứng dụng kiểm tra quota cho cả tài khoản mới, đã cập nhật và không thay đổi, trừ khi nhà cung cấp đang tạm dừng kiểm tra. Ứng dụng bỏ qua dữ liệu dự phòng có thể đã cũ và tài khoản chưa xác định được danh tính. Với khóa API hoặc điểm cuối, hãy dùng **Lưu tài khoản hiện tại**.
- **Hạn mức → Nhập tài khoản trên máy → Xem đăng nhập cục bộ**: kiểm tra ba CLI, chọn các tài khoản mới rồi bấm **Nhập mục đã chọn**. Hoặc mở Hạn mức → **Thêm tài khoản** để chọn phương thức đăng nhập, hồ sơ API hoặc bản sao lưu. Khi bạn lưu trực tiếp một đăng nhập OAuth, app có thể kiểm tra quota ngay cả khi tắt lịch tự động.
- **Cài đặt → Tài khoản → Đăng nhập cục bộ**: bản cài mới mặc định **Tự động nhập**. Bản cũ giữ lựa chọn hiện có, hoặc dùng **Phát hiện và hỏi** nếu chưa có thiết lập này. Chế độ hỏi chỉ đồng bộ hồ sơ đã khớp. Tài khoản đã bỏ qua hoặc xóa sẽ không tự xuất hiện lại sau khi khởi động lại. Chọn **Vẫn nhập** để nhập lại. **Tự động nhập** chỉ lưu OAuth có định danh đủ mạnh, không phát hiện hết hạn và ổn định qua hai lần đọc. **Tắt** dừng kiểm tra nền. Không quét trình duyệt.
- **Đang dùng** là đăng nhập khớp trên máy ở lần kiểm tra cuối; **Đã chọn gần nhất** là lựa chọn trước đó. Đăng xuất CLI không xóa hồ sơ. Trong **Chi tiết**, xem nguồn, hạn đăng nhập, lịch sử quota, các phiên và thống kê; có thể ghim, đặt nhóm hoặc lưu trữ. Dùng **Đã lưu trữ → Chi tiết → Khôi phục** để hoàn tác. Xóa thật không có nút hoàn tác.
- **Ctrl+K** tìm trang, phiên, lệnh và tài khoản. Nhấp trái biểu tượng khay để xem nhanh số phiên, quota và chọn tài khoản; nhấp đúp mở cửa sổ, nhấp phải mở menu đầy đủ. Chế độ riêng tư che thông tin trên giao diện, không mã hóa dữ liệu đã ghi.
- **Phiên**: xem trực tiếp, theo dự án hoặc lịch sử. Chọn phiên để đọc hội thoại, dòng thời gian, mức sử dụng, lỗi và chi tiết. Tên riêng, thẻ và mục đã lưu trữ không sửa log CLI. Tùy chỉnh thông báo, giờ yên lặng và thời gian tối thiểu trong Cài đặt.
- **Thống kê**: chọn cột thời gian, ô lịch hoặc liên kết phiên để mở các phiên liên quan. Bảng xếp hạng thay đổi theo chỉ số; so sánh kỳ trước và nhận xét được tính tại máy. Xem [cách tính và giới hạn](docs/STATISTICS.md).
- **Hiện phiên WSL** trong Cài đặt → Chung mặc định tắt. Bật để xem và xuất các đoạn hội thoại gần đây từ những bản phân phối WSL đang chạy. Remote cũng hiển thị các phiên này. Phiên WSL chỉ cho phép đọc, không hỗ trợ tiếp tục phiên, mở thư mục dự án, gửi tin hoặc mở terminal. Thống kê không lập chỉ mục nhật ký WSL.
- **Phiên → Chi tiết → Mở bằng hồ sơ**: chọn hồ sơ Codex/Claude, lưu mặc định cho dự án nếu muốn rồi mở terminal mới. Mỗi lần mở có thư mục cấu hình riêng trong instances; không phải sandbox. Chỉ dùng với dự án tin cậy. Không mở đồng thời hai terminal độc lập từ cùng hồ sơ. Đóng terminal trước khi thoát app để dọn tệp đăng nhập. Log, bản sao do CLI tạo hoặc dữ liệu khi ứng dụng gặp sự cố có thể còn trên máy. Không hỗ trợ Antigravity ở chế độ này.

## Lưu và chuyển tài khoản

Nếu đã đăng nhập, chọn công cụ, bấm **Lưu tài khoản hiện tại** và kiểm tra tên gợi ý. Nếu chưa đăng nhập:

| Công cụ | Cách đăng nhập |
| --- | --- |
| Codex | Thêm tài khoản qua trình duyệt hoặc mã thiết bị, hoặc chạy `codex login` rồi lưu tài khoản hiện tại. Codex cần lưu thông tin đăng nhập dạng tệp. Nếu có tùy chọn chuyển từ `keyring`/`auto` sang `file`, ứng dụng sẽ sao lưu cấu hình trước khi đổi. Đăng nhập lại nếu cần. |
| Claude Code | Thêm tài khoản qua `claude auth login`. Nếu CLI không hỗ trợ lệnh này, nhập `/login` trong cửa sổ Claude riêng theo hướng dẫn. |
| Antigravity | Lưu tài khoản cũ **trước khi** đăng nhập lại. Chạy `agy login` trong terminal, hoàn tất đăng nhập trên trình duyệt rồi bấm **Lưu tài khoản hiện tại**. Thao tác đăng nhập sẽ đổi tài khoản đang dùng trong CLI. |

**Nếu không lưu được Antigravity:** Ứng dụng kiểm tra theo thứ tự: kho Windows Credential Manager `unified` (khi có tệp đánh dấu `antigravity-unified-session`), rồi đến mục Credential Manager kiểu cũ, và cuối cùng mới tới tệp token dự phòng cục bộ. Nếu mục trong Credential Manager bị lỗi đọc/giải mã, ứng dụng báo lỗi thay vì tự lùi về tệp cũ. Xem chi tiết trong hộp thoại báo lỗi khi lưu. Nếu phiên đang mở vẫn hiện tài khoản cũ, hãy lưu công việc rồi khởi động lại phiên đó. Thiếu email không đồng nghĩa với lỗi đăng nhập.

Luồng thêm tài khoản tích hợp của Codex và Claude dùng thư mục cấu hình tạm. Hồ sơ mới tạo theo cách này chưa được kích hoạt. Dùng ghi chú, nhãn màu, tìm kiếm hoặc lọc để phân biệt hồ sơ; sắp xếp theo tên, lần dùng gần nhất hoặc quota còn lại.

**Endpoint API:** Với Codex hoặc Claude Code, lưu cấu hình endpoint hiện tại hoặc thêm thủ công. Kiểm tra URL, mô hình và khóa trước khi chuyển vì CLI có thể gửi nội dung và thông tin xác thực đến máy chủ đó. Khi trở lại OAuth, ứng dụng gỡ các tùy chỉnh endpoint do mình quản lý. Biến môi trường bên ngoài vẫn có thể được ưu tiên.

Bấm **Chuyển** trên hồ sơ hoặc chọn từ khay hệ thống. Mặc định, tài khoản được chuyển ngay. Nếu chưa lưu tài khoản OAuth đang dùng, bạn có thể lưu rồi chuyển, chuyển mà không lưu hoặc hủy. Thông báo sau khi chuyển cho biết số phiên ước tính vẫn dùng tài khoản trước. Nút **Hoàn tác** giúp trở về hồ sơ đã lưu trước đó trong 60 giây, trừ khi bạn đã chuyển lần nữa trên cùng công cụ hoặc thông tin đăng nhập đã thay đổi.

Thiết lập **Hỏi mỗi lần** cũ được đổi sang chuyển ngay một lần duy nhất. Để bật lại, vào **Cài đặt → Tài khoản → Tiến trình đang chạy khi chuyển tài khoản → Hỏi mỗi lần**. Chế độ đóng tiến trình không thay đổi. Khi được hỏi, bạn có thể hủy, tự khởi động lại phiên hoặc xem danh sách tiến trình và xác nhận đóng. Tiến trình chưa thoát có thể bị buộc dừng, gây mất dữ liệu chưa lưu. Nếu không xác minh được PID, hãy tự đóng CLI liên quan. Kiểm tra lại tài khoản trong **phiên CLI mới**.

## Theo dõi sử dụng

- **Quota:** Kiểm tra một hồ sơ hoặc chọn **Kiểm tra tất cả** để kiểm tra mọi tài khoản OAuth đủ điều kiện. Phạm vi đã chọn chỉ áp dụng cho lịch tự động. Kiểm tra tự động mặc định tắt. Chọn chu kỳ cơ sở 5, 15, 30 hoặc 60 phút. Lịch linh hoạt dùng chu kỳ này khi CLI chạy, 5 phút nếu hạn mức thấp, ít nhất 30 phút khi không hoạt động và ít nhất 60 phút cho hồ sơ dự phòng. Ứng dụng kiểm tra lại sau khi đặt lại hạn mức. Tắt lịch linh hoạt để dùng chu kỳ cố định. Lỗi làm chậm lịch của hồ sơ đó; HTTP 429 tạm dừng kiểm tra thủ công lẫn tự động cho cả công cụ ít nhất 30 phút, lâu hơn khi máy chủ yêu cầu. Nếu kiểm tra thất bại, ứng dụng giữ số liệu thành công gần nhất và đánh dấu cũ. Dữ liệu cũng được đánh dấu cũ sau một giờ hoặc khi đến kỳ đặt lại.
  - **Lịch sử:** Chi tiết tài khoản hiển thị tối đa 512 lần đo mỗi hồ sơ trong 30 ngày kiểm tra gần nhất. Để ước tính thời điểm cạn hạn mức cần biết thời điểm đặt lại và có ít nhất ba lần đo trong ít nhất mười phút gần đây cho thấy hạn mức giảm trong cùng kỳ. Đây chỉ là dự báo.
  - **Chuyển hồ sơ:** Mặc định chỉ gợi ý. Hồ sơ thay thế phải có kết quả kiểm tra mới, thành công, còn đủ hạn mức ở mọi kỳ tương ứng. Cần kiểm tra cả hồ sơ dự phòng vì lịch chỉ dành cho tài khoản đang dùng không cập nhật các hồ sơ này. Ngưỡng hạn mức thấp áp dụng cho gợi ý kể cả khi tắt thông báo. Mặc định chỉ xét cùng nhóm. Chế độ thủ công tắt gợi ý. Chế độ hỏi yêu cầu xác nhận. Chế độ tự động thay đổi **đăng nhập CLI trên máy cho phiên mới** khi cả hồ sơ nguồn lẫn đích đã được chọn rõ ràng và xác minh danh tính; không áp dụng cho Antigravity, khi còn phiên đang chạy hoặc không kiểm tra được tiến trình. Chỉ sử dụng tài khoản được phép và tuân thủ điều khoản của nhà cung cấp.
  - **Antigravity:** Tài khoản đang dùng được kiểm tra bằng lệnh `agy usage --json` chạy ẩn tối đa 20 giây để Antigravity có thể tự làm mới đăng nhập. AI Center đọc lại kho unified/legacy và chỉ lưu thay đổi khi xác minh được hồ sơ khớp. Các tài khoản đã lưu khác cũng được kiểm tra như vậy trong một thư mục tạm riêng, xóa ngay sau đó, không chạm login đang dùng. Nếu một lần kiểm tra làm đổi login đang dùng, AI Center ngừng kiểm tra các tài khoản khác và báo cho bạn.
  - **Claude Code:** Trong Cài đặt → Tài khoản, `official_then_app` (mặc định) ưu tiên thông tin do Claude Code làm mới. Lệnh `auth status` chỉ xem trạng thái. Khi không có lệnh làm mới chính thức và token OAuth đang dùng đã hết hạn hoặc còn dưới hai phút, AI Center có thể làm mới khi kiểm tra quota thủ công hoặc theo lịch. Hồ sơ OAuth không dùng cũng áp dụng mốc hai phút nhưng chỉ được cập nhật trong kho. Ứng dụng bỏ qua thông tin đăng nhập dùng chung với phiên hiện tại, phiên CLI riêng hoặc hồ sơ đã lưu khác. Mỗi hồ sơ chỉ được thử một lần trong 10 phút, kể cả sau khi khởi động lại. Khi thấy **Cần đăng nhập lại**, hãy cập nhật hồ sơ đã lưu. Hồ sơ endpoint/API key không được tự làm mới. Chọn `official_only` để tắt bước ứng dụng tự làm mới, hoặc `off` để chỉ dùng bản đã lưu. Lựa chọn đã lưu được giữ nguyên.
  - App sao lưu thông tin đăng nhập và dữ liệu tài khoản bằng DPAPI. Bấm **Mở thư mục backup** trong Cài đặt → Dữ liệu để tìm bản sao. Claude Code không dùng chung khóa với ứng dụng nên việc làm mới đồng thời hoặc ghi file thất bại vẫn có thể khiến bạn phải đăng nhập lại. Nếu làm mới thất bại, hãy mở Claude Code một lần và đăng nhập lại nếu được yêu cầu trước khi kiểm tra quota.
- **Khay hệ thống:** Mặc định đóng cửa sổ chỉ thu ứng dụng xuống khay. Nhấp phải biểu tượng để xem quota, chuyển hồ sơ hoặc thoát. Điều chỉnh khởi động, hành vi khi đóng và thông báo trong Cài đặt.
- **Phiên:** **Đang làm** (mặc định) gồm các lượt đang chạy hoặc không rõ trạng thái. **Chờ duyệt** tách riêng yêu cầu cấp quyền hoặc phản hồi. **Đang mở** gồm các phiên rảnh còn lại, **Đã xong** gồm cả phiên dừng giữa chừng, còn **Tất cả phiên** gộp cả bốn nhóm. Phiên được xác nhận còn mở không hết hạn vì im lặng. Khi thiếu bằng chứng, lượt đang chạy chuyển sang **Không rõ** sau 2 phút và phiên kết thúc sau 30 phút. Phiên kết thúc ngay khi xác nhận tiến trình đã thoát. Lọc theo công cụ, trạng thái hoặc từ khóa. Chọn phiên để xem dòng thời gian, mở thư mục dự án, sao chép lệnh tiếp tục nếu hỗ trợ hoặc xuất Markdown. Trạng thái chỉ là suy đoán. Log lớn có thể chỉ hiện phần gần nhất; Antigravity thiếu bản ghi hội thoại có thể chỉ hiện thông tin tóm tắt. Xem [định dạng phiên](docs/SESSION_FORMATS.md).
  - **Dòng thời gian:** Mở nhóm thao tác trong hội thoại để xem đầu vào, kết quả và dữ liệu chi tiết. Chọn thẻ Dòng thời gian trên Desktop hoặc nút biểu đồ trên Remote để tìm kiếm trong lịch sử đã tải, lọc lỗi và chọn từng thanh. Chế độ thứ tự xếp đều các bước, chế độ thời lượng thu gọn khoảng chờ, còn thời gian thực giữ nguyên khoảng chờ. Ứng dụng không tự ước tính mốc giờ bị thiếu. Bật theo dõi trực tiếp để trở về hoạt động mới nhất.
  - **Giám sát:** Danh sách phiên phân biệt công cụ đang chạy và công cụ gần nhất. Mở menu tác nhân để chuyển sang phiên Codex con có liên kết trong cùng instance. Chế độ riêng tư ẩn phần xem trước và liên kết này, nhưng không ẩn nội dung hội thoại trên Remote.
- **Thống kê:** Lọc theo công cụ, hồ sơ, mô hình, dự án và ngày địa phương, tính cả hai đầu. Tuần bắt đầu thứ Hai. Chọn **Lọc → Làm mới** để đọc thêm log hoặc **Lọc → Giá API** để sửa giá. Tệp CSV/JSON trong `%APPDATA%\AISwitching\stats-*` chứa tên hồ sơ và đường dẫn dự án, không chứa hội thoại. Trong **Cài đặt → Dữ liệu → Giá API**, bấm **Cập nhật giá API** để tải bảng giá LiteLLM hoặc bật tự cập nhật mỗi 24 giờ. Chọn một dòng từ bảng để sửa giá riêng cho đúng model đó; xóa dòng sửa để dùng lại giá tự động. Với giá tự nhập (USD/triệu token), tiền tố khớp dài nhất được ưu tiên. Thiếu giá thì CSV để trống chi phí, JSON ghi `null`. Ước tính này **không phải** hóa đơn thuê bao hay quota máy chủ.

## Truy cập từ xa

Bật máy chủ, chọn quyền rồi nhấn **Ghép thiết bị** bên cạnh địa chỉ LAN hoặc Tailscale mà điện thoại truy cập được. Quét QR hoặc nhập mã PIN tám chữ số. Mã dùng một lần, hết hạn sau năm phút hoặc năm lần thử. Nhấn **Thu hồi** trong danh sách thiết bị để ngắt quyền. Trong **Nâng cao**, danh sách thư mục trống cho phép dùng mọi thư mục.

**Dừng máy chủ** tắt truy cập web cho đến khi bạn bật lại, hủy tác vụ từ xa đang chạy hoặc chờ và đóng các terminal web. Tác vụ trên Desktop và CLI mở độc lập vẫn chạy.

## Bảo mật và quyền riêng tư

Windows DPAPI bảo vệ bản chụp hồ sơ và bản sao lưu giao dịch trong `%APPDATA%\AISwitching`, **không mã hóa mọi tệp**. Thông tin mô tả hồ sơ, cài đặt, thống kê, tệp CLI và dữ liệu xuất có thể đọc được trên máy. Chức năng che bí mật có thể bỏ sót. Không chia sẻ thư mục dữ liệu, thông tin đăng nhập hay hội thoại gốc.

Để chuyển hồ sơ sang máy khác, dùng tính năng xuất/nhập kho mã hóa trong Cài đặt → Dữ liệu (`.aiswitch`, AES-256-GCM với PBKDF2-HMAC-SHA256). Dùng mật khẩu mạnh, riêng biệt và cất riêng. Chỉ nhập tệp đáng tin cậy. Xem [hướng dẫn báo lỗi bảo mật](SECURITY.md).

## Giới hạn đã biết

Chỉ hỗ trợ Windows và các định dạng lưu trữ CLI được mô tả trong tài liệu. Phiên bản CLI mới có thể thay đổi định dạng đăng nhập hoặc nhật ký. Việc chuyển tài khoản không di chuyển phiên đang chạy. Quota và thống kê lấy từ các nguồn khác nhau nên có thể không khớp.

## Chẩn đoán chỉ đọc

Trong PowerShell, chạy `.\ai-center.exe --diagnose | Out-Host` để đợi bản báo cáo. Chương trình thoát với mã 0, không mở giao diện. Báo cáo liệt kê tên, kích thước và thời điểm sửa đổi (UTC) của các tệp Codex, Claude và Antigravity, trạng thái/kích thước mục Credential Manager của Antigravity, kho nguồn được chọn, trạng thái phân tích và email đã che (`a***@domain.com`). Chế độ này tuyệt đối không in token, không gọi mạng và không thay đổi đăng nhập.

Tệp rỗng `antigravity-unified-session` chỉ là dấu hiệu, không xác nhận tài khoản đang dùng. Tệp token cục bộ chỉ được dùng dự phòng khi cả hai kho Credential Manager đều không có và có thể thuộc tài khoản trước.

## Câu hỏi thường gặp và xử lý lỗi

**Vì sao vẫn là tài khoản cũ?** Khởi động lại CLI, kiểm tra thư mục cấu hình, biến môi trường và chế độ lưu tệp của Codex. Nếu không tìm thấy CLI, kiểm tra `PATH`; CLI vừa cài được nhận mà không cần mở lại AI Center. Nếu chỉ có Claude Desktop, ứng dụng hiện tài khoản và mức dùng ghi nhận gần nhất, nhưng không lưu hay chuyển được đăng nhập của Desktop.

**Vì sao không có quota?** Hồ sơ endpoint không có quota OAuth. Đăng nhập lại qua CLI chính thức nếu tài khoản hết hạn và cập nhật hồ sơ đã lưu. Lịch kiểm tra tạm dừng khi hết hạn cho tới khi hồ sơ thay đổi. Có thể kiểm tra thủ công sau khi đăng nhập lại, nhưng vẫn phải chờ nếu máy chủ giới hạn tần suất.

**Vì sao thiếu thống kê?** Log có thể thiếu số token. Việc gán hồ sơ dựa vào lịch sử chuyển nên phiên trước mốc đầu có thể không rõ tài khoản. Để dựng lại chỉ mục hỏng, thoát hẳn ứng dụng rồi chỉ xóa `%APPDATA%\AISwitching\stats_index.json`.

**Chuyển không thành công thì sao?** Dừng các CLI đang ghi dữ liệu. Xem nhật ký và thư mục sao lưu từ thanh trạng thái. Nếu hoàn tác thất bại, giữ bản sao lưu và kiểm tra đăng nhập thực tế trước khi thử lại. Xóa hồ sơ không thu hồi thông tin xác thực ở phía nhà cung cấp.

## Đóng góp

Xem [CONTRIBUTING.md](CONTRIBUTING.md) để biết cách kiểm thử trên Windows, dịch giao diện, thêm công cụ và tạo dữ liệu giả lập.

Giấy phép: Chờ người duy trì quyết định.

## Phông chữ

AI Center tích hợp IBM Plex Sans và IBM Plex Mono theo [Giấy phép phông chữ mở SIL 1.1](assets/fonts/OFL.txt). Xem [nguồn phông chữ và mã kiểm tra](assets/fonts/README.md).
