//! A no-op `cpufeatures` for r9.
//!
//! The hashes name the real crate for x86 SHA-NI and AVX2 detection, but
//! its aarch64 targets pull in libc and r9 has no libc.  Enabling
//! `force-soft` keeps the hashes on their portable paths, so detection
//! may always answer "absent".

#![no_std]
#![forbid(unsafe_code)]

#[macro_export]
macro_rules! new {
    ($mod_name:ident, $($feature:tt),+ $(,)?) => {
        mod $mod_name {
            #[derive(Copy, Clone, Debug)]
            pub struct InitToken(());

            impl InitToken {
                #[inline(always)]
                pub fn get(&self) -> bool {
                    false
                }
            }

            #[inline]
            pub fn init_get() -> (InitToken, bool) {
                (InitToken(()), false)
            }

            #[inline]
            pub fn init() -> InitToken {
                InitToken(())
            }

            #[inline]
            pub fn get() -> bool {
                false
            }
        }
    };
}
