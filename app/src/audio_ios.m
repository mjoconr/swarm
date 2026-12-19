// Full-duplex call audio on iPhone.
//
// AVAudioSession in play-and-record, voice-chat mode, so the hardware
// echo canceller runs, then a VoiceProcessingIO unit at the call's rate
// (48 kHz when the phone will take it). Interruptions (a real phone
// call, Siri) stop the unit and start it again when iOS says to.
// Route changes re-apply the speaker or the earpiece. With
// UIBackgroundModes audio, an active session keeps the call alive when
// Swarm is backgrounded. The camera may pause; audio does not. The
// session is activated when the call starts and deactivated when it
// ends. The Rust side owns the buffers and the echo reference; this
// file only moves samples.

#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <UIKit/UIKit.h>
#include <stdlib.h>
#include <string.h>

typedef void (*SwarmIosCapture)(void *, const float *, uint32_t, uint32_t);
typedef void (*SwarmIosRender)(void *, float *, uint32_t, uint32_t);

static const UInt32 kMaxFrames = 4096;

@interface SwarmAudio : NSObject {
    AudioUnit _unit;
    float *_capture;
    BOOL _interrupted;
    BOOL _running;
}
@property(nonatomic) uint32_t rate;
@property(nonatomic) BOOL speaker;
@property(nonatomic) BOOL playback;
@property(nonatomic) BOOL capturing;
- (void)deliverInput:(AudioUnitRenderActionFlags *)flags stamp:(const AudioTimeStamp *)stamp frames:(UInt32)frames;
- (void)deliverOutput:(float *)out frames:(UInt32)frames;
@property(nonatomic) SwarmIosCapture onCapture;
@property(nonatomic) SwarmIosRender onRender;
@property(nonatomic) void *context;
@property(nonatomic, strong) id interruptionObserver;
@property(nonatomic, strong) id routeObserver;
@property(nonatomic, strong) id resetObserver;
@property(nonatomic, strong) id backgroundObserver;
@property(nonatomic, strong) id foregroundObserver;
@property(nonatomic, strong) NSLock *lock;
- (BOOL)start:(NSError **)error;
- (void)setSpeakerOn:(BOOL)speaker;
- (void)shutdown;
@end

static char *copyError(NSString *message) {
    return strdup(message.UTF8String ?: "The microphone didn't start. Try the call again.");
}

static AudioStreamBasicDescription monoFloat(double rate) {
    AudioStreamBasicDescription format = {0};
    format.mSampleRate = rate;
    format.mFormatID = kAudioFormatLinearPCM;
    format.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked;
    format.mBitsPerChannel = 32;
    format.mChannelsPerFrame = 1;
    format.mFramesPerPacket = 1;
    format.mBytesPerFrame = 4;
    format.mBytesPerPacket = 4;
    return format;
}

static OSStatus renderInput(void *context, AudioUnitRenderActionFlags *flags, const AudioTimeStamp *stamp, UInt32 bus, UInt32 frames, AudioBufferList *data) {
    (void)bus;
    (void)data;
    SwarmAudio *audio = (__bridge SwarmAudio *)context;
    if (audio && frames > 0 && frames <= kMaxFrames) {
        [audio deliverInput:flags stamp:stamp frames:frames];
    }
    return noErr;
}

static OSStatus renderOutput(void *context, AudioUnitRenderActionFlags *flags, const AudioTimeStamp *stamp, UInt32 bus, UInt32 frames, AudioBufferList *data) {
    (void)flags;
    (void)stamp;
    (void)bus;
    SwarmAudio *audio = (__bridge SwarmAudio *)context;
    if (!data || data->mNumberBuffers < 1 || !data->mBuffers[0].mData || frames == 0) {
        return noErr;
    }
    float *out = data->mBuffers[0].mData;
    UInt32 count = data->mBuffers[0].mDataByteSize / (UInt32)sizeof(float);
    if (count < frames) {
        frames = count;
    }
    if (audio && frames <= kMaxFrames) {
        [audio deliverOutput:out frames:frames];
    } else {
        memset(out, 0, frames * sizeof(float));
    }
    return noErr;
}

@implementation SwarmAudio

- (instancetype)init {
    if ((self = [super init])) {
        _lock = [[NSLock alloc] init];
        _capture = calloc(kMaxFrames, sizeof(float));
        _rate = 48000;
    }
    return self;
}

- (void)dealloc {
    [self shutdown];
    free(_capture);
    _capture = NULL;
}

