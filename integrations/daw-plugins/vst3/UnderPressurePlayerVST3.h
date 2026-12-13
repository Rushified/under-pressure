// Under Pressure Player - VST3 wrapper around core/upa_daw_engine (Steinberg VST3 SDK 3.7.x, SingleComponentEffect).
// NOT compiled on the Linux box (no C++ toolchain / VST3 SDK there) - build with the top-level CMakeLists.txt:
//   cmake -B build -DUPA_BUILD_VST3=ON -DVST3_SDK_ROOT=/path/to/vst3sdk && cmake --build build --config Release
#pragma once
#include "public.sdk/source/vst/vstsinglecomponenteffect.h"
#include "pluginterfaces/base/funknown.h"
#include "upa_daw_engine.h"
#include <string>
#include <vector>

namespace UnderPressure {

// Parameter ids mirror the CLAP plugin.
enum ParamId : Steinberg::Vst::ParamID { kGain = 0, kMonitor, kHostSync, kPosition, kObject0, kObjectParams = 8, kParamCount = kObject0 + 3 * kObjectParams };

static const Steinberg::FUID kProcessorUID(0x5550A001, 0x2E1F4C2B, 0x9D3A6E11, 0x55504C59); // "UPA" player

class PlayerVST3 : public Steinberg::Vst::SingleComponentEffect {
public:
    PlayerVST3();
    ~PlayerVST3() override;
    static Steinberg::FUnknown* createInstance(void*) { return (Steinberg::Vst::IAudioProcessor*)new PlayerVST3; }

    // IComponent / IAudioProcessor
    Steinberg::tresult PLUGIN_API initialize(Steinberg::FUnknown* context) override;
    Steinberg::tresult PLUGIN_API terminate() override;
    Steinberg::tresult PLUGIN_API setBusArrangements(Steinberg::Vst::SpeakerArrangement* inputs, Steinberg::int32 numIns,
                                                     Steinberg::Vst::SpeakerArrangement* outputs, Steinberg::int32 numOuts) override;
    Steinberg::tresult PLUGIN_API canProcessSampleSize(Steinberg::int32 symbolicSampleSize) override;
    Steinberg::tresult PLUGIN_API setupProcessing(Steinberg::Vst::ProcessSetup& setup) override;
    Steinberg::tresult PLUGIN_API setActive(Steinberg::TBool state) override;
    Steinberg::tresult PLUGIN_API process(Steinberg::Vst::ProcessData& data) override;
    Steinberg::uint32 PLUGIN_API getLatencySamples() override { return 0; }
    Steinberg::tresult PLUGIN_API setState(Steinberg::IBStream* state) override;
    Steinberg::tresult PLUGIN_API getState(Steinberg::IBStream* state) override;

    // .upa path: set from the host's file browser / drag-and-drop in the editor, or restored from state.
    bool loadFile(const std::string& path);

private:
    void pushReadOnly(Steinberg::Vst::IParameterChanges* out);
    UpaDawEngine* engine_ = nullptr;
    std::string path_;
    double gainDb_ = 0.0; int mode_ = UPA_MON_ROOT; bool sync_ = true;
    std::vector<float> scratch_;           // allocated in setupProcessing, never on the audio thread
    std::vector<float*> scratchPtrs_;
    Steinberg::int32 maxBlock_ = 0;
};

} // namespace UnderPressure
