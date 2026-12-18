// VideoToolbox encode and decode for calls on iPhone.
//
// Pictures come in as NV12 (video range) and leave as Annex-B on the
// Rust side of this file: here a frame is length-prefixed NALs, plus
// the parameter sets when the frame is a full one. H.264 is constrained
// baseline, so OpenH264 on every other Swarm can decode it. H.265 is
// offered only when the chip has it.

#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <VideoToolbox/VideoToolbox.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint8_t *sample;
    size_t sample_len;
    uint8_t *params;
    size_t params_len;
    uint32_t length_size;
    int key;
} SwarmVtFrame;

typedef struct {
    uint8_t *nv12;
    size_t len;
    int32_t width;
    int32_t height;
} SwarmVtPicture;

static char *copyMessage(NSString *message) {
    return strdup(message.UTF8String ?: "Video didn't start.");
}

static NSData *lengthPrefixed(const uint8_t *bytes, size_t len) {
    if (!bytes || len == 0 || len > UINT32_MAX) {
        return nil;
    }
    uint32_t be = CFSwapInt32HostToBig((uint32_t)len);
    NSMutableData *data = [NSMutableData dataWithCapacity:4 + len];
    [data appendBytes:&be length:4];
    [data appendBytes:bytes length:len];
    return data;
}

static BOOL parseLengths(const uint8_t *bytes, size_t len, const uint8_t **nals, size_t *sizes, size_t *count, size_t limit) {
    size_t found = 0;
    size_t at = 0;
    while (at + 4 <= len && found < limit) {
        uint32_t nalLen = 0;
        memcpy(&nalLen, bytes + at, 4);
        nalLen = CFSwapInt32BigToHost(nalLen);
        at += 4;
        if (nalLen == 0 || at + nalLen > len) {
            return NO;
        }
        nals[found] = bytes + at;
        sizes[found] = nalLen;
        found += 1;
        at += nalLen;
    }
    if (at != len || found == 0) {
        return NO;
    }
    *count = found;
    return YES;
}

static void setNumber(VTCompressionSessionRef session, CFStringRef key, int32_t value) {
    CFNumberRef number = CFNumberCreate(NULL, kCFNumberSInt32Type, &value);
    VTSessionSetProperty(session, key, number);
    CFRelease(number);
}

static void setBool(VTCompressionSessionRef session, CFStringRef key, BOOL value) {
    VTSessionSetProperty(session, key, value ? kCFBooleanTrue : kCFBooleanFalse);
}

static BOOL copyNV12(CVPixelBufferRef buffer, const uint8_t *src, int32_t width, int32_t height) {
    if (CVPixelBufferGetPlaneCount(buffer) < 2) {
        return NO;
    }
    if (CVPixelBufferLockBaseAddress(buffer, 0) != kCVReturnSuccess) {
        return NO;
    }
    uint8_t *y = CVPixelBufferGetBaseAddressOfPlane(buffer, 0);
    uint8_t *uv = CVPixelBufferGetBaseAddressOfPlane(buffer, 1);
    size_t yStride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0);
    size_t uvStride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 1);
    BOOL ok = y && uv && yStride >= (size_t)width && uvStride >= (size_t)width;
    if (ok) {
        for (int32_t row = 0; row < height; row++) {
            memcpy(y + (size_t)row * yStride, src + (size_t)row * (size_t)width, (size_t)width);
        }
        const uint8_t *srcUv = src + (size_t)width * (size_t)height;
        for (int32_t row = 0; row < height / 2; row++) {
            memcpy(uv + (size_t)row * uvStride, srcUv + (size_t)row * (size_t)width, (size_t)width);
        }
    }
    CVPixelBufferUnlockBaseAddress(buffer, 0);
    return ok;
}

