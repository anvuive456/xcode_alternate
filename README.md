# Alternate Xcode

Bản đầu dành cho macOS, dùng GPUI Kit và SwiftUI qua AppKit. Để build cần Rust 1.100 qua rustup và Xcode.

Người dùng chỉ cần cài **Xcode**. App dùng trình biên dịch Swift, SDK, SourceKit-LSP, `actool` và iOS Simulator của Xcode qua `xcrun`. Command Line Tools không đủ vì thiếu iOS SDK, `actool` và Simulator. Nếu `xcode-select` đang trỏ vào Command Line Tools, app tự dùng Xcode đã cài mà không cần `sudo`. Khi mở, app kiểm tra Xcode và hiện thông báo nếu:

- chưa cài Xcode: nút **Get Xcode** mở trang Xcode trên App Store;
- Xcode chưa chấp nhận license hoặc chưa cài thành phần lần đầu: nút **Open Xcode** mở Xcode để hoàn tất;
- Xcode được cài sau khi app đã mở: nút **Restart** khởi động lại app.

App tự kiểm tra lại khi cửa sổ được kích hoạt lại, hoặc khi bấm **Check Again**. Preview iOS mặc định chạy ngay trong canvas và không cần runtime iOS. Preview trên iOS Simulator còn cần runtime iOS, tải trong Xcode → Settings → Components.

- `cargo run` mở màn hình Welcome. Bấm **Open Project or Folder…** (⌘O) để chọn thư mục, `.xcodeproj`, `Package.swift` hoặc một file Swift. Danh sách **Recent Projects** bên phải mở lại project đã dùng, nút X trên mỗi dòng xoá project khỏi danh sách. Danh sách lưu ở `~/Library/Application Support/Alternate Xcode/recent-projects`.
- **⌘⇧W** hoặc nút Close Project trên navigator đóng project và quay về màn hình Welcome. Nếu còn file chưa lưu, ứng dụng hỏi xác nhận.
- `cargo run -- /path/to/project` hoặc `cargo run -- /path/to/View.swift` bỏ qua màn hình Welcome và mở thẳng. Nếu file có `#Preview`, bấm **⌘R** để chạy preview.
- **⌘S** lưu vào file đang mở. Khi đóng tab, đổi project hoặc thoát bằng **⌘Q**, app hỏi lưu các thay đổi. Nếu file đã thay đổi trên đĩa, chọn **Compare** để xem khác biệt hoặc **Save a Copy…** để lưu vào file mới.
- **⌘R** biên dịch nội dung hiện tại của file có `#Preview` trong thư mục tạm.

Chỉ chạy mã Swift bạn tin cậy. Mặc định preview chạy trong tiến trình phụ, nên crash không làm IDE thoát, nhưng tiến trình đó chưa có sandbox và có cùng quyền với tài khoản của bạn.

Pane chỉ xuất hiện cho file Swift có `#Preview { ... }`. View SwiftUI chạy trực tiếp, vì vậy nút bấm, ô nhập liệu và scroll có thể tương tác. Sau lần đầu bấm **⌘R**, preview tự biên dịch lại khi ngừng gõ khoảng 600 ms. Nếu build lỗi, pane giữ view từ lần build thành công gần nhất và Build Console hiển thị lỗi.

### Canvas

