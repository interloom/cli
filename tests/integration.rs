use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::get;
use serde_json::{Value, json};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Barrier, mpsc};
use tokio::time::timeout;
use tokio_stream::wrappers::ReceiverStream;

const LIMIT: Duration = Duration::from_secs(10);

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(axum::serve(listener, app).into_future());
    url
}

fn cli(base: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_interloom"));
    cmd.env_clear()
        .env("INTERLOOM_BASE_URL", base)
        .env("INTERLOOM_API_KEY", "test")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
    cmd
}

async fn run(cmd: &mut Command, code: i32) -> String {
    let out = timeout(LIMIT, cmd.output()).await.unwrap().unwrap();
    assert_eq!(out.status.code(), Some(code), "{cmd:?}: {out:?}");
    if code == 0 {
        return String::from_utf8(out.stdout).unwrap();
    }
    assert!(out.stdout.is_empty());
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    error["error"]["message"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn completions_and_usage_errors() {
    let (tx, requests) = mpsc::unbounded_channel();
    let base = serve(Router::new().fallback(move || async move { tx.send(()).unwrap() })).await;
    for shell in ["bash", "fish", "powershell", "zsh"] {
        for descriptions in [true, false] {
            let mut cmd = cli(&base);
            cmd.args(["completion", shell]);
            if !descriptions {
                cmd.arg("--no-descriptions");
            }
            let script = run(&mut cmd, 0).await;
            assert!(script.contains("cases") && script.contains("limit"));
            assert!(
                !script
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|word| word == "tui")
            );
            if shell != "bash" {
                assert_eq!(script.contains("List cases"), descriptions);
            }
        }
    }
    assert!(
        run(cli(&base).arg("tui"), 1)
            .await
            .contains("npm install -g @interloom/cli@0.34.0")
    );
    for args in [
        "cases list --limit bad",
        "databases list",
        "cases get",
        "cases list --unknown",
    ] {
        assert!(
            !run(cli(&base).args(args.split_whitespace()), 1)
                .await
                .is_empty()
        );
    }
    assert!(requests.is_empty());
}

#[tokio::test]
async fn requests_and_pagination() {
    let (tx, mut requests) = mpsc::unbounded_channel();
    let base = serve(Router::new().fallback(
        move |method: Method, uri: Uri, body: Bytes| async move {
            let next = uri.query().unwrap_or_default().contains("cursor=next");
            tx.send((uri, body)).unwrap();
            if method == Method::DELETE {
                return StatusCode::NO_CONTENT.into_response();
            }
            if next {
                r#"{"data":[{"n":2}],"has_more":false}"#.into_response()
            } else {
                r#"{"data":[{"n":18446744073709551617}],"has_more":true,"next_cursor":"next"}"#
                    .into_response()
            }
        },
    ))
    .await;
    for (input, expected) in [("08", "limit=8"), ("010", "limit=10")] {
        run(cli(&base).args(["cases", "list", "--limit", input]), 0).await;
        assert!(
            requests
                .try_recv()
                .unwrap()
                .0
                .query()
                .unwrap()
                .contains(expected)
        );
    }
    let page = run(cli(&base).args(["cases", "list", "--all"]), 0).await;
    assert_eq!(
        serde_json::from_str::<Value>(&page).unwrap(),
        json!({"data":[{"n":18446744073709551617_u128},{"n":2}]})
    );
    let first = requests.try_recv().unwrap().0;
    assert_eq!(first.path(), "/api/v1/public/cases");
    assert!(
        requests
            .try_recv()
            .unwrap()
            .0
            .query()
            .unwrap()
            .contains("cursor=next")
    );
    assert!(requests.is_empty());
    let activity = run(
        cli(&base).args(["activity", "list", "--all", "--limit", "1"]),
        0,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&activity).unwrap(),
        json!({"data":[{"n":18446744073709551617_u128},{"n":2}]})
    );
    let first = requests.try_recv().unwrap().0;
    assert_eq!(first.path(), "/api/v1/public/activity");
    assert!(first.query().unwrap().contains("limit=1"));
    let second = requests.try_recv().unwrap().0;
    assert!(
        second.query().unwrap().contains("cursor=next")
            && second.query().unwrap().contains("limit=1")
    );
    run(
        cli(&base).args(["users", "pinned-items", "add", "case", "c1"]),
        0,
    )
    .await;
    let (uri, body) = requests.try_recv().unwrap();
    assert_eq!(uri.path(), "/api/v1/public/users/me/pinned-items");
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"type":"CASE","id":"c1"})
    );
    let unpinned = run(
        cli(&base).args(["users", "pinned-items", "remove", "c1"]),
        0,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&unpinned).unwrap(),
        json!({"id":"c1","pinned":false})
    );
    assert_eq!(
        requests.try_recv().unwrap().0.path(),
        "/api/v1/public/users/me/pinned-items/c1"
    );
    run(
        cli(&base).args([
            "quality-metrics",
            "get",
            "procedure_stage",
            "s1",
            "--completed-at-from",
            "2026-12-01T00:00:00+01:00",
            "--as-of",
            "2026-12-20T00:00:00Z",
        ]),
        0,
    )
    .await;
    let uri = requests.try_recv().unwrap().0;
    assert_eq!(
        uri.path(),
        "/api/v1/public/quality-metrics/procedure_stage/s1"
    );
    let q = uri.query().unwrap();
    assert!(
        q.contains("completed_at_from=2026-12-01T00%3A00%3A00%2B01%3A00")
            && q.contains("as_of=")
            && !q.contains("completed_at_to")
    );
    let raw = "{ \"title\": \"a & b\" }\n";
    run(cli(&base).args(["cases", "create", "--data", raw]), 0).await;
    assert_eq!(requests.try_recv().unwrap().1, raw);
    run(
        cli(&base).args([
            "notes",
            "create",
            "--title",
            "hello",
            "--tags",
            "\"a,b\",c",
            "--tags",
            "end",
        ]),
        0,
    )
    .await;
    let note: Value = serde_json::from_slice(&requests.try_recv().unwrap().1).unwrap();
    assert_eq!(note["tags"], json!(["a,b", "c", "end"]));
    let deleted = run(cli(&base).args(["cases", "delete", "test\x0b"]), 0).await;
    assert_eq!(
        serde_json::from_str::<Value>(&deleted).unwrap(),
        json!({"id":"test\x0b","deleted":true})
    );
}