static uint8_t *tightNV12(CVPixelBufferRef image, int32_t width, int32_t height, size_t *outLen) {
    if (!image || width < 2 || height < 2 || CVPixelBufferGetPlaneCount(image) < 2) {
        return NULL;
    }
    OSType format = CVPixelBufferGetPixelFormatType(image);
    if (format != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange && format != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange) {
        return NULL;
    }
    if (CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        return NULL;
    }
    size_t yBytes = (size_t)width * (size_t)height;
    size_t uvBytes = (size_t)width * (size_t)(height / 2);
    uint8_t *out = malloc(yBytes + uvBytes);
    uint8_t *y = CVPixelBufferGetBaseAddressOfPlane(image, 0);
    uint8_t *uv = CVPixelBufferGetBaseAddressOfPlane(image, 1);
    size_t yStride = CVPixelBufferGetBytesPerRowOfPlane(image, 0);
    size_t uvStride = CVPixelBufferGetBytesPerRowOfPlane(image, 1);
    if (!out || !y || !uv || yStride < (size_t)width || uvStride < (size_t)width) {
        free(out);
        CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
        return NULL;
    }
    for (int32_t row = 0; row < height; row++) {
        memcpy(out + (size_t)row * (size_t)width, y + (size_t)row * yStride, (size_t)width);
    }
    for (int32_t row = 0; row < height / 2; row++) {
        memcpy(out + yBytes + (size_t)row * (size_t)width, uv + (size_t)row * uvStride, (size_t)width);
    }
    CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
    *outLen = yBytes + uvBytes;
    return out;
}

@interface SwarmEncoder : NSObject {
    VTCompressionSessionRef _session;
    intptr_t _waiting;
    BOOL _got;
    OSStatus _status;
    uint32_t _lengthSize;
    BOOL _key;
}
@property(nonatomic) int32_t width;
@property(nonatomic) int32_t height;
@property(nonatomic) int32_t fps;
@property(nonatomic) int64_t frames;
@property(nonatomic) BOOL hevc;
@property(nonatomic, strong) NSCondition *done;
@property(nonatomic, strong) NSData *sample;
@property(nonatomic, strong) NSData *params;
- (BOOL)openWithBitrate:(int32_t)bitrate error:(char **)error;
- (int)encode:(const uint8_t *)nv12 length:(size_t)length key:(BOOL)key frame:(SwarmVtFrame *)frame error:(char **)error;
- (void)accept:(CMSampleBufferRef)sample status:(OSStatus)status token:(intptr_t)token;
- (void)setBitrate:(int32_t)bitrate;
- (void)close;
@end

static void encodeCallback(void *refcon, void *source, OSStatus status, VTEncodeInfoFlags flags, CMSampleBufferRef sample) {
    (void)flags;
    SwarmEncoder *encoder = (__bridge SwarmEncoder *)refcon;
    [encoder accept:sample status:status token:(intptr_t)source];
}

@implementation SwarmEncoder

- (instancetype)init {
    if ((self = [super init])) {
        _done = [[NSCondition alloc] init];
        _lengthSize = 4;
        _fps = 25;
    }
    return self;
}

- (void)dealloc {
    [self close];
}

