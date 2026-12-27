//! `r9-infer` — the command line shell around the inference core.
//!
//! ```text
//! r9-infer [--demo | --model <gguf>] [--serve]
//!          [--prompt <text>] [--stages <n>]
//!          [--max-tokens <n>] [--temperature <f32>]
//!          [--bridge-key <64-hex> --capability <80-hex>]
//! ```
//!
//! Without `--serve`, one prompt is generated and printed.  With
//! `--serve`, the process is the `/mnt/llm` 9P2000 server on its standard
//! streams.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::sync::Arc;

use r9_infer::gguf::GgufFile;
use r9_infer::guardrail::{InferenceLimits, SealedTransportBridge};
use r9_infer::model::{CpuBackend, GenerationConfig, Sampler};
use r9_infer::pipeline::Pipeline;
use r9_infer::vfs::{LlmServer, ModelRuntime};

fn usage() -> ! {
    eprintln!(
        "usage: r9-infer [--demo | --model <gguf>] [--serve] [--prompt <text>]\n\
         \x20                [--stages <n>] [--max-tokens <n>] [--temperature <f32>]\n\
         \x20                [--bridge-key <64-hex> --capability <80-hex>]"
    );
    std::process::exit(2);
}

fn main() {
    if let Err(error) = run(std::env::args().skip(1).collect()) {
        eprintln!("r9-infer: {error}");
        usage();
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    let mut model_path = None;
    let mut demo = false;
    let mut serve = false;
    let mut prompt = None;
    let mut stages = 1usize;
    let mut max_tokens = 16usize;
    let mut temperature = 0.0f32;
    let mut bridge_key_hex = None;
    let mut capability_hex = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--model" => {
                index += 1;
                model_path = Some(args.get(index).ok_or("--model needs a path")?.clone());
            }
            "--demo" => demo = true,
            "--serve" => serve = true,
            "--prompt" => {
                index += 1;
                prompt = Some(args.get(index).ok_or("--prompt needs text")?.clone());
            }
            "--stages" => {
                index += 1;
                stages = args
                    .get(index)
                    .ok_or("--stages needs a count")?
                    .parse()
                    .map_err(|_| "--stages needs a count")?;
            }
            "--max-tokens" => {
                index += 1;
                max_tokens = args
                    .get(index)
                    .ok_or("--max-tokens needs a count")?
                    .parse()
                    .map_err(|_| "--max-tokens needs a count")?;
            }
            "--temperature" => {
                index += 1;
                temperature = args
                    .get(index)
                    .ok_or("--temperature needs a value")?
                    .parse()
                    .map_err(|_| "--temperature needs a number")?;
            }
            "--bridge-key" => {
                index += 1;
                bridge_key_hex = Some(
                    args.get(index)
                        .ok_or("--bridge-key needs 64 hex digits")?
                        .clone(),
                );
            }
            "--capability" => {
                index += 1;
                capability_hex = Some(
                    args.get(index)
                        .ok_or("--capability needs 80 hex digits")?
                        .clone(),
                );
            }
            other => return Err(format!("unknown argument {other}")),
        }
        index += 1;
    }
    if demo && model_path.is_some() {
        return Err("name exactly one of --demo and --model".into());
    }
    if stages == 0 {
        return Err("--stages must be positive".into());
    }

    let runtime = if demo {
        Some(ModelRuntime::demo().map_err(|error| error.to_string())?)
    } else if let Some(path) = &model_path {
        let bytes = std::fs::read(path).map_err(|error| format!("{path}: {error}"))?;
        let file = GgufFile::parse(&bytes).map_err(|error| error.to_string())?;
        Some(ModelRuntime::from_gguf(&file, path.clone()).map_err(|error| error.to_string())?)
    } else {
        None
    };

    if serve {
        let bridge_key_hex = bridge_key_hex
            .ok_or("--serve requires --bridge-key and --capability")?;
        let capability_hex = capability_hex
            .ok_or("--serve requires --bridge-key and --capability")?;
        let bridge_key = parse_hex_array::<32>(&bridge_key_hex, "--bridge-key")?;
        let capability_bytes = parse_hex_array::<40>(&capability_hex, "--capability")?;
        let bridge = SealedTransportBridge::new(bridge_key);
        let capability = bridge
            .decode(&capability_bytes)
            .map_err(|error| format!("invalid capability: {error}"))?;
        let mut server = LlmServer::new(runtime).with_guardrails(
            bridge_key,
            InferenceLimits::default(),
        );
        server.bind_capability(capability);
        let mut conn = StdioConn { input: io::stdin(), output: io::stdout() };
        r9_9p::serve(&mut conn, &mut server).map_err(|error| error.to_string())?;
        return Ok(());
    }

    let runtime = runtime.ok_or("name --demo or --model")?;
    let prompt = prompt.ok_or("name --prompt")?;
    let model = Arc::clone(&runtime.weights);
    let mut pipeline = if stages <= 1 {
        Pipeline::single(model, Box::new(CpuBackend))
    } else {
        Pipeline::split_cpu(model, stages)
    }
    .map_err(|error| error.to_string())?;
    let ids = runtime.tokenizer.encode(&prompt, true);
    let mut generation = GenerationConfig {
        max_tokens,
        sampler: Sampler { temperature, top_p: 1.0, seed: 0x9e37_79b9_7f4a_7c15 },
    };
    let generated = pipeline
        .generate(&ids, &mut generation, runtime.tokenizer.eos())
        .map_err(|error| error.to_string())?;
    print!("{}", runtime.tokenizer.decode(&generated));
    io::stdout().flush().map_err(|error| error.to_string())?;
    Ok(())
}

fn parse_hex_array<const N: usize>(text: &str, option: &str) -> Result<[u8; N], String> {
    let text = text.strip_prefix("0x").unwrap_or(text);
    if text.len() != N * 2 {
        return Err(format!("{option} needs {} hex digits", N * 2));
    }
    let bytes = text.as_bytes();
    let mut out = [0u8; N];
    for (index, pair) in bytes.chunks_exact(2).enumerate() {
        let hi = (pair[0] as char)
            .to_digit(16)
            .ok_or_else(|| format!("{option} is not hex"))?;
        let lo = (pair[1] as char)
            .to_digit(16)
            .ok_or_else(|| format!("{option} is not hex"))?;
        out[index] = ((hi << 4) | lo) as u8;
    }
    Ok(out)
}

struct StdioConn {
    input: io::Stdin,
    output: io::Stdout,
}

impl Read for StdioConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for StdioConn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}
