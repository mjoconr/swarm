//! VideoToolbox on iPhone: H.264 and H.265 encode and decode
//! (`VTCompressionSession`, `VTDecompressionSession`). H.264 is
//! constrained baseline, so a Mac, a PC or a phone running OpenH264 can
//! decode it. The chip is used from `hardware::init`; anything it won't
//! do falls back to OpenH264, as on the other systems.
//!
//! The bytes moving between here and VideoToolbox are length-prefixed
//! NAL units. Annex-B, which is what a call sends, is built and split
//! here so it can be tested without a phone.

#[cfg(target_os = "ios")]
use anyhow::{anyhow, Result};
#[cfg(target_os = "ios")]
use std::ffi::{c_char, c_int, c_void, CStr};
#[cfg(target_os = "ios")]
use swarm_core::video::{Codec, HardDecoder, HardEncoder, Hardware, Picture, Shape};

#[cfg(target_os = "ios")]
use crate::common::{i420_from_nv12, nv12_from};
use crate::h264::nal_units;

/// Length-prefixed NALs (`length_size` bytes, big endian, each followed
/// by that many bytes) written as Annex-B. `params` is the same layout
/// with 4-byte lengths, and is put in front when `key`: a full frame has
/// to carry its parameter sets, which VideoToolbox keeps beside the
/// slice.
pub(crate) fn annex_b(
    params: &[u8],
    sample: &[u8],
    length_size: usize,
    key: bool,
) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if key {
        write_annex(&mut out, params, 4)?;
    }
    write_annex(&mut out, sample, length_size)?;
    Some(out)
}

fn write_annex(out: &mut Vec<u8>, data: &[u8], length_size: usize) -> Option<()> {
    if data.is_empty() {
        return Some(());
    }
    if !(1..=4).contains(&length_size) {
        return None;
    }
    let mut at = 0;
    while at < data.len() {
        if at + length_size > data.len() {
            return None;
        }
        let mut len = 0usize;
        for &byte in &data[at..at + length_size] {
            len = (len << 8) | byte as usize;
        }
        at += length_size;
        if len == 0 || at + len > data.len() {
            return None;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&data[at..at + len]);
        at += len;
    }
    Some(())
}

/// An Annex-B stream split into parameter sets and the slices, each as
/// 4-byte length-prefixed NALs. Parameter sets are SPS and PPS, and for
/// H.265 the VPS too.
pub(crate) fn split_annex(stream: &[u8], hevc: bool) -> Option<(Vec<u8>, Vec<u8>)> {
    if stream.is_empty() {
        return Some((Vec::new(), Vec::new()));
    }
    let units = nal_units(stream);
    if units.is_empty() {
        return None;
    }
    let mut params = Vec::new();
    let mut sample = Vec::new();
    for nal in units {
        if nal.is_empty() {
            continue;
        }
        let parameter = if hevc {
            let kind = (nal[0] >> 1) & 0x3f;
            (32..=34).contains(&kind)
        } else {
            matches!(nal[0] & 0x1f, 7 | 8)
        };
        let into = if parameter { &mut params } else { &mut sample };
        let len = u32::try_from(nal.len()).ok()?;
        into.extend_from_slice(&len.to_be_bytes());
        into.extend_from_slice(nal);
    }
    Some((params, sample))
}

#[cfg(target_os = "ios")]
#[repr(C)]
struct VtFrame {
    sample: *mut u8,
    sample_len: usize,
    params: *mut u8,
    params_len: usize,
    length_size: u32,
    key: c_int,
}

#[cfg(target_os = "ios")]
#[repr(C)]
struct VtPicture {
    nv12: *mut u8,
    len: usize,
    width: i32,
    height: i32,
}

#[cfg(target_os = "ios")]
extern "C" {
    fn swarm_vt_encoder_open(
        width: i32,
        height: i32,
        fps: i32,
        bitrate: i32,
        hevc: c_int,
        error: *mut *mut c_char,
    ) -> *mut c_void;
    fn swarm_vt_encoder_encode(
        handle: *mut c_void,
        nv12: *const u8,
        length: usize,
        key: c_int,
        frame: *mut VtFrame,
        error: *mut *mut c_char,
    ) -> c_int;
    fn swarm_vt_encoder_set_bitrate(handle: *mut c_void, bitrate: i32);
    fn swarm_vt_encoder_close(handle: *mut c_void);
    fn swarm_vt_frame_free(frame: *mut VtFrame);
    fn swarm_vt_decoder_open(hevc: c_int, error: *mut *mut c_char) -> *mut c_void;
    fn swarm_vt_decoder_decode(
        handle: *mut c_void,
        params: *const u8,
        params_len: usize,
        sample: *const u8,
        sample_len: usize,
        picture: *mut VtPicture,
        error: *mut *mut c_char,
    ) -> c_int;
    fn swarm_vt_decoder_close(handle: *mut c_void);
    fn swarm_vt_picture_free(picture: *mut VtPicture);
    fn swarm_vt_h265(encode: *mut c_int, decode: *mut c_int);
    fn free(ptr: *mut c_void);
}

