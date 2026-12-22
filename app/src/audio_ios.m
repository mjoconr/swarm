// Full-duplex call audio on iPhone.
//
// AVAudioSession in play-and-record, voice-chat mode, so the hardware
// echo canceller runs, then a VoiceProcessingIO unit at the call's rate
// (48 kHz when the phone will take it). Interruptions (a real phone
// call, Siri) stop the unit and start it again when iOS says to.
// Headphones, AirPods and other Bluetooth devices are allowed, and a
// route change follows them instead of forcing the speaker or the
// earpiece back on. With UIBackgroundModes audio, an active session
// keeps the call alive when Swarm is backgrounded. The camera may
// pause; audio does not. The session is activated when the call starts
// and deactivated when it ends. The Rust side owns the buffers and the
// echo reference; this file only moves samples.

#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <UIKit/UIKit.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>

typedef void (*SwarmIosCapture)(void *, const float *, uint32_t, uint32_t);
typedef void (*SwarmIosRender)(void *, float *, uint32_t, uint32_t);

static const UInt32 kMaxFrames = 4096;

typedef NS_ENUM(NSInteger, SwarmRoutePick) {
    SwarmRoutePickAuto = 0,
    SwarmRoutePickReceiver,
    SwarmRoutePickSpeaker,
    SwarmRoutePickPort,
};

@interface SwarmAudio : NSObject {
    AudioUnit _unit;
    float *_capture;
    BOOL _interrupted;
    BOOL _running;
}
@property(nonatomic) uint32_t rate;
@property(nonatomic) BOOL speaker;
@property(nonatomic) BOOL preferSpeaker;
@property(nonatomic) BOOL playback;
@property(nonatomic) BOOL capturing;
@property(nonatomic) SwarmRoutePick pick;
@property(nonatomic, copy) NSString *pickedUID;
@property(nonatomic) BOOL applyingRoute;
@property(nonatomic, strong) NSMutableSet<NSString *> *knownHeadsets;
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
- (void)chooseRoute:(NSInteger)index;
- (void)shutdown;
@end

static SwarmAudio *activeAudio = nil;
static NSLock *activeLock = nil;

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

static BOOL isPhone(void) {
    return UIDevice.currentDevice.userInterfaceIdiom == UIUserInterfaceIdiomPhone;
}

static BOOL portIsWired(NSString *type) {
    return [type isEqualToString:AVAudioSessionPortHeadphones]
        || [type isEqualToString:AVAudioSessionPortHeadsetMic]
        || [type isEqualToString:AVAudioSessionPortUSBAudio];
}

static BOOL portIsBluetooth(NSString *type) {
    return [type isEqualToString:AVAudioSessionPortBluetoothHFP]
        || [type isEqualToString:AVAudioSessionPortBluetoothA2DP]
        || [type isEqualToString:AVAudioSessionPortBluetoothLE]
        || [type isEqualToString:AVAudioSessionPortCarAudio]
        || [type isEqualToString:AVAudioSessionPortAirPlay];
}

static BOOL portIsHeadset(NSString *type) {
    return portIsWired(type) || portIsBluetooth(type);
}

static NSString *friendlyName(NSString *type, NSString *portName) {
    if ([type isEqualToString:AVAudioSessionPortBuiltInReceiver]) {
        return @"iPhone";
    }
    if ([type isEqualToString:AVAudioSessionPortBuiltInSpeaker]) {
        return @"Speaker";
    }
    if (portIsWired(type)) {
        return @"Headphones";
    }
    if ([type isEqualToString:AVAudioSessionPortCarAudio]) {
        return portName.length > 0 ? portName : @"Car";
    }
    if ([type isEqualToString:AVAudioSessionPortAirPlay]) {
        return portName.length > 0 ? portName : @"AirPlay";
    }
    if (portName.length > 0) {
        return portName;
    }
    if (portIsBluetooth(type)) {
        return @"Headphones";
    }
    return @"Headphones";
}

static NSString *shortLabel(NSString *name) {
    if (name.length <= 16) {
        return name;
    }
    return @"Headphones";
}