- (void)deliverInput:(AudioUnitRenderActionFlags *)flags stamp:(const AudioTimeStamp *)stamp frames:(UInt32)frames {
    if (!_capture || !_unit || !self.onCapture) {
        return;
    }
    AudioBufferList list;
    list.mNumberBuffers = 1;
    list.mBuffers[0].mNumberChannels = 1;
    list.mBuffers[0].mDataByteSize = frames * (UInt32)sizeof(float);
    list.mBuffers[0].mData = _capture;
    if (AudioUnitRender(_unit, flags, stamp, 1, frames, &list) == noErr) {
        self.onCapture(self.context, _capture, frames, self.rate);
    }
}

- (void)deliverOutput:(float *)out frames:(UInt32)frames {
    if (self.onRender) {
        self.onRender(self.context, out, frames, self.rate);
    } else {
        memset(out, 0, frames * sizeof(float));
    }
}

- (BOOL)configureSession:(NSError **)error {
    AVAudioSession *session = AVAudioSession.sharedInstance;
    // AllowBluetooth is the HFP option. The newer HFP name is not in every
    // SDK this build uses; the old one is the same bit.
    AVAudioSessionCategoryOptions options = AVAudioSessionCategoryOptionAllowBluetooth | AVAudioSessionCategoryOptionAllowBluetoothA2DP;
    if (!self.capturing) {
        // View-only: play their sound with no microphone, so iPhone is
        // not asked for it.
        if (![session setCategory:AVAudioSessionCategoryPlayback mode:AVAudioSessionModeDefault options:0 error:error]) {
            return NO;
        }
    } else if (![session setCategory:AVAudioSessionCategoryPlayAndRecord mode:AVAudioSessionModeVoiceChat options:options error:error]) {
        // Voice-chat is the call path. If the phone refuses that mode,
        // play-and-record in the default mode still keeps audio alive
        // in the background.
        if (![session setCategory:AVAudioSessionCategoryPlayAndRecord mode:AVAudioSessionModeDefault options:options error:error]) {
            return NO;
        }
    }
    // 20 ms matches a call frame. The phone may choose another rate;
    // the unit is opened at whatever setActive settled on.
    [session setPreferredSampleRate:48000 error:nil];
    [session setPreferredIOBufferDuration:0.02 error:nil];
    if (![session setActive:YES error:error]) {
        return NO;
    }
    double rate = session.sampleRate;
    if (rate < 8000 || rate > 192000) {
        rate = 48000;
    }
    self.rate = (uint32_t)rate;
    [self applySpeaker];
    return YES;
}

- (void)applySpeaker {
    AVAudioSessionPortOverride port = self.speaker ? AVAudioSessionPortOverrideSpeaker : AVAudioSessionPortOverrideNone;
    [AVAudioSession.sharedInstance overrideOutputAudioPort:port error:nil];
}

- (BOOL)failOpen:(NSError **)error {
    [self stopUnit];
    if (error) {
        *error = [NSError errorWithDomain:@"swarm" code:1 userInfo:@{NSLocalizedDescriptionKey : @"The microphone didn't start. Try the call again."}];
    }
    return NO;
}

- (BOOL)openUnit:(NSError **)error {
    AudioComponentDescription description = {0};
    description.componentType = kAudioUnitType_Output;
    description.componentSubType = self.capturing ? kAudioUnitSubType_VoiceProcessingIO : kAudioUnitSubType_RemoteIO;
    description.componentManufacturer = kAudioUnitManufacturer_Apple;
    AudioComponent component = AudioComponentFindNext(NULL, &description);
    if (!component) {
        description.componentSubType = kAudioUnitSubType_RemoteIO;
        component = AudioComponentFindNext(NULL, &description);
    }
    if (!component || AudioComponentInstanceNew(component, &_unit) != noErr || !_unit) {
        return [self failOpen:error];
    }
    UInt32 enable = self.capturing ? 1 : 0;
    AudioUnitSetProperty(_unit, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Input, 1, &enable, sizeof(enable));
    UInt32 output = _playback ? 1 : 0;
    AudioUnitSetProperty(_unit, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Output, 0, &output, sizeof(output));
    // Hardware echo cancellation stays. The voice unit's own level
    // control fights the one Swarm already runs, so that part is off.
    UInt32 agc = 0;
    AudioUnitSetProperty(_unit, kAUVoiceIOProperty_VoiceProcessingEnableAGC, kAudioUnitScope_Global, 0, &agc, sizeof(agc));
    AudioStreamBasicDescription format = monoFloat(self.rate);
    OSStatus inputFormat = noErr;
    if (self.capturing) {
        inputFormat = AudioUnitSetProperty(_unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 1, &format, sizeof(format));
    }
    OSStatus outputFormat = noErr;
    if (_playback) {
        outputFormat = AudioUnitSetProperty(_unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &format, sizeof(format));
    }
    if (inputFormat != noErr || outputFormat != noErr) {
        return [self failOpen:error];
    }
    UInt32 maxFrames = kMaxFrames;
    AudioUnitSetProperty(_unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &maxFrames, sizeof(maxFrames));
    if (self.capturing) {
        AURenderCallbackStruct input = {.inputProc = renderInput, .inputProcRefCon = (__bridge void *)self};
        AudioUnitSetProperty(_unit, kAudioOutputUnitProperty_SetInputCallback, kAudioUnitScope_Global, 1, &input, sizeof(input));
    }
    if (_playback) {
        AURenderCallbackStruct outputCallback = {.inputProc = renderOutput, .inputProcRefCon = (__bridge void *)self};
        AudioUnitSetProperty(_unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &outputCallback, sizeof(outputCallback));
    }
    if (AudioUnitInitialize(_unit) != noErr || AudioOutputUnitStart(_unit) != noErr) {
        return [self failOpen:error];
    }
    _running = YES;
    return YES;
}

