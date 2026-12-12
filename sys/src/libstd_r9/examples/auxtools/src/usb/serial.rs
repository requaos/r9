//! `usb/serial`: CDC-ACM and FTDI serial adapters over a USB endpoint.

use crate::usb::{REQUEST_CLASS, REQUEST_IN, REQUEST_VENDOR, UsbEndpoint, UsbError};

/// CDC `SET_LINE_CODING`.
pub const CDC_SET_LINE_CODING: u8 = 0x20;
/// CDC `GET_LINE_CODING`.
pub const CDC_GET_LINE_CODING: u8 = 0x21;
/// CDC `SET_CONTROL_LINE_STATE`.
pub const CDC_SET_CONTROL_LINE_STATE: u8 = 0x22;
/// CDC `SEND_BREAK`.
pub const CDC_SEND_BREAK: u8 = 0x23;

/// A serial line's parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineCoding {
    /// Bits per second.
    pub baud: u32,
    /// 0 for one stop bit, 2 for two.
    pub stop_bits: u8,
    /// 0 none, 1 odd, 2 even, 3 mark, 4 space.
    pub parity: u8,
    /// Data bits, 5 through 8.
    pub data_bits: u8,
}

impl LineCoding {
    /// 9600 8N1.
    pub fn default_9600() -> Self {
        Self { baud: 9600, stop_bits: 0, parity: 0, data_bits: 8 }
    }

    /// Encode the seven CDC bytes.
    pub fn encode(&self) -> [u8; 7] {
        let mut out = [0u8; 7];
        out[..4].copy_from_slice(&self.baud.to_le_bytes());
        out[4] = self.stop_bits;
        out[5] = self.parity;
        out[6] = self.data_bits;
        out
    }

    /// Decode the seven CDC bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, UsbError> {
        if bytes.len() < 7 {
            return Err(UsbError::Protocol(String::from("short line coding")));
        }
        Ok(Self {
            baud: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            stop_bits: bytes[4],
            parity: bytes[5],
            data_bits: bytes[6],
        })
    }
}

/// The DTR/RTS state word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControlLines {
    /// Data terminal ready.
    pub dtr: bool,
    /// Request to send.
    pub rts: bool,
}

impl ControlLines {
    /// The `wValue` for `SET_CONTROL_LINE_STATE`.
    pub fn value(&self) -> u16 {
        u16::from(self.dtr) | (u16::from(self.rts) << 1)
    }
}

/// A CDC-ACM serial port.
pub struct CdcAcm<E: UsbEndpoint> {
    /// The transport.
    pub endpoint: E,
    /// The communication interface number.
    pub interface: u16,
    /// The bulk IN endpoint.
    pub in_endpoint: u8,
    /// The bulk OUT endpoint.
    pub out_endpoint: u8,
}

impl<E: UsbEndpoint> CdcAcm<E> {
    /// A port on the standard endpoints.
    pub fn new(endpoint: E) -> Self {
        Self { endpoint, interface: 0, in_endpoint: 0x81, out_endpoint: 0x02 }
    }

    /// Set the line coding.
    pub fn set_line_coding(&mut self, coding: LineCoding) -> Result<(), UsbError> {
        self.endpoint.control_out(
            REQUEST_CLASS,
            CDC_SET_LINE_CODING,
            0,
            self.interface,
            &coding.encode(),
        )?;
        Ok(())
    }

    /// Read the line coding.
    pub fn line_coding(&mut self) -> Result<LineCoding, UsbError> {
        let bytes = self.endpoint.control_in(
            REQUEST_IN | REQUEST_CLASS,
            CDC_GET_LINE_CODING,
            0,
            self.interface,
            7,
        )?;
        LineCoding::decode(&bytes)
    }

    /// Set DTR and RTS.
    pub fn set_control_lines(&mut self, lines: ControlLines) -> Result<(), UsbError> {
        self.endpoint.control_out(
            REQUEST_CLASS,
            CDC_SET_CONTROL_LINE_STATE,
            lines.value(),
            self.interface,
            &[],
        )?;
        Ok(())
    }

    /// Send a break.
    pub fn send_break(&mut self, milliseconds: u16) -> Result<(), UsbError> {
        self.endpoint.control_out(
            REQUEST_CLASS,
            CDC_SEND_BREAK,
            milliseconds,
            self.interface,
            &[],
        )?;
        Ok(())
    }

    /// Read bytes.
    pub fn read(&mut self, length: usize) -> Result<Vec<u8>, UsbError> {
        self.endpoint.bulk_in(self.in_endpoint, length)
    }

    /// Write bytes.
    pub fn write(&mut self, data: &[u8]) -> Result<usize, UsbError> {
        self.endpoint.bulk_out(self.out_endpoint, data)
    }
}

/// FTDI vendor requests.
pub mod ftdi {
    /// Reset the device.
    pub const RESET: u8 = 0x00;
    /// Set the modem control register.
    pub const MODEM_CTRL: u8 = 0x01;
    /// Set the baud rate.
    pub const SET_BAUD: u8 = 0x03;
    /// Set the data characteristics.
    pub const SET_LINE: u8 = 0x04;
    /// Reset request values: reset the controller.
    pub const RESET_CONTROLLER: u16 = 0;
    /// Reset request values: purge receive.
    pub const PURGE_RX: u16 = 1;
    /// Reset request values: purge transmit.
    pub const PURGE_TX: u16 = 2;
    /// The FTDI clock, 3 MHz in the divisor formula.
    pub const CLOCK: u32 = 3_000_000;
}

/// The two words of the FTDI baud divisor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BaudDivisor {
    /// `wValue`.
    pub value: u16,
    /// `wIndex`.
    pub index: u16,
}

