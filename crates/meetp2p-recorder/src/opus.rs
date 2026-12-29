//! Opus encoding through the libopus already linked into LiveKit's prebuilt webrtc.lib, written
//! as an Ogg Opus file (RFC 7845). A second libopus would clash with those symbols.

use std::ffi::{CStr, c_char, c_int};
use std::io::Write;
use std::ptr::NonNull;

use ogg::writing::{PacketWriteEndInfo, PacketWriter};

use crate::{Error, FRAME_SAMPLES, Frame, SAMPLE_RATE};

const GRANULE_SCALE: u64 = 48_000 / SAMPLE_RATE as u64;
const GRANULES_PER_FRAME: u64 = FRAME_SAMPLES as u64 * GRANULE_SCALE;
const OPUS_APPLICATION_VOIP: c_int = 2048;
const OPUS_SET_BITRATE: c_int = 4002;
const OPUS_SET_VBR: c_int = 4006;
const OPUS_SET_COMPLEXITY: c_int = 4010;
const OPUS_SET_DTX: c_int = 4016;
const OPUS_SET_SIGNAL: c_int = 4024;
const OPUS_SIGNAL_VOICE: c_int = 3001;
const OPUS_GET_LOOKAHEAD: c_int = 4027;

/// A page closes after this many frames even when it is nearly empty (5 s of DTX).
const PAGE_MAX_FRAMES: u32 = 250;
/// A page with real audio closes after 1 s, so a crash loses at most about a second of speech.
const PAGE_MIN_FRAMES: u32 = 50;
const PAGE_FLUSH_BYTES: usize = 1000;
/// DTX frames go out six to a packet: the 120 ms most an Opus packet may hold (RFC 6716 §3.2.5).
/// Each packet also costs a byte of Ogg lacing, so silence takes 3 bytes per 120 ms, not 12.
const DTX_FRAMES_PER_PACKET: u32 = 6;

#[repr(C)]
struct OpusEncoder {
    _opaque: [u8; 0],
}

unsafe extern "C" {
    fn opus_encoder_create(
        fs: i32,
        channels: c_int,
        application: c_int,
        error: *mut c_int,
    ) -> *mut OpusEncoder;
    fn opus_encode(
        encoder: *mut OpusEncoder,
        pcm: *const i16,
        frame_size: c_int,
        data: *mut u8,
        max_data_bytes: i32,
    ) -> i32;
    fn opus_encoder_ctl(encoder: *mut OpusEncoder, request: c_int, ...) -> c_int;
    fn opus_encoder_destroy(encoder: *mut OpusEncoder);
    fn opus_get_version_string() -> *const c_char;
}

pub fn opus_version() -> &'static CStr {
    // libopus returns a pointer to a static, NUL-terminated version string.
    unsafe { CStr::from_ptr(opus_get_version_string()) }
}

#[derive(Clone, Copy, Debug)]
pub struct OpusConfig {
    pub bitrate: i32,
    pub complexity: i32,
    pub dtx: bool,
}

impl Default for OpusConfig {
    fn default() -> Self {
        // 16 kbps wideband SILK is clear for speech; complexity 5 roughly halves encoder CPU
        // against 10 with little audible difference for voice.
        Self { bitrate: 16_000, complexity: 5, dtx: true }
    }
}

struct Encoder(NonNull<OpusEncoder>);

// The encoder is uniquely owned. libopus permits moving an instance between threads.
unsafe impl Send for Encoder {}

