//! `usb/audio`: UAC1/UAC2 format descriptors and a PCM isochronous bridge.

use crate::usb::{UsbEndpoint, UsbError, le32};

/// A PCM stream format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcmFormat {
    /// Channels.
    pub channels: u8,
    /// Bytes per sample per channel.
    pub subframe_size: u8,
    /// Valid bits per sample.
    pub bit_resolution: u8,
    /// Supported sample rates in Hz.
    pub sample_rates: Vec<u32>,
}

impl PcmFormat {
    /// Bytes per frame.
    pub fn frame_bytes(&self) -> usize {
        usize::from(self.channels) * usize::from(self.subframe_size)
    }
}

/// Parse a UAC1 format type I descriptor from a descriptor blob.
pub fn parse_uac1(blob: &[u8]) -> Result<PcmFormat, UsbError> {
    let mut at = 0;
    while at + 2 <= blob.len() {
        let length = blob[at] as usize;
        if length < 2 || at + length > blob.len() {
            break;
        }
        if blob[at + 1] == 0x24 && length >= 8 && blob[at + 2] == 0x02 && blob[at + 3] == 0x01 {
            let channels = blob[at + 4];
            let subframe_size = blob[at + 5];
            let bit_resolution = blob[at + 6];
            let frequency_type = blob[at + 7];
            let mut sample_rates = Vec::new();
            if frequency_type == 0 {
                if length >= 14 {
                    let min = le32(blob, at + 8) as f64;
                    let max = le32(blob, at + 11) as f64;
                    let mut rate = min;
                    while rate <= max && sample_rates.len() < 64 {
                        sample_rates.push(rate as u32);
                        rate += 1000.0;
                    }
                }
            } else {
                for index in 0..frequency_type as usize {
                    let offset = at + 8 + index * 3;
                    if offset + 3 > at + length {
                        break;
                    }
                    sample_rates.push(
                        u32::from(blob[offset])
                            | (u32::from(blob[offset + 1]) << 8)
                            | (u32::from(blob[offset + 2]) << 16),
                    );
                }
            }
            return Ok(PcmFormat { channels, subframe_size, bit_resolution, sample_rates });
        }
        at += length;
    }
    Err(UsbError::Protocol(String::from("no UAC1 format descriptor")))
}

/// Parse a UAC2 format type I descriptor, using the AS general descriptor
/// for the channel count.
pub fn parse_uac2(blob: &[u8]) -> Result<PcmFormat, UsbError> {
    let mut at = 0;
    let mut channels = 0u8;
    while at + 2 <= blob.len() {
        let length = blob[at] as usize;
        if length < 2 || at + length > blob.len() {
            break;
        }
        if blob[at + 1] == 0x24 && length >= 6 {
            match blob[at + 2] {
                0x01 => channels = blob[at + 5],
                0x02 if blob[at + 3] == 0x01 => {
                    let subframe_size = blob[at + 4];
                    let bit_resolution = blob[at + 5];
                    return Ok(PcmFormat {
                        channels,
                        subframe_size,
                        bit_resolution,
                        sample_rates: Vec::new(),
                    });
                }
                _ => {}
            }
        }
        at += length;
    }
    Err(UsbError::Protocol(String::from("no UAC2 format descriptor")))
}

/// A PCM bridge over an isochronous endpoint.
pub struct PcmBridge<E: UsbEndpoint> {
    /// The transport.
    pub endpoint: E,
    /// The isochronous OUT endpoint.
    pub out_endpoint: u8,
    /// The format.
    pub format: PcmFormat,
    /// The USB packet size.
    pub max_packet: usize,
}

impl<E: UsbEndpoint> PcmBridge<E> {
    /// A bridge for a format.
    pub fn new(endpoint: E, format: PcmFormat) -> Self {
        Self { endpoint, out_endpoint: 0x01, format, max_packet: 192 }
    }

    /// Send PCM samples in packets no larger than `max_packet`.
    pub fn write_samples(&mut self, samples: &[i16]) -> Result<(), UsbError> {
        let mut packet = Vec::with_capacity(self.max_packet);
        for sample in samples {
            let bytes = sample.to_le_bytes();
            if packet.len() + bytes.len() > self.max_packet {
                self.endpoint.isochronous_out(self.out_endpoint, &packet)?;
                packet.clear();
            }
            packet.extend_from_slice(&bytes);
        }
        if !packet.is_empty() {
            self.endpoint.isochronous_out(self.out_endpoint(), &packet)?;
        }
        Ok(())
    }

    fn out_endpoint(&self) -> u8 {
        self.out_endpoint
    }

