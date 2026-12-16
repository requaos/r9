//! Plan 9 `upas` mail tools in safe Rust: RFC 5321 SMTP, the spool queue,
//! local delivery, POP3 and IMAP4rev1 retrieval, `nedmail`, Bayesian spam
//! scoring, the filterkit helpers and a Usenet NNTP client/filesystem.

#![forbid(unsafe_code)]

pub mod addr;
pub mod alias;
pub mod bayes;
pub mod cli;
pub mod filter;
pub mod imap;
pub mod imap_auth;
pub mod mail;
pub mod marshal;
pub mod mbox;
pub mod md5;
pub mod misc;
pub mod nedmail;
pub mod news;
pub mod pop3;
pub mod queue;
pub mod regex;
pub mod rewrite;
pub mod send;
pub mod smtp;
pub mod util;

/// Every name the multi-call binary answers to.
pub const TOOLS: &[&str] = &[
    "addhash",
    "aliasmail",
    "bayes",
    "deliver",
    "filter",
    "imap4d",
    "list",
    "marshal",
    "mlmgr",
    "mlowner",
    "msgtok",
    "nedmail",
    "news",
    "nntpfs",
    "pop3",
    "qer",
    "runq",
    "scanmail",
    "send",
    "smtp",
    "smtpd",
    "token",
    "unesc",
    "vf",
];

/// Run one tool with its operands; the answer is the exit status.
pub fn run(tool: &str, args: &[String]) -> i32 {
    cli::dispatch(tool, args)
}