impl Encoder {
    fn new(config: OpusConfig) -> Result<(Self, u16), Error> {
        let mut code = 0;
        let ptr =
            unsafe { opus_encoder_create(SAMPLE_RATE as i32, 1, OPUS_APPLICATION_VOIP, &mut code) };
        let encoder = Self(NonNull::new(ptr).ok_or(Error::Opus("opus_encoder_create", code))?);
        for (request, value) in [
            (OPUS_SET_BITRATE, config.bitrate),
            (OPUS_SET_VBR, 1),
            (OPUS_SET_COMPLEXITY, config.complexity),
            (OPUS_SET_DTX, c_int::from(config.dtx)),
            (OPUS_SET_SIGNAL, OPUS_SIGNAL_VOICE),
        ] {
            let code = unsafe { opus_encoder_ctl(encoder.0.as_ptr(), request, value) };
            if code != 0 {
                return Err(Error::Opus("opus_encoder_ctl setter", code));
            }
        }
        let mut lookahead: c_int = 0;
        let code = unsafe {
            opus_encoder_ctl(encoder.0.as_ptr(), OPUS_GET_LOOKAHEAD, &mut lookahead as *mut c_int)
        };
        if code != 0 {
            return Err(Error::Opus("OPUS_GET_LOOKAHEAD", code));
        }
        if lookahead <= 0 || lookahead as usize >= FRAME_SAMPLES {
            return Err(Error::Lookahead(lookahead));
        }
        Ok((encoder, lookahead as u16 * GRANULE_SCALE as u16))
    }

    fn encode(&mut self, samples: &Frame) -> Result<Vec<u8>, Error> {
        let mut packet = [0; 1276];
        let size = unsafe {
            opus_encode(
                self.0.as_ptr(),
                samples.as_ptr(),
                FRAME_SAMPLES as c_int,
                packet.as_mut_ptr(),
                packet.len() as i32,
            )
        };
        if size <= 0 {
            return Err(Error::Opus("opus_encode", size));
        }
        Ok(packet[..size as usize].to_vec())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { opus_encoder_destroy(self.0.as_ptr()) };
    }
}

/// Mono 16 kHz Opus in an Ogg container: one 20 ms packet per frame of sound, and up to six
/// frames of DTX silence per packet.
pub struct OggOpus<W: Write> {
    encoder: Encoder,
    ogg: PacketWriter<'static, W>,
    pre_skip: u16,
    frames: u64,
    page_frames: u32,
    page_bytes: usize,
    /// The last packet, when libopus sent it as a one-byte DTX packet (a TOC with no frame data).
    dtx_toc: Option<u8>,
    /// DTX frames not written yet: they leave together as one packet.
    dtx_pending: u32,
    encoded: u64,
}

impl<W: Write> OggOpus<W> {
    // Each writer creates a separate physical Ogg file with a single logical stream.
    const SERIAL: u32 = 1;

    pub fn new(writer: W, config: OpusConfig) -> Result<Self, Error> {
        let (encoder, pre_skip) = Encoder::new(config)?;
        let mut ogg = PacketWriter::new(writer);
        let mut head = b"OpusHead\x01\x01".to_vec(); // Version 1, mono.
        head.extend(pre_skip.to_le_bytes());
        head.extend((SAMPLE_RATE as u32).to_le_bytes());
        head.extend([0, 0, 0]); // Zero output gain, channel mapping family 0.
        ogg.write_packet(head, Self::SERIAL, PacketWriteEndInfo::EndPage, 0)?;

        let vendor = opus_version().to_bytes();
        let mut tags = b"OpusTags".to_vec();
        tags.extend((vendor.len() as u32).to_le_bytes());
        tags.extend(vendor);
        tags.extend(0u32.to_le_bytes()); // No user comments.
        ogg.write_packet(tags, Self::SERIAL, PacketWriteEndInfo::EndPage, 0)?;
        Ok(Self {
            encoder,
            ogg,
            pre_skip,
            frames: 0,
            page_frames: 0,
            page_bytes: 0,
            dtx_toc: None,
            dtx_pending: 0,
            encoded: 0,
        })
    }

