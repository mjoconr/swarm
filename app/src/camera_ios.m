#import <AVFoundation/AVCaptureDevice.h>
#import <AVFoundation/AVCaptureInput.h>
#import <AVFoundation/AVCaptureMetadataOutput.h>
#import <AVFoundation/AVCaptureSession.h>
#import <AVFoundation/AVCaptureVideoDataOutput.h>
#import <AVFoundation/AVMetadataObject.h>
#import <Accelerate/Accelerate.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

typedef void (*SwarmCameraDevice)(void *, const char *, const char *);
typedef void (*SwarmCameraFrame)(void *, const uint8_t *, size_t, size_t, size_t);
typedef void (*SwarmCameraCode)(void *, const char *);

// Longest side handed to Rust. A phone call sends 720p, and a 4K or
// 12MP buffer turned into RGB a pixel at a time is what made the
// preview crawl. The session preset scales in the camera hardware;
// this is the backstop when a device has no such preset.
static const size_t kPreviewLongSide = 1280;

@interface SwarmCamera : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate, AVCaptureMetadataOutputObjectsDelegate> {
    CVPixelBufferRef _pending;
    int _applied;
}
@property(nonatomic, strong) AVCaptureDevice *device;
@property(nonatomic, strong) AVCaptureSession *session;
@property(nonatomic, strong) AVCaptureVideoDataOutput *output;
@property(nonatomic, strong) AVCaptureMetadataOutput *metadata;
@property(nonatomic, copy) NSArray<NSString *> *codes;
@property(nonatomic) BOOL readsCodes;
@property(nonatomic, strong) dispatch_queue_t queue;
@property(nonatomic, strong) NSCondition *ready;
- (CVPixelBufferRef)takeFor:(uint32_t)milliseconds CF_RETURNS_RETAINED;
- (void)orientIfNeeded;
@end

// Upright for how the phone is held. The sensor is landscape; these are
// the angles AVCaptureConnection applies in hardware (videoRotationAngle
// on iOS 17, videoOrientation before that). 90 is portrait.
static CGFloat rotationAngle(int orient) {
    switch ((AVCaptureVideoOrientation)orient) {
    case AVCaptureVideoOrientationLandscapeRight:
        return 0;
    case AVCaptureVideoOrientationLandscapeLeft:
        return 180;
    case AVCaptureVideoOrientationPortraitUpsideDown:
        return 270;
    case AVCaptureVideoOrientationPortrait:
    default:
        return 90;
    }
}

// How the phone is held, written on the main thread and read when a
// picture is taken. Portrait until the scene says otherwise.
static _Atomic int g_video_orientation = (int)AVCaptureVideoOrientationPortrait;

@implementation SwarmCamera
- (instancetype)init {
    if ((self = [super init])) {
        _session = [[AVCaptureSession alloc] init];
        // Leave the audio session alone. A call's microphone is separate,
        // and this capture is only pictures.
        _session.automaticallyConfiguresApplicationAudioSession = NO;
        _output = [[AVCaptureVideoDataOutput alloc] init];
        _codes = @[];
        _queue = dispatch_queue_create("swarm.camera", DISPATCH_QUEUE_SERIAL);
        _ready = [[NSCondition alloc] init];
    }
    return self;
}

- (void)captureOutput:(AVCaptureOutput *)output
    didOutputSampleBuffer:(CMSampleBufferRef)sample
           fromConnection:(AVCaptureConnection *)connection {
    (void)output;
    (void)connection;
    CVPixelBufferRef frame = CMSampleBufferGetImageBuffer(sample);
    if (!frame) {
        return;
    }
    // Keep the newest picture and return. Converting or scaling here
    // would stall this queue, and the preview would wait on it.
    CVPixelBufferRetain(frame);
    [_ready lock];
    CVPixelBufferRef previous = _pending;
    _pending = frame;
    [_ready signal];
    [_ready unlock];
    CVPixelBufferRelease(previous);
}

- (void)captureOutput:(AVCaptureOutput *)output
    didOutputMetadataObjects:(NSArray<__kindof AVMetadataObject *> *)metadataObjects
              fromConnection:(AVCaptureConnection *)connection {
    (void)output;
    (void)connection;
    NSMutableArray<NSString *> *found = [NSMutableArray array];
    for (AVMetadataObject *object in metadataObjects) {
        if (![object isKindOfClass:[AVMetadataMachineReadableCodeObject class]]) {
            continue;
        }
        NSString *text = [(AVMetadataMachineReadableCodeObject *)object stringValue];
        if (text.length == 0 || text.length > 16384 || [found containsObject:text]) {
            continue;
        }
        [found addObject:text];
        if (found.count == 8) {
            break;
        }
    }
    [_ready lock];
    self.codes = found;
    [_ready unlock];
}

