//! `r9term`'s Android native core.
//!
//! Protocol, draw, and VFS logic stay in their `#![forbid(unsafe_code)]`
//! crates.  This crate is the sole owner of `unsafe`: JNI entry points,
//! `ANativeWindow` refcounting, and `wgpu::Instance::create_surface_unsafe`.
//! Every block carries a `// SAFETY:` proof.

#![deny(clippy::undocumented_unsafe_blocks)]

pub mod audio_io;
pub mod enroll;
pub mod qr_decode;
pub mod saf_fd;
pub mod session;
pub mod surface_vk;

#[cfg(target_os = "android")]
pub mod android_host;
#[cfg(target_os = "android")]
pub mod jni_bridge;
