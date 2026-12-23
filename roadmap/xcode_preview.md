# Roadmap Xcode Preview

Mục tiêu là phát triển canvas SwiftUI của Alternate Xcode thành preview theo target: kiểm tra được giao diện trên nhiều kích thước, cấu hình và thiết bị, và preview lỗi không làm IDE thoát. Tính năng đối chiếu lấy từ tài liệu và video chính thức của Apple.

## Hiện trạng

- **Canvas:** tab cho từng `#Preview`. Có preset kích thước, Custom Size, xoay, tự thu nhỏ cho vừa pane, Size That Fits và các trait layout. Variants Light/Dark và LTR/RTL. Có ghim preview và Reset State.
- **Đích chạy:**
  - My Mac (mặc định) chạy preview trong tiến trình phụ, nên preview crash thì IDE vẫn chạy.
  - My Mac (in IDE process) chạy view ngay trong IDE.
  - iOS (Canvas) (mặc định cho target iOS): preview biên dịch cho Mac Catalyst và chạy trong tiến trình phụ dùng UIKit, nên canvas hiện giao diện iOS mà không cần simulator. Mỗi slot là một scene; thư viện AppKit đi kèm đặt cửa sổ của scene lên canvas như panel của My Mac. Mã không build được cho Catalyst tự chuyển sang Simulator.
  - iOS Simulator: app preview cài một lần, mỗi lần sửa thay dylib trong app đang chạy (~0,05 giây, không chớp). Simulator chạy ẩn, màn hình được stream vào canvas trong khung máy, và chuột, cuộn, bàn phím được chuyển vào thiết bị (CoreSimulator/SimulatorKit). Dynamic Type và giao diện sáng/tối áp dụng trực tiếp.
- **Build theo target thật:**
  - Project Xcode: đọc `project.pbxproj`, gồm group thường và folder đồng bộ Xcode 16, cùng build settings. Swift package của project được build bằng SwiftPM và target phụ thuộc trong cùng project được biên dịch thành module riêng, cho cả preview lẫn SourceKit-LSP.
  - Swift package: đọc `dump-package`, build dependency bằng `swift build` rồi link vào preview. Package chỉ khai báo iOS chạy trên iOS (Canvas), dependency được build cho Mac Catalyst.
  - Có buffer chưa lưu, asset catalog và resource. Nếu file khác của target không build được cho đích đang chọn, preview build lại với riêng file đang xem.
- **Chẩn đoán:** lỗi trong Build Console bấm được để nhảy tới dòng. Console hiện output `print()` của preview và lý do crash (signal) của tiến trình phụ.
- **Selectable mode:** bấm vào view để nhảy tới chuỗi trong mã nguồn tạo ra view đó.

Điểm vào trong repo:

- [Vòng đời build và host](../src/preview_session.rs), [canvas](../src/canvas.rs), [parser](../src/preview/declaration.rs).
- [Đọc target](../src/preview/target.rs), [compiler bridge](../src/preview.rs).
- [Host trong IDE](../swift/preview/host.swift), [tiến trình phụ](../swift/helpers/remote_host.swift) và [client của nó](../src/preview/remote.rs).
- iOS (Canvas): [host Mac Catalyst](../swift/helpers/canvas_host.swift), [cầu nối AppKit](../swift/helpers/canvas_bridge.swift), [phần dựng view UIKit](../swift/preview/ios_canvas.swift) và [giao thức JSON dùng chung](../swift/helpers/protocol.swift).
- [iOS Simulator](../src/preview/simulator.rs), [app shell iOS](../swift/preview/ios_host.swift), [bridge màn hình simulator](../swift/helpers/sim_bridge.swift) và [client của nó](../src/preview/sim_screen.rs), [panel dùng chung](../swift/helpers/overlay.swift).

## Cập nhật tích hợp project