- (void)stopUnit {
    if (_unit) {
        AudioOutputUnitStop(_unit);
        AudioUnitUninitialize(_unit);
        AudioComponentInstanceDispose(_unit);
        _unit = NULL;
    }
    _running = NO;
}

- (void)restartUnit {
    if (_interrupted) {
        return;
    }
    [self stopUnit];
    NSError *error = nil;
    if (![AVAudioSession.sharedInstance setActive:YES error:&error] || ![self openUnit:&error]) {
        NSLog(@"swarm: call audio didn't resume (%@)", error.localizedDescription);
    } else {
        [self applySpeaker];
    }
}

- (void)handleInterruption:(NSNotification *)note {
    NSNumber *type = note.userInfo[AVAudioSessionInterruptionTypeKey];
    [_lock lock];
    if (type.unsignedIntegerValue == AVAudioSessionInterruptionTypeBegan) {
        _interrupted = YES;
        if (_unit) {
            AudioOutputUnitStop(_unit);
            _running = NO;
        }
    } else {
        NSNumber *options = note.userInfo[AVAudioSessionInterruptionOptionKey];
        BOOL resume = options == nil || (options.unsignedIntegerValue & AVAudioSessionInterruptionOptionShouldResume) != 0;
        _interrupted = !resume;
        if (resume) {
            [self restartUnit];
        }
    }
    [_lock unlock];
}

- (void)handleRoute:(NSNotification *)note {
    NSNumber *reason = note.userInfo[AVAudioSessionRouteChangeReasonKey];
    [_lock lock];
    [self applySpeaker];
    if (reason.unsignedIntegerValue == AVAudioSessionRouteChangeReasonOldDeviceUnavailable) {
        [self restartUnit];
    }
    [_lock unlock];
}

- (void)handleReset:(NSNotification *)note {
    (void)note;
    [_lock lock];
    [self restartUnit];
    [_lock unlock];
}

- (void)keepAlive {
    [_lock lock];
    if (!_interrupted) {
        NSError *error = nil;
        if (![AVAudioSession.sharedInstance setActive:YES error:&error]) {
            NSLog(@"swarm: call audio session didn't stay active (%@)", error.localizedDescription);
        } else if (!_running) {
            [self restartUnit];
        } else {
            [self applySpeaker];
        }
    }
    [_lock unlock];
}

- (void)watchSession {
    __weak SwarmAudio *weak = self;
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    NSOperationQueue *main = NSOperationQueue.mainQueue;
    self.interruptionObserver = [center addObserverForName:AVAudioSessionInterruptionNotification object:nil queue:main usingBlock:^(NSNotification *note) {
        [weak handleInterruption:note];
    }];
    self.routeObserver = [center addObserverForName:AVAudioSessionRouteChangeNotification object:nil queue:main usingBlock:^(NSNotification *note) {
        [weak handleRoute:note];
    }];
    self.resetObserver = [center addObserverForName:AVAudioSessionMediaServicesWereResetNotification object:nil queue:main usingBlock:^(NSNotification *note) {
        [weak handleReset:note];
    }];
    self.backgroundObserver = [center addObserverForName:UIApplicationDidEnterBackgroundNotification object:nil queue:main usingBlock:^(__unused NSNotification *note) {
        [weak keepAlive];
    }];
    self.foregroundObserver = [center addObserverForName:UIApplicationWillEnterForegroundNotification object:nil queue:main usingBlock:^(__unused NSNotification *note) {
        [weak keepAlive];
    }];
}

- (BOOL)start:(NSError **)error {
    if (![self configureSession:error]) {
        return NO;
    }
    if (![self openUnit:error]) {
        [AVAudioSession.sharedInstance setActive:NO error:nil];
        return NO;
    }
    [self watchSession];
    return YES;
}

