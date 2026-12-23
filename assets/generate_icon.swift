// 生成 X-Monitor 应用图标（1024x1024 PNG，随后由 iconutil 打包为 .icns）。
// 设计语言对齐菜单栏：深色圆角底板 + 翠绿呼吸圆点 + 极简负载柱。
// 用法：swift assets/generate_icon.swift assets/AppIcon.png

import AppKit

let out = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "assets/AppIcon.png"
let s: CGFloat = 1024
let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: Int(s),
    pixelsHigh: Int(s),
    bitsPerSample: 8,
    samplesPerPixel: 4,
    hasAlpha: true,
    isPlanar: false,
    colorSpaceName: .calibratedRGB,
    bytesPerRow: 0,
    bitsPerPixel: 0
)!

NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
let ctx = NSGraphicsContext.current!.cgContext
ctx.setAllowsAntialiasing(true)
ctx.translateBy(x: 0, y: s)
ctx.scaleBy(x: 1, y: -1) // 转为左上原点

let pad: CGFloat = 48
let rect = CGRect(x: pad, y: pad, width: s - 2 * pad, height: s - 2 * pad)
let radius: CGFloat = 210
let rounded = CGPath(roundedRect: rect, cornerWidth: radius, cornerHeight: radius, transform: nil)

// 深色渐变底板
ctx.saveGState()
ctx.addPath(rounded)
ctx.clip()
let bg = CGGradient(
    colorsSpace: CGColorSpaceCreateDeviceRGB(),
    colors: [
        CGColor(red: 0.215, green: 0.245, blue: 0.295, alpha: 1),
        CGColor(red: 0.065, green: 0.085, blue: 0.120, alpha: 1),
    ] as CFArray,
    locations: [0, 1]
)!
ctx.drawLinearGradient(bg, start: CGPoint(x: 0, y: 0), end: CGPoint(x: 0, y: s), options: [])
// 顶部细微高光
let sheen = CGGradient(
    colorsSpace: CGColorSpaceCreateDeviceRGB(),
    colors: [
        CGColor(red: 1, green: 1, blue: 1, alpha: 0.10),
        CGColor(red: 1, green: 1, blue: 1, alpha: 0),
    ] as CFArray,
    locations: [0, 1]
)!
ctx.drawLinearGradient(sheen, start: CGPoint(x: 0, y: pad), end: CGPoint(x: 0, y: s * 0.45), options: [])
ctx.restoreGState()

// 内描边
ctx.addPath(rounded)
ctx.setStrokeColor(CGColor(red: 1, green: 1, blue: 1, alpha: 0.14))
ctx.setLineWidth(4)
ctx.strokePath()

// 翠绿呼吸圆点（呼应状态栏 ●）
let dot = CGPoint(x: s / 2, y: 360)
let r: CGFloat = 92
let dotRect = CGRect(x: dot.x - r, y: dot.y - r, width: 2 * r, height: 2 * r)
ctx.saveGState()
ctx.setShadow(
    offset: .zero,
    blur: 56,
    color: CGColor(red: 0.16, green: 0.90, blue: 0.62, alpha: 0.65)
)
ctx.setFillColor(CGColor(red: 0.18, green: 0.86, blue: 0.58, alpha: 1))
ctx.fillEllipse(in: dotRect)
ctx.restoreGState()

let dotGrad = CGGradient(
    colorsSpace: CGColorSpaceCreateDeviceRGB(),
    colors: [
        CGColor(red: 0.48, green: 0.98, blue: 0.78, alpha: 1),
        CGColor(red: 0.06, green: 0.66, blue: 0.44, alpha: 1),
    ] as CFArray,
    locations: [0, 1]
)!
ctx.saveGState()
ctx.addEllipse(in: dotRect)
ctx.clip()
ctx.drawLinearGradient(
    dotGrad,
    start: CGPoint(x: dot.x, y: dot.y - r),
    end: CGPoint(x: dot.x, y: dot.y + r),
    options: []
)
ctx.restoreGState()

// 极简负载柱
let barW: CGFloat = 58
let gap: CGFloat = 30
let startX = (s - (4 * barW + 3 * gap)) / 2
let baseY: CGFloat = 810
let heights: [CGFloat] = [120, 195, 150, 225]
for (i, h) in heights.enumerated() {
    let x = startX + CGFloat(i) * (barW + gap)
    let bar = CGRect(x: x, y: baseY - h, width: barW, height: h)
    ctx.addPath(CGPath(roundedRect: bar, cornerWidth: 26, cornerHeight: 26, transform: nil))
    ctx.setFillColor(CGColor(red: 0.88, green: 0.96, blue: 0.94, alpha: 0.58 + 0.09 * CGFloat(i)))
    ctx.fillPath()
}

NSGraphicsContext.restoreGraphicsState()
let data = rep.representation(using: .png, properties: [:])!
try data.write(to: URL(fileURLWithPath: out))
print("wrote \(out)")
