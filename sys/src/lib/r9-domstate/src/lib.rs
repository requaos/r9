#![no_std]
#![forbid(unsafe_code)]

//! Canonical domstate service records and transport-independent client.

extern crate alloc;

pub mod client;
pub mod record;

pub use client::{
    CheckpointStore, Client, LocalCheckpoint, LocalQuotaClient, MemoryCheckpointStore,
    ServiceTransport,
};
pub use record::{
    Id, LeaseRecord, LeaseState, MigrationRecord, MigrationState, OperationCompletion,
    OperationFence, OperationIntent, OperationRecord, Owner, ReplyStatus, ServiceCommand,
    ServiceCommandKind, ServiceReply, ServiceRequest, SessionRecord,
};
pub type Hash = record::Hash;
pub type Error = record::Error;
pub type Result<T> = record::Result<T>;