- (CVPixelBufferRef)takeFor:(uint32_t)milliseconds {
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:milliseconds / 1000.0];
    [_ready lock];
    while (!_pending && [_ready waitUntilDate:deadline]) {
    }
    CVPixelBufferRef frame = _pending;
    _pending = NULL;
    [_ready unlock];
    return frame;
}

- (void)resetOrientation {
    _applied = 0;
}

- (void)orientIfNeeded {
    int orient = atomic_load(&g_video_orientation);
    if (orient == _applied) {
        return;
    }
    AVCaptureConnection *connection = nil;
    CGFloat angle = rotationAngle(orient);
    for (AVCaptureConnection *candidate in self.output.connections) {
        if (@available(iOS 17.0, *)) {
            if ([candidate isVideoRotationAngleSupported:angle]) {
                connection = candidate;
                break;
            }
        } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            if ([candidate isVideoOrientationSupported]) {
                connection = candidate;
                break;
            }
#pragma clang diagnostic pop
        }
    }
    if (!connection) {
        return;
    }
    // The connection rotates the buffer. Doing it here, once, is the
    // camera's own work; a loop over the pixels is what made a portrait
    // preview too slow to follow.
    if (@available(iOS 17.0, *)) {
        connection.videoRotationAngle = angle;
    } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        AVCaptureVideoOrientation video = (AVCaptureVideoOrientation)orient;
        if ([connection isVideoOrientationSupported]) {
            connection.videoOrientation = video;
        }
#pragma clang diagnostic pop
    }
    if (connection.isVideoMirroringSupported) {
        connection.automaticallyAdjustsVideoMirroring = NO;
        connection.videoMirrored = NO;
    }
    _applied = orient;
}

- (void)dealloc {
    CVPixelBufferRelease(_pending);
}
@end

// The app's interface orientation, as a capture orientation. Read on the
// main thread. Unknown (the scene isn't up yet) stays portrait, which is
// how the phone is held for a code.
static AVCaptureVideoOrientation interfaceOrientation(void) {
    AVCaptureVideoOrientation orient = AVCaptureVideoOrientationPortrait;
    for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) {
            continue;
        }
        UIInterfaceOrientation face = ((UIWindowScene *)scene).interfaceOrientation;
        if (face == UIInterfaceOrientationUnknown) {
            continue;
        }
        switch (face) {
        case UIInterfaceOrientationLandscapeLeft:
            orient = AVCaptureVideoOrientationLandscapeLeft;
            break;
        case UIInterfaceOrientationLandscapeRight:
            orient = AVCaptureVideoOrientationLandscapeRight;
            break;
        case UIInterfaceOrientationPortraitUpsideDown:
            orient = AVCaptureVideoOrientationPortraitUpsideDown;
            break;
        default:
            orient = AVCaptureVideoOrientationPortrait;
            break;
        }
        break;
    }
    return orient;
}

static id g_orientation_observer;

static void noteOrientation(void) {
    atomic_store(&g_video_orientation, (int)interfaceOrientation());
}

// Once, on the main thread: remember how the phone is held, and again
// whenever it turns. The camera thread only reads the atomic.
static void installOrientationUpdates(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        void (^install)(void) = ^{
            [UIDevice.currentDevice beginGeneratingDeviceOrientationNotifications];
            g_orientation_observer = [[NSNotificationCenter defaultCenter]
                addObserverForName:UIDeviceOrientationDidChangeNotification
                            object:nil
                             queue:NSOperationQueue.mainQueue
                        usingBlock:^(__unused NSNotification *note) { noteOrientation(); }];
            noteOrientation();
        };
        if ([NSThread isMainThread]) {
            install();
        } else {
            dispatch_sync(dispatch_get_main_queue(), install);
        }
    });
}

static NSString *cameraName(AVCaptureDevice *device) {
    switch (device.position) {
    case AVCaptureDevicePositionFront:
        return @"front camera";
    case AVCaptureDevicePositionBack:
        return @"back camera";
    default:
        return @"plugged-in camera";
    }
}

