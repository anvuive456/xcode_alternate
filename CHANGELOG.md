# Nhật ký thay đổi

Các thay đổi đáng chú ý của Alternate Xcode, bản mới nhất ở trên cùng. Số phiên bản theo [Semantic Versioning](https://semver.org/lang/vi/).

## 0.2.0 — 2026-12-22

### Thêm mới

- **Preview iOS ngay trong canvas.** Đích chạy mới **iOS (Canvas)** là mặc định cho target iOS. Preview được biên dịch cho Mac Catalyst và chạy như một tiến trình Mac dùng UIKit, nên canvas hiện giao diện iOS mà không cần boot Simulator hay tải runtime iOS. Kích thước, khung thiết bị, xoay, Variants, Selectable mode và Reset State hoạt động như với My Mac. Mã không build được cho Mac Catalyst tự chuyển sang Simulator.
- **Dependency của project Xcode.** Swift package gắn vào project (từ Git hoặc thư mục nội bộ) và target khác của cùng project mà target phụ thuộc, ví dụ framework, giờ được build và link vào preview trên My Mac, iOS (Canvas) và Simulator. Resource của package (`Bundle.module`) dùng được.
- **Completion cho module phụ thuộc.** SourceKit-LSP build các dependency trên ở nền rồi tự khởi động lại, nên `import` và completion của chúng hoạt động, kể cả với view model dùng kiểu từ module khác.
- **Tự cập nhật.** App kiểm tra bản phát hành mới khi mở và mỗi 6 giờ. Khi có bản mới, nút **Update** hiện ở góc phải thanh tiêu đề; bấm để tải, kiểm tra SHA-256 và chữ ký, thay app rồi khởi động lại.
- **Hỏi lưu khi đóng.** Đóng tab, đổi hoặc đóng project và thoát bằng ⌘Q dùng chung một hộp thoại với Save, Cancel và Discard Changes. Khi file đã đổi trên đĩa, có thêm **Compare** để xem khác biệt và **Save a Copy…**.
- **Trạng thái preview trên canvas.** Tên file được ghim hiện trên thanh canvas, và ⌘R cùng nút Run chạy preview của file đó. Khi tạm dừng tự cập nhật có dải **Auto-update paused** với nút Resume. Khi build lỗi mà còn preview cũ, canvas ghi rõ đang hiện bản thành công gần nhất.

### Thay đổi

- Build Console mặc định ẩn và tự mở khi build lỗi.
- Package chỉ khai báo iOS trong `platforms` được coi là target iOS. Swift package target có dependency hoặc resource giờ chạy được cả trên iOS (Canvas) và Simulator, không chỉ My Mac.
- Thanh navigator ẩn tên project khi trùng tên scheme.

### Sửa lỗi

- Completion trả về rỗng cho kiểu nằm ở file mới thêm vào target. SourceKit-LSP giờ tự khởi động lại khi danh sách file hoặc cờ biên dịch của target đổi, kể cả với folder đồng bộ của Xcode 16, mỗi khi bạn quay lại cửa sổ app hoặc bấm Refresh Files.
- File Swift nằm trong thư mục của một target nhưng chưa được project liệt kê không còn bị coi là module riêng.
- Preview trên My Mac vẽ lệch khỏi góc trên trái trước khi panel được đặt kích thước.

### Giới hạn đã biết

- iOS (Canvas) báo thiết bị là iPad, chưa có Dynamic Type, và bấm vào preview làm cửa sổ IDE tạm mất focus.
- Chưa hỗ trợ binary target (`.xcframework`) của package, mã Objective-C và resource của framework target phụ thuộc, target ở project khác trong workspace và `xcconfig`.
- Bản 0.1.0 chưa có tính năng tự cập nhật, nên cần tải bản này bằng tay một lần.

## 0.1.0 — 2026-12-20

Bản phát hành đầu tiên.

- Editor Swift với SourceKit-LSP: completion, đi tới định nghĩa, tìm tham chiếu, đổi tên, quick fix, định dạng và Wrap with.
- SwiftUI Preview tương tác theo target: My Mac trong tiến trình phụ hoặc trong IDE, và iOS Simulator hiển thị ngay trong canvas. Có kích thước và khung thiết bị, Variants, ghim, Reset State và Selectable mode.
- Đọc project Xcode và Swift package: navigator theo group của project, tab Project Settings, Signing & Capabilities, Build Settings, Build Phases và trình quản lý scheme.
- Trình soạn Asset Catalog cho image set, color set và app icon.
- Kiểm tra Xcode đã sẵn sàng khi mở app.
- Bản đóng gói universal cho macOS và trang web tải về.
