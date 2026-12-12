#![forbid(unsafe_code)]

//! Graphical installer frontend placeholder.
//!
//! The real frontend mounts `r9-gpui` and `gpui-kit` over the same
//! [`crate::wizard::WizardCore`].  `r9-gpui` is not in this tree yet, so the
//! feature compiles to a clear error instead of a half-wired window.

use crate::wizard::WizardCore;

pub fn run_gui(_core: &mut WizardCore) -> Result<(), String> {
    Err("the graphical installer requires r9-gpui, which is not in this tree".to_owned())
}