static AVAudioSessionPortDescription *builtInMic(AVAudioSession *session) {
    for (AVAudioSessionPortDescription *port in session.availableInputs) {
        if ([port.portType isEqualToString:AVAudioSessionPortBuiltInMic]) {
            return port;
        }
    }
    return nil;
}

static AVAudioSessionPortDescription *inputForUID(AVAudioSession *session, NSString *uid) {
    if (uid.length == 0) {
        return nil;
    }
    for (AVAudioSessionPortDescription *port in session.availableInputs) {
        if ([port.UID isEqualToString:uid]) {
            return port;
        }
        // Wired headsets often expose the mic as HeadsetMic while the
        // output UID is Headphones. Match on the shared prefix if needed.
        if (portIsWired(port.portType) && [uid containsString:port.portName ?: @""] && port.portName.length > 0) {
            return port;
        }
    }
    return nil;
}

static BOOL sessionHasHeadset(AVAudioSession *session) {
    for (AVAudioSessionPortDescription *port in session.currentRoute.outputs) {
        if (portIsHeadset(port.portType)) {
            return YES;
        }
    }
    for (AVAudioSessionPortDescription *port in session.currentRoute.inputs) {
        if (portIsHeadset(port.portType)) {
            return YES;
        }
    }
    for (AVAudioSessionPortDescription *port in session.availableInputs) {
        if (portIsHeadset(port.portType)) {
            return YES;
        }
    }
    return NO;
}

static void addHeadsetIdentity(NSMutableSet<NSString *> *set, AVAudioSessionPortDescription *port) {
    if (!port || !portIsHeadset(port.portType)) {
        return;
    }
    // HFP and A2DP for the same Bluetooth headset use different UIDs.
    // The port name stays the same, so a profile switch is not treated
    // as a newly connected device.
    if (portIsWired(port.portType)) {
        [set addObject:@"wired"];
        return;
    }
    NSString *name = port.portName.length > 0 ? port.portName : (port.UID.length > 0 ? port.UID : port.portType);
    [set addObject:[@"bt:" stringByAppendingString:name]];
}

static NSMutableSet<NSString *> *headsetIdentities(AVAudioSession *session) {
    NSMutableSet<NSString *> *set = [NSMutableSet set];
    for (AVAudioSessionPortDescription *port in session.availableInputs) {
        addHeadsetIdentity(set, port);
    }
    for (AVAudioSessionPortDescription *port in session.currentRoute.outputs) {
        addHeadsetIdentity(set, port);
    }
    for (AVAudioSessionPortDescription *port in session.currentRoute.inputs) {
        addHeadsetIdentity(set, port);
    }
    return set;
}

static BOOL outputIsSpeaker(AVAudioSession *session) {
    return [session.currentRoute.outputs.firstObject.portType isEqualToString:AVAudioSessionPortBuiltInSpeaker];
}

static BOOL outputIsReceiver(AVAudioSession *session) {
    return [session.currentRoute.outputs.firstObject.portType isEqualToString:AVAudioSessionPortBuiltInReceiver];
}

static BOOL inputIsBuiltInMic(AVAudioSession *session) {
    NSString *type = session.currentRoute.inputs.firstObject.portType ?: session.preferredInput.portType;
    return [type isEqualToString:AVAudioSessionPortBuiltInMic];
}

static void addRoute(NSMutableArray<NSDictionary *> *routes, NSMutableSet<NSString *> *seen, NSString *key, NSString *label, NSString *kind, NSString *uid) {
    if (key.length == 0 || [seen containsObject:key]) {
        return;
    }
    [seen addObject:key];
    NSMutableDictionary *row = [@{
        @"key" : key,
        @"label" : shortLabel(label.length > 0 ? label : @"Headphones"),
        @"kind" : kind,
    } mutableCopy];
    if (uid.length > 0) {
        row[@"uid"] = uid;
    }
    [routes addObject:row];
}

