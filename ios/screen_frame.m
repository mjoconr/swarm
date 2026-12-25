#import "screen_frame.h"
#import "screen_ipc.h"
#import <Accelerate/Accelerate.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <ReplayKit/ReplayKit.h>
#include <stdlib.h>
#include <string.h>

static uint8_t *rotate_rgb(const uint8_t *src, size_t width, size_t height, int orientation, size_t *out_w, size_t *out_h) {
    if (orientation == kCGImagePropertyOrientationUp || orientation == 0) {
        size_t bytes = width * height * 3;
        uint8_t *copy = malloc(bytes);
        if (!copy) {
            return NULL;
        }
        memcpy(copy, src, bytes);
        *out_w = width;
        *out_h = height;
        return copy;
    }
    int swap = orientation == kCGImagePropertyOrientationLeft || orientation == kCGImagePropertyOrientationRight ||
               orientation == kCGImagePropertyOrientationLeftMirrored || orientation == kCGImagePropertyOrientationRightMirrored;
    size_t dw = swap ? height : width;
    size_t dh = swap ? width : height;
    uint8_t *dst = malloc(dw * dh * 3);
    if (!dst) {
        return NULL;
    }
    for (size_t y = 0; y < height; y++) {
        for (size_t x = 0; x < width; x++) {
            size_t dx = x, dy = y;
            switch (orientation) {
            case kCGImagePropertyOrientationDown:
            case kCGImagePropertyOrientationDownMirrored:
                dx = width - 1 - x;
                dy = height - 1 - y;
                break;
            case kCGImagePropertyOrientationLeft:
            case kCGImagePropertyOrientationLeftMirrored:
                dx = y;
                dy = width - 1 - x;
                break;
            case kCGImagePropertyOrientationRight:
            case kCGImagePropertyOrientationRightMirrored:
                dx = height - 1 - y;
                dy = x;
                break;
            default:
                break;
            }
            memcpy(dst + (dy * dw + dx) * 3, src + (y * width + x) * 3, 3);
        }
    }
    *out_w = dw;
    *out_h = dh;
    return dst;
}

static uint8_t *scale_rgb(const uint8_t *src, size_t width, size_t height, size_t *out_w, size_t *out_h) {
    size_t long_side = width > height ? width : height;
    if (long_side <= SWARM_SCREEN_MAX_SIDE || width == 0 || height == 0) {
        size_t bytes = width * height * 3;
        uint8_t *copy = malloc(bytes);
        if (!copy) {
            return NULL;
        }
        memcpy(copy, src, bytes);
        *out_w = width;
        *out_h = height;
        return copy;
    }
    size_t dw = width * SWARM_SCREEN_MAX_SIDE / long_side;
    size_t dh = height * SWARM_SCREEN_MAX_SIDE / long_side;
    if (dw < 1) {
        dw = 1;
    }
    if (dh < 1) {
        dh = 1;
    }
    uint8_t *dst = malloc(dw * dh * 3);
    uint8_t *src_bgra = malloc(width * height * 4);
    uint8_t *dst_bgra = malloc(dw * dh * 4);
    if (!dst || !src_bgra || !dst_bgra) {
        free(dst);
        free(src_bgra);
        free(dst_bgra);
        return NULL;
    }
    // vImage scales 32-bit pixels, not packed RGB.
    for (size_t i = 0; i < width * height; i++) {
        src_bgra[i * 4 + 0] = src[i * 3 + 2];
        src_bgra[i * 4 + 1] = src[i * 3 + 1];
        src_bgra[i * 4 + 2] = src[i * 3 + 0];
        src_bgra[i * 4 + 3] = 255;
    }
    vImage_Buffer in = {src_bgra, height, width, width * 4};
    vImage_Buffer out = {dst_bgra, dh, dw, dw * 4};
    vImage_Error scaled = vImageScale_ARGB8888(&in, &out, NULL, kvImageNoFlags);
    free(src_bgra);
    if (scaled != kvImageNoError) {
        free(dst);
        free(dst_bgra);
        return NULL;
    }
    for (size_t i = 0; i < dw * dh; i++) {
        dst[i * 3 + 0] = dst_bgra[i * 4 + 2];
        dst[i * 3 + 1] = dst_bgra[i * 4 + 1];
        dst[i * 3 + 2] = dst_bgra[i * 4 + 0];
    }
    free(dst_bgra);
    *out_w = dw;
    *out_h = dh;
    return dst;
}

