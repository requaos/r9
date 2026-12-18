#![forbid(unsafe_code)]

use std::io::{Read, Write};

use crate::error::{ErrorCode, RpcError, ServerError};
use crate::protocol::{
    MacroInfo, PROTOCOL_VERSION, Request, Response, read_request, write_response,
};

/// A proc-macro implementation served over the framed RPC bridge.
pub trait MacroServer {
    fn implementation(&self) -> String {
        String::from("r9-procmacro-srv")
    }

    fn list_macros(&self) -> Vec<MacroInfo>;

    fn expand_derive(&mut self, macro_name: &str, _item: &str) -> Result<String, ServerError> {
        Err(ServerError::unsupported_operation(macro_name))
    }

    fn expand_attr(
        &mut self,
        macro_name: &str,
        _attribute: &str,
        _item: &str,
    ) -> Result<String, ServerError> {
        Err(ServerError::unsupported_operation(macro_name))
    }

    fn expand_fn_like(&mut self, macro_name: &str, _input: &str) -> Result<String, ServerError> {
        Err(ServerError::unsupported_operation(macro_name))
    }
}

/// What [`serve`] handled before the client shut the connection down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServeOutcome {
    pub requests: usize,
}

/// Serve requests from `input` until a [`Request::Shutdown`] is answered.
///
/// Transport failures, malformed frames, EOF before shutdown and malformed
/// messages are returned as errors. Expansion failures are encoded as
/// [`Response::Error`] and leave the server running.
pub fn serve<S, R, W>(
    server: &mut S,
    input: &mut R,
    output: &mut W,
) -> Result<ServeOutcome, RpcError>
where
    S: MacroServer + ?Sized,
    R: Read,
    W: Write,
{
    let mut requests = 0usize;
    loop {
        let request = read_request(input)?;
        requests = requests
            .checked_add(1)
            .ok_or_else(|| RpcError::Protocol(String::from("request counter overflow")))?;

        let response = match request {
            Request::VersionCheck { protocol } => {
                if protocol == PROTOCOL_VERSION {
                    Response::Version {
                        protocol: PROTOCOL_VERSION,
                        implementation: server.implementation(),
                    }
                } else {
                    Response::Error {
                        code: ErrorCode::UnsupportedProtocol,
                        message: format!(
                            "unsupported protocol version {protocol}; server speaks {PROTOCOL_VERSION}"
                        ),
                    }
                }
            }
            Request::ListMacros => Response::MacroList { macros: server.list_macros() },
            Request::ExpandDerive { macro_name, item } => {
                match server.expand_derive(&macro_name, &item) {
                    Ok(code) => Response::Expanded { code },
                    Err(err) => error_response(err),
                }
            }
            Request::ExpandAttr { macro_name, attribute, item } => {
                match server.expand_attr(&macro_name, &attribute, &item) {
                    Ok(code) => Response::Expanded { code },
                    Err(err) => error_response(err),
                }
            }
            Request::ExpandFnLike { macro_name, input } => {
                match server.expand_fn_like(&macro_name, &input) {
                    Ok(code) => Response::Expanded { code },
                    Err(err) => error_response(err),
                }
            }
            Request::Shutdown => {
                write_response(output, &Response::ShutdownAck)?;
                return Ok(ServeOutcome { requests });
            }
        };
        write_response(output, &response)?;
    }
}

fn error_response(err: ServerError) -> Response {
    Response::Error { code: err.code, message: err.message }
}