- **Tab preview.** Mỗi `#Preview("Tên")` là một tab dưới thanh công cụ. Chấm xanh đánh dấu preview đang chạy.
- **Kích thước.** Menu kích thước có Automatic (theo `traits:`), Fill Canvas, Size That Fits, các preset iPhone, iPad và cửa sổ Mac, và **Custom Size…** để nhập rộng × cao theo point. Nút xoay đổi chiều ngang/dọc. Khi view lớn hơn pane, canvas thu nhỏ để vừa và footer hiển thị kích thước cùng tỉ lệ.
- **Khung thiết bị.** Preset iPhone, iPad và cửa sổ Mac hiển thị trong khung máy. iPhone có viền, màn hình bo góc, Dynamic Island, thanh trạng thái 9:41 và thanh Home. iPhone SE có nút Home. iPad có viền và góc bo. Cửa sổ Mac có thanh tiêu đề với ba nút. Preview nhận safe area của thiết bị, nên nội dung tránh Dynamic Island và thanh Home như trên máy thật, và `ignoresSafeArea()` vẫn hoạt động. Khi xoay ngang, safe area chuyển sang hai bên. Bỏ chọn **Show Device Frame** trong menu kích thước để chỉ xem màn hình.
- **Preview traits.** Áp dụng `.defaultLayout`, `.sizeThatFitsLayout` và `.fixedLayout(width:height:)`. Trait khác như orientation hoặc `.modifier(...)` không bị bỏ qua im lặng: footer hiện biểu tượng cảnh báo và Build Console liệt kê trait chưa áp dụng.
- **Variants và cài đặt.** Nút lưới hiển thị song song biến thể Light/Dark hoặc Left-to-Right/Right-to-Left. Mỗi biến thể tương tác riêng. Hai nút Sun/Moon và Languages đổi color scheme và chiều layout mà không mất `@State`.
- **Ghim.** Nút Pin giữ canvas ở file hiện tại khi bạn chuyển sang file khác. Tên file ghim hiện trên thanh canvas. **⌘R** và **Run** cùng chạy preview của file đó.
- **Reset State** tạo lại view từ bản build hiện tại, đưa `@State` về giá trị ban đầu.
- **Đích chạy.** Nút đầu thanh canvas chọn nơi chạy preview:
  - **My Mac** (mặc định): preview chạy trong tiến trình phụ `AlternatePreviewHost`. Tiến trình này vẽ view trong một panel không viền nằm đúng vị trí canvas và đi theo cửa sổ IDE khi di chuyển. Nếu preview crash (force unwrap, index ngoài mảng…), canvas báo lý do, IDE vẫn chạy, và bấm Run (⌘R) để khởi động lại. Tiến trình phụ được build một lần rồi lưu trong `~/Library/Caches/Alternate Xcode`.
  - **iOS (Canvas)** (mặc định cho target iOS): preview được biên dịch cho Mac Catalyst và chạy trong tiến trình phụ `AlternateCanvasHost`, một tiến trình Mac dùng UIKit. Canvas hiện giao diện iOS (thanh điều hướng, Toggle dạng công tắc, Form bo góc) mà không cần boot simulator hay tải runtime iOS. Kích thước, khung thiết bị, xoay, Variants, Light/Dark, chiều layout, Reset State và Selectable mode hoạt động như với My Mac. Khung iPhone dùng size class compact, khung iPad dùng regular. Preview crash không làm IDE thoát. Giới hạn: thiết bị báo là iPad (`UIDevice.current.userInterfaceIdiom == .pad`), bấm vào preview sẽ kích hoạt tiến trình phụ nên cửa sổ IDE tạm mất focus cho tới khi bạn bấm lại vào IDE, và chưa có Dynamic Type.
  - **Tự chuyển sang Simulator.** Mã không biên dịch được cho Mac Catalyst (API có ghi `unavailable in Mac Catalyst`, framework chỉ có trên iOS như ActivityKit, hoặc framework nhị phân thiếu bản Catalyst) làm preview tự chuyển sang iPhone Simulator (ưu tiên máy đang boot) và build lại. Build Console ghi lý do. Lỗi thông thường trong mã không gây chuyển đích. Chọn lại iOS (Canvas) trong menu đích để thử lại.
  - Nếu bạn chọn My Mac cho target iOS, canvas mở khung iPhone 16 kèm dòng nhắc rằng preview đang dùng SwiftUI của macOS (Toggle hiện thành checkbox, không có thanh điều hướng iOS) và nút **Show as iOS** để quay lại iOS (Canvas).
  - **My Mac (in IDE process)**: chạy view ngay trong IDE như trước, nhanh hơn một chút nhưng crash sẽ làm IDE thoát.
  - **iOS Simulator**: danh sách lấy từ `xcrun simctl`. Simulator chạy ẩn, không cần mở app Simulator. Màn hình thiết bị hiện ngay trong canvas, trong khung máy, như canvas của Xcode. Bấm, kéo và cuộn bằng trackpad được chuyển thành thao tác chạm. Sau khi bấm vào màn hình, phím gõ được gửi tới thiết bị; bấm lại vào editor để gõ code. Nút Sun/Moon và menu **Dynamic Type** áp dụng ngay qua `simctl ui`. Một app preview được cài lên simulator **một lần**. Mỗi lần sửa, preview được biên dịch thành dylib, chép vào thư mục dữ liệu của app, và app thay view gốc mà không khởi động lại: không chớp màn hình, khoảng 0,05 giây sau khi biên dịch xong. `@State` được đặt lại sau mỗi lần sửa. Swift không gỡ được dylib đã nạp, nên mỗi lần sửa app preview tốn thêm khoảng 0,4 MB bộ nhớ. Khi vượt 350 MB (khoảng 700 lần sửa), app tự khởi động lại một lần và chỉ nạp bản mới nhất. Tính năng này dùng framework riêng CoreSimulator và SimulatorKit, giống Xcode. **Open Simulator App** mở app Simulator nếu cần nút Home hoặc xoay máy.
