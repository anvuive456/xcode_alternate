# Mã Swift của Alternate Xcode

Các file này không được build cùng Cargo. Ứng dụng nhúng chúng bằng `include_str!` trong `src/preview.rs`, rồi biên dịch bằng `xcrun swiftc` khi chạy.

| Thư mục | Nội dung | Thời điểm biên dịch |
|---|---|---|
| `preview/` | `host.swift` cung cấp view SwiftUI cho macOS. `ios_host.swift` là app shell cho iOS Simulator. | Mỗi lần build preview, cùng mã của người dùng |
| `helpers/` | `remote_host.swift` chạy preview trong tiến trình riêng. `sim_bridge.swift` stream màn hình iOS Simulator vào canvas. `overlay.swift` chứa panel dùng chung của hai tiến trình này. | Một lần, rồi lưu trong `~/Library/Caches/Alternate Xcode` |
