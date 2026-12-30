#[cfg(any(test, feature = "drv-xhci"))]
pub mod xhci;
#[cfg(any(test, feature = "drv-usb-hid"))]
pub mod usb_hid;
#[cfg(any(test, feature = "drv-usb-hid"))]
pub mod ohci;
#[cfg(any(test, feature = "drv-dwc2"))]
pub mod dwc2;

#[cfg(test)]
mod xhci_tests;

#[cfg(test)]
mod usb_hid_tests;

#[cfg(test)]
mod dwc2_tests;