- **Selectable mode.** Bật nút Scan rồi bấm vào một view trong canvas. View được viền xanh, editor mở file và đặt con trỏ tại chuỗi tạo ra view đó, ví dụ `Text("Desk Notes")`. Cách tìm dựa vào nhãn accessibility của view, nên view không có chữ hay nhãn sẽ không tìm được.
- **Biên dịch nhanh.** Các file khác của target được biên dịch một lần thành module (`-enable-testing`, preview dùng qua `@testable import`) và cache trong `~/Library/Caches/Alternate Xcode/modules`. Mỗi lần sửa chỉ biên dịch lại file đang xem. Với target 40 file, mỗi lần sửa giảm từ khoảng 6,2 giây xuống 0,3 giây. Module chỉ build lại khi các file khác thay đổi. Kiểu khai báo trong file đang sửa che kiểu trùng tên trong module, nên preview luôn dùng code mới nhất. Nếu không build được bằng module, app tự biên dịch tất cả cùng lúc như trước.
- **Build theo target.** Preview đọc target thật:
  - Project Xcode: đọc `project.pbxproj`, gồm group thường và folder đồng bộ của Xcode 16 (có tính membership exceptions). Từ đó lấy file nguồn, resource, `SDKROOT`, deployment target, `SWIFT_VERSION`, `SWIFT_ACTIVE_COMPILATION_CONDITIONS` và `OTHER_SWIFT_FLAGS`.
  - Dependency của project Xcode: Swift package gắn vào project (từ Git hoặc thư mục nội bộ) được build bằng SwiftPM qua một package sinh tự động trong `~/Library/Caches/Alternate Xcode/packages`, theo các phiên bản Xcode đã chốt trong `Package.resolved` nếu có. Target khác của cùng project mà target phụ thuộc, ví dụ framework, được biên dịch thành module riêng theo tên của nó. Cả hai chạy được trên My Mac, iOS (Canvas) và Simulator, và resource của package (`Bundle.module`) dùng được. Lần build đầu cần mạng để tải package từ Git và có thể mất vài phút; các lần sau chỉ build lại khi package nội bộ hoặc file của target phụ thuộc thay đổi.
  - Swift package: đọc `swift package dump-package`. Nếu target có dependency hoặc resource, app chạy `swift build --target` một lần để build dependency, rồi import và link chúng vào preview. `Bundle.module` dùng được. Package chỉ khai báo iOS trong `platforms` được coi là target iOS và mặc định chạy trên iOS (Canvas); dependency khi đó được build cho Mac Catalyst (`swift build --triple …-macabi`). Dependency chỉ build lại khi file ngoài target thay đổi.
  - Không có project: dùng các file Swift trong thư mục chứa file.

  Thay đổi chưa lưu ở các tab khác được dùng khi build. `@main` và `#Preview` của file khác được bỏ qua. Sửa file khác trong cùng target cũng làm preview build lại. Nếu file khác không build được cho đích đang chọn, preview thử lại với riêng file đang xem.
