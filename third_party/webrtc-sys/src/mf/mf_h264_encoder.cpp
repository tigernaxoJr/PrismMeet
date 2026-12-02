#include "mf_h264_encoder.h"

#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <objbase.h>
#include <propvarutil.h>

#include <algorithm>
#include <cstring>
#include <mutex>

#include "api/video/i420_buffer.h"
#include "common_video/libyuv/include/webrtc_libyuv.h"
#include "modules/video_coding/include/video_codec_interface.h"
#include "modules/video_coding/include/video_error_codes.h"
#include "rtc_base/logging.h"
#include "third_party/libyuv/include/libyuv/convert.h"

namespace webrtc {

namespace {

std::string WideToUtf8(const wchar_t* wstr) {
  if (!wstr) return {};
  int len = WideCharToMultiByte(CP_UTF8, 0, wstr, -1, nullptr, 0, nullptr, nullptr);
  if (len <= 1) return {};
  std::string out(len - 1, '\0');
  WideCharToMultiByte(CP_UTF8, 0, wstr, -1, out.data(), len, nullptr, nullptr);
  return out;
}

bool ContainsIdrNal(const uint8_t* data, size_t size) {
  for (size_t i = 0; i + 4 < size; ++i) {
    if (data[i] == 0 && data[i + 1] == 0) {
      size_t start = 0;
      if (data[i + 2] == 1) {
        start = i + 3;
      } else if (i + 5 < size && data[i + 2] == 0 && data[i + 3] == 1) {
        start = i + 4;
      }
      if (start > 0 && start < size) {
        uint8_t nal_type = data[start] & 0x1F;
        if (nal_type == 5) return true;
      }
    }
  }
  return false;
}

HRESULT SetCodecApiU32(ICodecAPI* api, const GUID& key, uint32_t value) {
  VARIANT v;
  VariantInit(&v);
  v.vt = VT_UI4;
  v.ulVal = value;
  return api->SetValue(&key, &v);
}

HRESULT SetCodecApiBool(ICodecAPI* api, const GUID& key, bool value) {
  VARIANT v;
  VariantInit(&v);
  v.vt = VT_BOOL;
  v.boolVal = value ? VARIANT_TRUE : VARIANT_FALSE;
  return api->SetValue(&key, &v);
}

}  // namespace

MfH264Encoder::MfH264Encoder(const SdpVideoFormat& format)
    : format_(format),
      packetization_mode_(H264EncoderSettings::Parse(format).packetization_mode) {}

MfH264Encoder::~MfH264Encoder() {
  Release();
}

int32_t MfH264Encoder::InitEncode(const VideoCodec* codec_settings,
                                    const Settings& /*settings*/) {
  if (!codec_settings || codec_settings->codecType != kVideoCodecH264) {
    return WEBRTC_VIDEO_CODEC_ERR_PARAMETER;
  }
  if (codec_settings->width < 1 || codec_settings->height < 1 ||
      codec_settings->maxFramerate == 0) {
    return WEBRTC_VIDEO_CODEC_ERR_PARAMETER;
  }

  Release();

  width_ = codec_settings->width;
  height_ = codec_settings->height;
  max_fps_ = std::max<uint32_t>(1, codec_settings->maxFramerate);
  target_bps_ = std::max<uint32_t>(100'000, codec_settings->startBitrate * 1000);
  sending_ = true;
  key_frame_request_ = false;
  frame_index_ = 0;

  if (!InitMft(width_, height_, max_fps_, target_bps_)) {
    RTC_LOG(LS_ERROR) << "MfH264Encoder: failed to initialize hardware MFT";
    ReleaseMft();
    return WEBRTC_VIDEO_CODEC_ERROR;
  }

  const size_t cap = CalcBufferSize(VideoType::kI420, width_, height_);
  encoded_image_.SetEncodedData(EncodedImageBuffer::Create(cap));
  encoded_image_._encodedWidth = width_;
  encoded_image_._encodedHeight = height_;
  encoded_image_.set_size(0);

  return WEBRTC_VIDEO_CODEC_OK;
}

int32_t MfH264Encoder::RegisterEncodeCompleteCallback(
    EncodedImageCallback* callback) {
  encoded_image_callback_ = callback;
  return WEBRTC_VIDEO_CODEC_OK;
}

int32_t MfH264Encoder::Release() {
  ReleaseMft();
  return WEBRTC_VIDEO_CODEC_OK;
}

void MfH264Encoder::ReleaseMft() {
  if (mft_) {
    mft_->ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
    mft_->ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
    Microsoft::WRL::ComPtr<IMFShutdown> shutdown;
    if (SUCCEEDED(mft_.As(&shutdown)) && shutdown) {
      shutdown->Shutdown();
    }
  }
  codec_api_.Reset();
  event_gen_.Reset();
  mft_.Reset();
  for (auto& slot : input_pool_) {
    slot.sample.Reset();
    slot.buffer.Reset();
    slot.capacity = 0;
  }
  pending_meta_.clear();
  pending_need_input_ = 0;
  last_applied_bps_ = 0;
  is_async_ = false;
  mf_started_ = false;
}

bool MfH264Encoder::ConfigureCodecApi(uint32_t bitrate_bps, uint32_t fps) {
  if (!codec_api_) return false;
  SetCodecApiBool(codec_api_.Get(), CODECAPI_AVLowLatencyMode, true);
  SetCodecApiU32(codec_api_.Get(), CODECAPI_AVEncMPVDefaultBPictureCount, 0);
  if (FAILED(SetCodecApiU32(codec_api_.Get(), CODECAPI_AVEncCommonRateControlMode,
                            eAVEncCommonRateControlMode_PeakConstrainedVBR))) {
    SetCodecApiU32(codec_api_.Get(), CODECAPI_AVEncCommonRateControlMode,
                   eAVEncCommonRateControlMode_CBR);
  }
  SetCodecApiU32(codec_api_.Get(), CODECAPI_AVEncCommonMeanBitRate, bitrate_bps);
  SetCodecApiU32(codec_api_.Get(), CODECAPI_AVEncCommonMaxBitRate, bitrate_bps);
  SetCodecApiU32(codec_api_.Get(), CODECAPI_AVEncMPVGOPSize, std::max<uint32_t>(30, fps * 5));
  last_applied_bps_ = bitrate_bps;
  return true;
}

bool MfH264Encoder::InitMft(uint32_t width,
                            uint32_t height,
                            uint32_t fps,
                            uint32_t bitrate_bps) {
  HRESULT com_hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  com_initialized_ = SUCCEEDED(com_hr);

  static std::once_flag mf_init_once;
  static HRESULT mf_init_hr = E_FAIL;
  std::call_once(mf_init_once, []() {
    mf_init_hr = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
  });
  if (FAILED(mf_init_hr)) {
    return false;
  }
  mf_started_ = true;

  MFT_REGISTER_TYPE_INFO out_req = {MFMediaType_Video, MFVideoFormat_H264};
  IMFActivate** activates = nullptr;
  UINT32 count = 0;
  HRESULT hr = MFTEnumEx(
      MFT_CATEGORY_VIDEO_ENCODER,
      MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT |
          MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
      nullptr, &out_req, &activates, &count);
  if (FAILED(hr) || count == 0) {
    if (activates) CoTaskMemFree(activates);
    return false;
  }

  bool initialized = false;
  for (UINT32 idx = 0; idx < count && !initialized; ++idx) {
    Microsoft::WRL::ComPtr<IMFTransform> mft;
    if (FAILED(activates[idx]->ActivateObject(IID_PPV_ARGS(&mft)))) {
      continue;
    }

    wchar_t* fname = nullptr;
    UINT32 fname_len = 0;
    if (SUCCEEDED(activates[idx]->GetAllocatedString(
            MFT_FRIENDLY_NAME_Attribute, &fname, &fname_len)) &&
        fname) {
      encoder_name_ = WideToUtf8(fname);
      CoTaskMemFree(fname);
    }

    Microsoft::WRL::ComPtr<IMFAttributes> attrs;
    bool async = false;
    if (SUCCEEDED(mft->GetAttributes(&attrs)) && attrs) {
      async = MFGetAttributeUINT32(attrs.Get(), MF_TRANSFORM_ASYNC, 0) != 0;
      if (async) {
        if (FAILED(attrs->SetUINT32(MF_TRANSFORM_ASYNC_UNLOCK, TRUE))) {
          continue;
        }
      }
    }

    Microsoft::WRL::ComPtr<IMFMediaEventGenerator> event_gen;
    if (async && FAILED(mft.As(&event_gen))) {
      continue;
    }

    Microsoft::WRL::ComPtr<ICodecAPI> codec_api;
    mft.As(&codec_api);
    codec_api_ = codec_api;
    ConfigureCodecApi(bitrate_bps, fps);

    // 1. Set output type (H.264)
    Microsoft::WRL::ComPtr<IMFMediaType> out_type;
    if (FAILED(MFCreateMediaType(&out_type))) continue;
    out_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
    out_type->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_H264);
    out_type->SetUINT32(MF_MT_AVG_BITRATE, bitrate_bps);
    MFSetAttributeRatio(out_type.Get(), MF_MT_FRAME_RATE, fps, 1);
    MFSetAttributeSize(out_type.Get(), MF_MT_FRAME_SIZE, width, height);
    out_type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
    out_type->SetUINT32(MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base);

    if (FAILED(mft->SetOutputType(0, out_type.Get(), 0))) {
      // Retry without explicit profile if a driver rejects Base.
      out_type->DeleteItem(MF_MT_MPEG2_PROFILE);
      if (FAILED(mft->SetOutputType(0, out_type.Get(), 0))) {
        continue;
      }
    }

    // 2. Set input type (NV12)
    Microsoft::WRL::ComPtr<IMFMediaType> in_type;
    if (FAILED(MFCreateMediaType(&in_type))) continue;
    in_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
    in_type->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_NV12);
    MFSetAttributeRatio(in_type.Get(), MF_MT_FRAME_RATE, fps, 1);
    MFSetAttributeSize(in_type.Get(), MF_MT_FRAME_SIZE, width, height);
    in_type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
    in_type->SetUINT32(MF_MT_DEFAULT_STRIDE, width);

    if (FAILED(mft->SetInputType(0, in_type.Get(), 0))) {
      continue;
    }

    MFT_OUTPUT_STREAM_INFO out_info{};
    if (FAILED(mft->GetOutputStreamInfo(0, &out_info))) {
      continue;
    }
    mft_provides_output_samples_ =
        (out_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES) != 0;
    output_buffer_size_ = std::max<uint32_t>(out_info.cbSize, width * height);

    if (FAILED(mft->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)) ||
        FAILED(mft->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0))) {
      continue;
    }

    mft_ = mft;
    event_gen_ = event_gen;
    is_async_ = async;
    pending_need_input_ = 0;
    initialized = true;
    RTC_LOG(LS_INFO) << "MfH264Encoder: initialized " << encoder_name_
                     << " async=" << is_async_ << " " << width << "x" << height;
  }

  for (UINT32 i = 0; i < count; ++i) {
    if (activates[i]) activates[i]->Release();
  }
  CoTaskMemFree(activates);
  return initialized;
}

