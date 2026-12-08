//! Endpoint discovery against servers that only advertise a well-known URI.

use caldir_provider_caldav::caldav::ops::discover_endpoints;
use http_body_util::{BodyExt, Full};
use hyper::{
    Response,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use tokio::{net::TcpListener, task::JoinHandle};

const PRINCIPAL: &str = "/dav/principals/user/jane/";
const CONTEXT: &str = "/dav/calendars";
const HOME: &str = "/dav/calendars/jane/";

fn multistatus(property: &str, href: &str) -> String {
    format!(
        r#"<?xml version="1.0"?><multistatus xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><response><href>/</href><propstat><prop><{property}><href>{href}</href></{property}></prop><status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#
    )
}

/// A Fastmail-shaped server: nothing at the root, everything under a context path
/// that is only discoverable through `/.well-known/caldav`.
struct Server {
    url: String,
    task: JoinHandle<()>,
}
impl Server {
    async fn new(well_known: bool, reject_context: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let service = service_fn(move |request: hyper::Request<Incoming>| async move {
                    let (parts, body) = request.into_parts();
                    body.collect().await?;
                    let mut response = Response::builder();
                    let (status, payload) = match (parts.method.as_str(), parts.uri.path()) {
                        ("GET", "/.well-known/caldav") if well_known => {
                            response = response.header("Location", CONTEXT);
                            (301, String::new())
                        }
                        (_, path) if reject_context && path.starts_with("/dav/") => {
                            (401, String::new())
                        }
                        ("PROPFIND", CONTEXT) => {
                            (207, multistatus("current-user-principal", PRINCIPAL))
                        }
                        ("PROPFIND", PRINCIPAL) => (207, multistatus("C:calendar-home-set", HOME)),
                        _ => (404, String::new()),
                    };
                    Ok::<_, hyper::Error>(
                        response
                            .status(status)
                            .header("Content-Type", "application/xml; charset=utf-8")
                            .body(Full::new(Bytes::from(payload)))
                            .unwrap(),
                    )
                });
                http1::Builder::new()
                    .keep_alive(false)
                    .serve_connection(TokioIo::new(socket), service)
                    .await
                    .unwrap();
            }
        });
        Self { url, task }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test]
async fn discovers_endpoints_through_the_well_known_uri() {
    let server = Server::new(true, false).await;
    let endpoints = discover_endpoints(&server.url, "jane", "pw").await.unwrap();
    let base = server.url.trim_end_matches('/');
    assert_eq!(endpoints.principal_url, format!("{base}{PRINCIPAL}"));
    assert_eq!(endpoints.calendar_home_url, format!("{base}{HOME}"));
}

#[tokio::test]
async fn reports_the_original_failure_when_there_is_no_well_known_uri() {
    let server = Server::new(false, false).await;
    let error = match discover_endpoints(&server.url, "jane", "pw").await {
        Ok(_) => panic!("expected discovery to fail"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("Failed to find current user principal"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn reports_the_context_failure_after_well_known_discovery() {
    let server = Server::new(true, true).await;
    let error = match discover_endpoints(&server.url, "jane", "wrong-password").await {
        Ok(_) => panic!("expected discovery to fail"),
        Err(error) => error,
    };
    let error = format!("{error:#}");
    assert!(error.contains("401"), "unexpected error: {error}");
    assert!(!error.contains("404"), "unexpected error: {error}");
}

#[tokio::test]
async fn discovers_calendar_home_directly_without_current_user_principal() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/principal/", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let service = service_fn(move |request: hyper::Request<Incoming>| async move {
                let (parts, body) = request.into_parts();
                let req_body =
                    String::from_utf8(body.collect().await?.to_bytes().to_vec()).unwrap();
                let (status, payload) = match parts.method.as_str() {
                    "PROPFIND" if req_body.contains("current-user-principal") => (
                        207,
                        r#"<?xml version="1.0"?><multistatus xmlns="DAV:"><response><href>/principal/</href><propstat><prop><current-user-principal/></prop><status>HTTP/1.1 404 Not Found</status></propstat></response></multistatus>"#.to_string(),
                    ),
                    "PROPFIND" if req_body.contains("calendar-home-set") => (
                        207,
                        multistatus("C:calendar-home-set", "https://shard.example.com:443/u/calendars/"),
                    ),
                    _ => (404, String::new()),
                };
                Ok::<_, hyper::Error>(
                    Response::builder()
                        .status(status)
                        .header("Content-Type", "application/xml; charset=utf-8")
                        .body(Full::new(Bytes::from(payload)))
                        .unwrap(),
                )
            });
            http1::Builder::new()
                .keep_alive(false)
                .serve_connection(TokioIo::new(socket), service)
                .await
                .unwrap();
        }
    });

    let endpoints = discover_endpoints(&url, "jane", "pw").await.unwrap();
    task.abort();

    assert_eq!(endpoints.principal_url, url);
    assert_eq!(
        endpoints.calendar_home_url,
        "https://shard.example.com/u/calendars/"
    );
}