- (BOOL)openWithBitrate:(int32_t)bitrate error:(char **)error {
    NSDictionary *source = @{
        (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
        (id)kCVPixelBufferWidthKey : @(self.width),
        (id)kCVPixelBufferHeightKey : @(self.height),
        (id)kCVPixelBufferIOSurfacePropertiesKey : @{},
    };
    CMVideoCodecType codec = self.hevc ? kCMVideoCodecType_HEVC : kCMVideoCodecType_H264;
    OSStatus status = VTCompressionSessionCreate(NULL, self.width, self.height, codec, NULL, (__bridge CFDictionaryRef)source, NULL, encodeCallback, (__bridge void *)self, &_session);
    if (status != noErr || !_session) {
        if (error) {
            *error = copyMessage(self.hevc ? @"No H.265 encoder." : @"No H.264 encoder.");
        }
        return NO;
    }
    setBool(_session, kVTCompressionPropertyKey_RealTime, YES);
    setBool(_session, kVTCompressionPropertyKey_AllowFrameReordering, NO);
    setNumber(_session, kVTCompressionPropertyKey_ExpectedFrameRate, self.fps);
    setNumber(_session, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, 3600);
    setBool(_session, kVTCompressionPropertyKey_ConstantBitRate, YES);
    if (self.hevc) {
        VTSessionSetProperty(_session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_HEVC_Main_AutoLevel);
    } else {
        OSStatus profile = VTSessionSetProperty(_session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel);
        if (profile != noErr) {
            VTSessionSetProperty(_session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_Baseline_AutoLevel);
        }
        VTSessionSetProperty(_session, kVTCompressionPropertyKey_H264EntropyMode, kVTH264EntropyMode_CAVLC);
    }
    setNumber(_session, kVTCompressionPropertyKey_AverageBitRate, bitrate > 0 ? bitrate : 2000000);
    VTCompressionSessionPrepareToEncodeFrames(_session);
    return YES;
}

- (void)setBitrate:(int32_t)bitrate {
    if (_session) {
        setNumber(_session, kVTCompressionPropertyKey_AverageBitRate, bitrate);
    }
}

- (NSData *)parameterSets:(CMFormatDescriptionRef)format {
    size_t count = 0;
    // The header length is an int, not a size_t: CoreMedia's out-parameter.
    int lengthSize = 4;
    OSStatus status = self.hevc ? CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(format, 0, NULL, NULL, &count, &lengthSize)
                                : CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, 0, NULL, NULL, &count, &lengthSize);
    if (status != noErr || count == 0) {
        return nil;
    }
    _lengthSize = (uint32_t)lengthSize;
    NSMutableData *data = [NSMutableData data];
    for (size_t i = 0; i < count; i++) {
        const uint8_t *nal = NULL;
        size_t len = 0;
        status = self.hevc ? CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(format, i, &nal, &len, NULL, NULL)
                           : CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, i, &nal, &len, NULL, NULL);
        NSData *piece = lengthPrefixed(nal, status == noErr ? len : 0);
        if (piece) {
            [data appendData:piece];
        }
    }
    return data.length > 0 ? data : nil;
}

- (void)captureSample:(CMSampleBufferRef)sample {
    CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sample);
    size_t length = 0;
    char *pointer = NULL;
    if (!block || CMBlockBufferGetDataPointer(block, 0, NULL, &length, &pointer) != kCMBlockBufferNoErr || !pointer || length == 0) {
        return;
    }
    self.sample = [NSData dataWithBytes:pointer length:length];
    CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sample);
    if (format) {
        NSData *params = [self parameterSets:format];
        if (params) {
            self.params = params;
        }
    }
    BOOL key = YES;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sample, false);
    if (attachments && CFArrayGetCount(attachments) > 0) {
        CFDictionaryRef info = CFArrayGetValueAtIndex(attachments, 0);
        CFBooleanRef notSync = info ? CFDictionaryGetValue(info, kCMSampleAttachmentKey_NotSync) : NULL;
        if (notSync == kCFBooleanTrue) {
            key = NO;
        }
    }
    _key = key;
}

- (void)accept:(CMSampleBufferRef)sample status:(OSStatus)status token:(intptr_t)token {
    [_done lock];
    if (token != _waiting) {
        [_done unlock];
        return;
    }
    _status = status;
    if (status == noErr && sample) {
        [self captureSample:sample];
    }
    _got = YES;
    [_done signal];
    [_done unlock];
}