#[tokio::test]
async fn api_errors_have_stable_exit_codes() {
    for (status, code) in [
        (400, 5),
        (401, 3),
        (403, 3),
        (404, 4),
        (409, 1),
        (422, 5),
        (500, 1),
    ] {
        let base = serve(Router::new().fallback(move || async move {
            (
                StatusCode::from_u16(status).unwrap(),
                if status == 500 {
                    "not JSON"
                } else {
                    r#"{"error":{"message":"bad"}}"#
                },
            )
        }))
        .await;
        assert!(
            !run(cli(&base).args(["cases", "get", "id"]), code)
                .await
                .is_empty()
        );
    }
}

#[tokio::test]
async fn redirects_preserve_writes() {
    let (tx, mut requests) = mpsc::unbounded_channel();
    let base = serve(Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| async move {
            tx.send((
                method,
                headers.get("authorization").cloned(),
                headers.get("idempotency-key").cloned(),
                body,
            ))
            .unwrap();
            for code in [307, 308] {
                if let Some(path) = uri.path().strip_prefix(&format!("/{code}")) {
                    return (StatusCode::from_u16(code).unwrap(), [("location", path)])
                        .into_response();
                }
            }
            StatusCode::NO_CONTENT.into_response()
        },
    ))
    .await;
    for code in [307, 308] {
        for (method, args) in [
            (
                Method::POST,
                "cases create --title x --idempotency-key retry",
            ),
            (Method::PATCH, "cases update z --title y"),
            (Method::DELETE, "cases delete z"),
        ] {
            run(
                cli(&format!("{base}/{code}")).args(args.split_whitespace()),
                0,
            )
            .await;
            let first = requests.try_recv().unwrap();
            assert_eq!(first, requests.try_recv().unwrap());
            assert_eq!(first.0, method);
            assert_eq!(first.1.unwrap(), "Bearer test");
            if method == Method::POST {
                assert_eq!(first.2.unwrap(), "retry");
                assert_eq!(first.3, r#"{"title":"x"}"#);
            }
        }
    }
}