#[cfg(target_os = "ios")]
fn take_error(error: *mut c_char) -> String {
    if error.is_null() {
        return "Video didn't start.".to_string();
    }
    let message = unsafe { CStr::from_ptr(error) }
        .to_string_lossy()
        .into_owned();
    unsafe { free(error.cast()) };
    message
}

#[cfg(target_os = "ios")]
fn bytes<'a>(pointer: *const u8, len: usize) -> &'a [u8] {
    if pointer.is_null() || len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(pointer, len) }
    }
}

/// The phone's VideoToolbox.
#[cfg(target_os = "ios")]
pub struct VideoToolbox;

#[cfg(target_os = "ios")]
impl Hardware for VideoToolbox {
    fn encoder(&self, shape: Shape, bitrate: u32, codec: Codec) -> Result<Box<dyn HardEncoder>> {
        Ok(Box::new(Encoder::open(shape, bitrate, codec)?))
    }

    fn decoder(&self, codec: Codec) -> Result<Box<dyn HardDecoder>> {
        Ok(Box::new(Decoder::open(codec)?))
    }

    fn h265(&self) -> (bool, bool) {
        h265_support()
    }

    fn name(&self) -> String {
        "VideoToolbox".to_string()
    }
}

#[cfg(target_os = "ios")]
fn h265_support() -> (bool, bool) {
    static ONCE: std::sync::OnceLock<(bool, bool)> = std::sync::OnceLock::new();
    *ONCE.get_or_init(|| {
        let mut encode = 0;
        let mut decode = 0;
        unsafe { swarm_vt_h265(&mut encode, &mut decode) };
        (encode != 0, decode != 0)
    })
}

#[cfg(target_os = "ios")]
struct Encoder {
    raw: *mut c_void,
    codec: Codec,
}

#[cfg(target_os = "ios")]
unsafe impl Send for Encoder {}

#[cfg(target_os = "ios")]
impl Encoder {
    fn open(shape: Shape, bitrate: u32, codec: Codec) -> Result<Encoder> {
        let mut error = std::ptr::null_mut();
        let raw = unsafe {
            swarm_vt_encoder_open(
                shape.width as i32,
                shape.height as i32,
                shape.fps.max(1) as i32,
                bitrate as i32,
                (codec == Codec::H265) as c_int,
                &mut error,
            )
        };
        if raw.is_null() {
            return Err(anyhow!(take_error(error)));
        }
        Ok(Encoder { raw, codec })
    }
}

#[cfg(target_os = "ios")]
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { swarm_vt_encoder_close(self.raw) };
    }
}

#[cfg(target_os = "ios")]
impl HardEncoder for Encoder {
    fn encode(&mut self, picture: &Picture, key: bool) -> Result<Vec<u8>> {
        let nv12 = nv12_from(picture);
        let mut frame = VtFrame {
            sample: std::ptr::null_mut(),
            sample_len: 0,
            params: std::ptr::null_mut(),
            params_len: 0,
            length_size: 4,
            key: 0,
        };
        let mut error = std::ptr::null_mut();
        let status = unsafe {
            swarm_vt_encoder_encode(
                self.raw,
                nv12.as_ptr(),
                nv12.len(),
                key as c_int,
                &mut frame,
                &mut error,
            )
        };
        let result = if status < 0 {
            Err(anyhow!(take_error(error)))
        } else if status == 0 {
            let sample = bytes(frame.sample, frame.sample_len);
            let params = bytes(frame.params, frame.params_len);
            annex_b(params, sample, frame.length_size as usize, frame.key != 0)
                .ok_or_else(|| anyhow!("the encoder's frame was cut short"))
        } else {
            Ok(Vec::new())
        };
        unsafe { swarm_vt_frame_free(&mut frame) };
        result
    }

    fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        unsafe { swarm_vt_encoder_set_bitrate(self.raw, bitrate as i32) };
        Ok(())
    }

    fn name(&self) -> String {
        format!("VideoToolbox {}", self.codec.name())
    }
}

#[cfg(target_os = "ios")]
struct Decoder {
    raw: *mut c_void,
    hevc: bool,
    codec: Codec,
}

