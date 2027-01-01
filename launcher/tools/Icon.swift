import AppKit

// Draws the logo on a white tile, in all sizes that macOS wants.
let folder = URL(fileURLWithPath: CommandLine.arguments[1])
let logo = NSImage(contentsOf: URL(fileURLWithPath: CommandLine.arguments[2]))!
for size in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let pixels = size * scale
        let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
            bytesPerRow: 0, bitsPerPixel: 0)!
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
        NSGraphicsContext.current!.imageInterpolation = .high
        let ratio = CGFloat(pixels) / 1024
        NSGraphicsContext.current!.cgContext.scaleBy(x: ratio, y: ratio)
        NSColor.white.setFill()
        NSBezierPath(roundedRect: NSRect(x: 100, y: 100, width: 824, height: 824), xRadius: 185, yRadius: 185).fill()
        let height: CGFloat = 560, width = height * logo.size.width / logo.size.height
        logo.draw(in: NSRect(x: 512 - width / 2, y: 512 - height / 2, width: width, height: height))
        NSGraphicsContext.current = nil
        let name = "icon_\(size)x\(size)" + (scale == 2 ? "@2x" : "") + ".png"
        try bitmap.representation(using: .png, properties: [:])!.write(to: folder.appendingPathComponent(name))
    }
}