// Front first (a call's usual camera), then the back (a QR code), then
// anything plugged in. Wide cameras only: the ultra-wide and the telephoto
// are the same two sides again.
void swarm_camera_devices(SwarmCameraDevice emit, void *context) {
    @autoreleasepool {
        NSMutableArray<AVCaptureDeviceType> *types =
            [NSMutableArray arrayWithObject:AVCaptureDeviceTypeBuiltInWideAngleCamera];
        if (@available(iOS 17.0, *)) {
            [types addObject:AVCaptureDeviceTypeExternal];
        }
        AVCaptureDeviceDiscoverySession *discovery = [AVCaptureDeviceDiscoverySession
            discoverySessionWithDeviceTypes:types
                                   mediaType:AVMediaTypeVideo
                                    position:AVCaptureDevicePositionUnspecified];
        NSArray<NSNumber *> *order = @[
            @(AVCaptureDevicePositionFront),
            @(AVCaptureDevicePositionBack),
            @(AVCaptureDevicePositionUnspecified),
        ];
        for (NSNumber *position in order) {
            for (AVCaptureDevice *device in discovery.devices) {
                if (device.position != position.integerValue || device.uniqueID.length == 0) {
                    continue;
                }
                emit(context, cameraName(device).UTF8String, device.uniqueID.UTF8String);
            }
        }
    }
}

// 1 allowed, 0 the person said no, -1 the question wasn't answered in time,
// -2 the app never said why it wants the camera, -3 the phone won't allow it.
int swarm_camera_authorize(void) {
    @autoreleasepool {
        if (![NSBundle.mainBundle objectForInfoDictionaryKey:@"NSCameraUsageDescription"]) {
            return -2;
        }
        AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo];
        if (status == AVAuthorizationStatusAuthorized) {
            return 1;
        }
        if (status == AVAuthorizationStatusRestricted) {
            return -3;
        }
        if (status == AVAuthorizationStatusDenied) {
            return 0;
        }
        dispatch_semaphore_t replied = dispatch_semaphore_create(0);
        __block BOOL allowed = NO;
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo completionHandler:^(BOOL granted) {
            allowed = granted;
            dispatch_semaphore_signal(replied);
        }];
        // The system shows the question. This waits on the camera thread;
        // the window's thread keeps drawing, which is what presents it.
        if (dispatch_semaphore_wait(replied, dispatch_time(DISPATCH_TIME_NOW, 60 * NSEC_PER_SEC)) != 0) {
            return -1;
        }
        return allowed ? 1 : 0;
    }
}

typedef struct {
    CMTime duration;
    double rate;
    int64_t area;
    BOOL fits;
} SwarmCameraMode;

static BOOL betterMode(SwarmCameraMode mode, SwarmCameraMode best) {
    if (mode.fits != best.fits) {
        return mode.fits;
    }
    BOOL smooth = mode.rate >= 25;
    BOOL bestSmooth = best.rate >= 25;
    if (smooth != bestSmooth) {
        return smooth;
    }
    if (mode.area != best.area) {
        return mode.fits ? mode.area > best.area : mode.area < best.area;
    }
    return mode.rate > best.rate;
}

// Used when the session has no 720p or 480p preset. Still refuses a
// full-sensor still: nothing above the size asked for, and nothing
// that can't keep up.
static void configureDevice(AVCaptureDevice *device, uint32_t width, uint32_t height, uint32_t fps) {
    AVCaptureDeviceFormat *bestFormat = nil;
    SwarmCameraMode best = {0};
    for (AVCaptureDeviceFormat *format in device.formats) {
        CMVideoDimensions size = CMVideoFormatDescriptionGetDimensions(format.formatDescription);
        if (size.width <= 0 || size.height <= 0 || size.width > 4096 || size.height > 4096) {
            continue;
        }
        SwarmCameraMode mode = {
            .area = (int64_t)size.width * size.height,
            .fits = (uint32_t)size.width <= width && (uint32_t)size.height <= height,
        };
        for (AVFrameRateRange *range in format.videoSupportedFrameRateRanges) {
            if (fps < range.minFrameRate) {
                continue;
            }
            double rate = MIN(fps, range.maxFrameRate);
            if (rate > mode.rate) {
                mode.rate = rate;
                mode.duration = fps >= range.maxFrameRate ? range.minFrameDuration : CMTimeMake(1, (int32_t)fps);
            }
        }
        if (mode.rate > 0 && (!bestFormat || betterMode(mode, best))) {
            best = mode;
            bestFormat = format;
        }
    }
    if (bestFormat && [device lockForConfiguration:nil]) {
        device.activeFormat = bestFormat;
        device.activeVideoMinFrameDuration = best.duration;
        device.activeVideoMaxFrameDuration = best.duration;
        [device unlockForConfiguration];
    }
}

