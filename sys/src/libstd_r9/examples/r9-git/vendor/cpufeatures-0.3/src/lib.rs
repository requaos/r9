//! A no-op `cpufeatures` for r9.
//!
//! The real crate's aarch64 targets pull in libc; r9 has no libc, and every
//! backend here runs on its portable path anyway, so detection may always
//! answer "absent".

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
