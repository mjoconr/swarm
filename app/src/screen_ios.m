// Screen sharing on iPhone.
//
// Prefer the Broadcast Upload Extension: the person taps Start Broadcast,
// iOS captures every app, and this file reads the newest picture from the
// App Group. If that extension or App Group is not available, ReplayKit
// captures Swarm itself while the app is open. While sharing, a silent
// audio session keeps the process alive so pictures still go out after
// the person leaves Swarm.

#import "../../ios/screen_frame.h"
#import "../../ios/screen_ipc.h"
#import <AVFoundation/AVFoundation.h>
#import <Foundation/Foundation.h>
#import <ReplayKit/ReplayKit.h>
#import <UIKit/UIKit.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

static void copy_error(char *error, size_t error_size, NSString *message) {
    if (!error || error_size == 0) {
        return;
    }
    const char *utf8 = message.UTF8String ?: "This iPhone could not share its screen. Try again.";
    strncpy(error, utf8, error_size - 1);
    error[error_size - 1] = 0;
}

static NSString *app_bundle_id(void) {
    return NSBundle.mainBundle.bundleIdentifier ?: @"net.pineview.swarm";
}

static NSString *group_id(void) {
    char group[256];
    if (swarm_screen_group_id(app_bundle_id().UTF8String, group, sizeof group) != 0) {
        return nil;
    }
    return [NSString stringWithUTF8String:group];
}

static NSString *extension_id(void) {
    char ext[256];
    if (swarm_screen_extension_id(app_bundle_id().UTF8String, ext, sizeof ext) != 0) {
        return nil;
    }
    return [NSString stringWithUTF8String:ext];
}

static NSURL *group_container(void) {
    NSString *group = group_id();
    if (!group) {
        return nil;
    }
    return [[NSFileManager defaultManager] containerURLForSecurityApplicationGroupIdentifier:group];
}

static BOOL extension_embedded(void) {
    NSString *plugins = NSBundle.mainBundle.builtInPlugInsPath;
    if (!plugins) {
        return NO;
    }
    NSString *appex = [plugins stringByAppendingPathComponent:@"SwarmBroadcast.appex"];
    return [[NSFileManager defaultManager] fileExistsAtPath:appex];
}

static UIWindow *key_window(void) {
    for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) {
            continue;
        }
        UIWindowScene *windowScene = (UIWindowScene *)scene;
        for (UIWindow *window in windowScene.windows) {
            if (window.isKeyWindow) {
                return window;
            }
        }
        if (windowScene.windows.count) {
            return windowScene.windows.firstObject;
        }
    }
    return UIApplication.sharedApplication.windows.firstObject;
}

static void on_main(void (^block)(void)) {
    if ([NSThread isMainThread]) {
        block();
    } else {
        dispatch_sync(dispatch_get_main_queue(), block);
    }
}

@interface SwarmSilentSound : NSObject
@property(nonatomic, strong) AVAudioPlayer *player;
@property(nonatomic) BOOL started;
@end

@implementation SwarmSilentSound
- (NSData *)silentWav {
    // One second of 8-bit mono silence, looped. iOS keeps an app with the
    // audio background mode alive only while audio is actually playing.
    uint32_t samples = 8000;
    uint32_t dataSize = samples;
    uint32_t fileSize = 36 + dataSize;
    NSMutableData *data = [NSMutableData dataWithLength:44 + dataSize];
    uint8_t *b = data.mutableBytes;
    memcpy(b, "RIFF", 4);
    b[4] = fileSize & 0xff;
    b[5] = (fileSize >> 8) & 0xff;
    b[6] = (fileSize >> 16) & 0xff;
    b[7] = (fileSize >> 24) & 0xff;
    memcpy(b + 8, "WAVEfmt ", 8);
    b[16] = 16;
    b[20] = 1;
    b[22] = 1;
    b[24] = 0x40;
    b[25] = 0x1f;
    b[28] = 0x40;
    b[29] = 0x1f;
    b[32] = 1;
    b[34] = 8;
    memcpy(b + 36, "data", 4);
    b[40] = dataSize & 0xff;
    b[41] = (dataSize >> 8) & 0xff;
    memset(b + 44, 128, dataSize);
    return data;
}

