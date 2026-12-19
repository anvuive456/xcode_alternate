# Alternate Xcode

Bản đầu dành cho macOS, dùng GPUI Kit và SwiftUI qua AppKit. Cần Rust 1.100 qua rustup và bộ công cụ Apple có `xcrun swiftc` cùng macOS SDK.

- `cargo run` mở màn hình Welcome. Bấm **Open Project or Folder…** (⌘O) để chọn thư mục, `.xcodeproj`, `Package.swift` hoặc một file Swift. Danh sách **Recent Projects** bên phải mở lại project đã dùng, nút X trên mỗi dòng xoá project khỏi danh sách. Danh sách lưu ở `~/Library/Application Support/Alternate Xcode/recent-projects`.
- **⌘⇧W** hoặc nút Close Project trên navigator đóng project và quay về màn hình Welcome. Nếu còn file chưa lưu, ứng dụng hỏi xác nhận.
- `cargo run -- /path/to/project` hoặc `cargo run -- /path/to/View.swift` bỏ qua màn hình Welcome và mở thẳng. Nếu file có `#Preview`, bấm **⌘R** để chạy preview.
- **⌘S** lưu vào file đang mở. Hãy lưu trước khi đóng vì chưa có hộp thoại nhắc lưu.
- **⌘R** biên dịch nội dung hiện tại của file có `#Preview` trong thư mục tạm.

Chỉ chạy mã Swift bạn tin cậy. Mặc định preview chạy trong tiến trình phụ, nên crash không làm IDE thoát, nhưng tiến trình đó chưa có sandbox và có cùng quyền với tài khoản của bạn.

Pane chỉ xuất hiện cho file Swift có `#Preview { ... }`. View SwiftUI chạy trực tiếp, vì vậy nút bấm, ô nhập liệu và scroll có thể tương tác. Sau lần đầu bấm **⌘R**, preview tự biên dịch lại khi ngừng gõ khoảng 600 ms. Nếu build lỗi, pane giữ view từ lần build thành công gần nhất và Build Console hiển thị lỗi.

### Canvas

- **Tab preview.** Mỗi `#Preview("Tên")` là một tab dưới thanh công cụ. Chấm xanh đánh dấu preview đang chạy.
- **Kích thước.** Menu kích thước có Automatic (theo `traits:`), Fill Canvas, Size That Fits, các preset iPhone, iPad và cửa sổ Mac, và **Custom Size…** để nhập rộng × cao theo point. Nút xoay đổi chiều ngang/dọc. Khi view lớn hơn pane, canvas thu nhỏ để vừa và footer hiển thị kích thước cùng tỉ lệ.
- **Khung thiết bị.** Preset iPhone, iPad và cửa sổ Mac hiển thị trong khung máy. iPhone có viền, màn hình bo góc, Dynamic Island, thanh trạng thái 9:41 và thanh Home. iPhone SE có nút Home. iPad có viền và góc bo. Cửa sổ Mac có thanh tiêu đề với ba nút. Preview nhận safe area của thiết bị, nên nội dung tránh Dynamic Island và thanh Home như trên máy thật, và `ignoresSafeArea()` vẫn hoạt động. Khi xoay ngang, safe area chuyển sang hai bên. Bỏ chọn **Show Device Frame** trong menu kích thước để chỉ xem màn hình.
- **Preview traits.** Áp dụng `.defaultLayout`, `.sizeThatFitsLayout` và `.fixedLayout(width:height:)`. Trait khác như orientation hoặc `.modifier(...)` không bị bỏ qua im lặng: footer hiện biểu tượng cảnh báo và Build Console liệt kê trait chưa áp dụng.
- **Variants và cài đặt.** Nút lưới hiển thị song song biến thể Light/Dark hoặc Left-to-Right/Right-to-Left. Mỗi biến thể tương tác riêng. Hai nút Sun/Moon và Languages đổi color scheme và chiều layout mà không mất `@State`.
- **Ghim.** Nút Pin giữ canvas ở file hiện tại khi bạn chuyển sang file khác.
- **Reset State** tạo lại view từ bản build hiện tại, đưa `@State` về giá trị ban đầu.
- **Đích chạy.** Nút đầu thanh canvas chọn nơi chạy preview:
  - **My Mac** (mặc định): preview chạy trong tiến trình phụ `AlternatePreviewHost`. Tiến trình này vẽ view trong một panel không viền nằm đúng vị trí canvas và đi theo cửa sổ IDE khi di chuyển. Nếu preview crash (force unwrap, index ngoài mảng…), canvas báo lý do, IDE vẫn chạy, và bấm Run (⌘R) để khởi động lại. Tiến trình phụ được build một lần rồi lưu trong `~/Library/Caches/Alternate Xcode`.
  - Với target iOS, canvas mở sẵn khung iPhone 16. Một dòng nhắc cho biết preview đang dùng SwiftUI của macOS (Toggle hiện thành checkbox, không có thanh điều hướng iOS), kèm nút chạy trên simulator để xem đúng giao diện iOS.
  - **My Mac (in IDE process)**: chạy view ngay trong IDE như trước, nhanh hơn một chút nhưng crash sẽ làm IDE thoát.
  - **iOS Simulator**: danh sách lấy từ `xcrun simctl`. Preview được build thành app iOS nhỏ, ký ad-hoc, rồi cài và mở trên thiết bị. Simulator chạy ẩn, app Simulator không cần mở. Màn hình thiết bị hiện ngay trong canvas, trong khung máy, như canvas của Xcode. Bấm, kéo và cuộn bằng trackpad được chuyển thành thao tác chạm. Sau khi bấm vào màn hình, phím gõ được gửi tới thiết bị; bấm lại vào editor để gõ code. Nút Sun/Moon và menu **Dynamic Type** áp dụng ngay qua `simctl ui`. Sửa mã thì app được cài lại sau khi ngừng gõ, còn màn hình vẫn tiếp tục stream. Tính năng này dùng framework riêng CoreSimulator và SimulatorKit, giống Xcode. **Open Simulator App** mở app Simulator nếu cần nút Home hoặc xoay máy.
