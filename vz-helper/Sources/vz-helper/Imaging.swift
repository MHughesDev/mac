// Image encoding for the frames the helper hands to the core (from the DeviceLab apple_common helper). Public APIs only (ImageIO, CoreGraphics); Swift 5.9.

import CoreGraphics
import Foundation
import ImageIO

/// Encode a CGImage as "jpeg" (default) or "png". quality is 0...1 and applies to JPEG only.
func encodeImage(_ image: CGImage, format: String, quality: Double) -> Data? {
    let data = NSMutableData()
    let type = (format == "png" ? "public.png" : "public.jpeg") as CFString
    guard let dest = CGImageDestinationCreateWithData(data as CFMutableData, type, 1, nil) else {
        return nil
    }
    var props: [CFString: Any] = [:]
    if format != "png" {
        props[kCGImageDestinationLossyCompressionQuality] = max(0.1, min(1.0, quality))
    }
    CGImageDestinationAddImage(dest, image, props as CFDictionary)
    guard CGImageDestinationFinalize(dest) else {
        return nil
    }
    return data as Data
}

/// Scale an image down so it is at most maxWidth pixels wide (thumbnails); returns the image itself otherwise.
func downscaled(_ image: CGImage, maxWidth: Int) -> CGImage {
    if maxWidth <= 0 || image.width <= maxWidth {
        return image
    }
    let width = maxWidth
    let height = max(1, Int(Double(image.height) * Double(maxWidth) / Double(image.width)))
    guard let space = CGColorSpace(name: CGColorSpace.sRGB),
          let ctx = CGContext(
              data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0, space: space,
              bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue
          )
    else {
        return image
    }
    ctx.interpolationQuality = .medium
    ctx.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
    return ctx.makeImage() ?? image
}
