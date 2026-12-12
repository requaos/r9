//! `usb/print`: the USB printer class.

use crate::usb::{REQUEST_CLASS, REQUEST_IN, UsbEndpoint, UsbError};

/// `GET_DEVICE_ID`.
pub const GET_DEVICE_ID: u8 = 0;
/// `GET_PORT_STATUS`.
pub const GET_PORT_STATUS: u8 = 1;
/// `SOFT_RESET`.
pub const SOFT_RESET: u8 = 2;

/// The printer's port status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PortStatus {
    /// A paper error.
    pub paper_empty: bool,
    /// A selection error.
    pub not_selected: bool,
    /// The paper is being fed.
    pub paper_feed: bool,
}

impl PortStatus {
    /// Decode the status byte.
    pub fn parse(byte: u8) -> Self {
        Self {
            paper_empty: byte & 0x08 != 0,
            not_selected: byte & 0x10 != 0,
            paper_feed: byte & 0x20 != 0,
        }
    }
}

/// A USB printer.
pub struct Printer<E: UsbEndpoint> {
    /// The transport.
    pub endpoint: E,
    /// The interface number.
    pub interface: u16,
    /// The bulk OUT endpoint.
    pub out_endpoint: u8,
}

impl<E: UsbEndpoint> Printer<E> {
    /// A printer on the standard bulk endpoint.
    pub fn new(endpoint: E) -> Self {
        Self { endpoint, interface: 0, out_endpoint: 0x01 }
    }

    /// Read the IEEE 1284 device id.
    pub fn device_id(&mut self, length: usize) -> Result<String, UsbError> {
        let bytes = self.endpoint.control_in(
            REQUEST_IN | REQUEST_CLASS,
            GET_DEVICE_ID,
            0,
            self.interface,
            length,
        )?;
        let bytes = bytes.strip_suffix(&[0]).unwrap_or(&bytes);
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }

    /// Read the port status.
    pub fn status(&mut self) -> Result<PortStatus, UsbError> {
        let bytes = self.endpoint.control_in(
            REQUEST_IN | REQUEST_CLASS,
            GET_PORT_STATUS,
            0,
            self.interface,
            1,
        )?;
        Ok(PortStatus::parse(bytes.first().copied().unwrap_or(0)))
    }

    /// Soft-reset the printer.
    pub fn soft_reset(&mut self) -> Result<(), UsbError> {
        self.endpoint.control_out(REQUEST_CLASS, SOFT_RESET, 0, self.interface, &[])?;
        Ok(())
    }

    /// Send a print job.
    pub fn print(&mut self, data: &[u8]) -> Result<usize, UsbError> {
        self.endpoint.bulk_out(self.out_endpoint, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usb::MockEndpoint;

    #[test]
    fn printer_requests_and_data() {
        let mut endpoint = MockEndpoint::default();
        endpoint.answer(GET_DEVICE_ID, 0, b"MFG:R9;CMD:PCL;\0".to_vec());
        endpoint.answer(GET_PORT_STATUS, 0, vec![0x18]);
        let mut printer = Printer::new(endpoint);
        assert_eq!(printer.device_id(64).unwrap(), "MFG:R9;CMD:PCL;");
        let status = printer.status().unwrap();
        assert!(status.paper_empty && status.not_selected);
        printer.soft_reset().unwrap();
        assert_eq!(printer.print(b"page one").unwrap(), 8);
        assert_eq!(printer.endpoint.writes[0].1, b"page one");
        assert_eq!(printer.endpoint.control_writes[0].1, SOFT_RESET);
    }

    #[test]
    fn status_bits_decode() {
        assert_eq!(PortStatus::parse(0), PortStatus::default());
        assert!(PortStatus::parse(0x08).paper_empty);
        assert!(PortStatus::parse(0x20).paper_feed);
    }
}
