//! Alone in its own test program, because it changes the environment.

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    thread,
};

use axum::{
    Router, body::Body, extract::connect_info::MockConnectInfo, http::Request, routing::get,
};
use ipwho_axum::{IpWho, IpWhoInfo};
use tower::ServiceExt;

async fn country(info: IpWhoInfo) -> String {
    info.country_code.unwrap_or_default()
}

#[test]
fn a_plain_http_base_url_never_goes_through_a_proxy() {
    let api = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", api.local_addr().unwrap());
    let through = format!("http://{}", proxy.local_addr().unwrap());
    // SAFETY: this program has one test, and no other thread reads the environment.
    unsafe {
        std::env::set_var("HTTP_PROXY", through);
        std::env::remove_var("NO_PROXY");
        std::env::remove_var("no_proxy");
        std::env::remove_var("REQUEST_METHOD");
    }

    thread::spawn(move || {
        let (mut stream, _) = api.accept().unwrap();
        let mut request = [0; 4096];
        assert!(stream.read(&mut request).unwrap() > 0);
        let body = r#"{"success":true,"data":{"geoLocation":{"countryCode":"DE"}}}"#;
        let length = body.len();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}"
        )
        .unwrap();
    });

    let ipwho = IpWho::builder().api_key("test-key").base_url(base).build();
    let app = Router::new()
        .route("/", get(country))
        .layer(ipwho.unwrap())
        .layer(MockConnectInfo(SocketAddr::from(([91, 0, 0, 1], 80))));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let answer = runtime.block_on(async {
        let request = Request::get("/").body(Body::empty()).unwrap();
        let response = app.oneshot(request).await.unwrap();
        axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap()
    });
    assert_eq!(&answer[..], b"DE");

    proxy.set_nonblocking(true).unwrap();
    assert!(proxy.accept().is_err(), "the proxy was called");
}
