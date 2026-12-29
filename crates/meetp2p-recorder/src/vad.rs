//! WebRTC's voice activity detector (common_audio/vad), already linked through webrtc.lib.

use std::ffi::c_int;
use std::ptr::NonNull;

use crate::{Error, FRAME_SAMPLES, Frame, SAMPLE_RATE};

#[repr(C)]
struct VadInst {
    _opaque: [u8; 0],
}

// Signatures from include/common_audio/vad/include/webrtc_vad.h (extern "C").
unsafe extern "C" {
    fn WebRtcVad_Create() -> *mut VadInst;
    fn WebRtcVad_Free(handle: *mut VadInst);
    fn WebRtcVad_Init(handle: *mut VadInst) -> c_int;
    fn WebRtcVad_set_mode(handle: *mut VadInst, mode: c_int) -> c_int;
    fn WebRtcVad_Process(
        handle: *mut VadInst,
        fs: c_int,
        audio_frame: *const i16,
        frame_length: usize,
    ) -> c_int;
}

pub struct Vad(NonNull<VadInst>);

// The detector is uniquely owned and holds no thread-affine state.
unsafe impl Send for Vad {}

impl Vad {
    /// `mode` 0–3: higher is more aggressive about calling a frame "not speech".
    pub fn new(mode: u8) -> Result<Self, Error> {
        let vad = Self(NonNull::new(unsafe { WebRtcVad_Create() }).ok_or(Error::Vad("WebRtcVad_Create", -1))?);
        let code = unsafe { WebRtcVad_Init(vad.0.as_ptr()) };
        if code != 0 {
            return Err(Error::Vad("WebRtcVad_Init", code));
        }
        let code = unsafe { WebRtcVad_set_mode(vad.0.as_ptr(), c_int::from(mode)) };
        if code != 0 {
            return Err(Error::Vad("WebRtcVad_set_mode", code));
        }
        Ok(vad)
    }

    pub fn is_voice(&mut self, frame: &Frame) -> Result<bool, Error> {
        match unsafe {
            WebRtcVad_Process(self.0.as_ptr(), SAMPLE_RATE as c_int, frame.as_ptr(), FRAME_SAMPLES)
        } {
            1 => Ok(true),
            0 => Ok(false),
            code => Err(Error::Vad("WebRtcVad_Process", code)),
        }
    }
}

impl Drop for Vad {
    fn drop(&mut self) {
        unsafe { WebRtcVad_Free(self.0.as_ptr()) };
    }
}
