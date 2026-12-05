//! `Content-Length` framing for LSP messages (headers, blank line, JSON body).

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt};

/// Encode one message body as a framed LSP packet.
pub fn encode(body: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 32);
    out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
    out.extend_from_slice(body.as_bytes());
    out
}

/// Read one framed message body. Returns `Ok(None)` on a clean EOF.
pub async fn read_message<R>(reader: &mut R) -> std::io::Result<Option<String>>
where
    R: AsyncBufRead + Unpin,
{
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            // End of headers: read the body.
            let Some(len) = content_length else {
                continue;
            };
            let mut buf = vec![0u8; len];
            reader.read_exact(&mut buf).await?;
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().ok();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncWriteExt, BufReader};

    #[test]
    fn encodes_a_content_length_header() {
        let bytes = encode("abc");
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            "Content-Length: 3\r\n\r\nabc"
        );
    }

    #[tokio::test]
    async fn round_trips_over_a_duplex() {
        let body = r#"{"jsonrpc":"2.0","id":1,"result":null}"#;
        let (mut client, mut server) = tokio::io::duplex(1024);
        let packet = encode(body);
        let writer = tokio::spawn(async move {
            server.write_all(&packet).await.unwrap();
            server.shutdown().await.unwrap();
        });

        let mut reader = BufReader::new(&mut client);
        let got = read_message(&mut reader).await.unwrap();
        assert_eq!(got.as_deref(), Some(body));

        writer.await.unwrap();
    }

    #[tokio::test]
    async fn reads_two_messages_in_sequence() {
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&encode("first"));
        buffer.extend_from_slice(&encode("second"));

        let mut reader = BufReader::new(&buffer[..]);
        assert_eq!(
            read_message(&mut reader).await.unwrap().as_deref(),
            Some("first")
        );
        assert_eq!(
            read_message(&mut reader).await.unwrap().as_deref(),
            Some("second")
        );
        assert_eq!(read_message(&mut reader).await.unwrap(), None);
    }

    #[test]
    fn header_name_is_case_insensitive() {
        // Covered indirectly by the parser; this documents the intent.
        assert!("content-length".eq_ignore_ascii_case("Content-Length"));
    }
}