// 30 a second when the chosen format can. A photo format's 15, or a
// 60 the preview then has to throw away, is the other way it went slow.
static void preferThirty(AVCaptureDevice *device) {
    BOOL can = NO;
    for (AVFrameRateRange *range in device.activeFormat.videoSupportedFrameRateRanges) {
        if (range.minFrameRate <= 30.0 && range.maxFrameRate >= 30.0) {
            can = YES;
            break;
        }
    }
    if (!can || ![device lockForConfiguration:nil]) {
        return;
    }
    device.activeVideoMinFrameDuration = CMTimeMake(1, 30);
    device.activeVideoMaxFrameDuration = CMTimeMake(1, 30);
    [device unlockForConfiguration];
}

static BOOL setPreset(AVCaptureSession *session, AVCaptureSessionPreset preset) {
    if (![session canSetSessionPreset:preset]) {
        return NO;
    }
    session.sessionPreset = preset;
    return YES;
}

// QR types are often empty until the session has a running input, and
// setting a type that isn't available raises. YES once QR is selected.
static BOOL enableQr(AVCaptureMetadataOutput *metadata) {
    if (![metadata.availableMetadataObjectTypes containsObject:AVMetadataObjectTypeQRCode]) {
        return NO;
    }
    metadata.metadataObjectTypes = @[AVMetadataObjectTypeQRCode];
    return YES;
}

static void *cameraError(char **error, NSString *message) {
    *error = strdup(message.UTF8String ?: "The camera didn't start. Try again.");
    return NULL;
}

static void closeCamera(SwarmCamera *camera) {
    [camera.output setSampleBufferDelegate:nil queue:NULL];
    [camera.metadata setMetadataObjectsDelegate:nil queue:NULL];
    [camera.session stopRunning];
    dispatch_sync(camera.queue, ^{});
}

void *swarm_camera_open(const char *id, uint32_t width, uint32_t height, uint32_t fps, int scan, char **error) {
    @autoreleasepool {
        AVCaptureDevice *device = [AVCaptureDevice deviceWithUniqueID:@(id)];
        if (!device) {
            return cameraError(error, @"That camera isn't available.");
        }
        NSError *reason = nil;
        AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:device error:&reason];
        if (!input) {
            return cameraError(error, reason.localizedDescription ?: @"The camera didn't start. Try again.");
        }

        SwarmCamera *camera = [[SwarmCamera alloc] init];
        camera.device = device;
        if (![camera.session canAddInput:input] || ![camera.session canAddOutput:camera.output]) {
            return cameraError(error, @"The camera didn't start. Try again.");
        }
        [camera.session beginConfiguration];
        [camera.session addInput:input];
        [camera.session addOutput:camera.output];
        // 720p (or 480p) is scaled by the camera. Setting a format by
        // hand instead switches the preset to input priority and can
        // land on the full sensor, which is what the preview was copying.
        // configureDevice is the fallback and sets its own frame rate.
        // A preset's rate is set once the session has applied it.
        BOOL preset = setPreset(camera.session, AVCaptureSessionPreset1280x720) ||
            setPreset(camera.session, AVCaptureSessionPreset640x480);
        if (!preset) {
            configureDevice(device, width, height, fps);
        }
        camera.output.videoSettings = @{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA)};
        camera.output.alwaysDiscardsLateVideoFrames = YES;
        [camera.output setSampleBufferDelegate:camera queue:camera.queue];
        if (scan) {
            AVCaptureMetadataOutput *metadata = [[AVCaptureMetadataOutput alloc] init];
            if ([camera.session canAddOutput:metadata]) {
                [camera.session addOutput:metadata];
                [metadata setMetadataObjectsDelegate:camera queue:camera.queue];
                camera.metadata = metadata;
                camera.readsCodes = enableQr(metadata);
            }
        }
        installOrientationUpdates();
        // Once while the session is being configured, so the first
        // pictures are already upright, and again after it commits in
        // case the connection only takes the angle then.
        [camera orientIfNeeded];
        [camera.session commitConfiguration];
        [camera resetOrientation];
        [camera orientIfNeeded];
        if (preset) {
            preferThirty(device);
        }
        [camera.session startRunning];
        if (camera.metadata && !camera.readsCodes) {
            [camera.session beginConfiguration];
            camera.readsCodes = enableQr(camera.metadata);
            if (!camera.readsCodes) {
                [camera.metadata setMetadataObjectsDelegate:nil queue:NULL];
                [camera.session removeOutput:camera.metadata];
                camera.metadata = nil;
            }
            [camera.session commitConfiguration];
        }
        if (!camera.session.running) {
            closeCamera(camera);
            return cameraError(error, @"The camera didn't start. Try again.");
        }
        return (__bridge_retained void *)camera;
    }
}

