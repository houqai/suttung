import AppKit

let folder = URL(fileURLWithPath: CommandLine.arguments[1])
for size in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let pixels = size * scale
        let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
            bytesPerRow: 0, bitsPerPixel: 0)!
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
        let context = NSGraphicsContext.current!.cgContext
        let ratio = CGFloat(pixels) / 1024
        context.scaleBy(x: ratio, y: ratio)
        let box = NSBezierPath(roundedRect: NSRect(x: 76, y: 76, width: 872, height: 872), xRadius: 195, yRadius: 195)
        let sea = NSColor(srgbRed: 0.06, green: 0.55, blue: 0.58, alpha: 1)
        let dark = NSColor(srgbRed: 0.025, green: 0.10, blue: 0.18, alpha: 1)
        NSGradient(starting: dark, ending: sea)!.draw(in: box, angle: 65)
        NSColor(srgbRed: 1, green: 0.89, blue: 0.65, alpha: 1).setFill()
        NSBezierPath(ovalIn: NSRect(x: 642, y: 668, width: 126, height: 126)).fill()
        let path = NSBezierPath()
        path.move(to: NSPoint(x: 570, y: 735))
        for point in [(285, 515), (710, 515), (360, 251)] {
            path.line(to: NSPoint(x: point.0, y: point.1))
        }
        path.lineJoinStyle = .round
        path.lineCapStyle = .round
        path.lineWidth = 100
        NSColor.white.setStroke()
        path.stroke()
        NSGraphicsContext.current = nil
        let name = "icon_\(size)x\(size)" + (scale == 2 ? "@2x" : "") + ".png"
        try bitmap.representation(using: .png, properties: [:])!.write(to: folder.appendingPathComponent(name))
    }
}
