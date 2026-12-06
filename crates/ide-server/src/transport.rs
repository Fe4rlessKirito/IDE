//! Minimal newline-delimited JSON-RPC over a Windows named pipe.
//!
//! Foundation only: a testable request/response path. Wiring `Core` behind it
//! (and the GUI on the client end) is the next slice.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A request from a client to the daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// A daemon reply. Either a `result` or an `error`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    #[serde(default)]
    pub result: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            id,
            result,
            error: None,
        }
    }

    pub fn error(id: u64, message: impl Into<String>) -> Self {
        Self {
            id,
            result: Value::Null,
            error: Some(message.into()),
        }
    }
}

/// Default pipe name on Windows.
pub const DEFAULT_PIPE: &str = r"\\.\pipe\rushd";

#[cfg(windows)]
pub mod windows {
    use std::io;
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };

    use super::{Request, Response};

    fn encode(value: &impl serde::Serialize) -> io::Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(value)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// A server instance that has accepted one client.
    pub struct Server {
        pipe: NamedPipeServer,
    }

    impl Server {
        /// Create a pipe instance and wait for a client to connect.
        pub async fn accept(name: &str) -> io::Result<Self> {
            let pipe = ServerOptions::new()
                // Only this machine may talk to the daemon.
                .reject_remote_clients(true)
                .create(name)?;
            pipe.connect().await?;
            Ok(Self { pipe })
        }

        /// Read one request, hand it to `handler`, and write the reply. Returns
        /// `false` when the client closed the pipe (end of stream).
        pub async fn serve_one<F>(&mut self, handler: F) -> io::Result<bool>
        where
            F: FnOnce(Request) -> Response,
        {
            let (read, mut write) = tokio::io::split(&mut self.pipe);
            let mut reader = BufReader::new(read);
            let mut line = String::new();
            if reader.read_line(&mut line).await? == 0 || line.trim().is_empty() {
                return Ok(false);
            }
            let request: Request = serde_json::from_str(&line)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            let response = handler(request);
            write.write_all(&encode(&response)?).await?;
            write.flush().await?;
            Ok(true)
        }

        /// Serve requests from one client until it disconnects.
        pub async fn serve<F>(&mut self, mut handler: F) -> io::Result<()>
        where
            F: FnMut(Request) -> Response,
        {
            while self.serve_one(&mut handler).await? {}
            Ok(())
        }
    }

    /// A client connected to a daemon pipe.
    pub struct Client {
        pipe: NamedPipeClient,
    }

    impl Client {
        /// Connect, retrying briefly while the server creates its instance.
        pub async fn connect(name: &str) -> io::Result<Self> {
            let mut last = None;
            for _ in 0..50 {
                match ClientOptions::new().open(name) {
                    Ok(pipe) => return Ok(Self { pipe }),
                    Err(err) => {
                        last = Some(err);
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
            }
            Err(last.unwrap_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "could not open the pipe")
            }))
        }

        /// Send one request and read its reply.
        pub async fn call(&mut self, request: &Request) -> io::Result<Response> {
            self.pipe.write_all(&encode(request)?).await?;
            self.pipe.flush().await?;
            let mut reader = BufReader::new(&mut self.pipe);
            let mut line = String::new();
            if reader.read_line(&mut line).await? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "daemon closed the pipe",
                ));
            }
            serde_json::from_str(&line)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::windows::{Client, Server};
    use super::{Request, Response};
    use serde_json::json;

    #[tokio::test]
    async fn round_trips_one_request_over_a_pipe() {
        let name = format!(
            r"\\.\pipe\rushd-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );

        let server_name = name.clone();
        let server = tokio::spawn(async move {
            let mut server = Server::accept(&server_name).await.expect("accept");
            server
                .serve_one(|request| Response::ok(request.id, json!({ "echo": request.method })))
                .await
                .expect("serve");
        });

        let mut client = Client::connect(&name).await.expect("connect");
        let response = client
            .call(&Request {
                id: 7,
                method: "ping".into(),
                params: json!({}),
            })
            .await
            .expect("call");
        assert_eq!(response.id, 7);
        assert_eq!(response.result["echo"], "ping");
        assert!(response.error.is_none());

        server.await.expect("server task");
    }
}