bool MfH264Encoder::DrainOutput(std::vector<uint8_t>& out_bytes, bool& is_keyframe) {
  MFT_OUTPUT_DATA_BUFFER out_buf{};
  out_buf.dwStreamID = 0;

  Microsoft::WRL::ComPtr<IMFSample> alloc_sample;
  if (!mft_provides_output_samples_) {
    if (FAILED(MFCreateSample(&alloc_sample))) return false;
    Microsoft::WRL::ComPtr<IMFMediaBuffer> buf;
    if (FAILED(MFCreateMemoryBuffer(output_buffer_size_, &buf))) return false;
    alloc_sample->AddBuffer(buf.Get());
    out_buf.pSample = alloc_sample.Get();
  }

  DWORD status = 0;
  HRESULT hr = mft_->ProcessOutput(0, 1, &out_buf, &status);
  if (out_buf.pEvents) {
    out_buf.pEvents->Release();
  }
  if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) {
    return false;
  }
  if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
    // Re-negotiate output type if MFT requests format change.
    Microsoft::WRL::ComPtr<IMFMediaType> new_out;
    if (SUCCEEDED(mft_->GetOutputAvailableType(0, 0, &new_out))) {
      mft_->SetOutputType(0, new_out.Get(), 0);
    }
    return false;
  }
  if (FAILED(hr) || !out_buf.pSample) {
    return false;
  }

  Microsoft::WRL::ComPtr<IMFSample> sample;
  if (mft_provides_output_samples_) {
    sample.Attach(out_buf.pSample);
  } else {
    sample = alloc_sample;
  }

  UINT32 clean_point = 0;
  if (SUCCEEDED(sample->GetUINT32(MFSampleExtension_CleanPoint, &clean_point))) {
    is_keyframe = clean_point != 0;
  }

  Microsoft::WRL::ComPtr<IMFMediaBuffer> contig;
  if (FAILED(sample->ConvertToContiguousBuffer(&contig)) || !contig) {
    return false;
  }

  BYTE* ptr = nullptr;
  DWORD len = 0;
  if (SUCCEEDED(contig->Lock(&ptr, nullptr, &len)) && ptr && len > 0) {
    out_bytes.assign(ptr, ptr + len);
    if (!is_keyframe) {
      is_keyframe = ContainsIdrNal(ptr, len);
    }
    contig->Unlock();
    return true;
  }
  return false;
}

