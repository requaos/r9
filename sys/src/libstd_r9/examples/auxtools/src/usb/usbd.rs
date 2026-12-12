//! `usb/usbd`: descriptor enumeration and hub polling.

use crate::usb::{
    DESC_CONFIG, DESC_DEVICE, DESC_HUB, GET_DESCRIPTOR, REQUEST_CLASS, REQUEST_IN,
    REQUEST_STANDARD, SET_FEATURE, UsbEndpoint, UsbError, le16,
};

/// The device descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceDescriptor {
    /// USB release in BCD.
    pub usb_version: u16,
    /// Device class.
    pub class: u8,
    /// Device subclass.
    pub subclass: u8,
    /// Device protocol.
    pub protocol: u8,
    /// Endpoint zero's packet size.
    pub max_packet: u8,
    /// Vendor id.
    pub vendor: u16,
    /// Product id.
    pub product: u16,
    /// Device release in BCD.
    pub device_version: u16,
    /// Number of configurations.
    pub configurations: u8,
}

impl DeviceDescriptor {
    /// Parse the 18-byte descriptor.
    pub fn parse(bytes: &[u8]) -> Result<Self, UsbError> {
        if bytes.len() < 18 || bytes[0] != 18 || bytes[1] != DESC_DEVICE as u8 {
            return Err(UsbError::Protocol(String::from("bad device descriptor")));
        }
        Ok(Self {
            usb_version: le16(bytes, 2),
            class: bytes[4],
            subclass: bytes[5],
            protocol: bytes[6],
            max_packet: bytes[7],
            vendor: le16(bytes, 8),
            product: le16(bytes, 10),
            device_version: le16(bytes, 12),
            configurations: bytes[17],
        })
    }
}

/// One endpoint descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// The address, direction bit included.
    pub address: u8,
    /// Transfer type and flags.
    pub attributes: u8,
    /// The maximum packet size.
    pub max_packet: u16,
    /// Polling interval.
    pub interval: u8,
}

impl Endpoint {
    /// Whether the endpoint is IN.
    pub fn is_in(&self) -> bool {
        self.address & 0x80 != 0
    }

    /// The endpoint number without its direction.
    pub fn number(&self) -> u8 {
        self.address & 0x0f
    }
}

/// One interface and its endpoints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    /// Interface number.
    pub number: u8,
    /// Alternate setting.
    pub alternate: u8,
    /// Class.
    pub class: u8,
    /// Subclass.
    pub subclass: u8,
    /// Protocol.
    pub protocol: u8,
    /// Endpoints.
    pub endpoints: Vec<Endpoint>,
}

/// One configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Configuration {
    /// The configuration value.
    pub value: u8,
    /// Attributes.
    pub attributes: u8,
    /// Maximum power in 2 mA units.
    pub max_power: u8,
    /// Interfaces.
    pub interfaces: Vec<Interface>,
}

impl Configuration {
    /// Parse a whole configuration descriptor including interfaces and
    /// endpoints.
    pub fn parse(bytes: &[u8]) -> Result<Self, UsbError> {
        if bytes.len() < 9 || bytes[0] < 9 || bytes[1] != DESC_CONFIG as u8 {
            return Err(UsbError::Protocol(String::from("bad configuration descriptor")));
        }
        let total = le16(bytes, 2) as usize;
        if total > bytes.len() {
            return Err(UsbError::Protocol(String::from("short configuration")));
        }
        let mut configuration = Self {
            value: bytes[5],
            attributes: bytes[7],
            max_power: bytes[8],
            interfaces: Vec::new(),
        };
        let mut at = 9;
        while at + 2 <= total {
            let length = bytes[at] as usize;
            if length < 2 || at + length > total {
                break;
            }
            match bytes[at + 1] {
                4 if length >= 9 => {
                    configuration.interfaces.push(Interface {
                        number: bytes[at + 2],
                        alternate: bytes[at + 3],
                        class: bytes[at + 5],
                        subclass: bytes[at + 6],
                        protocol: bytes[at + 7],
                        endpoints: Vec::new(),
                    });
                }
                5 if length >= 7 => {
                    if let Some(interface) = configuration.interfaces.last_mut() {
                        interface.endpoints.push(Endpoint {
                            address: bytes[at + 2],
                            attributes: bytes[at + 3],
                            max_packet: le16(bytes, at + 4),
                            interval: bytes[at + 6],
                        });
                    }
                }
                _ => {}
            }
            at += length;
        }
        Ok(configuration)
    }
}

/// A fully enumerated device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// The device descriptor.
    pub descriptor: DeviceDescriptor,
    /// The selected configuration.
    pub configuration: Configuration,
}