    /// Encodes one frame and returns the Opus payload bytes written by this call. A DTX frame
    /// waits to share a packet with the next ones, so it may write nothing now and more later.
    ///
    /// Digital silence while libopus is already in DTX would encode to the same one-byte packet,
    /// so the encoder (about 75 µs a frame, silence or not) is skipped: encoding cost follows
    /// how many people are speaking, not how many are recorded.
    pub fn write_frame(&mut self, samples: &Frame) -> Result<usize, Error> {
        if self.dtx_toc.is_some() && samples.iter().all(|&s| s == 0) {
            return self.queue_dtx(1);
        }
        let packet = self.encoder.encode(samples)?;
        self.encoded += 1;
        if let [toc] = packet[..] {
            // libopus's own DTX packet: a TOC with no frame data.
            let mut bytes = 0;
            if self.dtx_toc != Some(toc) {
                bytes += self.flush_dtx()?;
                self.dtx_toc = Some(toc);
            }
            return Ok(bytes + self.queue_dtx(1)?);
        }
        let bytes = self.flush_dtx()?;
        self.dtx_toc = None;
        Ok(bytes + self.write_packet(packet, 1)?)
    }

    /// Once the encoder is sending DTX packets for digital silence, adds `frames` more of them
    /// without running the encoder (about 75 µs a frame even on silence) and returns the payload
    /// bytes written. Returns `None`, and writes nothing, while the encoder is not in DTX.
    pub fn write_dtx_frames(&mut self, frames: u64) -> Result<Option<usize>, Error> {
        if self.dtx_toc.is_none() {
            return Ok(None);
        }
        self.queue_dtx(frames).map(Some)
    }

    /// Frames that ran the encoder (the rest were silence written as DTX packets).
    pub fn encoded_frames(&self) -> u64 {
        self.encoded
    }

    fn queue_dtx(&mut self, frames: u64) -> Result<usize, Error> {
        let mut bytes = 0;
        let mut left = frames;
        while left > 0 {
            let take = left.min(u64::from(DTX_FRAMES_PER_PACKET - self.dtx_pending));
            self.dtx_pending += take as u32;
            left -= take;
            if self.dtx_pending == DTX_FRAMES_PER_PACKET {
                bytes += self.flush_dtx()?;
            }
        }
        Ok(bytes)
    }

    /// Writes the waiting DTX frames as one packet and returns its payload bytes: libopus's own
    /// one-byte packet for a single frame, or a code 3 packet of n zero-length frames (TOC, then
    /// a CBR frame count) for more. Decoders treat a zero-length frame as DTX, exactly as they
    /// treat the one-byte packet.
    pub fn flush_dtx(&mut self) -> Result<usize, Error> {
        let frames = std::mem::take(&mut self.dtx_pending);
        let Some(toc) = self.dtx_toc.filter(|_| frames > 0) else { return Ok(0) };
        let packet = if frames == 1 { vec![toc] } else { vec![toc | 0b11, frames as u8] };
        self.write_packet(packet, frames)
    }

    fn write_packet(&mut self, packet: Vec<u8>, frames: u32) -> Result<usize, Error> {
        let bytes = packet.len();
        self.page_frames += frames;
        self.page_bytes += bytes;
        let end = if self.page_frames >= PAGE_MAX_FRAMES
            || (self.page_frames >= PAGE_MIN_FRAMES && self.page_bytes >= PAGE_FLUSH_BYTES)
        {
            self.page_frames = 0;
            self.page_bytes = 0;
            PacketWriteEndInfo::EndPage
        } else {
            PacketWriteEndInfo::NormalPacket
        };
        let frame = self.frames + u64::from(frames);
        // Silence is written as DTX packets rather than left out, so the file stays on one
        // continuous timeline and every participant's file lines up from the start.
        self.ogg.write_packet(packet, Self::SERIAL, end, frame * GRANULES_PER_FRAME)?;
        self.frames = frame;
        Ok(bytes)
    }

    pub fn finish(mut self) -> Result<W, Error> {
        self.flush_dtx()?;
        // Drain the encoder delay and trim the rest of the padding on the EOS page.
        let tail = self.encoder.encode(&[0; FRAME_SAMPLES])?;
        let end = self.frames * GRANULES_PER_FRAME + u64::from(self.pre_skip);
        self.ogg.write_packet(tail, Self::SERIAL, PacketWriteEndInfo::EndStream, end)?;
        let mut inner = self.ogg.into_inner();
        inner.flush()?;
        Ok(inner)
    }
}
