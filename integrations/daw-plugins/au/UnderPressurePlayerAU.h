// Under Pressure Player - Audio Unit v3 (AUAudioUnit subclass, also loadable as AUv2 via the AUv3 bridge in
// Logic / GarageBand / Ableton on macOS 11+).  Wraps core/upa_daw_engine.  macOS only, NOT compiled on the Linux box.
//   cmake -B build-mac -G Xcode -DUPA_BUILD_AU=ON && cmake --build build-mac --config Release
#import <AudioToolbox/AudioToolbox.h>
#import <AVFoundation/AVFoundation.h>

NS_ASSUME_NONNULL_BEGIN
/// Component: type 'augn' (generator), subtype 'upaP', manufacturer 'UPrs'.
@interface UnderPressurePlayerAU : AUAudioUnit
/// Load a .upa (main thread). Returns NO and fills error on failure.
- (BOOL)loadFileAtPath:(NSString *)path error:(NSError **)outError;
@property (nonatomic, readonly, nullable) NSString *filePath;
@end
NS_ASSUME_NONNULL_END
