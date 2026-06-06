//! Control-socket round-trip (#10): a stub handler proves request -> handler -> response over the
//! Unix socket and the `call` client. (The extension WS relay is covered by the e2e smoke path.)

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use slacker::control;

#[tokio::test]
async fn control_socket_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("c.sock");
    std::env::set_var("SLACKER_CONTROL", &sock);

    // Handler echoes the action + args back as data.
    let handler: control::Handler = Arc::new(|action, args| {
        Box::pin(async move { Ok(json!({ "echo": action, "args": args })) })
    });
    let serve_path = sock.clone();
    tokio::spawn(async move {
        control::serve(serve_path, handler).await.ok();
    });

    // Wait for the socket to bind.
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let res = control::call("ping", json!({ "x": 1 })).await.unwrap();
    assert_eq!(res["echo"], "ping");
    assert_eq!(res["args"]["x"], 1);
}
