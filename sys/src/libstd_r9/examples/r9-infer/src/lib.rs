//! `r9-infer` — pure-Rust distributed LLM inference for Plan r9.
//!
//! [`gguf`] reads GGUF v2/v3 files without a byte of unsafe or a C
//! dependency; [`tokenizer`] is the byte-level BPE the metadata declares;
//! [`model`] is the Llama forward pass behind a [`model::ComputeBackend`];
//! [`pipeline`] frames hidden states between stages; [`venti_weights`]
//! stores layer tensors in the Venti CAS; and [`vfs`] is the synthetic
//! `/mnt/llm` 9P2000 server.

#![forbid(unsafe_code)]

pub mod gguf;
pub mod model;
pub mod pipeline;
pub mod tokenizer;
pub mod venti_weights;
pub mod vfs;
