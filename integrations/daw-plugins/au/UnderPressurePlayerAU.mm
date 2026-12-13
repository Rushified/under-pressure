// Under Pressure Player - Audio Unit v3 implementation (Objective-C++). Apache-2.0.
#import "UnderPressurePlayerAU.h"
#include "upa_daw_engine.h"
#include <vector>
#include <cstring>

enum : AUParameterAddress { kGain = 0, kMonitor, kHostSync, kPosition, kObject0, kObjectParams = 8 };

@implementation UnderPressurePlayerAU {
    UpaDawEngine *_engine;
    AUAudioUnitBusArray *_outputBusArray;
    AUAudioUnitBus *_mainBus, *_bedBus;
    AUParameterTree *_tree;
    std::vector<float> _scratch;
    NSString *_path;
    // render-block captured state (no ObjC messaging on the render thread)
    struct RT { UpaDawEngine *eng; float *scratch[UPA_DAW_MAX_OUT]; bool sync; } _rt;
}

- (instancetype)initWithComponentDescription:(AudioComponentDescription)desc options:(AudioComponentInstantiationOptions)options error:(NSError **)outError {
    if (!(self = [super initWithComponentDescription:desc options:options error:outError])) return nil;
    _engine = upa_daw_create(); _rt.eng = _engine; _rt.sync = true;
    AVAudioFormat *stereo = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000 channels:2];
    AVAudioChannelLayout *bedLayout = [AVAudioChannelLayout layoutWithLayoutTag:kAudioChannelLayoutTag_Atmos_7_1_4];
    AVAudioFormat *bed = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000 channelLayout:bedLayout];
    _mainBus = [[AUAudioUnitBus alloc] initWithFormat:stereo error:outError];
    _bedBus = [[AUAudioUnitBus alloc] initWithFormat:bed error:outError];
    _bedBus.maximumChannelCount = UPA_DAW_MAX_OUT;
    _outputBusArray = [[AUAudioUnitBusArray alloc] initWithAudioUnit:self busType:AUAudioUnitBusTypeOutput busses:@[_mainBus, _bedBus]];
    NSMutableArray<AUParameterNode *> *ps = [NSMutableArray array];
    AudioUnitParameterOptions rw = kAudioUnitParameterFlag_IsReadable | kAudioUnitParameterFlag_IsWritable;
    [ps addObject:[AUParameterTree createParameterWithIdentifier:@"gain" name:@"Gain" address:kGain min:-60 max:12 unit:kAudioUnitParameterUnit_Decibels unitName:nil flags:rw valueStrings:nil dependentParameters:nil]];
    [ps addObject:[AUParameterTree createParameterWithIdentifier:@"monitor" name:@"Monitor" address:kMonitor min:0 max:1 unit:kAudioUnitParameterUnit_Indexed unitName:nil flags:rw valueStrings:@[@"Level 1 stereo root", @"All channels (bed)"] dependentParameters:nil]];
    [ps addObject:[AUParameterTree createParameterWithIdentifier:@"sync" name:@"Host Sync" address:kHostSync min:0 max:1 unit:kAudioUnitParameterUnit_Boolean unitName:nil flags:rw valueStrings:nil dependentParameters:nil]];
    [ps addObject:[AUParameterTree createParameterWithIdentifier:@"position" name:@"Position" address:kPosition min:0 max:86400 unit:kAudioUnitParameterUnit_Seconds unitName:nil flags:kAudioUnitParameterFlag_IsReadable valueStrings:nil dependentParameters:nil]];
    NSArray *kn = @[@"Azimuth", @"Elevation", @"Distance"];
    for (int o = 0; o < kObjectParams; o++) for (int k = 0; k < 3; k++)
        [ps addObject:[AUParameterTree createParameterWithIdentifier:[NSString stringWithFormat:@"obj%d_%@", o + 1, kn[k]] name:[NSString stringWithFormat:@"Object %d %@", o + 1, kn[k]]
            address:kObject0 + 3 * o + k min:(k == 0 ? -180 : k == 1 ? -90 : 0) max:(k == 0 ? 180 : k == 1 ? 90 : 100)
            unit:(k == 2 ? kAudioUnitParameterUnit_Meters : kAudioUnitParameterUnit_Degrees) unitName:nil flags:kAudioUnitParameterFlag_IsReadable valueStrings:nil dependentParameters:nil]];
    _tree = [AUParameterTree createTreeWithChildren:ps];
    UpaDawEngine *eng = _engine;
    _tree.implementorValueObserver = ^(AUParameter *p, AUValue v) {
        if (p.address == kGain) upa_daw_set_gain_db(eng, v);
        else if (p.address == kMonitor) upa_daw_set_mode(eng, v >= 0.5f ? UPA_MON_ALL : UPA_MON_ROOT); // engine requests are wait-free
    };
    _tree.implementorValueProvider = ^AUValue(AUParameter *p) {
        if (!upa_daw_loaded(eng)) return 0;
        double t = double(upa_daw_position(eng)) / upa_daw_sample_rate(eng);
        if (p.address == kPosition) return AUValue(t);
        if (p.address >= kObject0) { UpaDawObject ob[kObjectParams]; int o = int(p.address - kObject0) / 3, k = int(p.address - kObject0) % 3;
            if (o < upa_daw_objects_at(eng, t, ob, kObjectParams)) return k == 0 ? ob[o].azimuth_deg : k == 1 ? ob[o].elevation_deg : ob[o].distance_m; }
        return 0;
    };
    self.maximumFramesToRender = 4096;
    return self;
}
- (void)dealloc { upa_daw_destroy(_engine); }
- (AUParameterTree *)parameterTree { return _tree; }
- (AUAudioUnitBusArray *)outputBusses { return _outputBusArray; }
- (AUAudioFrameCount)latency { return 0; }
- (NSString *)filePath { return _path; }