- (void)start {
    AVAudioSession *session = AVAudioSession.sharedInstance;
    if ([session.category isEqualToString:AVAudioSessionCategoryPlayAndRecord]) {
        return;
    }
    NSError *error = nil;
    [session setCategory:AVAudioSessionCategoryPlayback withOptions:AVAudioSessionCategoryOptionMixWithOthers error:&error];
    [session setActive:YES error:&error];
    self.player = [[AVAudioPlayer alloc] initWithData:[self silentWav] error:&error];
    self.player.numberOfLoops = -1;
    self.player.volume = 0;
    [self.player play];
    self.started = YES;
}

- (void)stop {
    if (!self.started) {
        return;
    }
    [self.player stop];
    self.player = nil;
    AVAudioSession *session = AVAudioSession.sharedInstance;
    if (![session.category isEqualToString:AVAudioSessionCategoryPlayAndRecord]) {
        [session setActive:NO withOptions:AVAudioSessionSetActiveOptionNotifyOthersOnDeactivation error:nil];
    }
    self.started = NO;
}
@end

@interface SwarmIosScreen : NSObject <RPScreenRecorderDelegate>
@property(nonatomic) BOOL broadcast;
@property(nonatomic) int fd;
@property(nonatomic) SwarmScreenHeader *map;
@property(nonatomic) size_t mapSize;
@property(nonatomic) uint32_t lastSeq;
@property(nonatomic) uint32_t width;
@property(nonatomic) uint32_t height;
@property(nonatomic, strong) NSData *latest;
@property(nonatomic, strong) NSCondition *ready;
@property(nonatomic, copy) NSString *ended;
@property(nonatomic, strong) SwarmSilentSound *keepalive;
@property(nonatomic, strong) RPSystemBroadcastPickerView *picker;
- (BOOL)startBroadcast:(BOOL)quiet error:(char *)error errorSize:(size_t)error_size;
- (BOOL)startInApp:(char *)error errorSize:(size_t)error_size;
- (int)readWait:(BOOL)wait rgb:(uint8_t *)rgb rgbSize:(size_t)rgb_size width:(uint32_t *)width height:(uint32_t *)height error:(char *)error errorSize:(size_t)error_size;
- (void)closeScreen;
@end

@implementation SwarmIosScreen

- (instancetype)init {
    if ((self = [super init])) {
        _fd = -1;
        _ready = [[NSCondition alloc] init];
        _keepalive = [[SwarmSilentSound alloc] init];
    }
    return self;
}

- (NSURL *)shareFile {
    return [group_container() URLByAppendingPathComponent:@"screen.share"];
}

- (void)unmap {
    if (_map && _map != MAP_FAILED) {
        munmap(_map, _mapSize);
    }
    _map = NULL;
    if (_fd >= 0) {
        close(_fd);
    }
    _fd = -1;
}

- (BOOL)mapShare {
    [self unmap];
    NSURL *file = [self shareFile];
    if (!file) {
        return NO;
    }
    _mapSize = swarm_screen_map_size();
    _fd = open(file.fileSystemRepresentation, O_RDWR | O_CREAT, 0644);
    if (_fd < 0) {
        return NO;
    }
    if (ftruncate(_fd, (off_t)_mapSize) != 0) {
        [self unmap];
        return NO;
    }
    void *mapped = mmap(NULL, _mapSize, PROT_READ | PROT_WRITE, MAP_SHARED, _fd, 0);
    if (mapped == MAP_FAILED) {
        [self unmap];
        return NO;
    }
    _map = mapped;
    return YES;
}