#[tokio::test]
async fn proxy_selection_and_loopback_bypass() {
    let base = serve(Router::new().fallback(|uri: Uri| async move { uri.to_string() })).await;
    for url in ["http://api.test", &base] {
        let out = run(
            cli(url)
                .env("HTTP_PROXY", &base)
                .env("HTTPS_PROXY", "http://127.0.0.1:1")
                .env("NO_PROXY", "api.test:8080")
                .args(["cases", "get", "a"]),
            0,
        )
        .await;
        let prefix = if url == base { "" } else { url };
        assert_eq!(out.trim(), format!("{prefix}/api/v1/public/cases/a"));
    }
}

#[tokio::test]
async fn login_persists_private_credentials() {
    let base = serve(Router::new().route(
        "/api/v1/public/users/me",
        get(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer test");
            r#"{"organization":{"slug":"org"}}"#
        }),
    ))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let command = || {
        let mut cmd = cli(&base);
        cmd.env("XDG_CONFIG_HOME", dir.path());
        cmd
    };
    let login = run(command().args(["auth", "login", &base]), 0).await;
    assert_eq!(
        serde_json::from_str::<Value>(&login).unwrap()["organization_slug"],
        "org"
    );
    assert!(
        !run(command().args(["config", "list"]), 0)
            .await
            .contains("api_key")
    );
    let status = run(
        command()
            .env_remove("INTERLOOM_API_KEY")
            .env_remove("INTERLOOM_BASE_URL")
            .args(["auth", "status"]),
        0,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&status).unwrap()["status"],
        "ok"
    );
    #[cfg(unix)]
    for file in std::fs::read_dir(dir.path().join("interloom")).unwrap() {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            file.unwrap().metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[tokio::test]
async fn signed_download_omits_api_key() {
    let signed = serve(Router::new().route(
        "/signed",
        get(|headers: HeaderMap| async move {
            assert!(!headers.contains_key("authorization"));
            b"\0\xff\n"
        }),
    ))
    .await;
    let base = serve(Router::new().fallback(move || async move {
        json!({"download_url":format!("{signed}/signed")}).to_string()
    }))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a&b");
    run(
        cli(&base)
            .args(["files", "download", "a&b", "--out"])
            .arg(&path),
        0,
    )
    .await;
    assert_eq!(std::fs::read(path).unwrap(), b"\0\xff\n");
}

fn initialize() -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}
    }})
}

fn initialized() -> Value {
    json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}})
}

fn call(id: u64, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
}

