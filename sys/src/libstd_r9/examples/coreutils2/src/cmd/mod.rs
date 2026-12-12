//! The tools, one module each.

use std::io::{Read, Write};

pub mod ascii;
pub mod awk;
pub mod basename;
pub mod bc;
pub mod bsplit;
pub mod cal;
pub mod calendar;
pub mod chgrp;
pub mod chmod;
pub mod cleanname;
pub mod cmp;
pub mod col;
pub mod comm;
pub mod dc;
pub mod dd;
pub mod du;
pub mod ecp;
pub mod ed;
pub mod factor;
pub mod fcp;
pub mod file;
pub mod fmt;
pub mod fortune;
pub mod freq;
pub mod histogram;
pub mod iconv;
pub mod idiff;
pub mod join;
pub mod lock;
pub mod look;
pub mod mc;
pub mod md5sum;
pub mod mntgen;
pub mod mtime;
pub mod p;
pub mod pbd;
pub mod pr;
pub mod primes;
pub mod pump;
pub mod pwd;
pub mod random;
pub mod read;
pub mod seconds;
pub mod sha1sum;
pub mod split;
pub mod srv;
pub mod strings;
pub mod sum;
pub mod syscall;
pub mod tee;
pub mod test;
pub mod time;
pub mod touch;
pub mod unicode;
pub mod units;
pub mod unmount;
pub mod walk;
pub mod xd;

pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    match tool {
        "unmount" => unmount::run(args, stderr),
        "chgrp" => chgrp::run(args, stderr),
        "chmod" => chmod::run(args, stderr),
        "cleanname" => cleanname::run(args, stdout, stderr),
        "pwd" => pwd::run(args, stdout, stderr),
        "pbd" => pbd::run(args, stdout),
        "walk" => walk::run(args, stdout, stderr),
        "test" => test::run(args),
        "tee" => tee::run(args, stdin, stdout, stderr),
        "touch" => touch::run(args, stderr),
        "read" => read::run(args, stdin, stdout, stderr),
        "srv" => srv::run(args, stderr),
        "mntgen" => mntgen::run(args, stderr),
        "syscall" => syscall::run(args, stdout, stderr),
        "lock" => lock::run(args, stderr),
        "mtime" => mtime::run(args, stdout, stderr),
        "seconds" => seconds::run(args, stdout, stderr),
        "time" => time::run(args, stderr),
        "ecp" => ecp::run(args, stderr),
        "fcp" => fcp::run(args, stderr),
        "pump" => pump::run(args, stdin, stdout, stderr),
        "dd" => dd::run(args, stdin, stdout, stderr),
        "du" => du::run(args, stdout, stderr),
        "cmp" => cmp::run(args, stdout, stderr),
        "comm" => comm::run(args, stdout, stderr),
        "basename" => basename::run(args, stdout, stderr),
        "split" => split::run(args, stdin, stderr),
        "bsplit" => bsplit::run(args, stderr),
        "strings" => strings::run(args, stdin, stdout, stderr),
        "sum" => sum::run(args, stdin, stdout, stderr),
        "md5sum" => md5sum::run(args, stdin, stdout, stderr),
        "sha1sum" => sha1sum::run(args, stdin, stdout, stderr),
        "xd" => xd::run(args, stdin, stdout, stderr),
        "file" => file::run(args, stdout, stderr),
        "idiff" => idiff::run(args, stdout, stderr),
        "iconv" => iconv::run(args, stdin, stdout, stderr),
        "awk" => awk::run(args, stdin, stdout, stderr),
        "ed" => ed::run(args, stdin, stdout, stderr),
        "bc" => bc::run(args, stdin, stdout, stderr),
        "dc" => dc::run(args, stdin, stdout, stderr),
        "cal" => cal::run(args, stdout, stderr),
        "calendar" => calendar::run(args, stdout, stderr),
        "units" => units::run(args, stdin, stdout, stderr),
        "fmt" => fmt::run(args, stdin, stdout, stderr),
        "join" => join::run(args, stdout, stderr),
        "look" => look::run(args, stdout, stderr),
        "pr" => pr::run(args, stdin, stdout, stderr),
        "col" => col::run(args, stdin, stdout, stderr),
        "mc" => mc::run(args, stdin, stdout, stderr),
        "p" => p::run(args, stdin, stdout, stderr),
        "ascii" => ascii::run(args, stdout, stderr),
        "unicode" => unicode::run(args, stdout, stderr),
        "factor" => factor::run(args, stdin, stdout, stderr),
        "primes" => primes::run(args, stdin, stdout, stderr),
        "freq" => freq::run(args, stdin, stdout, stderr),
        "histogram" => histogram::run(args, stdin, stdout, stderr),
        "fortune" => fortune::run(args, stdout, stderr),
        "random" => random::run(args, stdout, stderr),
        other => {
            let _ = writeln!(stderr, "coreutils2: unknown tool {other}");
            2
        }
    }
}