    /// Read PCM samples from an isochronous packet.
    pub fn read_samples(&mut self, length: usize) -> Result<Vec<i16>, UsbError> {
        let bytes = self.endpoint.isochronous_in(self.out_endpoint, length)?;
        Ok(bytes.chunks_exact(2).map(|chunk| i16::from_le_bytes([chunk[0], chunk[1]])).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usb::MockEndpoint;

    #[test]
    fn uac1_format_parses() {
        let mut blob = vec![9u8, 0x24, 0x01, 0x01, 0, 0, 0, 0, 0];
        blob.extend_from_slice(&[
            8 + 9,
            0x24,
            0x02,
            0x01,
            2,
            2,
            16,
            3,
            0x80,
            0xbb,
            0,
            0x44,
            0xac,
            0,
            0x00,
            0x7d,
            0,
        ]);
        let format = parse_uac1(&blob).unwrap();
        assert_eq!(format.channels, 2);
        assert_eq!(format.subframe_size, 2);
        assert_eq!(format.bit_resolution, 16);
        assert_eq!(format.sample_rates, vec![48_000, 44_100, 32_000]);
        assert_eq!(format.frame_bytes(), 4);
        assert!(parse_uac1(&[9, 0x24, 0x01]).is_err());
    }

    #[test]
    fn uac2_format_parses() {
        let mut blob = vec![16u8, 0x24, 0x01, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        blob.extend_from_slice(&[6, 0x24, 0x02, 0x01, 2, 16]);
        let format = parse_uac2(&blob).unwrap();
        assert_eq!(format.channels, 2);
        assert_eq!(format.subframe_size, 2);
        assert_eq!(format.bit_resolution, 16);
        assert!(format.sample_rates.is_empty());
    }

    struct IsoSink {
        packets: Vec<Vec<u8>>,
        input: Vec<u8>,
    }

    impl UsbEndpoint for IsoSink {
        fn control_in(
            &mut self,
            _: u8,
            _: u8,
            _: u16,
            _: u16,
            _: usize,
        ) -> Result<Vec<u8>, UsbError> {
            Err(UsbError::Unsupported(String::from("control")))
        }
        fn control_out(
            &mut self,
            _: u8,
            _: u8,
            _: u16,
            _: u16,
            _: &[u8],
        ) -> Result<usize, UsbError> {
            Ok(0)
        }
        fn bulk_in(&mut self, _: u8, _: usize) -> Result<Vec<u8>, UsbError> {
            Err(UsbError::Unsupported(String::from("bulk")))
        }
        fn bulk_out(&mut self, _: u8, _: &[u8]) -> Result<usize, UsbError> {
            Ok(0)
        }
        fn isochronous_in(&mut self, _: u8, length: usize) -> Result<Vec<u8>, UsbError> {
            let mut out = self.input.clone();
            out.resize(length, 0);
            Ok(out)
        }
        fn isochronous_out(&mut self, _: u8, data: &[u8]) -> Result<usize, UsbError> {
            self.packets.push(data.to_vec());
            Ok(data.len())
        }
    }

    #[test]
    fn pcm_is_chunked_and_decoded() {
        let format = PcmFormat {
            channels: 2,
            subframe_size: 2,
            bit_resolution: 16,
            sample_rates: vec![48_000],
        };
        let mut bridge = PcmBridge::new(IsoSink { packets: Vec::new(), input: Vec::new() }, format);
        bridge.max_packet = 8;
        bridge.write_samples(&[1, 2, 3, 4, 5]).unwrap();
        assert_eq!(bridge.endpoint.packets.len(), 2);
        assert_eq!(
            bridge.endpoint.packets[0],
            [1i16.to_le_bytes(), 2i16.to_le_bytes(), 3i16.to_le_bytes(), 4i16.to_le_bytes()]
                .concat()
        );
        assert_eq!(bridge.endpoint.packets[1], 5i16.to_le_bytes());
        bridge.endpoint.input = 42i16.to_le_bytes().to_vec();
        let samples = bridge.read_samples(2).unwrap();
        assert_eq!(samples, vec![42]);
    }

    #[test]
    fn the_bridge_talks_to_a_mock_endpoint() {
        let format = PcmFormat {
            channels: 1,
            subframe_size: 2,
            bit_resolution: 16,
            sample_rates: vec![8000],
        };
        let mut endpoint = MockEndpoint::default();
        endpoint.queue(0x01, 7i16.to_le_bytes().to_vec());
        let mut bridge = PcmBridge::new(endpoint, format);
        bridge.write_samples(&[1, 2]).unwrap();
        let samples = bridge.read_samples(2).unwrap();
        assert_eq!(samples, vec![7]);
        assert_eq!(bridge.endpoint.iso_writes.len(), 1);
    }
}