- (void)presentPicker {
    on_main(^{
        UIWindow *window = key_window();
        if (!window) {
            return;
        }
        RPSystemBroadcastPickerView *picker = [[RPSystemBroadcastPickerView alloc] initWithFrame:CGRectMake(0, 0, 60, 60)];
        picker.preferredExtension = extension_id();
        picker.showsMicrophoneButton = NO;
        picker.hidden = YES;
        [window addSubview:picker];
        self.picker = picker;
        for (UIView *view in picker.subviews) {
            if ([view isKindOfClass:[UIButton class]]) {
                [(UIButton *)view sendActionsForControlEvents:UIControlEventTouchUpInside];
                break;
            }
        }
    });
}

- (void)dismissPicker {
    on_main(^{
        [self.picker removeFromSuperview];
        self.picker = nil;
    });
}

- (BOOL)waitForBroadcast:(NSTimeInterval)seconds error:(char *)error errorSize:(size_t)error_size {
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:seconds];
    while ([deadline timeIntervalSinceNow] > 0) {
        if (self.map) {
            uint32_t state = self.map->state;
            if (state == SWARM_SCREEN_FAILED) {
                NSString *why = self.map->error_len ? [NSString stringWithUTF8String:self.map->error] : @"Screen sharing failed.";
                copy_error(error, error_size, why);
                return NO;
            }
            if (state == SWARM_SCREEN_STOPPED) {
                copy_error(error, error_size, @"Screen sharing didn't start. Tap Share screen, then tap Start Broadcast.");
                return NO;
            }
            if (state == SWARM_SCREEN_LIVE && self.map->seq > 0 && self.map->width > 0 && self.map->height > 0) {
                self.width = self.map->width;
                self.height = self.map->height;
                return YES;
            }
        }
        [NSThread sleepForTimeInterval:0.05];
    }
    copy_error(error, error_size, @"Screen sharing didn't start. Tap Share screen, then tap Start Broadcast.");
    return NO;
}

- (BOOL)startBroadcast:(BOOL)quiet error:(char *)error errorSize:(size_t)error_size {
    if (![self mapShare]) {
        copy_error(error, error_size, @"This copy of Swarm cannot share the whole iPhone screen. Rebuild it in Xcode with the App Group turned on.");
        return NO;
    }
    if (self.map->state == SWARM_SCREEN_LIVE && self.map->seq > 0) {
        self.broadcast = YES;
        self.width = self.map->width;
        self.height = self.map->height;
        [self.keepalive start];
        return YES;
    }
    memset(self.map, 0, sizeof(SwarmScreenHeader));
    self.map->magic = SWARM_SCREEN_MAGIC;
    self.map->version = SWARM_SCREEN_VERSION;
    self.map->state = SWARM_SCREEN_IDLE;
    self.map->stop = 0;
    if (quiet) {
        copy_error(error, error_size, @"To share this iPhone's screen, open Swarm, tap Share screen, then tap Start Broadcast.");
        return NO;
    }
    [self presentPicker];
    if (![self waitForBroadcast:90 error:error errorSize:error_size]) {
        [self dismissPicker];
        return NO;
    }
    [self dismissPicker];
    self.broadcast = YES;
    [self.keepalive start];
    return YES;
}

- (void)screenRecorder:(RPScreenRecorder *)screenRecorder didStopRecordingWithError:(NSError *)error previewViewController:(RPPreviewViewController *)previewViewController {
    (void)screenRecorder;
    (void)previewViewController;
    [self.ready lock];
    self.ended = error.localizedDescription.length ? @"Screen sharing stopped." : @"Screen sharing stopped.";
    [self.ready signal];
    [self.ready unlock];
}

- (void)screenRecorderDidChangeAvailability:(RPScreenRecorder *)screenRecorder {
    (void)screenRecorder;
}

