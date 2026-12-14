//! VideoToolbox on iOS, not built yet.
//!
//! TODO(ios): encode and decode with VideoToolbox
//! (`VTCompressionSession`, `VTDecompressionSession`), the way
//! `video_android` uses MediaCodec for encode. Decode belongs here too:
//! Android's backend encodes only, and the other side of a call still
//! has to decode. Until this exists, `hardware::init` leaves video on
//! OpenH264.

/// Why no graphics chip is registered on iOS in this build. `hardware::check`
/// prints it.
pub const WHY: &str = "TODO(ios): VideoToolbox encode and decode are not wired up";
