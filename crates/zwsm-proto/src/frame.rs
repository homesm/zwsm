//! The Serial API frame layer: SOF data frames, ACK, NAK and CAN.
//!
//! A data frame is `SOF LEN TYPE FUNC PAYLOAD.. CHK`. `LEN` counts every byte after itself,
//! the checksum included; `CHK` is 0xFF XOR every byte from `LEN` to the end of the payload.

pub const SOF: u8 = 0x01;
pub const ACK: u8 = 0x06;
pub const NAK: u8 = 0x15;
pub const CAN: u8 = 0x18;

/// The largest payload a data frame can carry: `LEN` is one byte and counts TYPE, FUNC and CHK.
pub const MAX_PAYLOAD: usize = 255 - 3;

/// A frame's type byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameType {
    Request,
    Response,
}

impl FrameType {
    pub fn byte(self) -> u8 {
        match self {
            FrameType::Request => 0x00,
            FrameType::Response => 0x01,
        }
    }
}

/// A complete data frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataFrame {
    pub frame_type: FrameType,
    pub function: u8,
    pub payload: Vec<u8>,
}

impl DataFrame {
    pub fn request(function: u8, payload: Vec<u8>) -> Self {
        DataFrame {
            frame_type: FrameType::Request,
            function,
            payload,
        }
    }

    /// The frame's bytes on the wire.
    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        if self.payload.len() > MAX_PAYLOAD {
            return Err(FrameError::PayloadTooLong(self.payload.len()));
        }
        let mut out = Vec::with_capacity(self.payload.len() + 5);
        out.push(SOF);
        out.push((self.payload.len() + 3) as u8);
        out.push(self.frame_type.byte());
        out.push(self.function);
        out.extend_from_slice(&self.payload);
        out.push(checksum(&out[1..]));
        Ok(out)
    }
}

/// 0xFF XOR every byte given (LEN through the last payload byte).
pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0xFF, |acc, b| acc ^ b)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    PayloadTooLong(usize),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::PayloadTooLong(n) => write!(f, "payload of {n} bytes exceeds {MAX_PAYLOAD}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// What the decoder found in the received bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    Ack,
    Nak,
    Can,
    Data(DataFrame),
    /// A complete frame whose checksum is wrong: the receiver answers NAK.
    BadChecksum,
    /// Bytes that start no frame; dropped.
    Garbage(usize),
}

/// Incremental decoder. Bytes go in with [`Decoder::push`], frames come out of
/// [`Decoder::next`]. The caller enforces the inter-byte timeout with [`Decoder::in_frame`] and
/// [`Decoder::reset`]: a frame left incomplete for longer than the byte timeout is dropped.
#[derive(Debug, Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

/// The decoder never holds more than one maximal frame plus one read's worth of bytes.
const DECODER_LIMIT: usize = 4096;