/// Compute the FTDI divisor for a baud rate.
pub fn ftdi_divisor(baud: u32) -> BaudDivisor {
    if baud == 0 {
        return BaudDivisor { value: 0, index: 0 };
    }
    let scaled = (u64::from(ftdi::CLOCK) * 16 + u64::from(baud) / 2) / u64::from(baud);
    let integer = (scaled / 16).min(0x3fff) as u16;
    let fraction = (scaled % 16) as u16;
    BaudDivisor { value: (fraction << 14) | integer, index: 0 }
}

/// An FTDI serial port.
pub struct Ftdi<E: UsbEndpoint> {
    /// The transport.
    pub endpoint: E,
    /// The bulk IN endpoint.
    pub in_endpoint: u8,
    /// The bulk OUT endpoint.
    pub out_endpoint: u8,
}

impl<E: UsbEndpoint> Ftdi<E> {
    /// A port on the standard endpoints.
    pub fn new(endpoint: E) -> Self {
        Self { endpoint, in_endpoint: 0x81, out_endpoint: 0x02 }
    }

    /// Reset the controller, receive and transmit paths.
    pub fn reset(&mut self) -> Result<(), UsbError> {
        for value in [ftdi::RESET_CONTROLLER, ftdi::PURGE_RX, ftdi::PURGE_TX] {
            self.endpoint.control_out(REQUEST_VENDOR, ftdi::RESET, value, 0, &[])?;
        }
        Ok(())
    }

    /// Set the baud rate.
    pub fn set_baud(&mut self, baud: u32) -> Result<(), UsbError> {
        let divisor = ftdi_divisor(baud);
        self.endpoint.control_out(
            REQUEST_VENDOR,
            ftdi::SET_BAUD,
            divisor.value,
            divisor.index,
            &[],
        )?;
        Ok(())
    }

    /// Set data bits, parity and stop bits (FTDI encoding).
    pub fn set_line(&mut self, coding: LineCoding) -> Result<(), UsbError> {
        let value = u16::from(coding.data_bits & 0x0f)
            | (u16::from(coding.parity & 0x07) << 8)
            | (u16::from(coding.stop_bits & 0x01) << 11);
        self.endpoint.control_out(REQUEST_VENDOR, ftdi::SET_LINE, value, 0, &[])?;
        Ok(())
    }

    /// Set DTR and RTS.
    pub fn set_control_lines(&mut self, lines: ControlLines) -> Result<(), UsbError> {
        let value = (if lines.dtr { 0x01 } else { 0 }) | (if lines.rts { 0x02 } else { 0 });
        self.endpoint.control_out(REQUEST_VENDOR, ftdi::MODEM_CTRL, value, 0, &[])?;
        Ok(())
    }

    /// Read bytes.
    pub fn read(&mut self, length: usize) -> Result<Vec<u8>, UsbError> {
        self.endpoint.bulk_in(self.in_endpoint, length)
    }

    /// Write bytes.
    pub fn write(&mut self, data: &[u8]) -> Result<usize, UsbError> {
        self.endpoint.bulk_out(self.out_endpoint, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usb::MockEndpoint;

    #[test]
    fn line_coding_encodes_9600_8n1() {
        let coding = LineCoding::default_9600();
        assert_eq!(coding.encode(), [0x80, 0x25, 0, 0, 0, 0, 8]);
        assert_eq!(LineCoding::decode(&coding.encode()).unwrap(), coding);
        assert!(LineCoding::decode(&[0; 3]).is_err());
        assert_eq!(ControlLines { dtr: true, rts: false }.value(), 1);
        assert_eq!(ControlLines { dtr: true, rts: true }.value(), 3);
    }

    #[test]
    fn cdc_acm_issues_class_requests_and_moves_bytes() {
        let mut endpoint = MockEndpoint::default();
        endpoint.answer(CDC_GET_LINE_CODING, 0, vec![0x80, 0x25, 0, 0, 0, 0, 8]);
        endpoint.queue(0x81, b"hello".to_vec());
        let mut port = CdcAcm::new(endpoint);
        port.set_line_coding(LineCoding::default_9600()).unwrap();
        assert_eq!(port.line_coding().unwrap(), LineCoding::default_9600());
        port.set_control_lines(ControlLines { dtr: true, rts: true }).unwrap();
        port.send_break(100).unwrap();
        assert_eq!(port.read(5).unwrap(), b"hello");
        assert_eq!(port.write(b"out").unwrap(), 3);
        let writes = &port.endpoint.control_writes;
        assert_eq!(writes[0].1, CDC_SET_LINE_CODING);
        assert_eq!(writes[1].1, CDC_SET_CONTROL_LINE_STATE);
        assert_eq!(writes[2].2, 100);
    }

    #[test]
    fn ftdi_vendor_requests_and_divisor() {
        let mut port = Ftdi::new(MockEndpoint::default());
        port.reset().unwrap();
        assert_eq!(port.endpoint.control_writes.len(), 3);
        port.set_baud(115_200).unwrap();
        let divisor = ftdi_divisor(115_200);
        assert_eq!(divisor.value & 0x3fff, 26);
        assert_eq!(ftdi_divisor(0), BaudDivisor { value: 0, index: 0 });
        port.set_line(LineCoding::default_9600()).unwrap();
        port.set_control_lines(ControlLines { dtr: true, rts: false }).unwrap();
        assert_eq!(port.endpoint.control_writes.last().unwrap().2, 1);
        assert_eq!(port.write(b"x").unwrap(), 1);
        assert!(port.endpoint.writes.iter().any(|(endpoint, data)| *endpoint == 2 && data == b"x"));
    }
}
