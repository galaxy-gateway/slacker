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
    // Auth (#93): pin a token so serve + call agree without touching the real token file.
    std::env::set_var("SLACKER_TOKEN", "test-control-token");

    // Handler echoes the action + args + caller identity (#88) back as data.
    let handler: control::Handler = Arc::new(|action, args, ident| {
        Box::pin(async move {
            Ok(json!({
                "echo": action,
                "args": args,
                "agent": ident.agent,
                "session_id": ident.session_id,
            }))
        })
    });
    let serve_path = sock.clone();
    tokio::spawn(async move {
        control::serve(serve_path, handler, "test-control-token".to_string())
            .await
            .ok();
    });

    // Wait for the socket to bind.
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Identity rides every request (#88): the agent name from SLACKER_AGENT_NAME and a session id
    // stable for the process lifetime.
    std::env::set_var("SLACKER_AGENT_NAME", "test-agent");
    let res = control::call("ping", json!({ "x": 1 })).await.unwrap();
    assert_eq!(res["echo"], "ping");
    assert_eq!(res["args"]["x"], 1);
    assert_eq!(res["agent"], "test-agent");
    let sid = res["session_id"].as_str().unwrap().to_string();
    assert!(sid.starts_with("mcp-"));

    // Same process, same session id on the next call.
    let res2 = control::call("ping", json!({})).await.unwrap();
    assert_eq!(res2["session_id"].as_str().unwrap(), sid);

    // Wrong token is rejected (#93): the client sends whatever SLACKER_TOKEN holds; a mismatch must
    // surface as an error, not run the handler.
    std::env::set_var("SLACKER_TOKEN", "wrong-token");
    let bad = control::call("ping", json!({})).await;
    assert!(bad.is_err(), "wrong control token must be rejected");
    std::env::set_var("SLACKER_TOKEN", "test-control-token");

    std::env::remove_var("SLACKER_AGENT_NAME");
}