/// Enumerate the device on an endpoint: descriptor, configuration, select.
pub fn enumerate<E: UsbEndpoint>(endpoint: &mut E) -> Result<Device, UsbError> {
    let device = endpoint.control_in(
        REQUEST_IN | REQUEST_STANDARD,
        GET_DESCRIPTOR,
        DESC_DEVICE << 8,
        0,
        18,
    )?;
    let descriptor = DeviceDescriptor::parse(&device)?;
    let header = endpoint.control_in(
        REQUEST_IN | REQUEST_STANDARD,
        GET_DESCRIPTOR,
        DESC_CONFIG << 8,
        0,
        9,
    )?;
    if header.len() < 4 {
        return Err(UsbError::Protocol(String::from("short configuration header")));
    }
    let total = le16(&header, 2) as usize;
    let configuration = endpoint.control_in(
        REQUEST_IN | REQUEST_STANDARD,
        GET_DESCRIPTOR,
        DESC_CONFIG << 8,
        0,
        total,
    )?;
    let configuration = Configuration::parse(&configuration)?;
    endpoint.set_configuration(configuration.value)?;
    Ok(Device { descriptor, configuration })
}

/// The hub class descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HubDescriptor {
    /// Ports.
    pub ports: u8,
    /// Characteristics.
    pub characteristics: u16,
    /// Power-on delay in 2 ms units.
    pub power_on_delay: u8,
    /// Current in mA.
    pub current: u8,
}

impl HubDescriptor {
    /// Parse the hub descriptor.
    pub fn parse(bytes: &[u8]) -> Result<Self, UsbError> {
        if bytes.len() < 7 || bytes[0] < 7 || bytes[1] != DESC_HUB as u8 {
            return Err(UsbError::Protocol(String::from("bad hub descriptor")));
        }
        Ok(Self {
            ports: bytes[2],
            characteristics: le16(bytes, 3),
            power_on_delay: bytes[5],
            current: bytes[6],
        })
    }

    /// Whether the hub is compound.
    pub fn compound(&self) -> bool {
        self.characteristics & 0x0004 != 0
    }
}

/// One hub port's status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PortStatus {
    /// A device is connected.
    pub connected: bool,
    /// The port is enabled.
    pub enabled: bool,
    /// The port is suspended.
    pub suspended: bool,
    /// Over-current is detected.
    pub over_current: bool,
    /// A reset is in progress.
    pub reset: bool,
    /// Power is applied.
    pub powered: bool,
    /// The device is low speed.
    pub low_speed: bool,
    /// The device is high speed.
    pub high_speed: bool,
}

impl PortStatus {
    /// Decode the status and change words.
    pub fn parse(status: u16, change: u16) -> Self {
        let _ = change;
        Self {
            connected: status & 0x0001 != 0,
            enabled: status & 0x0002 != 0,
            suspended: status & 0x0004 != 0,
            over_current: status & 0x0008 != 0,
            reset: status & 0x0010 != 0,
            powered: status & 0x0100 != 0,
            low_speed: status & 0x0200 != 0,
            high_speed: status & 0x0400 != 0,
        }
    }
}

/// Hub class feature selectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortFeature {
    /// Connect change.
    Connect = 16,
    /// Disable.
    Disable = 1,
    /// Reset.
    Reset = 4,
    /// Power.
    Power = 8,
    /// Clear suspend.
    Suspend = 2,
}

/// A hub poller.
#[derive(Clone, Debug)]
pub struct Hub {
    /// The hub descriptor.
    pub descriptor: HubDescriptor,
}

impl Hub {
    /// Read the hub descriptor.
    pub fn describe<E: UsbEndpoint>(endpoint: &mut E) -> Result<Self, UsbError> {
        let bytes =
            endpoint.control_in(REQUEST_IN | REQUEST_CLASS, GET_DESCRIPTOR, DESC_HUB << 8, 0, 9)?;
        Ok(Self { descriptor: HubDescriptor::parse(&bytes)? })
    }

    /// Read every port's status.
    pub fn poll<E: UsbEndpoint>(&self, endpoint: &mut E) -> Result<Vec<PortStatus>, UsbError> {
        let mut out = Vec::with_capacity(self.descriptor.ports as usize);
        for port in 1..=u16::from(self.descriptor.ports) {
            let bytes = endpoint.control_in(REQUEST_IN | REQUEST_CLASS, 0, port, 0, 4)?;
            if bytes.len() < 4 {
                return Err(UsbError::Protocol(String::from("short port status")));
            }
            out.push(PortStatus::parse(le16(&bytes, 0), le16(&bytes, 2)));
        }
        Ok(out)
    }

    /// Set a port feature.
    pub fn set_feature<E: UsbEndpoint>(
        &self,
        endpoint: &mut E,
        port: u16,
        feature: PortFeature,
    ) -> Result<(), UsbError> {
        endpoint.control_out(REQUEST_CLASS, SET_FEATURE, feature as u16, port, &[])?;
        Ok(())
    }