- **Selectable mode.** Bật nút Scan rồi bấm vào một view trong canvas. View được viền xanh, editor mở file và đặt con trỏ tại chuỗi tạo ra view đó, ví dụ `Text("Desk Notes")`. Cách tìm dựa vào nhãn accessibility của view, nên view không có chữ hay nhãn sẽ không tìm được.
- **Build theo target.** Preview đọc target thật:
  - Project Xcode: đọc `project.pbxproj`, gồm group thường và folder đồng bộ của Xcode 16 (có tính membership exceptions). Từ đó lấy file nguồn, resource, `SDKROOT`, deployment target, `SWIFT_VERSION`, `SWIFT_ACTIVE_COMPILATION_CONDITIONS` và `OTHER_SWIFT_FLAGS`.
  - Swift package: đọc `swift package dump-package`. Nếu target có dependency hoặc resource, app chạy `swift build --target` một lần để build dependency, rồi import và link chúng vào preview. `Bundle.module` dùng được. Dependency chỉ build lại khi file ngoài target thay đổi.
  - Không có project: dùng các file Swift trong thư mục chứa file.

  Thay đổi chưa lưu ở các tab khác được dùng khi build. `@main` và `#Preview` của file khác được bỏ qua. Sửa file khác trong cùng target cũng làm preview build lại. Nếu file khác không build được cho đích đang chọn, preview thử lại với riêng file đang xem.
- **Resource.** Asset catalog được biên dịch bằng `actool`, các resource khác được chép vào bundle của tiến trình phụ hoặc app iOS, nên `Image("Logo")` và `Color("Brand")` dùng được. Chế độ in IDE process không có resource.
- **Build Console.** Bấm dòng lỗi dạng `File.swift:12:5: error:` để mở file và đặt con trỏ tại vị trí đó. Nội dung `print()` của preview chạy trong tiến trình phụ cũng hiện ở đây.

Hiện chưa có: `PreviewModifier` qua `traits: .modifier(...)` (SwiftUI không có API công khai để áp dụng modifier ngoài Xcode), thiết bị iOS thật (cần ký bằng tài khoản developer), preview iOS cho package target có dependency, và hiển thị màn hình Simulator ngay trong canvas.

Chạy `cargo test` để kiểm tra nhận diện `#Preview`, đọc target, build cho macOS, tiến trình phụ (gồm crash có chủ ý), build app iOS và package có dependency. `cargo test -- --ignored` thêm một bài kiểm tra boot simulator thật, cài và mở preview.

## Project SwiftUI mẫu

| Platform | Project | Mở thư mục trong Alternate Xcode |
|---|---|---|
| macOS | [Desk Notes](examples/macOS/DeskNotes.xcodeproj) | `cargo run -- examples/macOS` |
| iOS | [Pocket Tasks](examples/iOS/PocketTasks.xcodeproj) | `cargo run -- examples/iOS` |