- **Resource.** Asset catalog được biên dịch bằng `actool`, các resource khác được chép vào bundle của tiến trình phụ (My Mac và iOS (Canvas)) hoặc app iOS, nên `Image("Logo")` và `Color("Brand")` dùng được. Chế độ in IDE process không có resource.
- **Build Console.** Console mặc định ẩn và tự mở khi build lỗi. Bấm dòng lỗi dạng `File.swift:12:5: error:` để mở file và đặt con trỏ tại vị trí đó. Nội dung `print()` của preview chạy trong tiến trình phụ cũng hiện ở đây.

Hiện chưa có: `PreviewModifier` qua `traits: .modifier(...)` (SwiftUI không có API công khai để áp dụng modifier ngoài Xcode), thiết bị iOS thật (cần ký bằng tài khoản developer), binary target (`.xcframework`) của package, mã Objective-C và resource của framework target phụ thuộc, target phụ thuộc nằm ở project khác trong workspace, và `xcconfig`.

Chạy `cargo test` để kiểm tra nhận diện `#Preview`, đọc target, build cho macOS, tiến trình phụ (gồm crash có chủ ý), build và khởi động host iOS (Canvas), build app iOS và package có dependency. `cargo test -- --ignored` thêm một bài kiểm tra boot simulator thật, cài và mở preview.

## Cập nhật

App tự kiểm tra bản phát hành mới trên GitHub khi mở và mỗi 6 giờ sau đó. Khi có bản mới hơn, nút **Update** hiện ở góc phải thanh tiêu đề, ở cả màn hình Welcome lẫn cửa sổ project.

- Bấm **Update**: app tải `Alternate-Xcode-macOS.dmg` của bản mới, đối chiếu với SHA-256 công bố kèm bản phát hành, kiểm tra chữ ký rồi thay bundle đang chạy. Trong lúc đó nút hiện **Updating…**.
- Khi xong, nút đổi thành **Restart to Update**. Bấm để thoát và mở lại bằng bản mới; nếu còn file chưa lưu, app hỏi như khi thoát bình thường. Nếu bạn chưa khởi động lại, bản mới sẽ chạy ở lần mở sau.
- Nếu cập nhật lỗi (mất mạng, checksum không khớp, thư mục chứa app không ghi được), app giữ nguyên bản hiện tại, tooltip của nút ghi lý do và bấm nút sẽ mở trang tải.
- Bản chạy bằng `cargo run` không nằm trong bundle `.app`, nên nút chỉ mở trang tải.

Việc kiểm tra chỉ gửi một yêu cầu tới API công khai của GitHub, không kèm thông tin nào về máy hay project. Bản nháp và bản prerelease được bỏ qua. Để thử luồng cập nhật, đặt `ALTERNATE_XCODE_VERSION=0.0.1` khi mở app để nó coi bản hiện có là mới hơn.

## Project SwiftUI mẫu

| Platform | Project | Mở thư mục trong Alternate Xcode |
|---|---|---|
| macOS | [Desk Notes](examples/macOS/DeskNotes.xcodeproj) | `cargo run -- examples/macOS` |
| iOS | [Pocket Tasks](examples/iOS/PocketTasks.xcodeproj) | `cargo run -- examples/iOS` |