void MfH264Encoder::EmitEncoded(const VideoFrame& input_frame,
                                const std::vector<uint8_t>& data,
                                bool is_keyframe) {
  if (!encoded_image_callback_ || data.empty()) return;

  uint32_t rtp_ts = input_frame.rtp_timestamp();
  std::optional<ColorSpace> color_space = input_frame.color_space();
  if (!pending_meta_.empty()) {
    rtp_ts = pending_meta_.front().rtp_timestamp;
    color_space = pending_meta_.front().color_space;
    pending_meta_.erase(pending_meta_.begin());
  }

  encoded_image_.SetEncodedData(EncodedImageBuffer::Create(data.data(), data.size()));
  h264_bitstream_parser_.ParseBitstream(encoded_image_);
  encoded_image_.qp_ = h264_bitstream_parser_.GetLastSliceQp().value_or(-1);
  encoded_image_._encodedWidth = width_;
  encoded_image_._encodedHeight = height_;
  encoded_image_.SetRtpTimestamp(rtp_ts);
  encoded_image_.SetColorSpace(color_space);
  encoded_image_._frameType =
      is_keyframe ? VideoFrameType::kVideoFrameKey : VideoFrameType::kVideoFrameDelta;

  CodecSpecificInfo codec_specific;
  codec_specific.codecType = kVideoCodecH264;
  codec_specific.codecSpecific.H264.packetization_mode = packetization_mode_;
  codec_specific.codecSpecific.H264.temporal_idx = kNoTemporalIdx;
  codec_specific.codecSpecific.H264.base_layer_sync = false;
  codec_specific.codecSpecific.H264.idr_frame = is_keyframe;
  encoded_image_callback_->OnEncodedImage(encoded_image_, &codec_specific);
}

