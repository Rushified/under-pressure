// AUv2-style factory entry for hosts that instantiate through the component manager (AUv3 bridging).
#import "UnderPressurePlayerAU.h"
extern "C" __attribute__((visibility("default"))) void *UnderPressurePlayerAUFactory(const AudioComponentDescription *desc) {
    static dispatch_once_t once; dispatch_once(&once, ^{
        [AUAudioUnit registerSubclass:UnderPressurePlayerAU.class asComponentDescription:*desc name:@"Under Pressure: Player" version:0x00010201];
    });
    return nullptr; // AUv3 registration path; the host instantiates UnderPressurePlayerAU via AudioComponentInstantiate
}
