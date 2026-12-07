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
        pub async fn serve_one<F, Fut>(&mut self, mut handler: F) -> io::Result<bool>
        where
            F: FnMut(Request) -> Fut,
            Fut: std::future::Future<Output = Response>,
        {
            let (read, mut write) = tokio::io::split(&mut self.pipe);
            let mut reader = BufReader::new(read);
            let mut line = String::new();
            if reader.read_line(&mut line).await? == 0 || line.trim().is_empty() {
                return Ok(false);
            }
            let request: Request = serde_json::from_str(&line)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            let response = handler(request).await;
            write.write_all(&encode(&response)?).await?;
            write.flush().await?;
            Ok(true)
        }

        /// Serve requests from one client until it disconnects.
        pub async fn serve<F, Fut>(&mut self, mut handler: F) -> io::Result<()>
        where
            F: FnMut(Request) -> Fut,
            Fut: std::future::Future<Output = Response>,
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

        /// Open the pipe once, with no retry — for a fast "is a daemon already
        /// serving?" probe at startup (avoids the retry sleep when it is not).
        pub fn connect_once(name: &str) -> io::Result<Self> {
            Ok(Self {
                pipe: ClientOptions::new().open(name)?,
            })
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
                .serve_one(|request| async move {
                    Response::ok(request.id, json!({ "echo": request.method }))
                })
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

    /// A small deterministic PRNG so the fuzz test is reproducible.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            // xorshift64*
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn unique_pipe(tag: &str) -> String {
        format!(
            r"\\.\pipe\rushd-fuzz-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }

    /// Fuzz the framing: stream many requests (odd method names, unicode, nested
    /// params, large payloads) over one connection and assert every response
    /// echoes its request id in order — i.e. the newline framing never desyncs.
    #[tokio::test]
    async fn fuzz_streams_requests_without_framing_desync() {
        let name = unique_pipe("stream");
        let server_name = name.clone();
        let server = tokio::spawn(async move {
            let mut server = Server::accept(&server_name).await.expect("accept");
            server
                .serve(|request| {
                    let id = request.id;
                    let method = request.method.clone();
                    async move { Response::ok(id, json!({ "method": method })) }
                })
                .await
                .expect("serve");
        });

        let mut client = Client::connect(&name).await.expect("connect");
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let alphabet: Vec<char> = "abcXYZ019 _-/:.\"\\\n\tté布".chars().collect();

        for i in 0..500u64 {
            let len = rng.below(40);
            let method: String = (0..len)
                .map(|_| alphabet[rng.below(alphabet.len())])
                .collect();
            // Occasionally a large, deeply nested params payload.
            let params = if rng.below(10) == 0 {
                let filler: String = "x".repeat(rng.below(8_000));
                json!({ "nested": { "deep": [filler, 1, 2, 3] } })
            } else {
                json!({ "i": i })
            };
            let response = client
                .call(&Request {
                    id: i,
                    method,
                    params,
                })
                .await
                .expect("call");
            assert_eq!(response.id, i, "response id must match request id in order");
            assert!(response.error.is_none());
        }

        drop(client);
        server.await.expect("server task");
    }

    /// A malformed line is a clean error and does not corrupt the connection for
    /// the *next* client — the server instance ends, and a fresh connection
    /// still round-trips.
    #[tokio::test]
    async fn malformed_input_is_rejected_without_poisoning_later_connections() {
        use tokio::io::AsyncWriteExt;

        let name = unique_pipe("malformed");
        let server_name = name.clone();
        let server = tokio::spawn(async move {
            // First client sends garbage; accept + reject.
            let mut first = Server::accept(&server_name).await.expect("accept");
            assert!(first
                .serve_one(|request| {
                    let id = request.id;
                    async move { Response::ok(id, json!({})) }
                })
                .await
                .is_err());
            // A second connection still works.
            let mut second = Server::accept(&server_name).await.expect("accept");
            second
                .serve_one(|request| {
                    let id = request.id;
                    async move { Response::ok(id, json!({ "ok": true })) }
                })
                .await
                .expect("serve");
        });

        {
            // Retry while the server creates its first instance.
            let mut raw = None;
            for _ in 0..50 {
                match tokio::net::windows::named_pipe::ClientOptions::new().open(&name) {
                    Ok(pipe) => {
                        raw = Some(pipe);
                        break;
                    }
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
                }
            }
            let mut raw = raw.expect("open raw client");
            raw.write_all(b"{not valid json at all\n").await.unwrap();
            raw.flush().await.unwrap();
        }

        let mut client = Client::connect(&name).await.expect("reconnect");
        let response = client
            .call(&Request {
                id: 1,
                method: "ping".into(),
                params: json!({}),
            })
            .await
            .expect("call");
        assert_eq!(response.result["ok"], true);

        server.await.expect("server task");
    }
}
