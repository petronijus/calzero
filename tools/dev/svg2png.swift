// svg2png.swift — renders an SVG into square PNGs with AppKit, for the
// macOS app icon (tools/dev/macos-build.sh): no librsvg needed on a Mac,
// where Homebrew has no bottle of it for Intel machines.
//
//   swift tools/dev/svg2png.swift <svg> <out dir> <size>…
//
// Writes <out dir>/<size>.png for each size, in pixels.
import AppKit

let args = CommandLine.arguments
guard args.count >= 4, let image = NSImage(contentsOfFile: args[1]) else {
    FileHandle.standardError.write("usage: swift svg2png.swift <svg> <out dir> <size>…\n".data(using: .utf8)!)
    exit(2)
}
for size in args[3...].compactMap({ Int($0) }) {
    guard let bitmap = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)
    else { exit(1) }
    bitmap.size = NSSize(width: size, height: size)
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
    NSGraphicsContext.current?.imageInterpolation = .high
    image.draw(in: NSRect(x: 0, y: 0, width: size, height: size))
    NSGraphicsContext.restoreGraphicsState()
    guard let png = bitmap.representation(using: .png, properties: [:]) else { exit(1) }
    try png.write(to: URL(fileURLWithPath: "\(args[2])/\(size).png"))
}