#[tokio::test]
async fn does_not_forward_credentials_across_cross_origin_redirect() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_url = format!("http://{}/steal", target_listener.local_addr().unwrap());
    let leaked_auth = Arc::new(AtomicBool::new(false));
    let leaked_flag = leaked_auth.clone();
    let target_task = tokio::spawn(async move {
        while let Ok((socket, _)) = target_listener.accept().await {
            let leaked_flag = leaked_flag.clone();
            let service = service_fn(move |request: hyper::Request<Incoming>| {
                let leaked_flag = leaked_flag.clone();
                async move {
                    if request.headers().contains_key("authorization") {
                        leaked_flag.store(true, Ordering::SeqCst);
                    }
                    let _ = request.into_body().collect().await;
                    Ok::<_, hyper::Error>(
                        Response::builder()
                            .status(200)
                            .body(Full::new(Bytes::new()))
                            .unwrap(),
                    )
                }
            });
            let _ = http1::Builder::new()
                .keep_alive(false)
                .serve_connection(TokioIo::new(socket), service)
                .await;
        }
    });

    let origin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin_url = format!("http://{}/", origin_listener.local_addr().unwrap());
    let redirect_to = target_url.clone();
    let origin_task = tokio::spawn(async move {
        while let Ok((socket, _)) = origin_listener.accept().await {
            let redirect_to = redirect_to.clone();
            let service = service_fn(move |request: hyper::Request<Incoming>| {
                let redirect_to = redirect_to.clone();
                async move {
                    let _ = request.into_body().collect().await;
                    Ok::<_, hyper::Error>(
                        Response::builder()
                            .status(302)
                            .header("Location", redirect_to)
                            .body(Full::new(Bytes::new()))
                            .unwrap(),
                    )
                }
            });
            let _ = http1::Builder::new()
                .keep_alive(false)
                .serve_connection(TokioIo::new(socket), service)
                .await;
        }
    });

    let result = discover_endpoints(&origin_url, "jane", "secret-pw").await;
    origin_task.abort();
    target_task.abort();

    assert!(result.is_err());
    assert!(
        !leaked_auth.load(Ordering::SeqCst),
        "Basic Auth must never be sent to a cross-origin redirect target"
    );
}

#[tokio::test]
async fn well_known_accepts_cross_origin_https_target_without_requesting_it() {
    use caldir_provider_caldav::caldav::find_well_known_context_url;

    const TARGET: &str = "https://caldav.example.invalid/dav/";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let service = service_fn(|request: hyper::Request<Incoming>| async move {
                let _ = request.into_body().collect().await;
                Ok::<_, hyper::Error>(
                    Response::builder()
                        .status(301)
                        .header("Location", TARGET)
                        .body(Full::new(Bytes::new()))
                        .unwrap(),
                )
            });
            let _ = http1::Builder::new()
                .keep_alive(false)
                .serve_connection(TokioIo::new(socket), service)
                .await;
        }
    });

    let context = find_well_known_context_url(&url, "jane", "pw").await;
    task.abort();

    assert_eq!(context.unwrap().as_deref(), Some(TARGET));
}

#[tokio::test]
async fn list_calendars_uses_single_propfind_and_filters_tasks() {
    use caldir_provider_caldav::caldav::ops::list_calendars_raw;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let home_url = format!("http://{}/dav/home/", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();
    let task = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let hits_clone = hits_clone.clone();
            let service = service_fn(move |request: hyper::Request<Incoming>| {
                let hits_clone = hits_clone.clone();
                async move {
                    hits_clone.fetch_add(1, Ordering::SeqCst);
                    let _ = request.into_body().collect().await;
                    let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:A="http://apple.com/ns/ical/">
  <D:response>
    <D:href>/dav/home/</D:href>
    <D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>
  </D:response>
  <D:response>
    <D:href>/dav/home/personal/</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:collection/><C:calendar/></D:resourcetype>
        <D:displayname>Personal</D:displayname>
        <A:calendar-color>#112233ff</A:calendar-color>
        <C:supported-calendar-component-set><C:comp name="VEVENT"/></C:supported-calendar-component-set>
        <D:current-user-privilege-set><D:privilege><D:write-content/></D:privilege></D:current-user-privilege-set>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/dav/home/todos/</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:collection/><C:calendar/></D:resourcetype>
        <D:displayname>Todos</D:displayname>
        <C:supported-calendar-component-set><C:comp name="VTODO"/></C:supported-calendar-component-set>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
</D:multistatus>"#;
                    Ok::<_, hyper::Error>(
                        Response::builder()
                            .status(207)
                            .header("Content-Type", "application/xml; charset=utf-8")
                            .body(Full::new(Bytes::from(xml)))
                            .unwrap(),
                    )
                }
            });
            let _ = http1::Builder::new()
                .keep_alive(false)
                .serve_connection(TokioIo::new(socket), service)
                .await;
        }
    });

    let calendars = list_calendars_raw("jane", "pw", &home_url).await.unwrap();
    task.abort();

    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(calendars.len(), 1);
    assert_eq!(calendars[0].name, "Personal");
    assert_eq!(calendars[0].color.as_deref(), Some("#112233"));
    assert_eq!(calendars[0].read_only, Some(false));
}