Mỗi project có target ứng dụng, scheme dùng chung, file `@main` và `ContentView.swift`. Mở file `.xcodeproj` rồi chọn **My Mac** cho Desk Notes; Pocket Tasks mặc định dùng **iOS (Canvas)**, hoặc chọn một **iPhone Simulator**. Các file `project.yml` dùng để tạo lại project bằng XcodeGen.

Trong Alternate Xcode, chọn `ContentView.swift` rồi bấm **⌘R** để chạy `#Preview` tương tác. Để kiểm tra Pocket Tasks với SDK iOS và iPhone Simulator, dùng scheme **PocketTasks** trong Xcode.

## Bố cục workspace

Kéo hai thanh chia dọc để chỉnh chiều rộng navigator, editor và SwiftUI Preview. Kéo thanh ngang giữa editor và Build Console để chỉnh chiều cao console. Hai nút ở hai đầu status bar điều khiển navigator (**⌘0**) và preview (**⌥⌘0**). **⌘J** ẩn hoặc hiện console. Console hiển thị output và lỗi của lần build preview gần nhất trong tab đang chọn.

## Navigator và tab

Chạy `cargo run -- /path/to/project` hoặc dùng **⌘O** để mở thư mục. Nếu thư mục chứa `.xcodeproj`, navigator hiển thị cây group/file của project, gồm cả group ảo và folder đồng bộ Xcode 16. Với thư mục thường, navigator hiển thị cây thư mục trên đĩa. Bấm thư mục để mở hoặc thu gọn, bấm file để mở tab, và bấm lại file để chọn tab đã có. Dùng nút Refresh Files khi cây thư mục thay đổi bên ngoài ứng dụng.

Dùng hai nút mũi tên ở đầu dải tab để lùi hoặc tiến qua các file đã mở. Hàng dưới dải tab hiển thị đường dẫn tương đối của file đang chọn.

**⌘0** ẩn hoặc hiện navigator. **⌘W** đóng tab đang chọn và hỏi xác nhận nếu file có thay đổi chưa lưu. Mỗi tab giữ buffer, vị trí con trỏ và trạng thái preview riêng khi chuyển qua lại.

## Tab Project Settings

Mở `.xcodeproj` hoặc thư mục chứa project sẽ tự hiện navigator bên trái và mở tab cấu hình project. Bấm tên project với biểu tượng xanh trong navigator để mở lại tab; nút mũi tên bên cạnh dùng để thu gọn cây. Tab source và tab project cùng tồn tại, có thể đóng riêng bằng nút X hoặc ⌘W. Khi mở đích khác bằng ⌘O, app hỏi xác nhận nếu còn file chưa lưu.

Title bar có menu **Scheme** cạnh tên project, lấy từ các file `.xcscheme` dùng chung và của người dùng hiện tại. Scheme đang chọn được giữ khi bấm Refresh Files nếu vẫn có trong danh sách. SwiftUI Preview tiếp tục dùng target của file đang mở.

Trong tab project, chọn **Project** hoặc một **Target**, rồi chọn cấu hình **Debug/Release** (hoặc cấu hình riêng của project):

- **General:** sửa tên sản phẩm, bundle identifier, version/build, deployment target và phiên bản Swift.
- **Signing & Capabilities** (khi chọn target): đổi Automatic/Manual, chọn Team từ project hoặc provisioning profile cài trên máy, và chỉnh bundle identifier, certificate, provisioning profile cùng đường dẫn entitlements. Menu Team có mục nhập ID cho team chưa có trong danh sách. Hiển thị capabilities đã bật trong project.
- **Build Settings:** lọc theo tên hoặc giá trị, xem giá trị kế thừa từ project, bấm **Edit** để sửa một giá trị. Có thể sửa giá trị dạng danh sách hoặc dictionary bằng JSON.
- **Build Phases:** thêm file có sẵn trong project vào phase tương thích hoặc gỡ file khỏi phase. Gỡ file chỉ đổi membership, giữ file trên đĩa.

