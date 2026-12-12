#![forbid(unsafe_code)]

//! `chat-rs`: a pure-Rust 9P2000 mesh chat server and `r9-gpui` client.
//!
//! The server exports `/mnt/chat/{ctl,<room>/{ctl,log,post,members}}` and
//! compiles every room's visibility and posting rules into an `R9RBAC01`
//! policy.  The client and view are transport-agnostic, so the complete
//! path from 9P transcript bytes to a `r9-gpui` scene runs in host tests.

pub mod client;
pub mod model;
pub mod srv;
pub mod ui;

pub use client::{ChannelConn, ChatClient, ReadWrite, loopback};
pub use model::{
    ANON_UID, MemberPerms, Message, Principal, RoomInfo, RoomMode, decode_record, uid_for_name,
    valid_room_name,
};
pub use srv::{CHAT_ROOT, ChatAux, ChatNode, ChatServer, ChatState, CompiledPolicy};
pub use ui::{
    ChatAction, ChatLayout, ChatWorkspace, HEADER_H, MESSAGE_H, MessageRow, ROOM_ROW_H, SIDEBAR_W,
};

/// Usage for the chat binary.
pub const USAGE: &str = "\
usage: chat-rs --serve
       chat-rs [--client] [--user <name>] [--room <name>] [--send <text>]
               [--headless|--gui]
";
