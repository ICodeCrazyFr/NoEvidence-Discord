use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::timeout;
use tracing::{info, warn};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REQUEST_BYTES: usize = 8192;

pub async fn run_keep_alive(port: u16, mut shutdown_rx: watch::Receiver<bool>) -> Result<()> {
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("Failed to bind keep-alive server on {addr}"))?;
    info!(%addr, "Keep-alive HTTP server listening");

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    info!("Keep-alive HTTP server shutting down");
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _peer)) => {
                        tokio::spawn(async move {
                            if let Err(err) = handle_connection(stream).await {
                                warn!(error = %err, "Keep-alive connection error");
                            }
                        });
                    }
                    Err(err) => {
                        warn!(error = %err, "Keep-alive accept error");
                    }
                }
            }
        }
    }

    Ok(())
}

async fn handle_connection(mut stream: TcpStream) -> std::io::Result<()> {
    let mut buf = [0u8; MAX_REQUEST_BYTES];
    let read_res = timeout(REQUEST_TIMEOUT, stream.read(&mut buf)).await;
    let n = match read_res {
        Ok(Ok(n)) if n > 0 => n,
        _ => return Ok(()),
    };

    let request = String::from_utf8_lossy(&buf[..n]);
    let response = build_http_response(&request);
    let _ = timeout(REQUEST_TIMEOUT, stream.write_all(response.as_bytes())).await;
    let _ = timeout(REQUEST_TIMEOUT, stream.shutdown()).await;
    Ok(())
}

pub fn build_http_response(request: &str) -> String {
    let first_line = request.lines().next().unwrap_or_default();
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let path = parts.next().unwrap_or_default();

    let (status, body) = match (method, path) {
        ("GET", "/" | "/health") => ("200 OK", "Running!"),
        ("HEAD", "/" | "/health") => ("200 OK", ""),
        ("GET" | "HEAD", _) => ("404 Not Found", if method == "HEAD" { "" } else { "Not Found" }),
        _ => ("405 Method Not Allowed", "Method Not Allowed"),
    };

    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}