Nút **Apply** lưu ngay vào đúng cấu hình được chọn trong `project.pbxproj`, giữ nguyên các cấu hình khác. Nếu file đã thay đổi bên ngoài, thao tác lưu bị từ chối và yêu cầu **Reload**. Sau khi lưu, SourceKit-LSP của các tab Swift được khởi động lại và preview được yêu cầu cập nhật khi hoạt động. Preview hiện vẫn lấy cấu hình Debug; chọn Release trong tab settings chỉ quyết định nơi lưu thay đổi.

Giá trị hiển thị lấy từ `.pbxproj`, chưa phân giải `xcconfig`, biến build settings hoặc mặc định SDK. Chưa có thêm/xóa target, thêm/xóa hoặc sắp xếp phase, chỉnh script hay cấu hình provisioning đầy đủ. Nếu thư mục có nhiều `.xcodeproj`, app chọn project đầu tiên theo tên; mở trực tiếp bundle để chọn chính xác project cần dùng.

## Asset Catalog

Bấm một `.xcassets` trong navigator, hoặc chạy `cargo run -- examples/iOS/PocketTasks/Assets.xcassets`, để mở trình soạn asset trong tab riêng. Bố cục giống Xcode: danh sách asset bên trái, các ô (well) của asset đang chọn ở giữa và inspector bên phải. Mọi thay đổi ghi ngay vào `Contents.json` theo định dạng của Xcode, nên không cần ⌘S.

- **Danh sách:** nút **+** tạo Image Set, Color Set, App Icon iOS (một kích thước 1024, có Dark và Tinted), App Icon macOS hoặc Folder, và có mục **Import Images…**. Nút **−** chuyển asset vào Thùng rác sau khi xác nhận. Ô Filter lọc theo tên. Kéo asset vào folder để di chuyển. Kéo file ảnh từ Finder vào danh sách để tạo image set; `logo.png`, `logo@2x.png` và `logo@3x.png` được gộp vào một set, còn một file PDF hoặc SVG đơn lẻ được tạo thành set một scale và bật Preserve Vector Data.
- **Image Set:** kéo ảnh vào ô, hoặc bấm đúp ô hay bấm **Choose…** để chọn file. **Clear** gỡ ảnh khỏi ô và xóa file khỏi set. Inspector có Appearances (None, Any/Dark, Any/Light/Dark), Scales (Single hoặc Individual), Render As và Preserve Vector Data.
- **Color Set:** chọn ô rồi sửa bằng color picker, mã hex, các kênh Red/Green/Blue (0–255) và Opacity (%), cùng color space (sRGB, Display P3, Extended Range). Màu hệ thống như `systemBlueColor` hiển thị gần đúng và chuyển thành màu tùy chỉnh khi sửa.
- **App Icon:** App Icon iOS hỗ trợ Appearances None hoặc Any/Dark/Tinted. App Icon nhận PNG và JPEG.
- **Folder:** bật **Provides Namespace** để tên asset có tiền tố folder, ví dụ `Image("Icons/Star")`. Footer của mỗi asset hiển thị tên dùng trong code.

Nếu thay đổi làm mất ô đang có ảnh, app hỏi xác nhận trước khi xóa các ảnh đó. Mỗi lần catalog thay đổi, các preview đang chạy được build lại, vì preview biên dịch catalog bằng `actool`. Thumbnail PDF và HEIC được tạo bằng `sips`. Symbol set, data set và các loại asset khác hiện trong danh sách nhưng chưa sửa được trong app. Bấm lại tab catalog để đọc lại thay đổi từ bên ngoài.

## Scheme

Với project Xcode, nút scheme trên thanh tiêu đề mở menu gồm các scheme đang hiện (dấu ✓ đánh dấu scheme đang chọn), sau đó là:

