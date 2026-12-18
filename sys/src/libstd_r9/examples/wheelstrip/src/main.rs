//! `wheelstrip mtpt [source]`: start the server on a pipe, mount it on
//! `mtpt` and return; the caller binds `mtpt/mouse` over `/dev/mouse`. The
//! server forks with a copy of the name space from before that bind, so its
//! `source` stays the real device.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use r9_9p::postmount::{self, MREPL, Post};

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let (child, args) = postmount::split_child(&argv);
    let (mtpt, source) = match wheelstrip::parse_args(args) {
        Ok(parsed) => parsed,
        Err(usage) => {
            eprintln!("{usage}");
            return ExitCode::from(2);
        }
    };
    let outcome = match child {
        Some(child) => postmount::serve_child(&child, |conn| wheelstrip::serve_on(conn, &source)),
        None => postmount::start(&Post::new(None, Some(&mtpt), MREPL), &[], args),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("wheelstrip: {error}");
            ExitCode::FAILURE
        }
    }
}
