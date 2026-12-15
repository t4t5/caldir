use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use caldir_core::Event;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::Command;

const ICS_BODY: &str = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
X-WR-CALNAME:Team Holidays\r\n\
BEGIN:VEVENT\r\n\
UID:holiday-1@caldir\r\n\
DTSTART:20260615T100000Z\r\n\
DTEND:20260615T110000Z\r\n\
SUMMARY:Summer Day\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

async fn rpc(storage: &std::path::Path, request: serde_json::Value) -> serde_json::Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_caldir-provider-webcal"))
        .env("CALDIR_PROVIDER_STORAGE_DIR", storage)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();

    let output = child.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Parse the provider's ICS output back into events. Comparing the raw strings
/// is flaky because serializing stamps a fresh DTSTAMP, which isn't part of `Event`,
/// so two runs that straddle a second boundary will differ in that line.
fn parse_events(data: &serde_json::Value) -> Vec<Event> {
    data.as_array()
        .unwrap()
        .iter()
        .flat_map(|ics| Event::from_ics_str(ics.as_str().unwrap()).unwrap())
        .map(Result::unwrap)
        .collect()
}

#[tokio::test]
async fn conditional_get_reuses_cached_feed_on_304() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let saw_accept = Arc::new(AtomicUsize::new(0));
    let saw_validators = Arc::new(AtomicUsize::new(0));

    let hits_c = hits.clone();
    let accept_c = saw_accept.clone();
    let val_c = saw_validators.clone();
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_lowercase();
            let hit = hits_c.fetch_add(1, Ordering::SeqCst);

            if req.contains("accept: text/calendar") {
                accept_c.fetch_add(1, Ordering::SeqCst);
            }

            let response = if req.contains("if-none-match: \"v1\"")
                && req.contains("if-modified-since: mon, 13 jul 2026 06:00:11 gmt")
            {
                val_c.fetch_add(1, Ordering::SeqCst);
                "HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
            } else {
                assert_eq!(hit, 0, "expected validators on follow-up request");
                format!(
                    "HTTP/1.1 200 OK\r\n\
                     Content-Type: text/calendar; charset=utf-8\r\n\
                     ETag: \"v1\"\r\n\
                     Last-Modified: Mon, 13 Jul 2026 06:00:11 GMT\r\n\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n\
                     {ICS_BODY}",
                    ICS_BODY.len()
                )
            };
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });

    let storage = std::env::temp_dir().join(format!(
        "caldir-webcal-test-304-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&storage);
    std::fs::create_dir_all(&storage).unwrap();

    let request = serde_json::json!({
        "command": "list_events",
        "params": {
            "webcal_url": format!("http://{addr}/calendar.ics"),
            "from": "2026-06-01T00:00:00Z",
            "to": "2026-07-01T00:00:00Z"
        }
    });

    let first = rpc(&storage, request.clone()).await;
    assert_eq!(first["status"], "success", "{first}");
    let second = rpc(&storage, request).await;
    assert_eq!(second["status"], "success", "{second}");
    let first_events = parse_events(&first["data"]);
    let second_events = parse_events(&second["data"]);
    assert_eq!(first_events, second_events);
    // `Event` equality ignores the LAST-MODIFIED field, so we explicitly
    // check that the cached feed's value survives the 304 as well.
    assert!(first_events[0].last_modified.is_some());
    assert_eq!(
        first_events[0].last_modified,
        second_events[0].last_modified
    );
    assert_eq!(second["data"].as_array().unwrap().len(), 1);
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert_eq!(saw_accept.load(Ordering::SeqCst), 2);
    assert_eq!(saw_validators.load(Ordering::SeqCst), 1);

    server.abort();
    let _ = std::fs::remove_dir_all(&storage);
}

#[tokio::test]
async fn error_messages_omit_private_feed_path_and_query() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
        }
    });

    let storage = std::env::temp_dir().join(format!(
        "caldir-webcal-test-err-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&storage).unwrap();

    let response = rpc(
        &storage,
        serde_json::json!({
            "command": "list_events",
            "params": {
                "webcal_url": format!("http://{addr}/private-secret-path/cal.ics?token=supersecret"),
                "from": "2026-06-01T00:00:00Z",
                "to": "2026-07-01T00:00:00Z"
            }
        }),
    )
    .await;

    server.abort();
    let _ = std::fs::remove_dir_all(&storage);

    assert_eq!(response["status"], "error", "{response}");
    let message = response["error"].as_str().unwrap();
    assert!(message.contains(&format!("http://{addr}")), "{message}");
    assert!(!message.contains("private-secret-path"), "{message}");
    assert!(!message.contains("supersecret"), "{message}");
}
