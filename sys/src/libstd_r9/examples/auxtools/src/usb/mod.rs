//! USB protocol cores over a testable endpoint.
//!
//! The traits here carry no host controller: every driver speaks USB
//! requests and transfers to a [`UsbEndpoint`], so the protocol logic is
//! tested with a recording mock and a real controller supplies the bytes.

pub mod audio;
pub mod disk;
pub mod ether;
pub mod kb;
pub mod print;
pub mod serial;
pub mod usbd;

use std::fmt;

/// A USB failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsbError {
    /// The endpoint refused the transfer.
    Transport(String),
    /// The device answered bytes the class does not allow.
    Protocol(String),
    /// The request is not supported by this device.
    Unsupported(String),
}

impl fmt::Display for UsbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(text) => write!(f, "transport: {text}"),
            Self::Protocol(text) => write!(f, "protocol: {text}"),
            Self::Unsupported(text) => write!(f, "unsupported: {text}"),
        }
    }
}

impl std::error::Error for UsbError {}

/// The control endpoint's request types.
pub const REQUEST_STANDARD: u8 = 0x00;
/// Class requests.
pub const REQUEST_CLASS: u8 = 0x20;
/// Vendor requests.
pub const REQUEST_VENDOR: u8 = 0x40;
/// Device-to-host.
pub const REQUEST_IN: u8 = 0x80;

/// GET_DESCRIPTOR.
pub const GET_DESCRIPTOR: u8 = 0x06;
/// SET_CONFIGURATION.
pub const SET_CONFIGURATION: u8 = 0x09;
/// GET_STATUS.
pub const GET_STATUS: u8 = 0x00;
/// CLEAR_FEATURE.
pub const CLEAR_FEATURE: u8 = 0x01;
/// SET_FEATURE.
pub const SET_FEATURE: u8 = 0x03;

/// Descriptor types.
pub const DESC_DEVICE: u16 = 1;
/// Configuration descriptor.
pub const DESC_CONFIG: u16 = 2;
/// String descriptor.
pub const DESC_STRING: u16 = 3;
/// Interface descriptor.
pub const DESC_INTERFACE: u16 = 4;
/// Endpoint descriptor.
pub const DESC_ENDPOINT: u16 = 5;
/// Hub descriptor.
pub const DESC_HUB: u16 = 0x29;

/// A USB endpoint: the bytes a controller carries.
pub trait UsbEndpoint {
    /// A control transfer into the host.
    fn control_in(
        &mut self,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        length: usize,
    ) -> Result<Vec<u8>, UsbError>;

    /// A control transfer out of the host.
    fn control_out(
        &mut self,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<usize, UsbError>;

    /// A bulk transfer into the host.
    fn bulk_in(&mut self, endpoint: u8, length: usize) -> Result<Vec<u8>, UsbError>;

    /// A bulk transfer out of the host.
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, UsbError>;

    /// An interrupt transfer into the host.
    fn interrupt_in(&mut self, endpoint: u8, length: usize) -> Result<Vec<u8>, UsbError> {
        let _ = (endpoint, length);
        Err(UsbError::Unsupported(String::from("interrupt in")))
    }

    /// An interrupt transfer out of the host.
    fn interrupt_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, UsbError> {
        let _ = (endpoint, data);
        Err(UsbError::Unsupported(String::from("interrupt out")))
    }

    /// An isochronous transfer into the host.
    fn isochronous_in(&mut self, endpoint: u8, length: usize) -> Result<Vec<u8>, UsbError> {
        let _ = (endpoint, length);
        Err(UsbError::Unsupported(String::from("isochronous in")))
    }

    /// An isochronous transfer out of the host.
    fn isochronous_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, UsbError> {
        let _ = (endpoint, data);
        Err(UsbError::Unsupported(String::from("isochronous out")))
    }

    /// Select a configuration.
    fn set_configuration(&mut self, configuration: u8) -> Result<(), UsbError> {
        self.control_out(REQUEST_STANDARD, SET_CONFIGURATION, u16::from(configuration), 0, &[])?;
        Ok(())
    }
}

/// Read a little-endian `u16`.
pub fn le16(bytes: &[u8], at: usize) -> u16 {
    let bytes = &bytes[at..at + 2];
    u16::from_le_bytes([bytes[0], bytes[1]])
}

/// Read a little-endian `u32`.
pub fn le32(bytes: &[u8], at: usize) -> u32 {
    let bytes = &bytes[at..at + 4];
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// A recording endpoint for tests: `control_in` answers from a table and
/// `bulk_in` from a queue.
#[derive(Clone, Debug, Default)]
pub struct MockEndpoint {
    /// Control answers by `(request, value)`.
    pub controls: std::collections::BTreeMap<(u8, u16), Vec<u8>>,
    /// Bulk input queues by endpoint.
    pub inputs: std::collections::BTreeMap<u8, Vec<Vec<u8>>>,
    /// Transfers written by the host.
    pub writes: Vec<(u8, Vec<u8>)>,
    /// Control transfers written by the host.
    pub control_writes: Vec<(u8, u8, u16, u16, Vec<u8>)>,
    /// The configuration selected.
    pub configuration: Option<u8>,
    /// Isochronous packets written by the host.
    pub iso_writes: Vec<(u8, Vec<u8>)>,
}

impl MockEndpoint {
    /// Answer a control request.
    pub fn answer(&mut self, request: u8, value: u16, data: Vec<u8>) {
        self.controls.insert((request, value), data);
    }

    /// Queue a bulk input packet.
    pub fn queue(&mut self, endpoint: u8, data: Vec<u8>) {
        self.inputs.entry(endpoint).or_default().push(data);
    }
}

impl UsbEndpoint for MockEndpoint {
    fn control_in(
        &mut self,
        _request_type: u8,
        request: u8,
        value: u16,
        _index: u16,
        length: usize,
    ) -> Result<Vec<u8>, UsbError> {
        let mut data =
            self.controls.get(&(request, value)).cloned().ok_or_else(|| {
                UsbError::Transport(format!("no answer for {request:#x}/{value:#x}"))
            })?;
        data.truncate(length);
        Ok(data)
    }

    fn control_out(
        &mut self,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<usize, UsbError> {
        self.control_writes.push((request_type, request, value, index, data.to_vec()));
        if request == SET_CONFIGURATION {
            self.configuration = Some(value as u8);
        }
        Ok(data.len())
    }

    fn bulk_in(&mut self, endpoint: u8, _length: usize) -> Result<Vec<u8>, UsbError> {
        let queue = self
            .inputs
            .get_mut(&endpoint)
            .ok_or_else(|| UsbError::Transport(String::from("no input queue")))?;
        if queue.is_empty() {
            return Err(UsbError::Transport(String::from("input queue empty")));
        }
        Ok(queue.remove(0))
    }

    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, UsbError> {
        self.writes.push((endpoint, data.to_vec()));
        Ok(data.len())
    }

    fn isochronous_in(&mut self, endpoint: u8, _length: usize) -> Result<Vec<u8>, UsbError> {
        let queue = self
            .inputs
            .get_mut(&endpoint)
            .ok_or_else(|| UsbError::Transport(String::from("no isochronous queue")))?;
        if queue.is_empty() {
            return Err(UsbError::Transport(String::from("isochronous queue empty")));
        }
        Ok(queue.remove(0))
    }

    fn isochronous_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, UsbError> {
        self.iso_writes.push((endpoint, data.to_vec()));
        Ok(data.len())
    }
}