int32_t MfH264Encoder::Encode(const VideoFrame& input_frame,
                              const std::vector<VideoFrameType>* frame_types) {
  if (!mft_ || !encoded_image_callback_) {
    return WEBRTC_VIDEO_CODEC_UNINITIALIZED;
  }
  if (!sending_) {
    return WEBRTC_VIDEO_CODEC_NO_OUTPUT;
  }
  if (frame_types && !frame_types->empty() &&
      (*frame_types)[0] == VideoFrameType::kEmptyFrame) {
    return WEBRTC_VIDEO_CODEC_NO_OUTPUT;
  }

  auto i420 = input_frame.video_frame_buffer()->ToI420();
  if (!i420) {
    return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
  }

  bool send_key_frame =
      key_frame_request_ ||
      (frame_types && !frame_types->empty() &&
       (*frame_types)[0] == VideoFrameType::kVideoFrameKey);
  if (send_key_frame) {
    key_frame_request_ = false;
    if (codec_api_) {
      SetCodecApiU32(codec_api_.Get(), CODECAPI_AVEncVideoForceKeyFrame, 1);
    }
  }

  // Reuse a pooled NV12 input IMFSample when the MFT is no longer holding a ref.
  const DWORD nv12_size = width_ * height_ * 3 / 2;
  InputSlot& slot = input_pool_[static_cast<size_t>(frame_index_) % kInputPoolSize];
  Microsoft::WRL::ComPtr<IMFSample> in_sample;
  Microsoft::WRL::ComPtr<IMFMediaBuffer> in_buf;

  bool can_reuse = false;
  if (slot.sample && slot.buffer && slot.capacity >= nv12_size) {
    slot.sample->AddRef();
    ULONG refs = slot.sample->Release();
    can_reuse = (refs == 1);
  }

  if (can_reuse) {
    in_sample = slot.sample;
    in_buf = slot.buffer;
  } else {
    if (FAILED(MFCreateMemoryBuffer(nv12_size, &in_buf)) ||
        FAILED(MFCreateSample(&in_sample))) {
      return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
    }
    in_sample->AddBuffer(in_buf.Get());
    if (!slot.sample || slot.capacity < nv12_size) {
      slot.sample = in_sample;
      slot.buffer = in_buf;
      slot.capacity = nv12_size;
    }
  }

  BYTE* dst = nullptr;
  if (FAILED(in_buf->Lock(&dst, nullptr, nullptr)) || !dst) {
    return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
  }
  libyuv::I420ToNV12(
      i420->DataY(), i420->StrideY(),
      i420->DataU(), i420->StrideU(),
      i420->DataV(), i420->StrideV(),
      dst, static_cast<int>(width_),
      dst + (width_ * height_), static_cast<int>(width_),
      static_cast<int>(width_), static_cast<int>(height_));
  in_buf->Unlock();
  in_buf->SetCurrentLength(nv12_size);

  const LONGLONG dur_100ns = 10'000'000LL / std::max<uint32_t>(1, max_fps_);
  in_sample->SetSampleTime(frame_index_++ * dur_100ns);
  in_sample->SetSampleDuration(dur_100ns);

  if (is_async_) {
    // Ensure MFT is ready for input.
    while (pending_need_input_ <= 0) {
      Microsoft::WRL::ComPtr<IMFMediaEvent> ev;
      if (FAILED(event_gen_->GetEvent(0, &ev))) {
        return WEBRTC_VIDEO_CODEC_ERROR;
      }
      MediaEventType met = MEUnknown;
      ev->GetType(&met);
      if (met == METransformNeedInput) {
        ++pending_need_input_;
      } else if (met == METransformHaveOutput) {
        std::vector<uint8_t> bytes;
        bool is_kf = false;
        if (DrainOutput(bytes, is_kf)) {
          EmitEncoded(input_frame, bytes, is_kf);
        }
      }
    }

    HRESULT hr = mft_->ProcessInput(0, in_sample.Get(), 0);
    if (FAILED(hr)) {
      RTC_LOG(LS_ERROR) << "MfH264Encoder: ProcessInput failed hr=" << hr;
      return WEBRTC_VIDEO_CODEC_ERROR;
    }
    --pending_need_input_;
    pending_meta_.push_back({input_frame.rtp_timestamp(), input_frame.color_space()});

    // Wait for either encoded output or priming NeedInput, then drain any extra queued events.
    for (int guard = 0; guard < 16; ++guard) {
      const DWORD flags = (guard == 0) ? 0 : MF_EVENT_FLAG_NO_WAIT;
      Microsoft::WRL::ComPtr<IMFMediaEvent> ev;
      if (FAILED(event_gen_->GetEvent(flags, &ev))) break;
      MediaEventType met = MEUnknown;
      ev->GetType(&met);
      if (met == METransformHaveOutput) {
        std::vector<uint8_t> bytes;
        bool is_kf = false;
        if (DrainOutput(bytes, is_kf)) {
          EmitEncoded(input_frame, bytes, is_kf);
        }
      } else if (met == METransformNeedInput) {
        ++pending_need_input_;
      }
    }
    return WEBRTC_VIDEO_CODEC_OK;
  }

  // Synchronous MFT path
  HRESULT hr = mft_->ProcessInput(0, in_sample.Get(), 0);
  if (FAILED(hr)) {
    RTC_LOG(LS_ERROR) << "MfH264Encoder: sync ProcessInput failed hr=" << hr;
    return WEBRTC_VIDEO_CODEC_ERROR;
  }
  pending_meta_.push_back({input_frame.rtp_timestamp(), input_frame.color_space()});
  std::vector<uint8_t> bytes;
  bool is_kf = false;
  if (DrainOutput(bytes, is_kf)) {
    EmitEncoded(input_frame, bytes, is_kf);
  }
  return WEBRTC_VIDEO_CODEC_OK;
}

