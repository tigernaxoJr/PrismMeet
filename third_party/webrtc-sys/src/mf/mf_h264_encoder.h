#ifndef MF_H264_ENCODER_H_
#define MF_H264_ENCODER_H_

#include <mfapi.h>
#include <mfidl.h>
#include <mftransform.h>
#include <strmif.h>
#include <codecapi.h>
#include <wrl/client.h>

#include <cstdint>
#include <memory>
#include <string>
#include <vector>

#include "api/video/encoded_image.h"
#include "api/video_codecs/sdp_video_format.h"
#include "api/video_codecs/video_encoder.h"
#include "common_video/h264/h264_bitstream_parser.h"
#include "modules/video_coding/codecs/h264/include/h264.h"

namespace webrtc {

class MfH264Encoder : public VideoEncoder {
 public:
  MfH264Encoder(const SdpVideoFormat& format);
  ~MfH264Encoder() override;

  int32_t InitEncode(const VideoCodec* codec_settings,
                     const Settings& settings) override;
  int32_t RegisterEncodeCompleteCallback(
      EncodedImageCallback* callback) override;
  int32_t Release() override;
  int32_t Encode(const VideoFrame& frame,
                 const std::vector<VideoFrameType>* frame_types) override;
  void SetRates(const RateControlParameters& parameters) override;
  EncoderInfo GetEncoderInfo() const override;

 private:
  bool InitMft(uint32_t width, uint32_t height, uint32_t fps, uint32_t bitrate_bps);
  void ReleaseMft();
  bool ConfigureCodecApi(uint32_t bitrate_bps, uint32_t fps);
  bool DrainOutput(std::vector<uint8_t>& out_bytes, bool& is_keyframe);
  void EmitEncoded(const VideoFrame& input_frame,
                   const std::vector<uint8_t>& data,
                   bool is_keyframe);

  SdpVideoFormat format_;
  H264PacketizationMode packetization_mode_;
  EncodedImageCallback* encoded_image_callback_ = nullptr;
  EncodedImage encoded_image_;
  H264BitstreamParser h264_bitstream_parser_;

  uint32_t width_ = 0;
  uint32_t height_ = 0;
  uint32_t max_fps_ = 30;
  uint32_t target_bps_ = 2'000'000;
  uint32_t last_applied_bps_ = 0;
  bool sending_ = true;
  bool key_frame_request_ = false;
  bool com_initialized_ = false;
  bool mf_started_ = false;

  Microsoft::WRL::ComPtr<IMFTransform> mft_;
  Microsoft::WRL::ComPtr<IMFMediaEventGenerator> event_gen_;
  Microsoft::WRL::ComPtr<ICodecAPI> codec_api_;
  bool is_async_ = false;
  bool mft_provides_output_samples_ = false;
  uint32_t output_buffer_size_ = 0;
  int pending_need_input_ = 0;
  int64_t frame_index_ = 0;
  std::string encoder_name_ = "MediaFoundation H264";

  // Queued input metadata so async MFT outputs keep matching frame timestamps.
  struct PendingFrameMeta {
    uint32_t rtp_timestamp;
    std::optional<ColorSpace> color_space;
  };
  std::vector<PendingFrameMeta> pending_meta_;

  struct InputSlot {
    Microsoft::WRL::ComPtr<IMFSample> sample;
    Microsoft::WRL::ComPtr<IMFMediaBuffer> buffer;
    uint32_t capacity = 0;
  };
  static constexpr size_t kInputPoolSize = 3;
  InputSlot input_pool_[kInputPoolSize];
};

}  // namespace webrtc

#endif  // MF_H264_ENCODER_H_
