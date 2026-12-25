// ReplayKit Broadcast Upload Extension. iOS starts this process when the
// person taps Start Broadcast. It has about 50 MB of memory, so each
// picture is scaled and converted here, and only the newest RGB frame is
// written into the App Group file the Swarm app reads.

#import "../screen_frame.h"
#import "../screen_ipc.h"
#import <Foundation/Foundation.h>
#import <ReplayKit/ReplayKit.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

@interface SwarmBroadcastHandler : RPBroadcastSampleHandler
@end

@implementation SwarmBroadcastHandler {
    int _fd;
    SwarmScreenHeader *_map;
    size_t _mapSize;
    CFAbsoluteTime _lastWrite;
}

- (NSString *)appBundleId {
    NSString *ext = NSBundle.mainBundle.bundleIdentifier ?: @"";
    if ([ext hasSuffix:@".Broadcast"]) {
        return [ext substringToIndex:ext.length - @".Broadcast".length];
    }
    return ext;
}

- (NSURL *)shareFile {
    char group[256];
    NSString *bundle = [self appBundleId];
    if (swarm_screen_group_id(bundle.UTF8String, group, sizeof group) != 0) {
        return nil;
    }
    NSURL *container = [[NSFileManager defaultManager] containerURLForSecurityApplicationGroupIdentifier:[NSString stringWithUTF8String:group]];
    return [container URLByAppendingPathComponent:@"screen.share"];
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

- (BOOL)mapShare:(NSError **)error {
    [self unmap];
    NSURL *file = [self shareFile];
    if (!file) {
        if (error) {
            *error = [NSError errorWithDomain:@"Swarm" code:1 userInfo:@{NSLocalizedDescriptionKey: @"Swarm could not open the shared screen folder. In Xcode, turn on the App Group for Swarm and for Swarm Screen."}];
        }
        return NO;
    }
    _mapSize = swarm_screen_map_size();
    _fd = open(file.fileSystemRepresentation, O_RDWR | O_CREAT, 0644);
    if (_fd < 0) {
        if (error) {
            *error = [NSError errorWithDomain:@"Swarm" code:2 userInfo:@{NSLocalizedDescriptionKey: @"Swarm could not open the shared screen file."}];
        }
        return NO;
    }
    if (ftruncate(_fd, (off_t)_mapSize) != 0) {
        [self unmap];
        if (error) {
            *error = [NSError errorWithDomain:@"Swarm" code:3 userInfo:@{NSLocalizedDescriptionKey: @"Swarm could not make room for the shared screen."}];
        }
        return NO;
    }
    void *mapped = mmap(NULL, _mapSize, PROT_READ | PROT_WRITE, MAP_SHARED, _fd, 0);
    if (mapped == MAP_FAILED) {
        [self unmap];
        if (error) {
            *error = [NSError errorWithDomain:@"Swarm" code:4 userInfo:@{NSLocalizedDescriptionKey: @"Swarm could not read the shared screen."}];
        }
        return NO;
    }
    _map = mapped;
    return YES;
}

- (void)writeState:(uint32_t)state error:(NSString *)message {
    if (!_map) {
        return;
    }
    _map->magic = SWARM_SCREEN_MAGIC;
    _map->version = SWARM_SCREEN_VERSION;
    if (message.length) {
        NSData *utf8 = [message dataUsingEncoding:NSUTF8StringEncoding];
        uint32_t n = (uint32_t)MIN(utf8.length, (NSUInteger)SWARM_SCREEN_ERROR_MAX - 1);
        memcpy(_map->error, utf8.bytes, n);
        _map->error[n] = 0;
        _map->error_len = n;
    }
    __sync_synchronize();
    _map->state = state;
    msync(_map, sizeof(SwarmScreenHeader), MS_ASYNC);
}

- (void)broadcastStartedWithSetupInfo:(NSDictionary<NSString *, NSObject *> *)setupInfo {
    (void)setupInfo;
    _fd = -1;
    _lastWrite = 0;
    NSError *error = nil;
    if (![self mapShare:&error]) {
        [self finishBroadcastWithError:error];
        return;
    }
    memset(_map, 0, sizeof(SwarmScreenHeader));
    _map->stop = 0;
    [self writeState:SWARM_SCREEN_LIVE error:nil];
}

- (void)broadcastPaused {
}

- (void)broadcastResumed {
}

- (void)broadcastFinished {
    [self writeState:SWARM_SCREEN_STOPPED error:@"Screen sharing stopped."];
    [self unmap];
}

- (void)processSampleBuffer:(CMSampleBufferRef)sampleBuffer withType:(RPSampleBufferType)sampleBufferType {
    if (sampleBufferType != RPSampleBufferTypeVideo || !_map) {
        return;
    }
    if (_map->stop) {
        NSError *error = [NSError errorWithDomain:@"Swarm" code:0 userInfo:@{NSLocalizedDescriptionKey: @"Swarm stopped sharing the screen."}];
        [self writeState:SWARM_SCREEN_STOPPED error:@"Screen sharing stopped."];
        [self finishBroadcastWithError:error];
        return;
    }
    CFAbsoluteTime now = CFAbsoluteTimeGetCurrent();
    if (_lastWrite > 0 && now - _lastWrite < 1.0 / 25.0) {
        return;
    }
    @autoreleasepool {
        size_t width = 0, height = 0;
        uint8_t *rgb = swarm_screen_rgb_from_sample(sampleBuffer, &width, &height);
        if (!rgb || width == 0 || height == 0 || width * height * 3 > SWARM_SCREEN_MAX_PIXELS) {
            free(rgb);
            return;
        }
        uint8_t *pixels = (uint8_t *)(_map + 1);
        memcpy(pixels, rgb, width * height * 3);
        free(rgb);
        _map->width = (uint32_t)width;
        _map->height = (uint32_t)height;
        __sync_synchronize();
        _map->seq += 1;
        _map->state = SWARM_SCREEN_LIVE;
        _lastWrite = now;
    }
}

@end