#[cfg(target_os = "ios")]
unsafe impl Send for Decoder {}

#[cfg(target_os = "ios")]
impl Decoder {
    fn open(codec: Codec) -> Result<Decoder> {
        let mut error = std::ptr::null_mut();
        let raw = unsafe { swarm_vt_decoder_open((codec == Codec::H265) as c_int, &mut error) };
        if raw.is_null() {
            return Err(anyhow!(take_error(error)));
        }
        Ok(Decoder {
            raw,
            hevc: codec == Codec::H265,
            codec,
        })
    }
}

#[cfg(target_os = "ios")]
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { swarm_vt_decoder_close(self.raw) };
    }
}

#[cfg(target_os = "ios")]
impl HardDecoder for Decoder {
    fn decode(&mut self, frame: &[u8]) -> Result<Option<Picture>> {
        let (params, sample) = split_annex(frame, self.hevc)
            .ok_or_else(|| anyhow!("the frame isn't a video stream"))?;
        if sample.is_empty() {
            return Ok(None);
        }
        let mut picture = VtPicture {
            nv12: std::ptr::null_mut(),
            len: 0,
            width: 0,
            height: 0,
        };
        let mut error = std::ptr::null_mut();
        let status = unsafe {
            swarm_vt_decoder_decode(
                self.raw,
                params.as_ptr(),
                params.len(),
                sample.as_ptr(),
                sample.len(),
                &mut picture,
                &mut error,
            )
        };
        let result = if status < 0 {
            Err(anyhow!(take_error(error)))
        } else if status == 0 {
            let nv12 = bytes(picture.nv12, picture.len);
            let width = picture.width as usize;
            let height = picture.height as usize;
            i420_from_nv12(nv12, width, height, width, width.saturating_mul(height))
                .ok_or_else(|| anyhow!("the decoded picture was the wrong size"))
                .map(Some)
        } else {
            Ok(None)
        };
        unsafe { swarm_vt_picture_free(&mut picture) };
        result
    }

    fn name(&self) -> String {
        format!("VideoToolbox {}", self.codec.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_frame_carries_its_parameter_sets() {
        let params = [0, 0, 0, 2, 0x67, 0x42, 0, 0, 0, 2, 0x68, 0xce];
        let sample = [0, 0, 0, 3, 0x65, 0x88, 0x84];
        let annex = annex_b(&params, &sample, 4, true).unwrap();
        assert_eq!(
            annex,
            vec![0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68, 0xce, 0, 0, 0, 1, 0x65, 0x88, 0x84]
        );
        let (back_params, back_sample) = split_annex(&annex, false).unwrap();
        assert_eq!(back_params, params);
        assert_eq!(back_sample, sample);
    }

    #[test]
    fn a_later_frame_does_not_repeat_them() {
        let params = [0, 0, 0, 1, 0x67];
        let sample = [0, 0, 0, 2, 0x41, 0x9a];
        let annex = annex_b(&params, &sample, 4, false).unwrap();
        assert_eq!(annex, vec![0, 0, 0, 1, 0x41, 0x9a]);
        let (back_params, back_sample) = split_annex(&annex, false).unwrap();
        assert!(back_params.is_empty());
        assert_eq!(back_sample, sample);
    }

    #[test]
    fn hevc_parameter_sets_are_the_vps_sps_and_pps() {
        let stream = [
            0, 0, 0, 1, 0x40, 0x01, 0, 0, 0, 1, 0x42, 0x01, 0, 0, 0, 1, 0x44, 0x01, 0, 0, 0, 1,
            0x26, 0x01,
        ];
        let (params, sample) = split_annex(&stream, true).unwrap();
        assert_eq!(
            params,
            vec![0, 0, 0, 2, 0x40, 0x01, 0, 0, 0, 2, 0x42, 0x01, 0, 0, 0, 2, 0x44, 0x01]
        );
        assert_eq!(sample, vec![0, 0, 0, 2, 0x26, 0x01]);
    }

    #[test]
    fn a_short_length_is_refused() {
        assert!(annex_b(&[], &[0, 0, 1, 0xff], 4, false).is_none());
        assert!(annex_b(&[0, 1], &[], 4, true).is_none());
        assert!(split_annex(&[1, 2, 3, 4], false).is_none());
        assert_eq!(annex_b(&[], &[], 4, true), Some(Vec::new()));
    }

    #[test]
    fn two_byte_lengths_are_read() {
        let sample = [0, 2, 0x65, 0x11];
        assert_eq!(
            annex_b(&[], &sample, 2, false).unwrap(),
            vec![0, 0, 0, 1, 0x65, 0x11]
        );
    }
}