- Navigator đã dùng group/file của `.xcodeproj`, hỗ trợ group ảo và folder đồng bộ; thư mục thường vẫn dùng cây trên đĩa.
- Có tab Project Settings với Project/Targets, chọn riêng configuration, General và Build Settings có thể lưu; Build Phases cho thêm/gỡ file có sẵn trong project.
- Lưu setting giữ nguyên cấu hình khác, từ chối ghi nếu file đã thay đổi bên ngoài, cập nhật SourceKit-LSP và preview sau lưu.
- Chưa có thêm/xóa target hoặc phase, chỉnh script hay phân giải xcconfig. Cấu hình preview vẫn là Debug, độc lập với cấu hình đang chỉnh sửa.

## Danh sách tính năng

| Ưu tiên | Tính năng Xcode | Trạng thái trong Alternate Xcode |
|---|---|---|
| P0 | **Live Preview** cho thao tác UI, nhập liệu, animation và tác vụ bất đồng bộ | **Xong.** Tự build khi sửa mã, Pause/Resume, Reset State. Khi build lỗi vẫn giữ view tốt gần nhất. [Canvas của Xcode](https://developer.apple.com/documentation/xcode/interacting-with-previews-in-the-canvas) |
| P0 | **Resume / Restart** | **Xong.** Run (⌘R) build lại ngay và khởi động lại tiến trình phụ sau crash. Reset State tạo lại view. |
| P0 | **Nhiều preview có tên** dưới dạng tab | **Xong.** `TabBar` trong canvas, có đánh dấu preview đang chạy. |
| P0 | **Resizable canvas** | **Xong.** Fill, Size That Fits, preset thiết bị có khung máy (viền, góc bo, Dynamic Island, thanh trạng thái, thanh Home, safe area theo thiết bị), Custom Size theo point, xoay, tự thu nhỏ có hiển thị tỉ lệ. [Zoom-to-fit](https://developer.apple.com/documentation/xcode-release-notes/xcode-14-release-notes) |
| P1 | **Nhắm vào target và dùng build products của project** | **Xong cho Xcode project và SwiftPM.** File nguồn, resource, `SDKROOT`, deployment target, `SWIFT_VERSION`, compilation conditions và `OTHER_SWIFT_FLAGS` lấy từ `project.pbxproj`. SwiftPM build dependency bằng `swift build`, có `Bundle.module`. Swift package của Xcode project (`XCRemoteSwiftPackageReference`, package nội bộ) và framework target phụ thuộc trong cùng project đã được hỗ trợ. Còn thiếu: binary target của package, Objective-C và resource của framework target phụ thuộc, target ở project khác trong workspace, xcconfig. [WWDC24](https://developer.apple.com/videos/play/wwdc2024/10135/) |
| P1 | **Chọn đích preview** | **Xong cho My Mac, iOS (Canvas) và iOS Simulator.** iOS (Canvas) chạy mã iOS như tiến trình Mac Catalyst và là mặc định cho target iOS. Simulator dùng app thật, tự boot, màn hình hiển thị và nhận input ngay trong canvas như Xcode. Chưa có thiết bị vật lý (cần provisioning profile và `devicectl`). [Chọn thiết bị](https://developer.apple.com/documentation/xcode/interacting-with-previews-in-the-canvas) |
| P1 | **Ghim preview** | **Xong.** |
| P1 | **Device Settings và Variants** | **Xong.** Color scheme và layout direction chạy trên macOS và iOS (Canvas). Dynamic Type qua `simctl ui content_size` trên Simulator, vì SwiftUI trên macOS không đổi cỡ chữ theo `dynamicTypeSize`; iOS (Canvas) chưa có Dynamic Type. Variants Light/Dark và LTR/RTL chạy song song trên macOS và iOS (Canvas). [WWDC23](https://developer.apple.com/videos/play/wwdc2023/10252/) |
| P1 | **Preview traits** | **Xong cho layout**, trên cả macOS và Simulator. Trait chưa hỗ trợ được báo rõ. Orientation trên Simulator: xoay bằng menu Device của Simulator. [PreviewTrait](https://developer.apple.com/documentation/developertoolssupport/previewtrait) |
| P1 | **Dữ liệu mẫu, `PreviewModifier`** | **Một phần.** `@Previewable` hoạt động. `traits: .modifier(...)` được báo là chưa áp dụng: `PreviewModifier.body(content:context:)` cần kiểu `Content` mà chỉ Xcode tạo được, nên muốn hỗ trợ phải tự sinh lại phần đó. [PreviewModifier](https://developer.apple.com/documentation/swiftui/previewmodifier) |
| P1 | **Chẩn đoán canvas** | **Xong.** Preview chạy ngoài tiến trình IDE. Crash hiện lý do (SIGTRAP cho trap của Swift, SIGSEGV…), console có `print()` của preview và lỗi bấm được để nhảy tới dòng. [Chẩn đoán preview](https://developer.apple.com/documentation/xcode-release-notes/xcode-14-release-notes) |
| P2 | **Selectable mode** | **Xong theo cách heuristic.** Bấm view sẽ lấy nhãn accessibility rồi tìm chuỗi tương ứng trong target. Chưa ánh xạ được view không có chữ. Muốn chính xác cần instrumentation lúc build để gắn vị trí nguồn vào từng view. [Selectable mode](https://developer.apple.com/documentation/xcode/interacting-with-previews-in-the-canvas) |
| P2 | **UIKit, AppKit và preview chuyên biệt** | Chưa làm. Cần adapter cho `#Preview { UIViewController }` / `NSView`. Host hiện chỉ nhận SwiftUI `View`. [Khai báo preview](https://developer.apple.com/documentation/xcode/adding-previews-to-your-interface-files) |
| P2 | **`#Playground` trong canvas** | Chưa làm, là một mốc riêng. [Playground macro](https://developer.apple.com/documentation/xcode/running-code-snippets-using-the-playground-macro) |

## Giới hạn đã biết

- Tiến trình phụ vẽ preview trong một panel riêng nằm trên cửa sổ IDE.
  - Khi IDE đang được kích hoạt, panel nổi lên trên, nên click vào IDE không làm preview chớp. Khi chuyển sang app khác, panel trở về ngay trên cửa sổ IDE để app khác che được cả hai.
  - Panel ẩn khi có menu, hộp thoại hoặc cửa sổ Open Folder.
  - Panel đi theo cửa sổ IDE bằng cách hỏi window server theo tần số quét của màn hình, nên kéo cửa sổ nhanh vẫn có thể trễ một khung hình.
  - Sau mỗi lần build, tiến trình mới vẽ ẩn bên dưới và chỉ thay tiến trình cũ khi đã vẽ xong, nên canvas không bị trống.
  - Cách triệt để là chia sẻ layer (`CALayerHost`) và chuyển tiếp sự kiện, nhưng cần API riêng của Apple.
- Màn hình Simulator nằm trong canvas, nhưng chưa có nút Home, xoay máy hay cử chỉ nhiều ngón. Những thao tác đó vẫn làm trong app Simulator.
- iOS (Canvas) là Mac Catalyst chứ không phải iPhone thật: thiết bị báo idiom iPad, API chỉ có trên iOS không biên dịch được (preview tự chuyển sang Simulator), bấm vào preview kích hoạt tiến trình phụ, và chưa có Dynamic Type.
- Chế độ in IDE process không có resource của target vì `Bundle.main` là IDE.

## Thứ tự triển khai tiếp

1. Binary target của package, Objective-C và resource của framework target phụ thuộc, và xcconfig.
2. Adapter UIKit/AppKit cho `#Preview`, và `PreviewModifier` bằng cách tự sinh shared context.
3. Nút Home, xoay và cử chỉ nhiều ngón cho màn hình Simulator trong canvas (`IndigoHIDMessageForButton`), và thiết bị thật qua `devicectl`.
4. Selectable mode chính xác bằng instrumentation, và `#Playground`.