- (BOOL)startInApp:(char *)error errorSize:(size_t)error_size {
    RPScreenRecorder *recorder = RPScreenRecorder.sharedRecorder;
    recorder.delegate = self;
    if (!recorder.available) {
        copy_error(error, error_size, @"This iPhone cannot share its screen right now. Close other screen recordings and try again.");
        return NO;
    }
    dispatch_semaphore_t started = dispatch_semaphore_create(0);
    __block NSString *fail = nil;
    [recorder startCaptureWithHandler:^(CMSampleBufferRef sampleBuffer, RPSampleBufferType bufferType, NSError *captureError) {
        if (captureError) {
            [self.ready lock];
            self.ended = @"Screen sharing stopped.";
            [self.ready signal];
            [self.ready unlock];
            return;
        }
        if (bufferType != RPSampleBufferTypeVideo) {
            return;
        }
        size_t width = 0, height = 0;
        uint8_t *rgb = swarm_screen_rgb_from_sample(sampleBuffer, &width, &height);
        if (!rgb) {
            return;
        }
        NSData *data = [NSData dataWithBytes:rgb length:width * height * 3];
        free(rgb);
        [self.ready lock];
        self.latest = data;
        self.width = (uint32_t)width;
        self.height = (uint32_t)height;
        [self.ready signal];
        [self.ready unlock];
    } completionHandler:^(NSError *startError) {
        if (startError) {
            if (startError.code == RPRecordingErrorUserDeclined) {
                fail = @"iOS did not allow Swarm to share this screen. When iOS asks, tap Allow. If you already said no, open Settings and allow Swarm to record the screen.";
            } else {
                fail = @"This iPhone could not start sharing its screen. Try again.";
            }
        }
        dispatch_semaphore_signal(started);
    }];
    dispatch_semaphore_wait(started, dispatch_time(DISPATCH_TIME_NOW, 30 * NSEC_PER_SEC));
    if (fail) {
        copy_error(error, error_size, fail);
        return NO;
    }
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:5];
    [self.ready lock];
    while (!self.latest && [deadline timeIntervalSinceNow] > 0) {
        [self.ready waitUntilDate:deadline];
    }
    BOOL got = self.latest != nil;
    [self.ready unlock];
    if (!got) {
        [recorder stopCaptureWithHandler:nil];
        copy_error(error, error_size, @"This iPhone did not show a screen picture. Try again.");
        return NO;
    }
    [self.keepalive start];
    return YES;
}

- (int)copyBroadcast:(uint8_t *)rgb rgbSize:(size_t)rgb_size width:(uint32_t *)width height:(uint32_t *)height error:(char *)error errorSize:(size_t)error_size wait:(BOOL)wait {
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:wait ? 5 : 0];
    do {
        if (!self.map) {
            copy_error(error, error_size, @"Screen sharing stopped.");
            return -1;
        }
        if (self.map->stop) {
            copy_error(error, error_size, @"Screen sharing stopped.");
            return -1;
        }
        uint32_t state = self.map->state;
        if (state == SWARM_SCREEN_STOPPED || state == SWARM_SCREEN_FAILED) {
            NSString *why = self.map->error_len ? [NSString stringWithUTF8String:self.map->error] : @"Screen sharing stopped.";
            copy_error(error, error_size, why);
            self.ended = why;
            return -1;
        }
        uint32_t seq = self.map->seq;
        uint32_t w = self.map->width;
        uint32_t h = self.map->height;
        if (state == SWARM_SCREEN_LIVE && seq != 0 && seq != self.lastSeq && w > 0 && h > 0) {
            size_t bytes = (size_t)w * (size_t)h * 3;
            if (bytes > rgb_size || bytes > SWARM_SCREEN_MAX_PIXELS) {
                copy_error(error, error_size, @"This iPhone sent a screen picture Swarm could not read.");
                return -2;
            }
            __sync_synchronize();
            memcpy(rgb, (uint8_t *)(self.map + 1), bytes);
            self.lastSeq = seq;
            self.width = w;
            self.height = h;
            if (width) {
                *width = w;
            }
            if (height) {
                *height = h;
            }
            return 1;
        }
        if (!wait) {
            return 0;
        }
        [NSThread sleepForTimeInterval:0.02];
    } while ([deadline timeIntervalSinceNow] > 0);
    return 0;
}

