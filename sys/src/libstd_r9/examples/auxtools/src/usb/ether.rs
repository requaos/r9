//! `usb/ether`: CDC-ECM Ethernet framing over USB bulk endpoints.

use crate::usb::{UsbEndpoint, UsbError, le16};

/// An Ethernet frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// Destination MAC.
    pub destination: [u8; 6],
    /// Source MAC.
    pub source: [u8; 6],
    /// EtherType, host order.
    pub ethertype: u16,
    /// The payload.
    pub payload: Vec<u8>,
}

impl Frame {
    /// A minimum-size frame's payload length.
    pub const MIN_PAYLOAD: usize = 46;
    /// The largest standard payload.
    pub const MAX_PAYLOAD: usize = 1500;

    /// Parse an Ethernet frame.
    pub fn parse(bytes: &[u8]) -> Result<Self, UsbError> {
        if bytes.len() < 14 {
            return Err(UsbError::Protocol(String::from("short Ethernet frame")));
        }
        let mut destination = [0u8; 6];
        destination.copy_from_slice(&bytes[..6]);
        let mut source = [0u8; 6];
        source.copy_from_slice(&bytes[6..12]);
        Ok(Self {
            destination,
            source,
            ethertype: u16::from_be_bytes([bytes[12], bytes[13]]),
            payload: bytes[14..].to_vec(),
        })
    }

    /// Encode the frame, padding short payloads to the Ethernet minimum.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(14 + self.payload.len().max(Self::MIN_PAYLOAD));
        out.extend_from_slice(&self.destination);
        out.extend_from_slice(&self.source);
        out.extend_from_slice(&self.ethertype.to_be_bytes());
        out.extend_from_slice(&self.payload);
        while out.len() < 14 + Self::MIN_PAYLOAD {
            out.push(0);
        }
        out
    }
}

/// The CDC Ethernet Networking Functional Descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EcmDescriptor {
    /// The string descriptor index for the MAC address.
    pub mac_index: u8,
    /// The maximum segment size.
    pub max_segment: u16,
    /// The number of multicast filters.
    pub multicast_filters: u16,
    /// The number of power filters.
    pub power_filters: u8,
}

impl EcmDescriptor {
    /// The descriptor type.
    pub const TYPE: u8 = 0x24;
    /// The Ethernet networking subtype.
    pub const SUBTYPE: u8 = 0x0f;

    /// Parse the function descriptor from a configuration blob.
    pub fn parse(config: &[u8]) -> Result<Self, UsbError> {
        let mut at = 0;
        while at + 2 <= config.len() {
            let length = config[at] as usize;
            let kind = config[at + 1];
            if length < 2 || at + length > config.len() {
                break;
            }
            if kind == Self::TYPE && length >= 13 && config[at + 2] == Self::SUBTYPE {
                return Ok(Self {
                    mac_index: config[at + 3],
                    max_segment: le16(config, at + 8),
                    multicast_filters: le16(config, at + 10),
                    power_filters: config[at + 12],
                });
            }
            at += length;
        }
        Err(UsbError::Protocol(String::from("no CDC Ethernet descriptor")))
    }
}

/// An ECM Ethernet device.
pub struct EcmDevice<E: UsbEndpoint> {
    /// The transport.
    pub endpoint: E,
    /// The bulk IN endpoint.
    pub in_endpoint: u8,
    /// The bulk OUT endpoint.
    pub out_endpoint: u8,
    /// The interface's MAC.
    pub mac: [u8; 6],
}

impl<E: UsbEndpoint> EcmDevice<E> {
    /// A device on the standard endpoints.
    pub fn new(endpoint: E, mac: [u8; 6]) -> Self {
        Self { endpoint, in_endpoint: 0x81, out_endpoint: 0x02, mac }
    }

    /// Send one frame.
    pub fn send(&mut self, frame: &Frame) -> Result<(), UsbError> {
        self.endpoint.bulk_out(self.out_endpoint, &frame.encode())?;
        Ok(())
    }

    /// Receive one frame.
    pub fn receive(&mut self, maximum: usize) -> Result<Frame, UsbError> {
        let bytes = self.endpoint.bulk_in(self.in_endpoint, maximum)?;
        Frame::parse(&bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usb::MockEndpoint;

    fn address(text: &str) -> [u8; 6] {
        let mut out = [0u8; 6];
        for (index, chunk) in text.split(':').enumerate() {
            out[index] = u8::from_str_radix(chunk, 16).unwrap();
        }
        out
    }

    #[test]
    fn frames_round_trip_and_pad() {
        let frame = Frame {
            destination: address("ff:ff:ff:ff:ff:ff"),
            source: address("02:00:00:00:00:01"),
            ethertype: 0x0800,
            payload: b"hello".to_vec(),
        };
        let bytes = frame.encode();
        assert_eq!(bytes.len(), 60);
        let parsed = Frame::parse(&bytes).unwrap();
        assert_eq!(parsed.payload[..5], b"hello"[..]);
        assert_eq_frame(&parsed, &frame);
        assert!(Frame::parse(&[0; 3]).is_err());
    }

    fn assert_eq_frame(parsed: &Frame, frame: &Frame) {
        assert_eq!(parsed.destination, frame.destination);
        assert_eq!(parsed.source, frame.source);
        assert_eq!(parsed.ethertype, frame.ethertype);
    }

    #[test]
    fn ecm_descriptor_parses() {
        let mut config = vec![9u8, 2, 0, 0, 0, 0, 0, 0, 0];
        config.extend_from_slice(&[
            13,
            EcmDescriptor::TYPE,
            EcmDescriptor::SUBTYPE,
            3,
            0,
            0,
            0,
            0,
            0xdc,
            0x05,
            0,
            0,
            0,
        ]);
        let parsed = EcmDescriptor::parse(&config).unwrap();
        assert_eq!(parsed.mac_index, 3);
        assert_eq!(parsed.max_segment, 1500);
        assert!(EcmDescriptor::parse(&[9, 2, 0, 0, 0, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn device_sends_and_receives() {
        let frame = Frame {
            destination: address("02:00:00:00:00:02"),
            source: address("02:00:00:00:00:01"),
            ethertype: 0x0806,
            payload: vec![1, 2, 3, 4],
        };
        let mut endpoint = MockEndpoint::default();
        endpoint.queue(0x81, frame.encode());
        let mut device = EcmDevice::new(endpoint, address("02:00:00:00:00:01"));
        device.send(&frame).unwrap();
        assert_eq!(device.endpoint.writes[0].0, 0x02);
        let received = device.receive(2048).unwrap();
        assert_eq!(received.ethertype, 0x0806);
        assert_eq!(&received.payload[..4], &[1, 2, 3, 4]);
    }
}
