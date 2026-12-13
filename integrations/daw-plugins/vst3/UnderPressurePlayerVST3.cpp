// Under Pressure Player - VST3 (see UnderPressurePlayerVST3.h). Apache-2.0.
#include "UnderPressurePlayerVST3.h"
#include "base/source/fstreamer.h"
#include "pluginterfaces/vst/ivstparameterchanges.h"
#include "pluginterfaces/vst/ivstprocesscontext.h"
#include "public.sdk/source/main/pluginfactory.h"
#include "public.sdk/source/vst/vstaudioprocessoralgo.h"
#include <cmath>
#include <cstring>

using namespace Steinberg;
using namespace Steinberg::Vst;

namespace UnderPressure {

PlayerVST3::PlayerVST3() { engine_ = upa_daw_create(); }
PlayerVST3::~PlayerVST3() { upa_daw_destroy(engine_); }

tresult PLUGIN_API PlayerVST3::initialize(FUnknown* context) {
    tresult r = SingleComponentEffect::initialize(context);
    if (r != kResultOk) return r;
    addAudioOutput(STR16("Main (L1 root / bed L-R)"), SpeakerArr::kStereo);
    addAudioOutput(STR16("Bed (all channels)"), SpeakerArr::k71_4 /* 12 ch; hosts may renegotiate up to 16 */, kAux, 0);
    parameters.addParameter(STR16("Gain"), STR16("dB"), 0, 60.0 / 72.0, ParameterInfo::kCanAutomate, kGain);
    parameters.addParameter(STR16("Monitor"), nullptr, 1, 0, ParameterInfo::kCanAutomate | ParameterInfo::kIsList, kMonitor);
    parameters.addParameter(STR16("Host Sync"), nullptr, 1, 1, 0, kHostSync);
    parameters.addParameter(STR16("Position"), STR16("s"), 0, 0, ParameterInfo::kIsReadOnly, kPosition);
    static const char16_t* names[3] = { u"Azimuth", u"Elevation", u"Distance" };
    for (int o = 0; o < kObjectParams; o++) for (int k = 0; k < 3; k++) {
        String128 t; std::u16string s = u"Object " + std::u16string(1, char16_t(u'1' + o)) + u" " + names[k];
        std::memset(t, 0, sizeof t); std::memcpy(t, s.c_str(), s.size() * sizeof(char16_t));
        parameters.addParameter(t, k == 2 ? STR16("m") : STR16("deg"), 0, 0.5, ParameterInfo::kIsReadOnly, kObject0 + 3 * o + k);
    }
    return kResultOk;
}
tresult PLUGIN_API PlayerVST3::terminate() { upa_daw_unload(engine_); return SingleComponentEffect::terminate(); }

tresult PLUGIN_API PlayerVST3::setBusArrangements(SpeakerArrangement*, int32 numIns, SpeakerArrangement* outputs, int32 numOuts) {
    if (numIns != 0 || numOuts < 1 || outputs[0] != SpeakerArr::kStereo) return kResultFalse;
    if (numOuts > 1 && SpeakerArr::getChannelCount(outputs[1]) > UPA_DAW_MAX_OUT) return kResultFalse;
    return SingleComponentEffect::setBusArrangements(nullptr, 0, outputs, numOuts);
}
tresult PLUGIN_API PlayerVST3::canProcessSampleSize(int32 s) { return s == kSample32 ? kResultTrue : kResultFalse; }
tresult PLUGIN_API PlayerVST3::setupProcessing(ProcessSetup& setup) {
    maxBlock_ = setup.maxSamplesPerBlock;
    scratch_.assign(size_t(maxBlock_) * UPA_DAW_MAX_OUT, 0.f); scratchPtrs_.resize(UPA_DAW_MAX_OUT);
    for (int c = 0; c < UPA_DAW_MAX_OUT; c++) scratchPtrs_[c] = scratch_.data() + size_t(c) * maxBlock_;
    upa_daw_prepare(engine_, uint32(maxBlock_));
    return SingleComponentEffect::setupProcessing(setup);
}
tresult PLUGIN_API PlayerVST3::setActive(TBool state) {
    if (state && upa_daw_loaded(engine_)) upa_daw_wait_ready(engine_, uint32(maxBlock_) * 4, 2000);
    return SingleComponentEffect::setActive(state);
}
bool PlayerVST3::loadFile(const std::string& path) {
    // Main thread. Hosts deactivate before restoring state; when called live, wrap in setActive(false/true).
    if (upa_daw_load(engine_, path.c_str(), UpaMonitorMode(mode_)) != 0) return false;
    upa_daw_set_gain_db(engine_, float(gainDb_)); path_ = path;
    if (maxBlock_) upa_daw_wait_ready(engine_, uint32(maxBlock_) * 4, 2000);
    return true;
}

tresult PLUGIN_API PlayerVST3::process(ProcessData& data) {
    // 1. parameter changes (last value of each queue applied at block start)
    if (auto* in = data.inputParameterChanges) {
        for (int32 i = 0; i < in->getParameterCount(); i++) {
            IParamValueQueue* q = in->getParameterData(i); ParamValue v; int32 off;
            if (!q || q->getPointCount() == 0 || q->getPoint(q->getPointCount() - 1, off, v) != kResultOk) continue;
            switch (q->getParameterId()) {
            case kGain: gainDb_ = -60.0 + 72.0 * v; upa_daw_set_gain_db(engine_, float(gainDb_)); break;
            case kMonitor: mode_ = v >= 0.5 ? UPA_MON_ALL : UPA_MON_ROOT; upa_daw_set_mode(engine_, UpaMonitorMode(mode_)); break;
            case kHostSync: sync_ = v >= 0.5; break;
            default: break;
            }
        }
    }
    if (data.numOutputs == 0 || data.numSamples <= 0) return kResultOk;
    const uint32 n = uint32(data.numSamples);
    // 2. host transport (sample-accurate: projectTimeSamples is already in samples at the host rate)
    int playing = 1;
    if (sync_ && data.processContext) {
        const ProcessContext* pc = data.processContext;
        playing = (pc->state & ProcessContext::kPlaying) != 0;
        if (pc->projectTimeSamples >= 0) upa_daw_sync_transport(engine_, playing, uint64(pc->projectTimeSamples));
    }
    // 3. render
    AudioBusBuffers& mainBus = data.outputs[0];
    AudioBusBuffers* bed = data.numOutputs > 1 ? &data.outputs[1] : nullptr;
    float* o[UPA_DAW_MAX_OUT];
    if (upa_daw_mode(engine_) == UPA_MON_ROOT) {
        o[0] = mainBus.channelBuffers32[0]; o[1] = mainBus.channelBuffers32[1];
        upa_daw_process(engine_, o, 2, n, playing);
        if (bed) { for (int32 c = 0; c < bed->numChannels; c++) std::memset(bed->channelBuffers32[c], 0, n * sizeof(float)); bed->silenceFlags = ~uint64(0); }
    } else {
        for (int c = 0; c < UPA_DAW_MAX_OUT; c++) o[c] = (bed && c < bed->numChannels) ? bed->channelBuffers32[c] : scratchPtrs_[c];
        upa_daw_process(engine_, o, UPA_DAW_MAX_OUT, n, playing);
        std::memcpy(mainBus.channelBuffers32[0], o[0], n * sizeof(float)); std::memcpy(mainBus.channelBuffers32[1], o[1], n * sizeof(float));
        if (bed) bed->silenceFlags = 0;
    }
    mainBus.silenceFlags = 0;
    pushReadOnly(data.outputParameterChanges);
    return kResultOk;
}

void PlayerVST3::pushReadOnly(IParameterChanges* out) {
    if (!out || !upa_daw_loaded(engine_)) return;
    const double sr = upa_daw_sample_rate(engine_), t = double(upa_daw_position(engine_)) / sr;
    int32 idx = 0; IParamValueQueue* q = out->addParameterData(kPosition, idx);
    if (q) q->addPoint(0, std::fmin(1.0, t / 86400.0), idx);
    UpaDawObject ob[kObjectParams]; const int no = upa_daw_objects_at(engine_, t, ob, kObjectParams);
    for (int i = 0; i < no; i++) {
        const double v[3] = { (ob[i].azimuth_deg + 180.0) / 360.0, (ob[i].elevation_deg + 90.0) / 180.0, ob[i].distance_m / 100.0 };
        for (int k = 0; k < 3; k++) if ((q = out->addParameterData(kObject0 + 3 * i + k, idx))) q->addPoint(0, v[k], idx);
    }
}

tresult PLUGIN_API PlayerVST3::getState(IBStream* state) {
    IBStreamer s(state, kLittleEndian);
    s.writeInt32(1); s.writeStr8(path_.c_str()); s.writeInt32(mode_); s.writeDouble(gainDb_); s.writeBool(sync_);
    return kResultOk;
}
tresult PLUGIN_API PlayerVST3::setState(IBStream* state) {
    IBStreamer s(state, kLittleEndian); int32 ver = 0;
    if (!s.readInt32(ver) || ver != 1) return kResultFalse;
    char* p = s.readStr8(); std::string path = p ? p : ""; delete[] p;
    s.readInt32(mode_); s.readDouble(gainDb_); s.readBool(sync_);
    if (!path.empty() && !loadFile(path)) return kResultFalse;
    return kResultOk;
}

} // namespace UnderPressure

BEGIN_FACTORY_DEF("Under Pressure", "https://github.com/Rushified/under-pressure", "mailto:support@example.invalid")
    DEF_CLASS2(INLINE_UID_FROM_FUID(UnderPressure::kProcessorUID), PClassInfo::kManyInstances, kVstAudioEffectClass,
               "Under Pressure Player", Vst::kDistributable, "Instrument|Sampler|Spatial", "1.2.1", kVstVersionString,
               UnderPressure::PlayerVST3::createInstance)
END_FACTORY