int swarm_camera_reads_codes(void *handle) {
    SwarmCamera *camera = (__bridge SwarmCamera *)handle;
    return camera.readsCodes ? 1 : 0;
}

void swarm_camera_codes(void *handle, SwarmCameraCode emit, void *context) {
    @autoreleasepool {
        SwarmCamera *camera = (__bridge SwarmCamera *)handle;
        if (!camera.readsCodes || !emit) {
            return;
        }
        [camera.ready lock];
        NSArray<NSString *> *codes = camera.codes;
        [camera.ready unlock];
        for (NSString *code in codes) {
            const char *text = code.UTF8String;
            if (text) {
                emit(context, text);
            }
        }
    }
}

// BGRA from the camera, scaled down when it's still larger than the
// preview, then RGB. Both are Accelerate, on the thread that asked for
// the picture, not on the capture queue.
static uint8_t *rgbFromBGRA(const uint8_t *bgra, size_t width, size_t height, size_t stride, size_t *outWidth, size_t *outHeight) {
    size_t dw = width;
    size_t dh = height;
    const uint8_t *src = bgra;
    size_t srcStride = stride;
    uint8_t *scaled = NULL;
    size_t longSide = width > height ? width : height;
    if (longSide > kPreviewLongSide && width > 0 && height > 0) {
        dw = width * kPreviewLongSide / longSide;
        dh = height * kPreviewLongSide / longSide;
        if (dw < 1) {
            dw = 1;
        }
        if (dh < 1) {
            dh = 1;
        }
        size_t scaledStride = dw * 4;
        scaled = malloc(scaledStride * dh);
        if (!scaled) {
            return NULL;
        }
        vImage_Buffer in = {(void *)bgra, height, width, stride};
        vImage_Buffer out = {scaled, dh, dw, scaledStride};
        if (vImageScale_ARGB8888(&in, &out, NULL, kvImageNoFlags) != kvImageNoError) {
            free(scaled);
            return NULL;
        }
        src = scaled;
        srcStride = scaledStride;
    }
    size_t rgbStride = dw * 3;
    uint8_t *rgb = malloc(rgbStride * dh);
    if (!rgb) {
        free(scaled);
        return NULL;
    }
    vImage_Buffer in = {(void *)src, dh, dw, srcStride};
    vImage_Buffer out = {rgb, dh, dw, rgbStride};
    vImage_Error err = vImageConvert_BGRA8888toRGB888(&in, &out, kvImageNoFlags);
    free(scaled);
    if (err != kvImageNoError) {
        free(rgb);
        return NULL;
    }
    *outWidth = dw;
    *outHeight = dh;
    return rgb;
}

int swarm_camera_take(void *handle, uint32_t milliseconds, SwarmCameraFrame emit, void *context) {
    @autoreleasepool {
        SwarmCamera *camera = (__bridge SwarmCamera *)handle;
        [camera orientIfNeeded];
        CVPixelBufferRef frame = [camera takeFor:milliseconds];
        if (!frame) {
            return camera.session.running && camera.device.connected ? 0 : -1;
        }
        int taken = 0;
        if (CVPixelBufferGetPixelFormatType(frame) == kCVPixelFormatType_32BGRA &&
            CVPixelBufferLockBaseAddress(frame, kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess) {
            size_t width = 0;
            size_t height = 0;
            uint8_t *rgb = rgbFromBGRA(CVPixelBufferGetBaseAddress(frame), CVPixelBufferGetWidth(frame),
                                       CVPixelBufferGetHeight(frame), CVPixelBufferGetBytesPerRow(frame), &width, &height);
            CVPixelBufferUnlockBaseAddress(frame, kCVPixelBufferLock_ReadOnly);
            if (rgb && width > 0 && height > 0) {
                emit(context, rgb, width, height, width * 3);
                taken = 1;
            }
            free(rgb);
        }
        CVPixelBufferRelease(frame);
        return taken;
    }
}

void swarm_camera_close(void *handle) {
    @autoreleasepool {
        SwarmCamera *camera = (__bridge_transfer SwarmCamera *)handle;
        closeCamera(camera);
    }
}