- (CVPixelBufferRef)bufferFor:(const uint8_t *)nv12 CF_RETURNS_RETAINED {
    CVPixelBufferRef buffer = NULL;
    CVPixelBufferPoolRef pool = VTCompressionSessionGetPixelBufferPool(_session);
    if (pool) {
        CVPixelBufferPoolCreatePixelBuffer(NULL, pool, &buffer);
    }
    if (!buffer) {
        NSDictionary *attrs = @{
            (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
            (id)kCVPixelBufferIOSurfacePropertiesKey : @{},
        };
        CVPixelBufferCreate(NULL, self.width, self.height, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, (__bridge CFDictionaryRef)attrs, &buffer);
    }
    if (buffer && !copyNV12(buffer, nv12, self.width, self.height)) {
        CVPixelBufferRelease(buffer);
        return NULL;
    }
    return buffer;
}

- (int)encode:(const uint8_t *)nv12 length:(size_t)length key:(BOOL)key frame:(SwarmVtFrame *)frame error:(char **)error {
    size_t need = (size_t)self.width * (size_t)self.height * 3 / 2;
    if (!_session || !nv12 || length < need) {
        if (error) {
            *error = copyMessage(@"The picture wasn't the size the encoder was made for.");
        }
        return -1;
    }
    CVPixelBufferRef buffer = [self bufferFor:nv12];
    if (!buffer) {
        if (error) {
            *error = copyMessage(@"The encoder wouldn't take the picture.");
        }
        return -1;
    }
    CFDictionaryRef options = NULL;
    if (key) {
        const void *keys[] = {kVTEncodeFrameOptionKey_ForceKeyFrame};
        const void *values[] = {kCFBooleanTrue};
        options = CFDictionaryCreate(NULL, keys, values, 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    }
    [_done lock];
    _got = NO;
    _status = noErr;
    self.sample = nil;
    _waiting += 1;
    intptr_t token = _waiting;
    [_done unlock];
    CMTime pts = CMTimeMake(self.frames, self.fps > 0 ? self.fps : 25);
    self.frames += 1;
    OSStatus status = VTCompressionSessionEncodeFrame(_session, buffer, pts, kCMTimeInvalid, options, (void *)token, NULL);
    if (options) {
        CFRelease(options);
    }
    CVPixelBufferRelease(buffer);
    if (status != noErr) {
        if (error) {
            *error = copyMessage([NSString stringWithFormat:@"The encoder rejected a picture (%d).", (int)status]);
        }
        return -1;
    }
    [_done lock];
    if (!_got) {
        [_done unlock];
        VTCompressionSessionCompleteFrames(_session, kCMTimeInvalid);
        [_done lock];
    }
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:0.25];
    while (!_got && [_done waitUntilDate:deadline]) {
    }
    BOOL got = _got;
    OSStatus encoded = _status;
    NSData *sample = self.sample;
    NSData *params = self.params;
    uint32_t lengthSize = _lengthSize;
    BOOL isKey = _key || key;
    [_done unlock];
    if (!got || encoded != noErr) {
        if (encoded != noErr) {
            if (error) {
                *error = copyMessage([NSString stringWithFormat:@"The encoder failed (%d).", (int)encoded]);
            }
            return -1;
        }
        return 1;
    }
    if (!sample) {
        if (self.frames <= 1) {
            if (error) {
                *error = copyMessage(@"The encoder produced no picture.");
            }
            return -1;
        }
        return 1;
    }
    frame->sample = malloc(sample.length);
    frame->params = params.length > 0 ? malloc(params.length) : NULL;
    if (!frame->sample || (params.length > 0 && !frame->params)) {
        free(frame->sample);
        free(frame->params);
        frame->sample = NULL;
        frame->params = NULL;
        if (error) {
            *error = copyMessage(@"Out of memory encoding a picture.");
        }
        return -1;
    }
    memcpy(frame->sample, sample.bytes, sample.length);
    frame->sample_len = sample.length;
    if (params.length > 0) {
        memcpy(frame->params, params.bytes, params.length);
        frame->params_len = params.length;
    }
    frame->length_size = lengthSize == 0 ? 4 : lengthSize;
    frame->key = isKey ? 1 : 0;
    return 0;
}

- (void)close {
    if (_session) {
        VTCompressionSessionInvalidate(_session);
        CFRelease(_session);
        _session = NULL;
    }
}

@end

@interface SwarmDecoder : NSObject {
    VTDecompressionSessionRef _session;
    CMFormatDescriptionRef _format;
    intptr_t _waiting;
    BOOL _got;
    OSStatus _status;
}
@property(nonatomic) BOOL hevc;
@property(nonatomic, strong) NSCondition *done;
@property(nonatomic, strong) NSData *params;
@property(nonatomic) int32_t width;
@property(nonatomic) int32_t height;
@property(nonatomic) uint8_t *nv12;
@property(nonatomic) size_t nv12Len;
- (int)decode:(const uint8_t *)params paramsLen:(size_t)paramsLen sample:(const uint8_t *)sample sampleLen:(size_t)sampleLen picture:(SwarmVtPicture *)picture error:(char **)error;
- (void)accept:(CVImageBufferRef)image status:(OSStatus)status token:(intptr_t)token;
- (void)close;
@end

static void decodeCallback(void *refcon, void *source, OSStatus status, VTDecodeInfoFlags flags, CVImageBufferRef image, CMTime pts, CMTime duration) {
    (void)flags;
    (void)pts;
    (void)duration;
    SwarmDecoder *decoder = (__bridge SwarmDecoder *)refcon;
    [decoder accept:image status:status token:(intptr_t)source];
}

@implementation SwarmDecoder

- (instancetype)init {
    if ((self = [super init])) {
        _done = [[NSCondition alloc] init];
    }
    return self;
}

- (void)dealloc {
    [self close];
    free(_nv12);
    _nv12 = NULL;
}

- (void)accept:(CVImageBufferRef)image status:(OSStatus)status token:(intptr_t)token {
    [_done lock];
    if (token != _waiting) {
        [_done unlock];
        return;
    }
    _status = status;
    free(_nv12);
    _nv12 = NULL;
    _nv12Len = 0;
    if (status == noErr && image) {
        int32_t width = self.width;
        int32_t height = self.height;
        if (width < 2 || height < 2) {
            width = (int32_t)CVPixelBufferGetWidth(image);
            height = (int32_t)CVPixelBufferGetHeight(image);
        }
        width &= ~1;
        height &= ~1;
        size_t len = 0;
        uint8_t *nv12 = tightNV12(image, width, height, &len);
        if (nv12) {
            _nv12 = nv12;
            _nv12Len = len;
            self.width = width;
            self.height = height;
        }
    }
    _got = YES;
    [_done signal];
    [_done unlock];
}

- (BOOL)sessionFor:(const uint8_t *)params length:(size_t)length error:(char **)error {
    if (_session && self.params.length == length && memcmp(self.params.bytes, params, length) == 0) {
        return YES;
    }
    const uint8_t *nals[8];
    size_t sizes[8];
    size_t count = 0;
    if (!parseLengths(params, length, nals, sizes, &count, 8)) {
        if (error) {
            *error = copyMessage(@"The picture's parameter sets were cut short.");
        }
        return NO;
    }
    CMFormatDescriptionRef format = NULL;
    OSStatus status = self.hevc ? CMVideoFormatDescriptionCreateFromHEVCParameterSets(NULL, count, nals, sizes, 4, NULL, &format)
                                : CMVideoFormatDescriptionCreateFromH264ParameterSets(NULL, count, nals, sizes, 4, &format);
    if (status != noErr || !format) {
        if (error) {
            *error = copyMessage(@"The picture's parameter sets weren't accepted.");
        }
        return NO;
    }
    CGSize shown = CMVideoFormatDescriptionGetPresentationDimensions(format, true, true);
    if (shown.width >= 2 && shown.height >= 2) {
        self.width = (int32_t)shown.width & ~1;
        self.height = (int32_t)shown.height & ~1;
    }
    [self close];
    NSDictionary *dest = @{ (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange) };
    VTDecompressionOutputCallbackRecord callback = {.decompressionOutputCallback = decodeCallback, .decompressionOutputRefCon = (__bridge void *)self};
    status = VTDecompressionSessionCreate(NULL, format, NULL, (__bridge CFDictionaryRef)dest, &callback, &_session);
    if (status != noErr || !_session) {
        CFRelease(format);
        if (error) {
            *error = copyMessage(self.hevc ? @"No H.265 decoder." : @"No H.264 decoder.");
        }
        return NO;
    }
    _format = format;
    self.params = [NSData dataWithBytes:params length:length];
    return YES;
}

- (int)decode:(const uint8_t *)params paramsLen:(size_t)paramsLen sample:(const uint8_t *)sample sampleLen:(size_t)sampleLen picture:(SwarmVtPicture *)picture error:(char **)error {
    if (params && paramsLen > 0 && ![self sessionFor:params length:paramsLen error:error]) {
        return -1;
    }
    if (!_session || !sample || sampleLen == 0) {
        return 1;
    }
    CMBlockBufferRef block = NULL;
    OSStatus status = CMBlockBufferCreateWithMemoryBlock(NULL, NULL, sampleLen, NULL, NULL, 0, sampleLen, kCMBlockBufferAssureMemoryNowFlag, &block);
    if (status != kCMBlockBufferNoErr || !block || CMBlockBufferReplaceDataBytes(sample, block, 0, sampleLen) != kCMBlockBufferNoErr) {
        if (block) {
            CFRelease(block);
        }
        if (error) {
            *error = copyMessage(@"The picture couldn't be handed to the decoder.");
        }
        return -1;
    }
    CMSampleTimingInfo timing = {.duration = kCMTimeInvalid, .presentationTimeStamp = kCMTimeInvalid, .decodeTimeStamp = kCMTimeInvalid};
    size_t sampleSize = sampleLen;
    CMSampleBufferRef sampleBuffer = NULL;
    status = CMSampleBufferCreate(NULL, block, true, NULL, NULL, _format, 1, 1, &timing, 1, &sampleSize, &sampleBuffer);
    CFRelease(block);
    if (status != noErr || !sampleBuffer) {
        if (error) {
            *error = copyMessage(@"The picture couldn't be handed to the decoder.");
        }
        return -1;
    }
    [_done lock];
    _got = NO;
    _status = noErr;
    _waiting += 1;
    intptr_t token = _waiting;
    [_done unlock];
    VTDecodeInfoFlags info = 0;
    status = VTDecompressionSessionDecodeFrame(_session, sampleBuffer, 0, (void *)token, &info);
    CFRelease(sampleBuffer);
    if (status != noErr) {
        if (error) {
            *error = copyMessage([NSString stringWithFormat:@"The decoder rejected a picture (%d).", (int)status]);
        }
        return -1;
    }
    [_done lock];
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:0.25];
    while (!_got && [_done waitUntilDate:deadline]) {
    }
    BOOL got = _got;
    OSStatus decoded = _status;
    uint8_t *nv12 = _nv12;
    size_t len = _nv12Len;
    int32_t width = self.width;
    int32_t height = self.height;
    _nv12 = NULL;
    _nv12Len = 0;
    [_done unlock];
    if (!got || decoded != noErr) {
        free(nv12);
        if (decoded != noErr) {
            if (error) {
                *error = copyMessage([NSString stringWithFormat:@"The decoder failed (%d).", (int)decoded]);
            }
            return -1;
        }
        return 1;
    }
    if (!nv12 || width < 2 || height < 2) {
        free(nv12);
        return 1;
    }
    picture->nv12 = nv12;
    picture->len = len;
    picture->width = width;
    picture->height = height;
    return 0;
}