#[tokio::test]
async fn stdio_runs_parallel_calls_and_cancels_an_incomplete_page() {
    let parallel = Arc::new(Barrier::new(2));
    let (stalled, mut pages) = mpsc::channel(1);
    let app = Router::new()
        .route(
            "/api/v1/public/cases/parallel",
            get(move || async move {
                timeout(LIMIT, parallel.wait()).await.unwrap();
                r#"{"id":"parallel"}"#
            }),
        )
        .route(
            "/api/v1/public/users/me",
            get(|| async { r#"{"id":"me"}"# }),
        )
        .route(
            "/api/v1/public/cases",
            get(move |uri: Uri| async move {
                let query = uri.query().unwrap();
                if query.contains("cursor=first-page") {
                    return Body::from(r#"{"data":[],"has_more":true,"next_cursor":"stall"}"#);
                }
                assert!(query.contains("cursor=stall"));
                let (tx, rx) = mpsc::channel(1);
                tx.send(Ok::<_, std::io::Error>(r#"{"data":["#))
                    .await
                    .unwrap();
                stalled.send(tx).await.unwrap();
                Body::from_stream(ReceiverStream::new(rx))
            }),
        );
    let mut child = cli(&serve(app).await)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut send = async |msg: Value| {
        input
            .write_all(format!("{msg}\n").as_bytes())
            .await
            .unwrap();
    };
    let mut receive = async || {
        let line = timeout(LIMIT, output.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("MCP server exited");
        serde_json::from_str::<Value>(&line).unwrap()
    };
    send(initialize()).await;
    assert!(receive().await["result"]["capabilities"]["tools"].is_object());
    send(initialized()).await;
    send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}})).await;
    let list = receive().await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: std::collections::HashSet<_> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), tools.len());
    assert!(names.contains("cases_get"));
    for id in [3, 4] {
        send(call(id, "cases_get", json!({"id":"parallel"}))).await;
    }
    let mut replies = [receive().await, receive().await];
    replies.sort_by_key(|r| r["id"].as_u64().unwrap());
    for (id, reply) in [3, 4].into_iter().zip(replies) {
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["structuredContent"]["id"], "parallel");
    }
    send(call(
        5,
        "cases_list",
        json!({"all":true,"cursor":"first-page"}),
    ))
    .await;
    let page = timeout(LIMIT, pages.recv())
        .await
        .expect("page two was never requested")
        .unwrap();
    send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":5}}))
        .await;
    timeout(LIMIT, page.closed())
        .await
        .expect("cancelled request still holds the connection");
    send(call(6, "users_me", json!({}))).await;
    let mut reply = receive().await;
    if reply["id"] == 5 {
        reply = receive().await;
    }
    assert_eq!(reply["id"], 6);
    assert_eq!(reply["result"]["structuredContent"]["id"], "me");
    drop(input);
    assert!(
        timeout(LIMIT, child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn http_session_deletion_closes_the_event_stream() -> Result<(), Box<dyn std::error::Error>> {
    use axum::body::to_bytes;
    use axum::http::Request;
    use hyper_util::{client::legacy::Client, rt::TokioExecutor};

    let mut child = cli("http://127.0.0.1:1")
        .args([
            "mcp",
            "--http",
            "--addr",
            "127.0.0.1:0",
            "--endpoint",
            "custom",
        ])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let line = timeout(LIMIT, lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let url = line
        .split_whitespace()
        .find(|s| s.starts_with("http://127.0.0.1:"))
        .unwrap();
    assert!(url.ends_with("/custom"));
    let client = Client::builder(TokioExecutor::new()).build_http::<Body>();
    let request = |method| {
        Request::builder()
            .method(method)
            .uri(url)
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
    };
    let send = |req| timeout(LIMIT, client.request(req));
    let response =
        send(request(Method::POST).body(Body::from(initialize().to_string()))?).await??;
    assert_eq!(response.status(), StatusCode::OK);
    let session = response.headers()["mcp-session-id"].clone();
    let request = |method| request(method).header("mcp-session-id", &session);
    let read = |body| timeout(LIMIT, to_bytes(Body::new(body), 65536));
    read(response.into_body()).await??;
    let ready = send(request(Method::POST).body(Body::from(initialized().to_string()))?).await??;
    assert_eq!(ready.status(), StatusCode::ACCEPTED);
    assert!(read(ready.into_body()).await??.is_empty());
    let events = send(request(Method::GET).body(Body::empty())?).await??;
    assert_eq!(events.status(), StatusCode::OK);
    assert!(
        events.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let deleted = send(request(Method::DELETE).body(Body::empty())?).await??;
    assert!(matches!(
        deleted.status(),
        StatusCode::ACCEPTED | StatusCode::NO_CONTENT
    ));
    assert!(read(deleted.into_body()).await??.is_empty());
    read(events.into_body())
        .await
        .expect("session deletion left the event stream open")?;
    #[cfg(unix)]
    {
        assert_eq!(
            unsafe { libc::kill(child.id().unwrap() as i32, libc::SIGTERM) },
            0
        );
        assert!(
            timeout(LIMIT, child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
    #[cfg(windows)]
    child.kill().await?;
    Ok(())
}