- **Edit Scheme…** (⌘<):
  - Build: các target được build và cho hành động nào (Analyze, Test, Run, Profile, Archive).
  - Run: Build Configuration, Executable, Arguments Passed On Launch và Environment Variables, mỗi mục có ô bật/tắt.
  - Test, Profile, Analyze, Archive: Build Configuration. Archive có thêm tuỳ chọn Reveal Archive in Organizer.
- **New Scheme…**: chọn target, đặt tên, chọn Shared.
- **Manage Schemes…**: mỗi scheme có Show (ẩn khỏi menu) và Shared (lưu trong `xcshareddata` để cả nhóm dùng, hoặc trong `xcuserdata` của riêng bạn), cùng các nút Edit, Duplicate, Rename, Delete (có xác nhận). Có thêm New Scheme… và Autocreate Schemes Now (tạo scheme cho mỗi target chưa có).

Ứng dụng đọc và ghi trực tiếp file `.xcscheme` cùng `xcschememanagement.plist`, theo đúng định dạng của Xcode. Những phần editor chưa hiển thị, như pre/post action, test plan hay cấu hình StoreKit, được giữ nguyên khi lưu.

## SourceKit-LSP

Kiểm tra toolchain bằng `xcrun --find sourcekit-lsp`. Editor tự khởi động server và gửi thay đổi chưa lưu.

- **Swift package, build server, compilation database:** root là thư mục gần nhất có `Package.swift`, cấu hình build server hoặc compilation database. SourceKit-LSP tự đọc các cấu hình này.
- **Project Xcode:** SourceKit-LSP không đọc được `.xcodeproj`. Editor lấy target của file từ `project.pbxproj` (danh sách file, SDK, deployment target, `SWIFT_VERSION`, compilation conditions) rồi sinh `compile_commands.json` trong `~/Library/Caches/Alternate Xcode/sourcekit`. Nhờ vậy kiểu khai báo ở file khác cùng target được nhận ra và F12 mở được file đó. Project không bị ghi thêm file nào. Thanh trạng thái hiện target đang dùng, ví dụ `SourceKit-LSP · Xcode target PocketTasks (iOS)`.
- **Dependency:** nếu target có Swift package hoặc phụ thuộc target khác của project, editor build chúng ở nền sau khi mở file (cho Simulator với target iOS), rồi tự khởi động lại SourceKit-LSP để `import` và completion của các module đó hoạt động. Nếu build lỗi, thanh trạng thái báo và Build Console của preview có chi tiết.
- **Thư mục không có project:** các file Swift trong cùng thư mục được xem là một module.
- **Thêm file mới vào target:** khi quay lại cửa sổ app hoặc bấm Refresh Files, SourceKit-LSP của các tab Swift tự khởi động lại nếu danh sách file hoặc cờ biên dịch của target đã đổi, gồm cả file thêm vào folder đồng bộ Xcode 16. File Swift nằm trong thư mục của một target nhưng chưa được project liệt kê cũng được biên dịch cùng target đó. Bấm ⌘⇧L nếu muốn khởi động lại ngay.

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
| ⌥Space | Wrap with: bọc view SwiftUI tại con trỏ (cùng các modifier của nó) hoặc các dòng đang chọn trong VStack, HStack, ZStack, Group, List, ScrollView, NavigationStack, Form, Section, Button, `if` hoặc `ForEach`. Placeholder đầu tiên như `<#condition#>` được chọn sẵn để gõ đè. Các mục này cũng hiện trong menu ⌘. |
| ⌥⇧F | Định dạng file |
| ⌘⇧L | Khởi động lại SourceKit-LSP |

Editor hiển thị chẩn đoán, semantic highlighting, inlay hints và màu do server cung cấp. Định nghĩa ở file khác mở trong tab của cùng workspace. Giao diện SDK dạng `.swiftinterface` mở ở chế độ chỉ đọc. Rename và quick fix áp dụng các chỉnh sửa trong file hiện tại và hỗ trợ Undo. Chỉnh sửa qua nhiều file, thao tác với file và lệnh refactor tùy biến của server chưa được áp dụng.