- (void)setSpeakerOn:(BOOL)speaker {
    [_lock lock];
    self.speaker = speaker;
    [self applySpeaker];
    [_lock unlock];
}

- (BOOL)enableCapture {
    [_lock lock];
    if (self.capturing) {
        [_lock unlock];
        return YES;
    }
    self.capturing = YES;
    [self stopUnit];
    NSError *error = nil;
    BOOL ok = [self configureSession:&error] && [self openUnit:&error];
    if (!ok) {
        NSLog(@"swarm: the microphone didn't start (%@)", error.localizedDescription);
        self.capturing = NO;
        [self configureSession:nil];
        [self openUnit:nil];
    }
    [_lock unlock];
    return ok;
}

- (void)shutdown {
    [_lock lock];
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    if (self.interruptionObserver) {
        [center removeObserver:self.interruptionObserver];
        self.interruptionObserver = nil;
    }
    if (self.routeObserver) {
        [center removeObserver:self.routeObserver];
        self.routeObserver = nil;
    }
    if (self.resetObserver) {
        [center removeObserver:self.resetObserver];
        self.resetObserver = nil;
    }
    if (self.backgroundObserver) {
        [center removeObserver:self.backgroundObserver];
        self.backgroundObserver = nil;
    }
    if (self.foregroundObserver) {
        [center removeObserver:self.foregroundObserver];
        self.foregroundObserver = nil;
    }
    [self stopUnit];
    [AVAudioSession.sharedInstance setActive:NO withOptions:AVAudioSessionSetActiveOptionNotifyOthersOnDeactivation error:nil];
    [_lock unlock];
}

@end

// 1 allowed, 0 the person said no, -1 the question wasn't answered in
// time, -2 the app never said why it wants the microphone, -3 the phone
// won't allow it.
int swarm_ios_mic_permission(int request) {
    @autoreleasepool {
        if (![NSBundle.mainBundle objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"]) {
            return -2;
        }
        AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
        if (status == AVAuthorizationStatusRestricted) {
            return -3;
        }
        if (status == AVAuthorizationStatusDenied) {
            return 0;
        }
        if (status == AVAuthorizationStatusAuthorized) {
            return 1;
        }
        if (!request) {
            return 0;
        }
        dispatch_semaphore_t replied = dispatch_semaphore_create(0);
        __block BOOL allowed = NO;
        [AVAudioSession.sharedInstance requestRecordPermission:^(BOOL granted) {
            allowed = granted;
            dispatch_semaphore_signal(replied);
        }];
        if (dispatch_semaphore_wait(replied, dispatch_time(DISPATCH_TIME_NOW, 60 * NSEC_PER_SEC)) != 0) {
            return -1;
        }
        return allowed ? 1 : 0;
    }
}

void *swarm_ios_audio_start(uint32_t rate, int speaker, int playback, int capture, SwarmIosCapture onCapture, SwarmIosRender render, void *context, char **error) {
    (void)rate;
    @autoreleasepool {
        SwarmAudio *audio = [[SwarmAudio alloc] init];
        audio.speaker = speaker != 0;
        audio.playback = playback != 0;
        audio.capturing = capture != 0;
        audio.onCapture = onCapture;
        audio.onRender = render;
        audio.context = context;
        NSError *reason = nil;
        if (![audio start:&reason]) {
            if (error) {
                *error = copyError(reason.localizedDescription ?: @"The microphone didn't start. Try the call again.");
            }
            return NULL;
        }
        return (__bridge_retained void *)audio;
    }
}

int swarm_ios_audio_enable_capture(void *handle) {
    if (!handle) {
        return 0;
    }
    @autoreleasepool {
        SwarmAudio *audio = (__bridge SwarmAudio *)handle;
        return [audio enableCapture] ? 1 : 0;
    }
}

void swarm_ios_audio_set_speaker(void *handle, int speaker) {
    if (!handle) {
        return;
    }
    @autoreleasepool {
        SwarmAudio *audio = (__bridge SwarmAudio *)handle;
        [audio setSpeakerOn:speaker != 0];
    }
}

uint32_t swarm_ios_audio_rate(void *handle) {
    if (!handle) {
        return 0;
    }
    SwarmAudio *audio = (__bridge SwarmAudio *)handle;
    return audio.rate;
}

void swarm_ios_audio_stop(void *handle) {
    if (!handle) {
        return;
    }
    @autoreleasepool {
        SwarmAudio *audio = (__bridge_transfer SwarmAudio *)handle;
        [audio shutdown];
    }
}
