#include "mf_encoder_factory.h"

#include <mfapi.h>
#include <mfidl.h>
#include <mftransform.h>
#include <objbase.h>

#include "mf_h264_encoder.h"
#include "rtc_base/logging.h"

namespace webrtc {

MfVideoEncoderFactory::MfVideoEncoderFactory() {
  std::map<std::string, std::string> baseline_params = {
      {"profile-level-id", "42e01f"},
      {"level-asymmetry-allowed", "1"},
      {"packetization-mode", "1"},
  };
  supported_formats_.push_back(SdpVideoFormat("H264", baseline_params));

  std::map<std::string, std::string> constrained_high_params = {
      {"profile-level-id", "42001f"},
      {"level-asymmetry-allowed", "1"},
      {"packetization-mode", "1"},
  };
  supported_formats_.push_back(SdpVideoFormat("H264", constrained_high_params));
}

MfVideoEncoderFactory::~MfVideoEncoderFactory() = default;

bool MfVideoEncoderFactory::IsSupported() {
  HRESULT com_hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  bool did_com = SUCCEEDED(com_hr);

  HRESULT mf_hr = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
  if (FAILED(mf_hr)) {
    if (did_com) CoUninitialize();
    return false;
  }

  MFT_REGISTER_TYPE_INFO out_type = {MFMediaType_Video, MFVideoFormat_H264};
  IMFActivate** activates = nullptr;
  UINT32 count = 0;
  HRESULT hr = MFTEnumEx(
      MFT_CATEGORY_VIDEO_ENCODER,
      MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT |
          MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
      nullptr, &out_type, &activates, &count);

  bool supported = SUCCEEDED(hr) && count > 0;
  if (activates) {
    for (UINT32 i = 0; i < count; ++i) {
      if (activates[i]) activates[i]->Release();
    }
    CoTaskMemFree(activates);
  }

  MFShutdown();
  if (did_com) CoUninitialize();
  RTC_LOG(LS_INFO) << "MediaFoundation hardware H264 encoder supported="
                   << supported << " count=" << count;
  return supported;
}

std::vector<SdpVideoFormat> MfVideoEncoderFactory::GetSupportedFormats() const {
  return supported_formats_;
}

std::vector<SdpVideoFormat> MfVideoEncoderFactory::GetImplementations() const {
  return supported_formats_;
}

std::unique_ptr<VideoEncoder> MfVideoEncoderFactory::Create(
    const Environment& /*env*/,
    const SdpVideoFormat& format) {
  for (const auto& supported : supported_formats_) {
    if (format.IsSameCodec(supported)) {
      return std::make_unique<MfH264Encoder>(format);
    }
  }
  return nullptr;
}

}  // namespace webrtc