impl Decoder {
    pub fn new() -> Self {
        Decoder {
            buf: Vec::with_capacity(64),
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if self.buf.len() + bytes.len() > DECODER_LIMIT {
            // A stream this long without frames is noise: keep the newest bytes only.
            self.buf.clear();
        }
        self.buf.extend_from_slice(bytes);
    }

    /// True while the buffer holds the start of a data frame that is not complete.
    pub fn in_frame(&self) -> bool {
        !self.buf.is_empty()
    }

    /// Drops an incomplete frame (after the byte timeout).
    pub fn reset(&mut self) -> usize {
        let n = self.buf.len();
        self.buf.clear();
        n
    }

    pub fn next_received(&mut self) -> Option<Received> {
        let first = *self.buf.first()?;
        match first {
            ACK => {
                self.buf.remove(0);
                Some(Received::Ack)
            }
            NAK => {
                self.buf.remove(0);
                Some(Received::Nak)
            }
            CAN => {
                self.buf.remove(0);
                Some(Received::Can)
            }
            SOF => {
                if self.buf.len() < 2 {
                    return None;
                }
                let len = self.buf[1] as usize;
                if len < 3 {
                    // LEN must cover TYPE, FUNC and CHK: this SOF starts no frame.
                    self.buf.remove(0);
                    return Some(Received::Garbage(1));
                }
                let total = len + 2;
                if self.buf.len() < total {
                    return None;
                }
                let frame: Vec<u8> = self.buf.drain(..total).collect();
                let expected = checksum(&frame[1..total - 1]);
                if expected != frame[total - 1] {
                    return Some(Received::BadChecksum);
                }
                let frame_type = match frame[2] {
                    0x00 => FrameType::Request,
                    0x01 => FrameType::Response,
                    _ => return Some(Received::Garbage(total)),
                };
                Some(Received::Data(DataFrame {
                    frame_type,
                    function: frame[3],
                    payload: frame[4..total - 1].to_vec(),
                }))
            }
            _ => {
                let skip = self
                    .buf
                    .iter()
                    .position(|b| matches!(*b, SOF | ACK | NAK | CAN))
                    .unwrap_or(self.buf.len());
                self.buf.drain(..skip);
                Some(Received::Garbage(skip))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_version_request_encodes_as_on_the_wire() {
        // Captured from a ZWA-2: 01 03 00 15 E9.
        let f = DataFrame::request(0x15, vec![]);
        assert_eq!(f.encode().unwrap(), vec![0x01, 0x03, 0x00, 0x15, 0xE9]);
    }

    #[test]
    fn decodes_ack_then_version_response_with_garbage_between() {
        let mut d = Decoder::new();
        // ACK, two noise bytes, then the ZWA-2's GetControllerVersion response.
        let mut bytes = vec![0x06, 0x99, 0x42];
        bytes.extend_from_slice(&[0x01, 0x10, 0x01, 0x15]);
        bytes.extend_from_slice(b"Z-Wave 7.23\0");
        bytes.extend_from_slice(&[0x07, 0x96]);
        d.push(&bytes);
        assert_eq!(d.next_received(), Some(Received::Ack));
        assert_eq!(d.next_received(), Some(Received::Garbage(2)));
        match d.next_received() {
            Some(Received::Data(f)) => {
                assert_eq!(f.frame_type, FrameType::Response);
                assert_eq!(f.function, 0x15);
                assert_eq!(&f.payload[..11], b"Z-Wave 7.23");
                assert_eq!(f.payload[12], 0x07);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(d.next_received(), None);
        assert!(!d.in_frame());
    }

    #[test]
    fn a_wrong_checksum_is_reported_and_consumed() {
        let mut d = Decoder::new();
        d.push(&[0x01, 0x03, 0x00, 0x15, 0xE8, 0x06]);
        assert_eq!(d.next_received(), Some(Received::BadChecksum));
        assert_eq!(d.next_received(), Some(Received::Ack));
    }

    #[test]
    fn a_partial_frame_waits_and_can_be_dropped() {
        let mut d = Decoder::new();
        d.push(&[0x01, 0x03, 0x00]);
        assert_eq!(d.next_received(), None);
        assert!(d.in_frame());
        assert_eq!(d.reset(), 3);
        d.push(&[0x15]);
        assert_eq!(d.next_received(), Some(Received::Nak));
    }

    #[test]
    fn a_too_short_length_is_not_a_frame() {
        let mut d = Decoder::new();
        d.push(&[0x01, 0x02, 0x06]);
        assert_eq!(d.next_received(), Some(Received::Garbage(1)));
        assert_eq!(d.next_received(), Some(Received::Garbage(1)));
        assert_eq!(d.next_received(), Some(Received::Ack));
    }

    #[test]
    fn rejects_payload_over_the_length_byte() {
        let f = DataFrame::request(0x13, vec![0; MAX_PAYLOAD + 1]);
        assert_eq!(f.encode(), Err(FrameError::PayloadTooLong(MAX_PAYLOAD + 1)));
    }
}