- (int)readWait:(BOOL)wait rgb:(uint8_t *)rgb rgbSize:(size_t)rgb_size width:(uint32_t *)width height:(uint32_t *)height error:(char *)error errorSize:(size_t)error_size {
    if (self.ended) {
        copy_error(error, error_size, self.ended);
        return -1;
    }
    if (self.broadcast) {
        return [self copyBroadcast:rgb rgbSize:rgb_size width:width height:height error:error errorSize:error_size wait:wait];
    }
    [self.ready lock];
    if (!self.latest && wait) {
        [self.ready waitUntilDate:[NSDate dateWithTimeIntervalSinceNow:5]];
    }
    NSData *data = self.latest;
    uint32_t w = self.width;
    uint32_t h = self.height;
    self.latest = nil;
    [self.ready unlock];
    if (!data) {
        return self.ended ? -1 : 0;
    }
    if (data.length > rgb_size) {
        copy_error(error, error_size, @"This iPhone sent a screen picture Swarm could not read.");
        return -2;
    }
    memcpy(rgb, data.bytes, data.length);
    if (width) {
        *width = w;
    }
    if (height) {
        *height = h;
    }
    return 1;
}

- (void)closeScreen {
    if (self.broadcast && self.map) {
        self.map->stop = 1;
        __sync_synchronize();
    }
    if (!self.broadcast) {
        dispatch_semaphore_t stopped = dispatch_semaphore_create(0);
        [RPScreenRecorder.sharedRecorder stopCaptureWithHandler:^(NSError *error) {
            (void)error;
            dispatch_semaphore_signal(stopped);
        }];
        dispatch_semaphore_wait(stopped, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC));
    }
    [self dismissPicker];
    [self.keepalive stop];
    [self unmap];
}

@end

void *swarm_ios_screen_open(int quiet, uint32_t fps, uint32_t *width, uint32_t *height, char *error, size_t error_size) {
    (void)fps;
    @autoreleasepool {
        SwarmIosScreen *screen = [[SwarmIosScreen alloc] init];
        BOOL broadcast = extension_embedded() && group_container() != nil;
        BOOL ok = NO;
        if (broadcast) {
            ok = [screen startBroadcast:quiet error:error errorSize:error_size];
        } else if (quiet) {
            copy_error(error, error_size, @"To share this iPhone's screen, open Swarm and tap Share screen.");
            [screen closeScreen];
            return NULL;
        } else {
            ok = [screen startInApp:error errorSize:error_size];
        }
        if (!ok) {
            [screen closeScreen];
            return NULL;
        }
        if (width) {
            *width = screen.width;
        }
        if (height) {
            *height = screen.height;
        }
        return (__bridge_retained void *)screen;
    }
}

int swarm_ios_screen_read(void *handle, uint8_t *rgb, size_t rgb_size, bool wait, uint32_t *width, uint32_t *height, char *error, size_t error_size) {
    if (!handle || !rgb) {
        copy_error(error, error_size, @"Screen sharing stopped.");
        return -1;
    }
    @autoreleasepool {
        SwarmIosScreen *screen = (__bridge SwarmIosScreen *)handle;
        return [screen readWait:wait rgb:rgb rgbSize:rgb_size width:width height:height error:error errorSize:error_size];
    }
}

int swarm_ios_screen_ended(void *handle, char *error, size_t error_size) {
    if (!handle) {
        return 0;
    }
    SwarmIosScreen *screen = (__bridge SwarmIosScreen *)handle;
    if (screen.ended) {
        copy_error(error, error_size, screen.ended);
        return 1;
    }
    if (screen.broadcast && screen.map) {
        uint32_t state = screen.map->state;
        if (state == SWARM_SCREEN_STOPPED || state == SWARM_SCREEN_FAILED) {
            NSString *why = screen.map->error_len ? [NSString stringWithUTF8String:screen.map->error] : @"Screen sharing stopped.";
            copy_error(error, error_size, why);
            return 1;
        }
    }
    return 0;
}

void swarm_ios_screen_close(void *handle) {
    if (!handle) {
        return;
    }
    @autoreleasepool {
        SwarmIosScreen *screen = (__bridge_transfer SwarmIosScreen *)handle;
        [screen closeScreen];
    }
}
