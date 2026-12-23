// 应用图标预处理 shim：由 clang 处理 Objective-C / CoreGraphics ABI。
// 统一裁掉图标自带的淡投影与不规则边缘，内缩 1pt + 统一圆角蒙版；mono=YES 时再去饱和。
#import <AppKit/AppKit.h>
#import <CoreImage/CoreImage.h>
#import <CoreGraphics/CoreGraphics.h>
#import <dispatch/dispatch.h>

// 黑白模式复用同一个 CIContext，避免首次切换时为每个图标重复初始化
static CIContext *xm_gray_ci_context(void) {
    static CIContext *ctx = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        ctx = [CIContext contextWithOptions:nil];
    });
    return ctx;
}

// 返回 +1 的 size×size pt NSImage（2x 位图）；失败返回 NULL
void *xm_prepare_icon(void *image_ptr, double size, int mono) {
    @autoreleasepool {
        NSImage *image = (__bridge NSImage *)image_ptr;
        CGImageRef cg = [image CGImageForProposedRect:NULL context:nil hints:nil];
        if (!cg) return NULL;

        int px = (int)(size * 2.0); // 2x 位图，Retina 下保持清晰
        CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
        CGContextRef ctx = CGBitmapContextCreate(
            NULL, px, px, 8, px * 4, cs, kCGImageAlphaPremultipliedLast
        );
        CGColorSpaceRelease(cs);
        if (!ctx) return NULL;

        // CGImage 与 CGContext 同为左下原点，直接绘制即为正向，无需翻转 CTM
        // 内缩 1pt、圆角 1.6pt（3.2px）的统一蒙版，裁掉外围投影与异形边框
        CGRect inner = CGRectMake(2.0, 2.0, px - 4.0, px - 4.0);
        CGPathRef path = CGPathCreateWithRoundedRect(inner, size * 0.2, size * 0.2, NULL);
        CGContextAddPath(ctx, path);
        CGContextClip(ctx);
        CGPathRelease(path);
        CGContextDrawImage(ctx, inner, cg);

        // 清除残留淡投影（alpha < 0.35 直接透明），不动不透明主体颜色
        unsigned char *data = CGBitmapContextGetData(ctx);
        size_t stride = CGBitmapContextGetBytesPerRow(ctx);
        for (int y = 0; y < px; y++) {
            unsigned char *row = data + y * stride;
            for (int x = 0; x < px; x++) {
                unsigned char *p = row + x * 4;
                if (p[3] < 90) {
                    p[0] = 0; p[1] = 0; p[2] = 0; p[3] = 0;
                }
            }
        }

        CGImageRef clean = CGBitmapContextCreateImage(ctx);
        CGContextRelease(ctx);
        if (!clean) return NULL;

        CGImageRef final_cg = clean;
        CIImage *ci = nil;
        if (mono) {
            ci = [CIImage imageWithCGImage:clean];
            CIFilter *filter = [CIFilter filterWithName:@"CIColorControls"];
            if (ci && filter) {
                [filter setValue:@0.0 forKey:@"inputSaturation"];
                [filter setValue:ci forKey:@"inputImage"];
                CIImage *out = [filter outputImage];
                CGImageRef gray = out ? [xm_gray_ci_context() createCGImage:out fromRect:[out extent]] : NULL;
                if (gray) {
                    CGImageRelease(clean);
                    final_cg = gray;
                }
            }
        }

        NSImage *result = [[NSImage alloc] initWithCGImage:final_cg size:NSMakeSize(size, size)];
        CGImageRelease(final_cg);
        return (__bridge_retained void *)result;
    }
}