    /// Reset a port.
    pub fn reset<E: UsbEndpoint>(&self, endpoint: &mut E, port: u16) -> Result<(), UsbError> {
        self.set_feature(endpoint, port, PortFeature::Reset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usb::{MockEndpoint, SET_CONFIGURATION};

    fn descriptors() -> (Vec<u8>, Vec<u8>) {
        let mut device = vec![0u8; 18];
        device[0] = 18;
        device[1] = DESC_DEVICE as u8;
        device[2..4].copy_from_slice(&0x0200u16.to_le_bytes());
        device[4] = 0xef;
        device[7] = 64;
        device[8..10].copy_from_slice(&0x1234u16.to_le_bytes());
        device[10..12].copy_from_slice(&0x5678u16.to_le_bytes());
        device[17] = 1;
        let mut config = vec![0u8; 9 + 9 + 7 + 7];
        config[0] = 9;
        config[1] = DESC_CONFIG as u8;
        let total = config.len() as u16;
        config[2..4].copy_from_slice(&total.to_le_bytes());
        config[4] = 1;
        config[5] = 1;
        config[7] = 0x80;
        config[8] = 50;
        let interface = 9;
        config[interface] = 9;
        config[interface + 1] = 4;
        config[interface + 2] = 0;
        config[interface + 4] = 2;
        config[interface + 5] = 8;
        config[interface + 6] = 6;
        config[interface + 7] = 80;
        let first = interface + 9;
        config[first] = 7;
        config[first + 1] = 5;
        config[first + 2] = 0x81;
        config[first + 3] = 2;
        config[first + 4..first + 6].copy_from_slice(&512u16.to_le_bytes());
        let second = first + 7;
        config[second] = 7;
        config[second + 1] = 5;
        config[second + 2] = 0x02;
        config[second + 3] = 2;
        config[second + 4..second + 6].copy_from_slice(&512u16.to_le_bytes());
        (device, config)
    }

    #[test]
    fn descriptors_parse_and_enumerate() {
        let (device, config) = descriptors();
        let device_desc = DeviceDescriptor::parse(&device).unwrap();
        assert_eq!(device_desc.vendor, 0x1234);
        assert_eq!(device_desc.product, 0x5678);
        let configuration = Configuration::parse(&config).unwrap();
        assert_eq!(configuration.value, 1);
        assert_eq!(configuration.interfaces.len(), 1);
        assert_eq!(configuration.interfaces[0].endpoints.len(), 2);
        assert!(configuration.interfaces[0].endpoints[0].is_in());
        let mut endpoint = MockEndpoint::default();
        endpoint.answer(GET_DESCRIPTOR, DESC_DEVICE << 8, device);
        endpoint.answer(GET_DESCRIPTOR, DESC_CONFIG << 8, config.clone());
        let enumerated = enumerate(&mut endpoint).unwrap();
        assert_eq!(enumerated.descriptor.vendor, 0x1234);
        assert_eq!(endpoint.configuration, Some(1));
        assert_eq!(endpoint.control_writes[0].1, SET_CONFIGURATION);
    }

    #[test]
    fn bad_descriptors_are_refused() {
        assert!(DeviceDescriptor::parse(&[0; 4]).is_err());
        assert!(Configuration::parse(&[0; 4]).is_err());
        assert!(HubDescriptor::parse(&[0; 4]).is_err());
    }

    #[test]
    fn hub_status_decodes_and_polls() {
        let status = PortStatus::parse(0x0103, 0);
        assert!(status.connected && status.enabled && status.powered);
        assert!(!status.high_speed);
        let hub_desc = {
            let mut bytes = vec![0u8; 9];
            bytes[0] = 9;
            bytes[1] = DESC_HUB as u8;
            bytes[2] = 2;
            bytes[5] = 10;
            bytes[6] = 100;
            bytes
        };
        let mut endpoint = MockEndpoint::default();
        endpoint.answer(GET_DESCRIPTOR, DESC_HUB << 8, hub_desc);
        let hub = Hub::describe(&mut endpoint).unwrap();
        assert_eq!(hub.descriptor.ports, 2);
        endpoint.answer(0, 1, vec![0x03, 0x01, 0x00, 0x00]);
        endpoint.answer(0, 2, vec![0x01, 0x00, 0x00, 0x00]);
        let ports = hub.poll(&mut endpoint).unwrap();
        assert!(ports[0].connected && ports[0].enabled);
        assert!(ports[1].connected && !ports[1].enabled);
        hub.reset(&mut endpoint, 1).unwrap();
        assert_eq!(endpoint.control_writes.last().unwrap().2, PortFeature::Reset as u16);
    }
}