- (void)close {
    if (_session) {
        VTDecompressionSessionInvalidate(_session);
        CFRelease(_session);
        _session = NULL;
    }
    if (_format) {
        CFRelease(_format);
        _format = NULL;
    }
}

@end

static BOOL evenSize(int32_t width, int32_t height) {
    return width >= 2 && height >= 2 && width <= 8192 && height <= 8192 && (width % 2) == 0 && (height % 2) == 0;
}

void *swarm_vt_encoder_open(int32_t width, int32_t height, int32_t fps, int32_t bitrate, int hevc, char **error) {
    @autoreleasepool {
        if (!evenSize(width, height) || fps <= 0) {
            if (error) {
                *error = copyMessage(@"That picture size can't be encoded.");
            }
            return NULL;
        }
        SwarmEncoder *encoder = [[SwarmEncoder alloc] init];
        encoder.width = width;
        encoder.height = height;
        encoder.fps = fps;
        encoder.hevc = hevc != 0;
        if (![encoder openWithBitrate:(bitrate > 0 ? bitrate : 2000000) error:error]) {
            return NULL;
        }
        return (__bridge_retained void *)encoder;
    }
}

int swarm_vt_encoder_encode(void *handle, const uint8_t *nv12, size_t length, int key, SwarmVtFrame *frame, char **error) {
    if (!handle || !frame) {
        return -1;
    }
    @autoreleasepool {
        SwarmEncoder *encoder = (__bridge SwarmEncoder *)handle;
        memset(frame, 0, sizeof(*frame));
        return [encoder encode:nv12 length:length key:key != 0 frame:frame error:error];
    }
}