static NSArray<NSDictionary *> *buildRoutes(void) {
    AVAudioSession *session = AVAudioSession.sharedInstance;
    NSMutableArray<NSDictionary *> *routes = [NSMutableArray array];
    NSMutableSet<NSString *> *seen = [NSMutableSet set];
    if (isPhone()) {
        addRoute(routes, seen, @"receiver", @"iPhone", @"receiver", nil);
    }
    addRoute(routes, seen, @"speaker", @"Speaker", @"speaker", nil);

    BOOL wired = NO;
    NSString *wiredUID = nil;
    for (AVAudioSessionPortDescription *port in session.availableInputs) {
        if (portIsWired(port.portType)) {
            wired = YES;
            wiredUID = port.UID;
        }
    }
    for (AVAudioSessionPortDescription *port in session.currentRoute.outputs) {
        if (portIsWired(port.portType)) {
            wired = YES;
            if (wiredUID.length == 0) {
                wiredUID = port.UID;
            }
        }
    }
    for (AVAudioSessionPortDescription *port in session.currentRoute.inputs) {
        if (portIsWired(port.portType)) {
            wired = YES;
            if (wiredUID.length == 0) {
                wiredUID = port.UID;
            }
        }
    }
    if (wired) {
        addRoute(routes, seen, @"headphones", @"Headphones", @"wired", wiredUID);
    }

    void (^consider)(AVAudioSessionPortDescription *) = ^(AVAudioSessionPortDescription *port) {
        if (!port || !portIsBluetooth(port.portType)) {
            return;
        }
        NSString *uid = port.UID.length > 0 ? port.UID : port.portName;
        NSString *key = [NSString stringWithFormat:@"port:%@", uid ?: port.portType];
        addRoute(routes, seen, key, friendlyName(port.portType, port.portName), @"port", port.UID);
    };
    for (AVAudioSessionPortDescription *port in session.availableInputs) {
        consider(port);
    }
    for (AVAudioSessionPortDescription *port in session.currentRoute.outputs) {
        consider(port);
    }
    for (AVAudioSessionPortDescription *port in session.currentRoute.inputs) {
        consider(port);
    }
    return routes;
}

static NSInteger selectedRouteIndex(NSArray<NSDictionary *> *routes) {
    AVAudioSession *session = AVAudioSession.sharedInstance;
    AVAudioSessionPortDescription *output = session.currentRoute.outputs.firstObject;
    NSString *type = output.portType ?: @"";
    NSString *want = nil;
    if ([type isEqualToString:AVAudioSessionPortBuiltInSpeaker]) {
        want = @"speaker";
    } else if ([type isEqualToString:AVAudioSessionPortBuiltInReceiver]) {
        want = @"receiver";
    } else if (portIsWired(type)) {
        want = @"headphones";
    } else if (portIsBluetooth(type)) {
        NSString *uid = output.UID.length > 0 ? output.UID : output.portName;
        want = [NSString stringWithFormat:@"port:%@", uid ?: type];
    }
    if (want) {
        NSInteger i = 0;
        for (NSDictionary *row in routes) {
            if ([row[@"key"] isEqualToString:want]) {
                return i;
            }
            i++;
        }
        if (portIsBluetooth(type)) {
            i = 0;
            for (NSDictionary *row in routes) {
                if ([row[@"kind"] isEqualToString:@"port"] && [row[@"label"] isEqualToString:shortLabel(friendlyName(type, output.portName))]) {
                    return i;
                }
                i++;
            }
        }
    }
    return routes.count > 0 ? 0 : -1;
}

static NSString *currentRouteLabel(void) {
    AVAudioSessionPortDescription *output = AVAudioSession.sharedInstance.currentRoute.outputs.firstObject;
    if (!output) {
        return isPhone() ? @"iPhone" : @"Speaker";
    }
    return shortLabel(friendlyName(output.portType, output.portName));
}

static int copyCString(NSString *text, char *buf, int cap) {
    if (!buf || cap <= 0) {
        return 0;
    }
    const char *utf8 = (text ?: @"").UTF8String ?: "";
    strncpy(buf, utf8, (size_t)cap - 1);
    buf[cap - 1] = 0;
    return 1;
}

static NSLock *routeLock(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        activeLock = [[NSLock alloc] init];
    });
    return activeLock;
}

static SwarmAudio *currentAudio(void) {
    [routeLock() lock];
    SwarmAudio *audio = activeAudio;
    [routeLock() unlock];
    return audio;
}

static NSArray<NSDictionary *> *listedRoutes(void) {
    return buildRoutes();
}

@implementation SwarmAudio

