// Draws the app icon into an .iconset folder: `swift make_icon.swift Out.iconset`,
// then `iconutil -c icns Out.iconset`. Plain shapes only, no symbol fonts.
import AppKit

let output = URL(fileURLWithPath: CommandLine.arguments[1])
try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)

func draw(_ size: CGFloat) -> Data {
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: Int(size), pixelsHigh: Int(size),
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    let s = size / 1024
    // macOS icon grid: an 824 pt rounded square centered in 1024.
    let tile = NSRect(x: 100 * s, y: 100 * s, width: 824 * s, height: 824 * s)
    let shape = NSBezierPath(roundedRect: tile, xRadius: 185 * s, yRadius: 185 * s)
    NSGradient(colors: [
        NSColor(srgbRed: 0.16, green: 0.36, blue: 0.95, alpha: 1),
        NSColor(srgbRed: 0.07, green: 0.11, blue: 0.30, alpha: 1),
    ])!.draw(in: shape, angle: -90)

    // "</>" in white strokes.
    NSColor.white.setStroke()
    let line = { (points: [CGPoint]) in
        let path = NSBezierPath()
        path.lineWidth = 64 * s
        path.lineCapStyle = .round
        path.lineJoinStyle = .round
        path.move(to: CGPoint(x: points[0].x * s, y: points[0].y * s))
        for point in points.dropFirst() {
            path.line(to: CGPoint(x: point.x * s, y: point.y * s))
        }
        path.stroke()
    }
    line([CGPoint(x: 400, y: 680), CGPoint(x: 250, y: 512), CGPoint(x: 400, y: 344)])
    line([CGPoint(x: 624, y: 680), CGPoint(x: 774, y: 512), CGPoint(x: 624, y: 344)])
    NSColor(srgbRed: 1, green: 0.55, blue: 0.25, alpha: 1).setStroke()
    line([CGPoint(x: 560, y: 720), CGPoint(x: 464, y: 304)])
    NSGraphicsContext.restoreGraphicsState()
    return rep.representation(using: .png, properties: [:])!
}

for points in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let name = scale == 1 ? "icon_\(points)x\(points).png" : "icon_\(points)x\(points)@2x.png"
        try draw(CGFloat(points * scale)).write(to: output.appendingPathComponent(name))
    }
}
