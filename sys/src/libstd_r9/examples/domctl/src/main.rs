//! `domctl` — canonical Domain Authority CLI: invitation rendering and RBAC
//! policy tooling. `#![forbid(unsafe_code)]`.

#![forbid(unsafe_code)]

fn usage() {
    eprintln!(
        "usage:
  domctl invite offline TRUST CRL USER_CRED GATEWAY_CRED DIAL OUT [--uri-only]
                ticket TRUST CRL GATEWAY_CRED DIAL ENDPOINT (32-byte token on stdin)
  domctl rbac   <compile|explain|member-add|role-grant|user-deny|...> [flags]"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(sub) = args.first().map(String::as_str) else {
        usage();
        std::process::exit(1);
    };
    let rest = &args[1..];
    let result = match sub {
        "invite" => domctl::invite::run(
            rest,
            std::io::stdin().lock(),
            &mut std::io::stdout().lock(),
            &mut std::io::stderr().lock(),
        ),
        "rbac" => domctl::rbac_cmd::run_rbac_cli(rest),
        _ => Err(format!("unknown subcommand {sub}")),
    };
    if let Err(e) = result {
        eprintln!("domctl {sub}: {e}");
        std::process::exit(1);
    }
}