static uint8_t *bgra_to_rgb(CVPixelBufferRef frame, size_t *width, size_t *height) {
    if (CVPixelBufferLockBaseAddress(frame, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        return NULL;
    }
    size_t w = CVPixelBufferGetWidth(frame);
    size_t h = CVPixelBufferGetHeight(frame);
    size_t stride = CVPixelBufferGetBytesPerRow(frame);
    const uint8_t *bgra = CVPixelBufferGetBaseAddress(frame);
    uint8_t *rgb = NULL;
    if (bgra && w > 0 && h > 0 && w <= 4096 && h <= 4096) {
        rgb = malloc(w * h * 3);
        if (rgb) {
            vImage_Buffer in = {(void *)bgra, h, w, stride};
            vImage_Buffer out = {rgb, h, w, w * 3};
            if (vImageConvert_BGRA8888toRGB888(&in, &out, kvImageNoFlags) != kvImageNoError) {
                free(rgb);
                rgb = NULL;
            }
        }
    }
    CVPixelBufferUnlockBaseAddress(frame, kCVPixelBufferLock_ReadOnly);
    if (rgb) {
        *width = w;
        *height = h;
    }
    return rgb;
}

static uint8_t *nv12_to_rgb(CVPixelBufferRef frame, size_t *width, size_t *height) {
    if (CVPixelBufferLockBaseAddress(frame, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        return NULL;
    }
    size_t w = CVPixelBufferGetWidth(frame);
    size_t h = CVPixelBufferGetHeight(frame);
    uint8_t *rgb = NULL;
    if (w > 0 && h > 0 && w <= 4096 && h <= 4096 && CVPixelBufferGetPlaneCount(frame) >= 2) {
        uint8_t *bgra = malloc(w * h * 4);
        rgb = malloc(w * h * 3);
        if (bgra && rgb) {
            vImage_Buffer y = {CVPixelBufferGetBaseAddressOfPlane(frame, 0), h, w, CVPixelBufferGetBytesPerRowOfPlane(frame, 0)};
            vImage_Buffer cbcr = {CVPixelBufferGetBaseAddressOfPlane(frame, 1), h / 2, w / 2, CVPixelBufferGetBytesPerRowOfPlane(frame, 1)};
            vImage_Buffer argb = {bgra, h, w, w * 4};
            vImage_YpCbCrPixelRange range = {0, 128, 255, 255, 255, 1, 255, 0};
            OSType format = CVPixelBufferGetPixelFormatType(frame);
            if (format == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange) {
                range = (vImage_YpCbCrPixelRange){16, 128, 235, 240, 235, 16, 240, 0};
            }
            vImage_YpCbCrToARGB info;
            uint8_t permute[4] = {3, 2, 1, 0}; // ARGB -> BGRA for the convert below
            int ok = vImageConvert_YpCbCrToARGB_GenerateConversion(kvImage_YpCbCrToARGBMatrix_ITU_R_601_4, &range, &info, kvImage420Yp8_CbCr8, kvImageARGB8888, kvImageNoFlags) == kvImageNoError &&
                     vImageConvert_420Yp8_CbCr8ToARGB8888(&y, &cbcr, &argb, &info, permute, 255, kvImageNoFlags) == kvImageNoError;
            if (ok) {
                vImage_Buffer in = {bgra, h, w, w * 4};
                vImage_Buffer out = {rgb, h, w, w * 3};
                if (vImageConvert_BGRA8888toRGB888(&in, &out, kvImageNoFlags) != kvImageNoError) {
                    free(rgb);
                    rgb = NULL;
                }
            } else {
                free(rgb);
                rgb = NULL;
            }
        } else {
            free(rgb);
            rgb = NULL;
        }
        free(bgra);
    }
    CVPixelBufferUnlockBaseAddress(frame, kCVPixelBufferLock_ReadOnly);
    if (rgb) {
        *width = w;
        *height = h;
    }
    return rgb;
}

static int sample_orientation(CMSampleBufferRef sample) {
    CFTypeRef value = CMGetAttachment(sample, (__bridge CFStringRef)RPVideoSampleOrientationKey, NULL);
    if (value && CFGetTypeID(value) == CFNumberGetTypeID()) {
        int orientation = 0;
        CFNumberGetValue((CFNumberRef)value, kCFNumberIntType, &orientation);
        return orientation;
    }
    return kCGImagePropertyOrientationUp;
}

uint8_t *swarm_screen_rgb_from_sample(CMSampleBufferRef sample, size_t *width, size_t *height) {
    if (!sample || !width || !height) {
        return NULL;
    }
    CVPixelBufferRef frame = CMSampleBufferGetImageBuffer(sample);
    if (!frame) {
        return NULL;
    }
    OSType format = CVPixelBufferGetPixelFormatType(frame);
    size_t raw_w = 0, raw_h = 0;
    uint8_t *rgb = NULL;
    if (format == kCVPixelFormatType_32BGRA) {
        rgb = bgra_to_rgb(frame, &raw_w, &raw_h);
    } else if (format == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange || format == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange) {
        rgb = nv12_to_rgb(frame, &raw_w, &raw_h);
    }
    if (!rgb) {
        return NULL;
    }
    size_t up_w = 0, up_h = 0;
    uint8_t *upright = rotate_rgb(rgb, raw_w, raw_h, sample_orientation(sample), &up_w, &up_h);
    free(rgb);
    if (!upright) {
        return NULL;
    }
    uint8_t *scaled = scale_rgb(upright, up_w, up_h, width, height);
    free(upright);
    return scaled;
}
