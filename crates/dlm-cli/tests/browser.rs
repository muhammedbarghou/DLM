//! Runs the real `dlm` the way Brave does: messages over stdin and stdout.

mod common;

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use common::{Home, SLOW, data, file_server, wait_until};
use dlm_core::lock::{LockKind, take_lock};
use dlm_core::state::{AppState, DownloadStatus};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The argument Brave starts dlm with.
const ORIGIN: &str = "chrome-extension://jfejlnlkbdniiflamdknedcmoblefnmj/";

/// One connection from the extension to `dlm`.
struct Browser {
    child: Child,
    stdin: Option<ChildStdin>,
    replies: Receiver<Value>,
}

impl Browser {
    fn connect(home: &Home) -> Browser {
        Browser::connect_with(home, &std::env::var("PATH").unwrap())
    }

    fn connect_with(home: &Home, path: &str) -> Browser {
        let mut child = home
            .command(&[ORIGIN])
            .env("PATH", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let (tx, replies) = channel();
        std::thread::spawn(move || {
            let mut length = [0; 4];
            while stdout.read_exact(&mut length).is_ok() {
                let mut body = vec![0; u32::from_ne_bytes(length) as usize];
                stdout.read_exact(&mut body).unwrap();
                tx.send(serde_json::from_slice(&body).unwrap()).unwrap();
            }
        });
        Browser {
            stdin: child.stdin.take(),
            child,
            replies,
        }
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        let stdin = self.stdin.as_mut().unwrap();
        let length = u32::try_from(body.len()).unwrap().to_ne_bytes();
        stdin.write_all(&length).unwrap();
        stdin.write_all(body.as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    async fn reply(&mut self) -> Value {
        wait_until("a reply", || self.replies.try_recv().ok()).await
    }

    fn close(&mut self) {
        self.stdin = None;
    }

    async fn wait_for_exit(&mut self) {
        wait_until("the helper to exit", || self.child.try_wait().unwrap()).await;
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A home whose configured download folder is `out`.
fn home(name: &str) -> Home {
    let home = Home::new(name);
    let dir = home.0.join("config/dlm");
    std::fs::create_dir_all(&dir).unwrap();
    let config = format!("download_dir = {:?}\n", home.out());
    std::fs::write(dir.join("config.toml"), config).unwrap();
    home
}

/// What the extension sends when `url` is clicked and Brave got `data()`.
fn offer(url: &str) -> Value {
    json!({
        "type": "download",
        "candidates": [{"url": url, "cookies": []}],
        "file_name": "f.bin",
        "size": data().len(),
        "mime": "application/octet-stream",
        "referrer": null,
        "user_agent": null,
    })
}

/// Like `file_server`, but the file itself never comes: only HEAD is answered.
async fn stuck_server() -> MockServer {
    let server = MockServer::start().await;
    let reply = || ResponseTemplate::new(200).set_body_bytes(data());
    Mock::given(method("HEAD"))
        .respond_with(reply())
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(reply().set_delay(Duration::from_secs(30)))
        .mount(&server)
        .await;
    server
}

/// Waits until the queue is empty and nothing is left in the folder.
async fn wait_until_taken_back(home: &Home) {
    wait_until("the item to be taken back", || {
        let files = std::fs::read_dir(home.out()).unwrap().count();
        (home.item().is_none() && files == 0).then_some(())
    })
    .await;
}

/// Sends one message on its own connection and returns the reply.
async fn ask(home: &Home, message: Value) -> Value {
    let mut browser = Browser::connect(home);
    browser.send(&message);
    let reply = browser.reply().await;
    // It must end by itself, even though stdin is still open.
    browser.wait_for_exit().await;
    reply
}

#[tokio::test(flavor = "multi_thread")]
async fn watch_sends_changes() {
    let home = Home::new("watch");
    let mut browser = Browser::connect(&home);
    browser.send(&json!({"type": "watch"}));
    assert_eq!(browser.reply().await, json!({"type": "list", "items": []}));

    home.add("https://x.test/a.iso");
    assert_eq!(
        browser.reply().await,
        json!({"type": "list", "items": [{
            "id": 1, "name": "a.iso", "status": "Queued",
            "bytes": 0, "size": null, "held": false, "error": null,
        }]})
    );
    browser.close();
    browser.wait_for_exit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn controls_act_on_the_queue() {
    let home = Home::new("controls");
    home.add("https://x.test/a.iso");
    home.add("https://x.test/b.iso");
    let held = || -> Vec<bool> { home.state().items.iter().map(|i| i.held).collect() };
    let ok = json!({"type": "ok"});

    let steps = [
        (json!({"type": "pause", "id": 1}), [true, false]),
        (json!({"type": "resume", "id": 1}), [false, false]),
        (json!({"type": "pause_all"}), [true, true]),
        (json!({"type": "resume_all"}), [false, false]),
    ];
    for (message, expected) in steps {
        assert_eq!(ask(&home, message.clone()).await, ok, "{message}");
        assert_eq!(held(), expected, "{message}");
    }

    AppState::modify(&home.state_file(), |state| {
        state.items[0].status = DownloadStatus::Completed;
        Ok(())
    })
    .unwrap();
    assert_eq!(ask(&home, json!({"type": "clear"})).await, ok);
    assert_eq!(home.state().items.len(), 1);

    let reply = ask(&home, json!({"type": "pause", "id": 9})).await;
    assert_eq!(
        reply,
        json!({"type": "error", "message": "no download with ID 9"})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_message_gets_an_error_without_its_contents() {
    let home = Home::new("bad-message");
    let reply = ask(&home, json!({"type": "secret-token"})).await;
    assert_eq!(reply["type"], "error");
    assert!(!reply.to_string().contains("secret-token"), "{reply}");
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_stops_a_running_download() {
    let (server, home) = (file_server().await, Home::new("remove"));
    let _daemon = home.daemon(&SLOW).await;
    home.add(&format!("{}/f.bin", server.uri()));
    home.wait_until_partly_done().await;
    assert!(home.out().join("f.bin.1.part").exists());

    let reply = ask(&home, json!({"type": "remove", "id": 1})).await;
    assert_eq!(reply, json!({"type": "ok"}));
    assert!(home.item().is_none());
    assert!(!home.out().join("f.bin.1.part").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_keeps_a_finished_file() {
    let (server, home) = (file_server().await, Home::new("remove-done"));
    let _daemon = home.daemon(&[]).await;
    home.add(&format!("{}/f.bin", server.uri()));
    home.wait_for(DownloadStatus::Completed).await;

    let reply = ask(&home, json!({"type": "remove", "id": 1})).await;
    assert_eq!(reply, json!({"type": "ok"}));
    assert!(home.item().is_none());
    home.assert_file_complete();
}

#[tokio::test(flavor = "multi_thread")]
async fn show_folder_keeps_output_clean() {
    let home = Home::new("show");
    home.add("https://x.test/a.iso");
    // A file manager that prints, and notes what it was asked to open.
    let bin = home.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let opened = home.0.join("opened");
    let script = format!(
        "#!/bin/sh\necho noise\necho noise >&2\nprintf '%s|' \"$@\" > '{}'\n",
        opened.display()
    );
    std::fs::write(bin.join("xdg-open"), script).unwrap();
    std::fs::set_permissions(bin.join("xdg-open"), PermissionsExt::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());

    let show = json!({"type": "show_folder", "id": 1});
    let mut browser = Browser::connect_with(&home, &path);
    browser.send(&show);
    assert_eq!(browser.reply().await, json!({"type": "ok"}));
    browser.wait_for_exit().await;
    assert!(browser.replies.try_recv().is_err(), "only one message");
    let expected = format!("{}|", home.out().display());
    wait_until("the file manager", || {
        std::fs::read_to_string(&opened)
            .ok()
            .filter(|text| *text == expected)
    })
    .await;

    std::fs::remove_dir_all(home.out()).unwrap();
    assert_eq!(ask(&home, show).await["type"], "error");
}

#[tokio::test(flavor = "multi_thread")]
async fn takes_a_download() {
    let (server, home) = (file_server().await, home("take"));
    let _daemon = home.daemon(&[]).await;
    let mut message = offer(&format!("{}/f.bin", server.uri()));
    message["candidates"][0]["cookies"] = json!(["sid=abc", "theme=dark"]);
    message["file_name"] = json!("saved as.bin");
    message["referrer"] = json!("https://x.test/page");
    message["user_agent"] = json!("Brave/1");

    assert_eq!(ask(&home, message).await, json!({"type": "taken", "id": 1}));
    home.wait_for(DownloadStatus::Completed).await;
    assert!(std::fs::read(home.out().join("saved as.bin")).unwrap() == data());
    let requests = server.received_requests().await.unwrap();
    assert!(!requests.is_empty());
    for r in &requests {
        assert_eq!(r.headers["cookie"], "sid=abc; theme=dark");
        assert_eq!(r.headers["referer"], "https://x.test/page");
        let agents: Vec<_> = r.headers.get_all("user-agent").iter().collect();
        assert_eq!(agents, ["Brave/1"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_and_leaves_the_queue_unchanged() {
    let (server, home) = (file_server().await, home("refuse"));
    for (p, status, mime) in [("/login", 200, "text/html"), ("/denied", 403, "text/plain")] {
        Mock::given(path(p))
            .respond_with(ResponseTemplate::new(status).set_body_raw("page", mime))
            .mount(&server)
            .await;
    }
    let url = |p: &str| format!("{}{p}", server.uri());
    let file = || offer(&url("/f.bin"));

    let reply = ask(&home, file()).await;
    assert_eq!(reply["type"], "refused", "nothing runs the queue: {reply}");
    assert!(reply["reason"].as_str().unwrap().contains("dlm daemon"));

    let _daemon = home.daemon(&[]).await;
    let mut wrong_size = file();
    wrong_size["size"] = json!(5);
    let mut login_page = offer(&url("/login"));
    login_page["size"] = json!(null);
    let mut bad_cookie = file();
    bad_cookie["candidates"][0]["cookies"] = json!(["sid=se\ncret"]);
    let mut nothing = file();
    nothing["candidates"] = json!([]);
    let cases = [
        (wrong_size, "different file"),
        (login_page, "different file"),
        (offer(&url("/denied")), "403"),
        (offer("ftp://x.test/secret"), "http"),
        (bad_cookie, "cookie"),
        (nothing, "address"),
    ];
    for (message, expected) in cases {
        let reply = ask(&home, message).await;
        assert_eq!(reply["type"], "refused", "{expected}: {reply}");
        let reason = reply["reason"].as_str().unwrap();
        assert!(reason.contains(expected), "{expected}: {reason}");
        assert!(!reason.contains("cret"), "{reason}");
        assert!(home.item().is_none(), "{expected}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn falls_back_to_the_redirected_address_with_its_own_cookies() {
    let (server, home) = (file_server().await, home("fallback"));
    let _daemon = home.daemon(&[]).await;
    let mut message = offer("");
    message["candidates"] = json!([
        {"url": format!("{}/gone", server.uri()), "cookies": ["first=1"]},
        {"url": format!("{}/f.bin", server.uri()), "cookies": ["second=2"]},
    ]);
    assert_eq!(ask(&home, message).await["type"], "taken");
    home.wait_for(DownloadStatus::Completed).await;
    home.assert_file_complete();
    for r in server.received_requests().await.unwrap() {
        let expected = match r.url.path() {
            "/gone" => "first=1",
            _ => "second=2",
        };
        assert_eq!(r.headers["cookie"], expected, "{}", r.url);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_when_no_bytes_come() {
    let (server, home) = (stuck_server().await, home("stuck"));
    let _daemon = home.daemon(&[]).await;
    let mut browser = Browser::connect(&home);
    let started = Instant::now();
    browser.send(&offer(&format!("{}/f.bin", server.uri())));
    // Longer than one `wait_until` allows.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let reply = browser.reply().await;
    assert!(started.elapsed() < Duration::from_secs(12));
    assert_eq!(reply["type"], "refused", "{reply}");
    assert!(reply["reason"].as_str().unwrap().contains("10 seconds"));
    browser.wait_for_exit().await;
    wait_until_taken_back(&home).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn taken_when_all_slots_are_busy() {
    let (server, home) = (file_server().await, home("busy"));
    let _daemon = home.daemon(&["--parallel", "1", "--limit", "50K"]).await;
    let url = format!("{}/f.bin", server.uri());
    home.add(&url);
    home.wait_until_partly_done().await;

    let started = Instant::now();
    let reply = ask(&home, offer(&url)).await;
    assert_eq!(reply, json!({"type": "taken", "id": 2}));
    assert!(started.elapsed() < Duration::from_secs(6));
    assert_eq!(home.state().items[1].status, DownloadStatus::Queued);
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_when_the_runner_stops() {
    let (server, home) = (file_server().await, home("runner-stops"));
    // The queue looks busy, but nobody downloads; then even that ends.
    let lock_path = home.state_file().with_file_name("dlm.lock");
    let lock = take_lock(&lock_path, LockKind::Start).await.unwrap();
    assert!(lock.is_some());
    let mut browser = Browser::connect(&home);
    browser.send(&offer(&format!("{}/f.bin", server.uri())));
    wait_until("the item", || home.item()).await;
    drop(lock);
    let reply = browser.reply().await;
    assert_eq!(reply["type"], "refused", "{reply}");
    wait_until_taken_back(&home).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_early_takes_the_item_back() {
    let (server, home) = (stuck_server().await, home("closing"));
    let _daemon = home.daemon(&[]).await;
    let mut browser = Browser::connect(&home);
    browser.send(&offer(&format!("{}/f.bin", server.uri())));
    home.wait_for(DownloadStatus::Downloading).await;
    browser.close();
    browser.wait_for_exit().await;
    wait_until_taken_back(&home).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn name_cannot_leave_the_folder() {
    let (server, home) = (file_server().await, home("name"));
    let _daemon = home.daemon(&[]).await;
    let mut message = offer(&format!("{}/f.bin", server.uri()));
    message["file_name"] = json!("../../.bashrc");
    assert_eq!(ask(&home, message).await["type"], "taken");
    home.wait_for(DownloadStatus::Completed).await;
    assert!(home.out().join(".bashrc").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn login_that_expires_while_waiting_is_not_saved_as_the_file() {
    let (server, home) = (file_server().await, home("expires"));
    let _daemon = home.daemon(&["--parallel", "1", "--limit", "50K"]).await;
    let url = format!("{}/f.bin", server.uri());
    home.add(&url);
    home.wait_until_partly_done().await;
    assert_eq!(ask(&home, offer(&url)).await["type"], "taken");

    server.reset().await;
    Mock::given(path("/f.bin"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("please log in", "text/html"))
        .mount(&server)
        .await;
    assert!(home.dlm(&["pause", "1"]).status.success()); // frees the slot
    let item = wait_until("item 2 to end", || {
        let item = home.state().items[1].clone();
        matches!(
            item.status,
            DownloadStatus::Failed | DownloadStatus::Completed
        )
        .then_some(item)
    })
    .await;
    assert_eq!(item.status, DownloadStatus::Failed);
    assert!(item.error_message.unwrap().contains("different file"));
    assert!(!home.out().join("f.bin").exists());
}
