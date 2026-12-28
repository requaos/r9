//! `r9-infer` — pure-Rust distributed LLM inference for Plan r9.
//!
//! [`gguf`] reads GGUF v2/v3 files without a byte of unsafe or a C
//! dependency; [`tokenizer`] is the byte-level BPE the metadata declares;
//! [`model`] is the Llama forward pass behind a [`model::ComputeBackend`];
//! [`backend`] provides the NEON/sdot and RVV/IME kernels with scalar
//! fallback; [`pipeline`] frames hidden states between stages and plans
//! weighted heterogeneous clusters; [`npu`] is the compute-only NPU
//! userland transport; [`rknn`] is its resident `RknnBackend`; [`venti_weights`]
//! stores layer tensors in the Venti CAS; and [`vfs`] is the synthetic
//! `/mnt/llm` 9P2000 server.

#![deny(unsafe_code)]
#![allow(unexpected_cfgs)]

#[allow(unsafe_code)]
pub mod backend;
pub mod gguf;
pub mod guardrail;
pub mod model;
pub mod npu;
pub mod pipeline;
pub mod rknn;
pub mod tokenizer;
pub mod venti_weights;
pub mod vfs;

pub use backend::{BackendKernel, NativeBackend, NeonBackend, RvvImeBackend, native_backend};
pub use model::ComputeBackend;
pub use rknn::{RknnBackend, RknnFallback, RknnStats};
pub use guardrail::{
    AuthTier, GuardedInference, InferenceLimits, InferenceScope, InferenceTurn,
    PrincipalCapability, SealedPrincipalClaims, SealedTransportBridge,
};
