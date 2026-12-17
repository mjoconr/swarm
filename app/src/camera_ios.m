#import <AVFoundation/AVCaptureDevice.h>
#import <AVFoundation/AVCaptureInput.h>
#import <AVFoundation/AVCaptureSession.h>
#import <AVFoundation/AVCaptureVideoDataOutput.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>
#include <stdatomic.h>
#include <string.h>

typedef void (*SwarmCameraDevice)(void *, const char *, const char *);
typedef void (*SwarmCameraFrame)(void *, const uint8_t *, size_t, size_t, size_t);

@interface SwarmCamera : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate> {
    CVPixelBufferRef _pending;
}
@property(nonatomic, strong) AVCaptureDevice *device;
@property(nonatomic, strong) AVCaptureSession *session;
@property(nonatomic, strong) AVCaptureVideoDataOutput *output;
@property(nonatomic, strong) dispatch_queue_t queue;
@property(nonatomic, strong) NSCondition *ready;
- (CVPixelBufferRef)takeFor:(uint32_t)milliseconds CF_RETURNS_RETAINED;
@end

@implementation SwarmCamera
- (instancetype)init {
    if ((self = [super init])) {
        _session = [[AVCaptureSession alloc] init];
        // Leave the audio session alone. A call's microphone is separate,
        // and this capture is only pictures.
        _session.automaticallyConfiguresApplicationAudioSession = NO;
        _output = [[AVCaptureVideoDataOutput alloc] init];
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
    CVPixelBufferRetain(frame);
    [_ready lock];
    CVPixelBufferRef previous = _pending;
    _pending = frame;
    [_ready signal];
    [_ready unlock];
    CVPixelBufferRelease(previous);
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

static _Atomic int g_video_orientation = (int)AVCaptureVideoOrientationPortrait;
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

// Upright for how the phone is held, and not mirrored. The window mirrors
// a front camera itself, the way a mirror does; the pictures sent are as
// the camera sees.
static void applyOrientation(AVCaptureVideoDataOutput *output) {
    AVCaptureConnection *connection = nil;
    for (AVCaptureConnection *candidate in output.connections) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        if ([candidate isVideoOrientationSupported]) {
            connection = candidate;
            break;
        }
#pragma clang diagnostic pop
    }
    if (!connection) {
        return;
    }
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    AVCaptureVideoOrientation orient = (AVCaptureVideoOrientation)atomic_load(&g_video_orientation);
    if (connection.videoOrientation != orient) {
        connection.videoOrientation = orient;
    }
#pragma clang diagnostic pop
    if (connection.isVideoMirroringSupported) {
        connection.automaticallyAdjustsVideoMirroring = NO;
        connection.videoMirrored = NO;
    }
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

static void *cameraError(char **error, NSString *message) {
    *error = strdup(message.UTF8String ?: "The camera didn't start. Try again.");
    return NULL;
}

static void closeCamera(SwarmCamera *camera) {
    [camera.output setSampleBufferDelegate:nil queue:NULL];
    [camera.session stopRunning];
    dispatch_sync(camera.queue, ^{});
}

void *swarm_camera_open(const char *id, uint32_t width, uint32_t height, uint32_t fps, char **error) {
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
        configureDevice(device, width, height, fps);
        camera.output.videoSettings = @{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA)};
        camera.output.alwaysDiscardsLateVideoFrames = YES;
        [camera.output setSampleBufferDelegate:camera queue:camera.queue];
        installOrientationUpdates();
        applyOrientation(camera.output);
        [camera.session commitConfiguration];
        [camera.session startRunning];
        if (!camera.session.running) {
            closeCamera(camera);
            return cameraError(error, @"The camera didn't start. Try again.");
        }
        return (__bridge_retained void *)camera;
    }
}

int swarm_camera_take(void *handle, uint32_t milliseconds, SwarmCameraFrame emit, void *context) {
    @autoreleasepool {
        SwarmCamera *camera = (__bridge SwarmCamera *)handle;
        applyOrientation(camera.output);
        CVPixelBufferRef frame = [camera takeFor:milliseconds];
        if (!frame) {
            return camera.session.running && camera.device.connected ? 0 : -1;
        }
        int taken = 0;
        if (CVPixelBufferGetPixelFormatType(frame) == kCVPixelFormatType_32BGRA &&
            CVPixelBufferLockBaseAddress(frame, kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess) {
            emit(context, CVPixelBufferGetBaseAddress(frame), CVPixelBufferGetWidth(frame),
                 CVPixelBufferGetHeight(frame), CVPixelBufferGetBytesPerRow(frame));
            CVPixelBufferUnlockBaseAddress(frame, kCVPixelBufferLock_ReadOnly);
            taken = 1;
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
