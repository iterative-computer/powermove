//! VideoToolbox where there is none (Linux): nothing opens, and
//! [`crate::decode::backends`] never names it.

use crate::decode::DecodePurpose;
use crate::error::{MediaError, Result};
use crate::ff::{CodecInfo, Packet};
use crate::frame::DecodedFrame;
use crate::index::FrameIndex;
use pm_time::Rational;

pub fn decodes_in_hardware(_: &[u8; 4]) -> bool {
    false
}

pub struct VtConfig {
    pub codec_type: String,
    pub pixel_format: String,
    pub codec_fcc: u32,
    pub prores: bool,
    pub hardware_supported: bool,
}

impl VtConfig {
    pub fn new(_: &CodecInfo, _: &FrameIndex, _: &[u8], _: DecodePurpose) -> Result<VtConfig> {
        Err(MediaError::unsupported("VideoToolbox needs a Mac"))
    }
}

pub struct VtDecoder {
    pub failures: Vec<(i64, i32)>,
    never: std::convert::Infallible,
}

impl VtDecoder {
    pub fn new(_: &VtConfig, _: Rational, _: bool) -> Result<Self> {
        Err(MediaError::unsupported("VideoToolbox needs a Mac"))
    }
    pub fn hardware(&self) -> bool {
        match self.never {}
    }
    pub fn send(&mut self, _: &Packet, _: &mut Vec<DecodedFrame>) -> Result<()> {
        match self.never {}
    }
    pub fn sync(&mut self, _: &mut Vec<DecodedFrame>) -> Result<()> {
        match self.never {}
    }
    pub fn start_sequence(&mut self) -> Result<()> {
        match self.never {}
    }
    pub fn invalidate(&mut self) {
        match self.never {}
    }
}
