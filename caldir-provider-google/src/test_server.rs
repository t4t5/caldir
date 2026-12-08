//! Minimal HTTP/1.1 server for exercising `GoogleApi` against canned responses.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

use crate::google_api::GoogleApi;

/// Status, extra headers, body.
pub(crate) type Response = (u16, Vec<(&'static str, &'static str)>, String);

pub(crate) struct Request {
    /// e.g. `GET /calendar/v3/calendars/primary/events HTTP/1.1`
    pub line: String,
    /// JSON body, or `Null` when empty.
    pub body: Value,
}

pub(crate) type Requests = Arc<Mutex<Vec<Request>>>;

/// Serve `responses` in order (500 once exhausted) and return a client pointed at it.
pub(crate) async fn spawn(responses: Vec<Response>) -> (GoogleApi, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests: Requests = Arc::default();
    let seen = Arc::clone(&requests);
    let mut queue = VecDeque::from(responses);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                continue;
            }
            let mut content_length = 0usize;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).await.unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                if let Some(v) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body).await.unwrap();
            let body = if body.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&body).unwrap()
            };
            seen.lock().await.push(Request {
                line: line.trim().to_string(),
                body,
            });

            let (status, headers, resp_body) =
                queue
                    .pop_front()
                    .unwrap_or((500, vec![], "unexpected request".into()));
            let mut resp = format!(
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                resp_body.len()
            );
            for (k, v) in headers {
                resp.push_str(&format!("{k}: {v}\r\n"));
            }
            resp.push_str("\r\n");
            resp.push_str(&resp_body);

            let mut stream = reader.into_inner();
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let api = GoogleApi::with_base_url(
        &format!("http://{addr}/calendar/v3"),
        "tok",
        Duration::from_millis(1),
    )
    .unwrap();
    (api, requests)
}

pub(crate) fn ok(body: Value) -> Response {
    (200, vec![], body.to_string())
}