- (instancetype)init {
    if ((self = [super init])) {
        _lock = [[NSLock alloc] init];
        _capture = calloc(kMaxFrames, sizeof(float));
        _rate = 48000;
        _pick = SwarmRoutePickAuto;
        _knownHeadsets = [NSMutableSet set];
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

- (AVAudioSessionCategoryOptions)sessionOptions {
    // AllowBluetooth is the HFP option. The newer HFP name is not in every
    // SDK this build uses; the old one is the same bit. A2DP lets a
    // Bluetooth speaker that has no microphone still play the call.
    return AVAudioSessionCategoryOptionAllowBluetooth | AVAudioSessionCategoryOptionAllowBluetoothA2DP;
}

- (BOOL)configureSession:(NSError **)error {
    AVAudioSession *session = AVAudioSession.sharedInstance;
    AVAudioSessionCategoryOptions options = [self sessionOptions];
    if (!self.capturing) {
        // View-only: play their sound with no microphone, so iPhone is
        // not asked for it. A2DP still lets Bluetooth headphones play.
        if (![session setCategory:AVAudioSessionCategoryPlayback mode:AVAudioSessionModeDefault options:AVAudioSessionCategoryOptionAllowBluetoothA2DP error:error]) {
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
    [self syncRateFromSession];
    self.preferSpeaker = self.speaker;
    [self.knownHeadsets setSet:headsetIdentities(session)];
    if (sessionHasHeadset(session)) {
        self.pick = SwarmRoutePickAuto;
        self.speaker = NO;
    } else {
        self.pick = self.speaker ? SwarmRoutePickSpeaker : (isPhone() ? SwarmRoutePickReceiver : SwarmRoutePickSpeaker);
    }
    [self applyRoute];
    return YES;
}

- (void)syncRateFromSession {
    double rate = AVAudioSession.sharedInstance.sampleRate;
    if (rate < 8000 || rate > 192000) {
        rate = 48000;
    }
    self.rate = (uint32_t)rate;
}

- (void)preferInput:(AVAudioSessionPortDescription *)port {
    if (!port) {
        return;
    }
    AVAudioSession *session = AVAudioSession.sharedInstance;
    if ([session.preferredInput.UID isEqualToString:port.UID]) {
        return;
    }
    [session setPreferredInput:port error:nil];
}

- (BOOL)routeMatchesPick {
    AVAudioSession *session = AVAudioSession.sharedInstance;
    SwarmRoutePick pick = self.pick;
    if (pick == SwarmRoutePickAuto) {
        if (sessionHasHeadset(session)) {
            pick = SwarmRoutePickPort;
        } else if (self.preferSpeaker || !isPhone()) {
            pick = SwarmRoutePickSpeaker;
        } else {
            pick = SwarmRoutePickReceiver;
        }
    }
    if (pick == SwarmRoutePickSpeaker) {
        return outputIsSpeaker(session);
    }
    if (pick == SwarmRoutePickReceiver) {
        return outputIsReceiver(session) && inputIsBuiltInMic(session);
    }
    AVAudioSessionPortDescription *output = session.currentRoute.outputs.firstObject;
    return output && portIsHeadset(output.portType);
}

- (void)applyRoute {
    if (self.applyingRoute) {
        return;
    }
    self.applyingRoute = YES;
    AVAudioSession *session = AVAudioSession.sharedInstance;
    BOOL headset = sessionHasHeadset(session);
    SwarmRoutePick pick = self.pick;
    if (pick == SwarmRoutePickAuto) {
        if (headset) {
            pick = SwarmRoutePickPort;
        } else if (self.preferSpeaker || !isPhone()) {
            pick = SwarmRoutePickSpeaker;
        } else {
            pick = SwarmRoutePickReceiver;
        }
    }
    if (pick == SwarmRoutePickSpeaker) {
        // Built-in mic first: while Bluetooth HFP is connected, the
        // speaker override only sticks after the call leaves the
        // headset microphone.
        if (!outputIsSpeaker(session) || !inputIsBuiltInMic(session)) {
            [self preferInput:builtInMic(session)];
            [session overrideOutputAudioPort:AVAudioSessionPortOverrideSpeaker error:nil];
        }
        self.speaker = YES;
        self.applyingRoute = NO;
        return;
    }
    if (outputIsSpeaker(session) || self.speaker) {
        [session overrideOutputAudioPort:AVAudioSessionPortOverrideNone error:nil];
    }
    self.speaker = NO;
    if (pick == SwarmRoutePickReceiver) {
        if (!outputIsReceiver(session) || !inputIsBuiltInMic(session)) {
            [self preferInput:builtInMic(session)];
        }
        self.applyingRoute = NO;
        return;
    }
    AVAudioSessionPortDescription *wanted = inputForUID(session, self.pickedUID);
    if (!wanted) {
        for (AVAudioSessionPortDescription *port in session.availableInputs) {
            if (portIsHeadset(port.portType)) {
                wanted = port;
                break;
            }
        }
    }
    if (!wanted) {
        for (AVAudioSessionPortDescription *port in session.currentRoute.inputs) {
            if (portIsHeadset(port.portType)) {
                wanted = port;
                break;
            }
        }
    }
    if (wanted) {
        [self preferInput:wanted];
        self.pickedUID = wanted.UID;
    } else if (!headset) {
        [self preferInput:builtInMic(session)];
        if (self.pick == SwarmRoutePickAuto && (self.preferSpeaker || !isPhone())) {
            [session overrideOutputAudioPort:AVAudioSessionPortOverrideSpeaker error:nil];
            self.speaker = YES;
        }
    }
    self.applyingRoute = NO;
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
    if (![AVAudioSession.sharedInstance setActive:YES error:&error]) {
        NSLog(@"swarm: call audio didn't resume (%@)", error.localizedDescription);
        return;
    }
    [self syncRateFromSession];
    if (![self openUnit:&error]) {
        NSLog(@"swarm: call audio didn't resume (%@)", error.localizedDescription);
    } else {
        [self applyRoute];
    }
}

- (BOOL)rateChanged {
    double rate = AVAudioSession.sharedInstance.sampleRate;
    if (rate < 8000 || rate > 192000) {
        return NO;
    }
    return fabs(rate - (double)self.rate) > 1.0;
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
    NSUInteger why = reason.unsignedIntegerValue;
    [_lock lock];
    if (self.applyingRoute) {
        [_lock unlock];
        return;
    }
    AVAudioSession *session = AVAudioSession.sharedInstance;
    NSMutableSet<NSString *> *now = headsetIdentities(session);
    BOOL freshHeadset = NO;
    for (NSString *identity in now) {
        if (![self.knownHeadsets containsObject:identity]) {
            freshHeadset = YES;
            break;
        }
    }
    BOOL headsetGone = self.knownHeadsets.count > 0 && now.count == 0;
    [self.knownHeadsets setSet:now];

    // Our own speaker override, preferred-input change, or category
    // re-assert also posts a route change. Re-applying the route on
    // those notifications is what bounced Speaker and Bluetooth.
    BOOL ours = why == AVAudioSessionRouteChangeReasonOverride
        || why == AVAudioSessionRouteChangeReasonCategoryChange
        || why == AVAudioSessionRouteChangeReasonRouteConfigurationChange;
    if (why == AVAudioSessionRouteChangeReasonNewDeviceAvailable && freshHeadset) {
        // A headset that was not already connected: follow it.
        self.pick = SwarmRoutePickAuto;
        self.pickedUID = nil;
        self.speaker = NO;
        [self applyRoute];
    } else if ((why == AVAudioSessionRouteChangeReasonOldDeviceUnavailable || headsetGone) && now.count == 0) {
        self.speaker = self.preferSpeaker;
        self.pick = self.preferSpeaker ? SwarmRoutePickSpeaker : (isPhone() ? SwarmRoutePickReceiver : SwarmRoutePickSpeaker);
        self.pickedUID = nil;
        [self applyRoute];
    } else if (!ours && ![self routeMatchesPick]) {
        [self applyRoute];
    }
    if ((why == AVAudioSessionRouteChangeReasonOldDeviceUnavailable && now.count == 0) || [self rateChanged]) {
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
        AVAudioSession *session = AVAudioSession.sharedInstance;
        // Re-assert the call category so a background trip cannot drop
        // Bluetooth or play-and-record. The session stays active, which
        // is what keeps the call going with Swarm off screen.
        [session setCategory:AVAudioSessionCategoryPlayAndRecord mode:session.mode options:[self sessionOptions] error:nil];
        if (![session setActive:YES error:&error]) {
            NSLog(@"swarm: call audio session didn't stay active (%@)", error.localizedDescription);
        } else if (!_running) {
            [self restartUnit];
        } else {
            [self applyRoute];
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
    [routeLock() lock];
    activeAudio = self;
    [routeLock() unlock];
    return YES;
}

- (void)confirmPickLater {
    __weak SwarmAudio *weak = self;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.25 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
        SwarmAudio *audio = weak;
        if (!audio) {
            return;
        }
        [audio.lock lock];
        if (![audio routeMatchesPick]) {
            [audio applyRoute];
        }
        [audio.lock unlock];
    });
}

- (void)setSpeakerOn:(BOOL)speaker {
    [_lock lock];
    self.speaker = speaker;
    self.preferSpeaker = speaker;
    self.pickedUID = nil;
    if (speaker) {
        self.pick = SwarmRoutePickSpeaker;
    } else if (sessionHasHeadset(AVAudioSession.sharedInstance)) {
        self.pick = SwarmRoutePickAuto;
    } else {
        self.pick = isPhone() ? SwarmRoutePickReceiver : SwarmRoutePickSpeaker;
    }
    [self applyRoute];
    [_lock unlock];
    [self confirmPickLater];
}

- (void)chooseRoute:(NSInteger)index {
    [_lock lock];
    NSArray<NSDictionary *> *routes = listedRoutes();
    if (index < 0 || index >= (NSInteger)routes.count) {
        [_lock unlock];
        return;
    }
    NSDictionary *row = routes[(NSUInteger)index];
    NSString *kind = row[@"kind"];
    self.pickedUID = row[@"uid"];
    if ([kind isEqualToString:@"speaker"]) {
        self.pick = SwarmRoutePickSpeaker;
        self.speaker = YES;
        self.preferSpeaker = YES;
    } else if ([kind isEqualToString:@"receiver"]) {
        self.pick = SwarmRoutePickReceiver;
        self.speaker = NO;
        self.preferSpeaker = NO;
    } else {
        self.pick = SwarmRoutePickPort;
        self.speaker = NO;
    }
    [self applyRoute];
    [_lock unlock];
    [self confirmPickLater];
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
    [routeLock() lock];
    if (activeAudio == self) {
        activeAudio = nil;
    }
    [routeLock() unlock];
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
    AVAudioSession *session = AVAudioSession.sharedInstance;
    [session overrideOutputAudioPort:AVAudioSessionPortOverrideNone error:nil];
    [session setActive:NO withOptions:AVAudioSessionSetActiveOptionNotifyOthersOnDeactivation error:nil];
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

int swarm_ios_audio_route_count(int *selected) {
    @autoreleasepool {
        if (!currentAudio()) {
            if (selected) {
                *selected = -1;
            }
            return 0;
        }
        NSArray<NSDictionary *> *routes = listedRoutes();
        if (selected) {
            *selected = (int)selectedRouteIndex(routes);
        }
        return (int)routes.count;
    }
}

int swarm_ios_audio_route_label(int index, char *buf, int cap) {
    @autoreleasepool {
        if (index < 0) {
            return copyCString(currentRouteLabel(), buf, cap);
        }
        NSArray<NSDictionary *> *routes = listedRoutes();
        if (index >= (int)routes.count) {
            return copyCString(@"", buf, cap);
        }
        return copyCString(routes[(NSUInteger)index][@"label"], buf, cap);
    }
}

void swarm_ios_audio_choose_route(int index) {
    @autoreleasepool {
        SwarmAudio *audio = currentAudio();
        if (audio) {
            [audio chooseRoute:index];
        }
    }
}

int swarm_ios_audio_speaker_on(void) {
    @autoreleasepool {
        AVAudioSessionPortDescription *output = AVAudioSession.sharedInstance.currentRoute.outputs.firstObject;
        return [output.portType isEqualToString:AVAudioSessionPortBuiltInSpeaker] ? 1 : 0;
    }
}