void swarm_vt_encoder_set_bitrate(void *handle, int32_t bitrate) {
    if (!handle || bitrate <= 0) {
        return;
    }
    @autoreleasepool {
        SwarmEncoder *encoder = (__bridge SwarmEncoder *)handle;
        [encoder setBitrate:bitrate];
    }
}

void swarm_vt_encoder_close(void *handle) {
    if (!handle) {
        return;
    }
    @autoreleasepool {
        SwarmEncoder *encoder = (__bridge_transfer SwarmEncoder *)handle;
        [encoder close];
    }
}

void swarm_vt_frame_free(SwarmVtFrame *frame) {
    if (!frame) {
        return;
    }
    free(frame->sample);
    free(frame->params);
    memset(frame, 0, sizeof(*frame));
}

void *swarm_vt_decoder_open(int hevc, char **error) {
    (void)error;
    @autoreleasepool {
        SwarmDecoder *decoder = [[SwarmDecoder alloc] init];
        decoder.hevc = hevc != 0;
        return (__bridge_retained void *)decoder;
    }
}

int swarm_vt_decoder_decode(void *handle, const uint8_t *params, size_t paramsLen, const uint8_t *sample, size_t sampleLen, SwarmVtPicture *picture, char **error) {
    if (!handle || !picture) {
        return -1;
    }
    @autoreleasepool {
        SwarmDecoder *decoder = (__bridge SwarmDecoder *)handle;
        memset(picture, 0, sizeof(*picture));
        return [decoder decode:params paramsLen:paramsLen sample:sample sampleLen:sampleLen picture:picture error:error];
    }
}