Mỗi project có target ứng dụng, scheme dùng chung, file `@main` và `ContentView.swift`. Mở file `.xcodeproj` rồi chọn **My Mac** cho Desk Notes hoặc một **iPhone Simulator** cho Pocket Tasks. Các file `project.yml` dùng để tạo lại project bằng XcodeGen.

Trong Alternate Xcode, chọn `ContentView.swift` rồi bấm **⌘R** để chạy `#Preview` tương tác trên macOS. Để kiểm tra Pocket Tasks với SDK iOS và iPhone Simulator, dùng scheme **PocketTasks** trong Xcode.

## Bố cục workspace

Kéo hai thanh chia dọc để chỉnh chiều rộng navigator, editor và SwiftUI Preview. Kéo thanh ngang giữa editor và Build Console để chỉnh chiều cao console. Hai nút ở hai đầu status bar điều khiển navigator (**⌘0**) và preview (**⌥⌘0**). **⌘J** ẩn hoặc hiện console. Console hiển thị output và lỗi của lần build preview gần nhất trong tab đang chọn.

## Navigator và tab

Chạy `cargo run -- /path/to/project` hoặc dùng **⌘O** để mở thư mục. Navigator hiển thị cây thư mục trên đĩa. Bấm thư mục để mở hoặc thu gọn, bấm file để mở tab, và bấm lại file để chọn tab đã có. Dùng nút Refresh Files khi cây thư mục thay đổi bên ngoài ứng dụng.

Dùng hai nút mũi tên ở đầu dải tab để lùi hoặc tiến qua các file đã mở. Hàng dưới dải tab hiển thị đường dẫn tương đối của file đang chọn.

**⌘0** ẩn hoặc hiện navigator. **⌘W** đóng tab đang chọn và hỏi xác nhận nếu file có thay đổi chưa lưu. Mỗi tab giữ buffer, vị trí con trỏ và trạng thái preview riêng khi chuyển qua lại.

## SourceKit-LSP

Kiểm tra toolchain bằng `xcrun --find sourcekit-lsp`. Editor tự khởi động server và gửi thay đổi chưa lưu.

- **Swift package, build server, compilation database:** root là thư mục gần nhất có `Package.swift`, cấu hình build server hoặc compilation database. SourceKit-LSP tự đọc các cấu hình này.
- **Project Xcode:** SourceKit-LSP không đọc được `.xcodeproj`. Editor lấy target của file từ `project.pbxproj` (danh sách file, SDK, deployment target, `SWIFT_VERSION`, compilation conditions) rồi sinh `compile_commands.json` trong `~/Library/Caches/Alternate Xcode/sourcekit`. Nhờ vậy kiểu khai báo ở file khác cùng target được nhận ra và F12 mở được file đó. Project không bị ghi thêm file nào. Thanh trạng thái hiện target đang dùng, ví dụ `SourceKit-LSP · Xcode target PocketTasks (iOS)`.
- **Thư mục không có project:** các file Swift trong cùng thư mục được xem là một module.
- **Thêm file mới vào target:** bấm ⌘⇧L để khởi động lại SourceKit-LSP với danh sách file mới.

| Phím | Lệnh |
|---|---|
| Ctrl+Space | Gợi ý mã |
| ⌘K | Xem kiểu và tài liệu của symbol |
| F12 | Đi tới định nghĩa |
| ⇧F12 | Tìm tham chiếu |
| ⌘⇧O | Liệt kê symbol trong file |
| ⌘T | Tìm symbol trong workspace đã được lập chỉ mục |
| ⌘⇧Space | Xem chữ ký hàm |
| F2 | Đổi tên symbol trong file hiện tại |
| ⌘. | Xem quick fixes cho vùng đang chọn |
| ⌥⇧F | Định dạng file |
| ⌘⇧L | Khởi động lại SourceKit-LSP |

Editor hiển thị chẩn đoán, semantic highlighting, inlay hints và màu do server cung cấp. Định nghĩa ở file khác mở trong tab của cùng workspace. Giao diện SDK dạng `.swiftinterface` mở ở chế độ chỉ đọc. Rename và quick fix áp dụng các chỉnh sửa trong file hiện tại và hỗ trợ Undo. Chỉnh sửa qua nhiều file, thao tác với file và lệnh refactor tùy biến của server chưa được áp dụng.