void MfH264Encoder::SetRates(const RateControlParameters& parameters) {
  if (!mft_) return;
  if (parameters.bitrate.get_sum_bps() == 0) {
    sending_ = false;
    return;
  }
  sending_ = true;
  uint32_t new_bps = std::max<uint32_t>(100'000, parameters.bitrate.GetSpatialLayerSum(0));
  uint32_t new_fps = std::max<uint32_t>(1, static_cast<uint32_t>(parameters.framerate_fps));
  if (new_bps != target_bps_ || new_fps != max_fps_) {
    target_bps_ = new_bps;
    max_fps_ = new_fps;
    const int64_t diff = std::abs(static_cast<int64_t>(new_bps) -
                                  static_cast<int64_t>(last_applied_bps_));
    if (codec_api_ && (last_applied_bps_ == 0 || diff * 20 >= static_cast<int64_t>(last_applied_bps_))) {
      SetCodecApiU32(codec_api_.Get(), CODECAPI_AVEncCommonMeanBitRate, target_bps_);
      SetCodecApiU32(codec_api_.Get(), CODECAPI_AVEncCommonMaxBitRate, target_bps_);
      last_applied_bps_ = target_bps_;
    }
  }
}

VideoEncoder::EncoderInfo MfH264Encoder::GetEncoderInfo() const {
  EncoderInfo info;
  info.supports_native_handle = false;
  info.implementation_name = encoder_name_;
  info.scaling_settings = VideoEncoder::ScalingSettings::kOff;
  info.is_hardware_accelerated = true;
  info.supports_simulcast = false;
  info.preferred_pixel_formats = {VideoFrameBuffer::Type::kI420};
  return info;
}

}  // namespace webrtc
