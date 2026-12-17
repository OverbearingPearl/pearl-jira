//! Stories for the release-blocking reliability pieces: Jira search pagination
//! and retries against a real HTTP stub, and the single-host state lock.

use pearl_jira::jira::{Auth, JiraApi, RestJira};
use pearl_jira::store::Store;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

/// A tiny HTTP/1.1 test server: each request gets the next scripted response.
fn stub_server(
    responses: Vec<(u16, Vec<(&'static str, &'static str)>, String)>,
) -> (String, Arc<Mutex<Vec<String>>>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_thread = Arc::clone(&seen);
    let handle = thread::spawn(move || {
        for (status, headers, body) in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 8192];
            let n = stream.read(&mut buffer).unwrap();
            let request = String::from_utf8_lossy(&buffer[..n]).to_string();
            let first_line = request.lines().next().unwrap_or("").to_string();
            let auth = request
                .lines()
                .find(|line| line.to_ascii_lowercase().starts_with("authorization:"))
                .unwrap_or("")
                .to_string();
            seen_thread
                .lock()
                .unwrap()
                .push(format!("{first_line} | {auth}"));
            let mut head = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (key, value) in headers {
                head.push_str(&format!("{key}: {value}\r\n"));
            }
            head.push_str("\r\n");
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(body.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
    });
    (format!("http://{addr}"), seen, handle)
}

fn issue_page(keys: &[&str], start: u32, total: u32) -> String {
    let issues: Vec<serde_json::Value> = keys
        .iter()
        .map(|key| {
            serde_json::json!({
                "key": key,
                "fields": {
                    "summary": "S",
                    "updated": "2026-12-17T10:00:00.000+0000",
                    "status": {"name": "Open"},
                    "issuetype": {"name": "Bug"},
                    "labels": ["a"],
                    "project": {"key": "PROJ"},
                    "reporter": {"displayName": "alice"}
                }
            })
        })
        .collect();
    serde_json::json!({
        "startAt": start,
        "maxResults": 2,
        "total": total,
        "issues": issues
    })
    .to_string()
}

#[test]
fn search_retries_429_and_5xx_then_pages_with_start_at() {
    let (base, seen, handle) = stub_server(vec![
        (
            429,
            vec![("Retry-After", "0")],
            String::from(r#"{"errorMessages":["rate limited"]}"#),
        ),
        (503, vec![("Retry-After", "0")], String::from("unavailable")),
        (200, vec![], issue_page(&["PROJ-1", "PROJ-2"], 0, 3)),
        (200, vec![], issue_page(&["PROJ-3"], 2, 3)),
    ]);
    let jira = RestJira::new(
        &base,
        "/rest/api/3/search",
        Auth::Basic {
            user: String::from("bot@example.com"),
            token: String::from("secret"),
        },
    )
    .unwrap();
    let issues = jira.search("project = PROJ", 10).unwrap();
    let keys: Vec<&str> = issues.iter().map(|i| i.key.as_str()).collect();
    assert_eq!(keys, vec!["PROJ-1", "PROJ-2", "PROJ-3"]);
    handle.join().unwrap();
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 4, "{seen:?}");
    assert!(seen[0].starts_with("GET /rest/api/3/search?"));
    assert!(
        seen[0].contains("Basic "),
        "auth header missing: {}",
        seen[0]
    );
    assert!(!seen[2].contains("startAt="), "first page needs no startAt");
    assert!(
        seen[3].contains("startAt=2"),
        "second page should ask for startAt=2: {}",
        seen[3]
    );
}

#[test]
fn search_follows_next_page_token_and_truncates_to_cap() {
    let page1 = serde_json::json!({
        "issues": [
            {"key": "PROJ-1", "fields": {"summary": "A", "updated": "u1"}},
            {"key": "PROJ-2", "fields": {"summary": "B", "updated": "u2"}}
        ],
        "nextPageToken": "tok-2",
        "isLast": false
    })
    .to_string();
    let page2 = serde_json::json!({
        "issues": [
            {"key": "PROJ-3", "fields": {"summary": "C", "updated": "u3"}},
            {"key": "PROJ-4", "fields": {"summary": "D", "updated": "u4"}}
        ],
        "isLast": true
    })
    .to_string();
    let (base, seen, handle) = stub_server(vec![(200, vec![], page1), (200, vec![], page2)]);
    let jira = RestJira::new(
        &base,
        "/rest/api/3/search/jql",
        Auth::Bearer(String::from("token")),
    )
    .unwrap();
    let issues = jira.search("project = PROJ", 3).unwrap();
    let keys: Vec<&str> = issues.iter().map(|i| i.key.as_str()).collect();
    assert_eq!(keys, vec!["PROJ-1", "PROJ-2", "PROJ-3"]);
    handle.join().unwrap();
    let seen = seen.lock().unwrap().clone();
    assert!(seen[0].contains("Bearer token"), "{}", seen[0]);
    assert!(seen[1].contains("nextPageToken=tok-2"), "{}", seen[1]);
    assert!(!seen[1].contains("startAt="), "{}", seen[1]);
}

#[test]
fn state_lock_refuses_a_second_host_and_releases_on_drop() {
    let tmp = tempfile::tempdir().unwrap();
    let first = Store::open(tmp.path()).unwrap();
    let error = Store::open(tmp.path())
        .err()
        .expect("second open must fail");
    assert!(
        error.to_string().contains("in use by another pearl-jira"),
        "{error}"
    );
    drop(first);
    let third = Store::open(tmp.path()).expect("lock released on drop");
    drop(third);
}