- (BOOL)loadFileAtPath:(NSString *)path error:(NSError **)outError {
    if (upa_daw_load(_engine, path.fileSystemRepresentation, UPA_MON_ROOT) != 0) {
        if (outError) *outError = [NSError errorWithDomain:@"UnderPressure" code:-1 userInfo:@{NSLocalizedDescriptionKey: @(upa_daw_last_error(_engine))}];
        return NO; }
    _path = [path copy]; return YES;
}
- (NSDictionary<NSString *, id> *)fullState {
    NSMutableDictionary *d = [[super fullState] mutableCopy];
    if (_path) d[@"upaPath"] = _path; return d;
}
- (void)setFullState:(NSDictionary<NSString *, id> *)s {
    [super setFullState:s]; NSString *p = s[@"upaPath"]; if (p) [self loadFileAtPath:p error:nil];
}

- (BOOL)allocateRenderResourcesAndReturnError:(NSError **)outError {
    if (![super allocateRenderResourcesAndReturnError:outError]) return NO;
    const AUAudioFrameCount maxf = self.maximumFramesToRender;
    _scratch.assign(size_t(maxf) * UPA_DAW_MAX_OUT, 0.f);
    for (int c = 0; c < UPA_DAW_MAX_OUT; c++) _rt.scratch[c] = _scratch.data() + size_t(c) * maxf;
    upa_daw_prepare(_engine, maxf);
    if (upa_daw_loaded(_engine)) upa_daw_wait_ready(_engine, maxf * 4, 2000);
    return YES;
}

- (AUInternalRenderBlock)internalRenderBlock {
    RT *rt = &_rt; __block AUHostTransportStateBlock transport = self.transportStateBlock;
    return ^AUAudioUnitStatus(AudioUnitRenderActionFlags *flags, const AudioTimeStamp *ts, AUAudioFrameCount frames, NSInteger bus,
                              AudioBufferList *out, const AURenderEvent *events, AURenderPullInputBlock pull) {
        (void)flags; (void)ts; (void)events; (void)pull;
        int playing = 1;
        if (rt->sync && transport) { AUHostTransportStateFlags st = 0; double pos = 0;
            if (transport(&st, &pos, nullptr, nullptr)) { playing = (st & AUHostTransportStateMoving) != 0; upa_daw_sync_transport(rt->eng, playing, uint64_t(pos < 0 ? 0 : pos)); } }
        float *o[UPA_DAW_MAX_OUT];
        const UInt32 nb = out->mNumberBuffers;
        if (bus == 0) {             // main stereo
            if (upa_daw_mode(rt->eng) == UPA_MON_ROOT) { for (int c = 0; c < 2; c++) o[c] = c < (int)nb ? (float *)out->mBuffers[c].mData : rt->scratch[c]; upa_daw_process(rt->eng, o, 2, frames, playing); }
            else { for (int c = 0; c < UPA_DAW_MAX_OUT; c++) o[c] = rt->scratch[c]; upa_daw_process(rt->eng, o, UPA_DAW_MAX_OUT, frames, playing);
                   for (UInt32 c = 0; c < nb && c < 2; c++) std::memcpy(out->mBuffers[c].mData, o[c], frames * sizeof(float)); }
        } else {                    // bed bus: the host pulls bus 0 first in each cycle; copy channels rendered there
            for (UInt32 c = 0; c < nb; c++) {
                float *dst = (float *)out->mBuffers[c].mData;
                if (upa_daw_mode(rt->eng) == UPA_MON_ALL && c < UPA_DAW_MAX_OUT) std::memcpy(dst, rt->scratch[c], frames * sizeof(float));
                else std::memset(dst, 0, frames * sizeof(float));
            }
        }
        return noErr;
    };
}
@end
