#![forbid(unsafe_code)]

use r9_procmacro_srv::demo::DemoMacro;
use r9_procmacro_srv::server::serve;
use std::io;

fn main() {
    let mut server = DemoMacro;
    let mut input = io::stdin();
    let mut output = io::stdout();
    if let Err(err) = serve(&mut server, &mut input, &mut output) {
        eprintln!("demo-macro: {err}");
        std::process::exit(1);
    }
}
