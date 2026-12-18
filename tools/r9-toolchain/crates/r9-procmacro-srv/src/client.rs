#![forbid(unsafe_code)]

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};

use crate::codec::{read_frame, write_frame};
use crate::error::RpcError;
use crate::protocol::{
    MacroInfo, PROTOCOL_VERSION, Request, Response, VersionInfo, decode_response, encode_request,
};

/// A framed RPC connection over any reader/writer pair.
pub struct Connection<R, W> {
    reader: R,
    writer: W,
}

impl<R: Read, W: Write> Connection<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Connection { reader, writer }
    }

    pub fn send(&mut self, request: &Request) -> Result<(), RpcError> {
        let payload = encode_request(request)?;
        write_frame(&mut self.writer, &payload)
    }

    pub fn receive(&mut self) -> Result<Response, RpcError> {
        let payload = read_frame(&mut self.reader)?;
        decode_response(&payload)
    }

    pub fn request(&mut self, request: &Request) -> Result<Response, RpcError> {
        self.send(request)?;
        self.receive()
    }

    pub fn version_check(&mut self) -> Result<VersionInfo, RpcError> {
        let response = self.request(&Request::VersionCheck { protocol: PROTOCOL_VERSION })?;
        match response {
            Response::Version { protocol, implementation } => {
                if protocol != PROTOCOL_VERSION {
                    return Err(RpcError::VersionMismatch {
                        expected: PROTOCOL_VERSION,
                        found: protocol,
                    });
                }
                Ok(VersionInfo { protocol, implementation })
            }
            Response::Error { code, message } => Err(RpcError::Remote { code, message }),
            other => Err(RpcError::Protocol(format!(
                "unexpected response to version check: {}",
                response_name(&other)
            ))),
        }
    }

    pub fn list_macros(&mut self) -> Result<Vec<MacroInfo>, RpcError> {
        let response = self.request(&Request::ListMacros)?;
        match response {
            Response::MacroList { macros } => Ok(macros),
            Response::Error { code, message } => Err(RpcError::Remote { code, message }),
            other => Err(RpcError::Protocol(format!(
                "unexpected response to macro listing: {}",
                response_name(&other)
            ))),
        }
    }

    pub fn expand_derive(&mut self, macro_name: &str, item: &str) -> Result<String, RpcError> {
        let response = self.request(&Request::ExpandDerive {
            macro_name: String::from(macro_name),
            item: String::from(item),
        })?;
        expect_expanded(response, "derive expansion")
    }

    pub fn expand_attr(
        &mut self,
        macro_name: &str,
        attribute: &str,
        item: &str,
    ) -> Result<String, RpcError> {
        let response = self.request(&Request::ExpandAttr {
            macro_name: String::from(macro_name),
            attribute: String::from(attribute),
            item: String::from(item),
        })?;
        expect_expanded(response, "attribute expansion")
    }

    pub fn expand_fn_like(&mut self, macro_name: &str, input: &str) -> Result<String, RpcError> {
        let response = self.request(&Request::ExpandFnLike {
            macro_name: String::from(macro_name),
            input: String::from(input),
        })?;
        expect_expanded(response, "function-like expansion")
    }

    pub fn shutdown(&mut self) -> Result<(), RpcError> {
        let response = self.request(&Request::Shutdown)?;
        match response {
            Response::ShutdownAck => Ok(()),
            Response::Error { code, message } => Err(RpcError::Remote { code, message }),
            other => Err(RpcError::Protocol(format!(
                "unexpected response to shutdown: {}",
                response_name(&other)
            ))),
        }
    }
}

fn response_name(response: &Response) -> &'static str {
    match response {
        Response::Version { .. } => "version",
        Response::MacroList { .. } => "macro-list",
        Response::Expanded { .. } => "expanded",
        Response::Error { .. } => "error",
        Response::ShutdownAck => "shutdown-ack",
    }
}

fn expect_expanded(response: Response, operation: &str) -> Result<String, RpcError> {
    match response {
        Response::Expanded { code } => Ok(code),
        Response::Error { code, message } => Err(RpcError::Remote { code, message }),
        other => Err(RpcError::Protocol(format!(
            "unexpected response to {operation}: {}",
            response_name(&other)
        ))),
    }
}

/// A macro server child process spoken to over its stdin/stdout pipes.
pub struct Client {
    child: Child,
    connection: Connection<ChildStdout, ChildStdin>,
    reaped: bool,
}

impl Client {
    /// Spawn `program` with piped stdin/stdout and connect to it.
    pub fn spawn(program: impl AsRef<OsStr>) -> Result<Client, RpcError> {
        let mut command = Command::new(program);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        let mut child = command.spawn().map_err(RpcError::Spawn)?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        match (stdin, stdout) {
            (Some(stdin), Some(stdout)) => {
                Ok(Client { child, connection: Connection::new(stdout, stdin), reaped: false })
            }
            (stdin, stdout) => {
                drop(stdin);
                drop(stdout);
                let _ = child.kill();
                let _ = child.wait();
                Err(RpcError::Process(String::from("child did not expose piped stdin and stdout")))
            }
        }
    }

    pub fn connection(&mut self) -> &mut Connection<ChildStdout, ChildStdin> {
        &mut self.connection
    }

    pub fn version_check(&mut self) -> Result<VersionInfo, RpcError> {
        self.connection.version_check()
    }

    pub fn list_macros(&mut self) -> Result<Vec<MacroInfo>, RpcError> {
        self.connection.list_macros()
    }

    pub fn expand_derive(&mut self, macro_name: &str, item: &str) -> Result<String, RpcError> {
        self.connection.expand_derive(macro_name, item)
    }

    pub fn expand_attr(
        &mut self,
        macro_name: &str,
        attribute: &str,
        item: &str,
    ) -> Result<String, RpcError> {
        self.connection.expand_attr(macro_name, attribute, item)
    }

    pub fn expand_fn_like(&mut self, macro_name: &str, input: &str) -> Result<String, RpcError> {
        self.connection.expand_fn_like(macro_name, input)
    }

    pub fn shutdown(&mut self) -> Result<(), RpcError> {
        self.connection.shutdown()
    }

    /// Reap the child and return its exit status.
    pub fn wait(&mut self) -> Result<ExitStatus, RpcError> {
        if self.reaped {
            return Err(RpcError::Process(String::from("child already reaped")));
        }
        let status = self.child.wait().map_err(RpcError::Io)?;
        self.reaped = true;
        Ok(status)
    }

    /// Send the shutdown request, receive its acknowledgement and reap the child.
    pub fn shutdown_and_wait(mut self) -> Result<ExitStatus, RpcError> {
        self.shutdown()?;
        self.wait()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}