void swarm_vt_decoder_close(void *handle) {
    if (!handle) {
        return;
    }
    @autoreleasepool {
        SwarmDecoder *decoder = (__bridge_transfer SwarmDecoder *)handle;
        [decoder close];
    }
}

void swarm_vt_picture_free(SwarmVtPicture *picture) {
    if (!picture) {
        return;
    }
    free(picture->nv12);
    memset(picture, 0, sizeof(*picture));
}

static void probeCallback(void *refcon, void *source, OSStatus status, VTEncodeInfoFlags flags, CMSampleBufferRef sample) {
    (void)refcon;
    (void)source;
    (void)status;
    (void)flags;
    (void)sample;
}

void swarm_vt_h265(int *encode, int *decode) {
    if (encode) {
        *encode = 0;
    }
    if (decode) {
        *decode = VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC) ? 1 : 0;
    }
    @autoreleasepool {
        VTCompressionSessionRef session = NULL;
        OSStatus status = VTCompressionSessionCreate(NULL, 160, 160, kCMVideoCodecType_HEVC, NULL, NULL, NULL, probeCallback, NULL, &session);
        if (status == noErr && session) {
            if (encode) {
                *encode = 1;
            }
            VTCompressionSessionInvalidate(session);
            CFRelease(session);
        }
    }
}
