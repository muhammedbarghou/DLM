//! Runs the real `dlm` the way Brave does: messages over stdin and stdout.

mod common;

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, channel};

use common::{Home, SLOW, file_server, wait_until};
use dlm_core::state::{AppState, DownloadStatus};
use serde_json::{Value, json};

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
