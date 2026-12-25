use super::*;
use crate::web::auth::RemoteRouteClass;
use axum::http::Method;

#[test]
fn locked_commands_and_permissions() {
    for path in ["/processes/lsp", "/processes/lsp/status"] {
        assert_eq!(
            RemoteRouteClass::from_path(path),
            Some(RemoteRouteClass::Processes)
        );
    }
    for method in [Method::GET, Method::POST] {
        assert_eq!(
            RemoteRouteClass::Processes.required_scope(&method),
            Some("terminal.create")
        );
    }
    let mut value = json!({"action":"sync","language":"rust","editor":"e","version":1,"root":"/","path":"/a.rs"});
    assert!(serde_json::from_value::<Request>(value.clone()).is_ok());
    value["command"] = json!("other");
    assert!(serde_json::from_value::<Request>(value).is_err());
}

#[test]
fn missing_servers_are_silent_and_relative_path_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    for server in SERVERS {
        assert!(installed(dir.path().as_os_str(), server).is_empty());
    }
    assert!(resolve(OsStr::new("."), "Cargo.toml").is_none());
}

fn request(root: &Path, action: Action) -> Request {
    Request {
        action,
        root: root.to_owned(),
        path: root.join("app.rs"),
        language: "rust".into(),
        editor: "editor".into(),
        version: 1,
        id: 11,
        position: Some(Position {
            line: 0,
            character: 3,
        }),
        text: Some("中😀".into()),
    }
}

#[test]
fn rejects_unregistered_root_and_escape() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let mut req = request(&root, Action::Sync);
    std::fs::write(&req.path, "").unwrap();
    let reg = ProjectRegistry::new();
    assert_eq!(validate(&req, &reg, None).unwrap_err(), OUTSIDE);
    assert!(validate(&req, &reg, Some(&root)).is_ok());
    req.path = root.join("../outside");
    std::fs::write(&req.path, "").unwrap();
    assert_eq!(validate(&req, &reg, Some(&root)).unwrap_err(), OUTSIDE);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&req.path, root.join("link")).unwrap();
        req.path = root.join("link");
        assert_eq!(validate(&req, &reg, Some(&root)).unwrap_err(), OUTSIDE);
    }
}

#[tokio::test]
async fn rejects_outside_definitions_and_oversized_frames() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let uri = Url::from_file_path(temp.path()).unwrap();
    assert_eq!(
        protocol::definition(&root, json!({"uri":uri.as_str()}))
            .await
            .unwrap_err(),
        OUTSIDE
    );
    let mut input = &b"Content-Length: 999999999\r\n\r\n"[..];
    assert!(protocol::read_frame(&mut input).await.is_err());
}

// A real child and pipes, but no language toolchain, package or network.
const FAKE: &str = r#"
import json, os, sys
from pathlib import Path

def send(**msg):
    data=json.dumps(dict(jsonrpc='2.0', **msg)).encode()
    sys.stdout.buffer.write(('Content-Length: %d\r\n\r\n'%len(data)).encode()+data)
    sys.stdout.flush()

while True:
    header=sys.stdin.buffer.readline()
    if not header: break
    sys.stdin.buffer.readline()
    msg=json.loads(sys.stdin.buffer.read(int(header.split(b':')[1])))
    method=msg['method']
    p=msg['params']
    if method=='initialize':
        assert p['capabilities']['general']['positionEncodings']==['utf-16']
        if 'refuse' in sys.argv:
            send(id=0,error=dict(code=-32603,message='no tsserver'))
            continue
        send(id=0,result={'capabilities':{'textDocumentSync':2}})
    elif method=='initialized': ready=True
    elif method in ('textDocument/didOpen','textDocument/didChange'):
        assert ready
        d=p['textDocument']
        if 'contentChanges' in p:
            change=p['contentChanges'][0]
            assert change['range']['end']==dict(line=0,character=3)
            text=change['text']
        else: text=d['text']
        if 'pull' not in sys.argv: send(method='textDocument/publishDiagnostics',params=dict(uri=d['uri'],version=d['version'],diagnostics=[dict(message=text)]*210))
    elif method=='textDocument/completion':
        assert p['position']['character']==3
        send(id=msg['id'],result=[dict(label=text)])
    elif method=='textDocument/hover':
        if text=='crash' and not Path('once').exists():
            Path('once').touch()
            os._exit(1)
        if text!='hang': send(id=msg['id'],result=dict(contents=text))
    elif method=='textDocument/definition':
        send(id=msg['id'],result=[dict(uri=d['uri'],range=dict(start=p['position']))])
    elif method=='textDocument/diagnostic':
        send(id=msg['id'],result=dict(kind='full',items=[dict(message=text)]))
    elif method=='$/cancelRequest': Path('cancelled').touch()
"#;

struct Fake {
    temp: tempfile::TempDir,
    worker: Worker,
    notices: mpsc::UnboundedReceiver<Value>,
    notify: Notify,
}
impl Fake {
    async fn start() -> Self {
        Self::with(&[&["-I", "fake.py"]]).await
    }
    async fn with(programs: &[&'static [&'static str]]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        tokio::fs::write(temp.path().join("fake.py"), FAKE)
            .await
            .unwrap();
        tokio::fs::write(temp.path().join("app.rs"), "disk")
            .await
            .unwrap();
        let (tx, notices) = mpsc::unbounded_channel();
        let worker = worker::start(Launch {
            root: tokio::fs::canonicalize(temp.path()).await.unwrap(),
            language: "rust",
            programs: programs
                .iter()
                .map(|&args| Installed {
                    binary: "python3",
                    executable: "python3".into(),
                    args,
                    pull: args.contains(&"pull"),
                })
                .collect(),
            search: std::env::var_os("PATH").unwrap(),
        });
        Self {
            temp,
            worker,
            notices,
            notify: Arc::new(move |n| tx.send(n).unwrap()),
        }
    }
    async fn query(&self, action: Action, text: &str, version: u32) -> Result<Value> {
        let mut req = request(self.temp.path(), action);
        req.text = Some(text.into());
        req.version = version;
        let uri = Url::from_file_path(&req.path).unwrap().into();
        let (reply, rx) = oneshot::channel();
        self.worker
            .tx
            .send(Job {
                req,
                uri,
                reply,
                notify: self.notify.clone(),
            })
            .await
            .unwrap();
        timeout(Duration::from_secs(9), rx)
            .await
            .unwrap()
            .unwrap_or(Err("LSP_STOPPED"))
    }
    async fn notice(&mut self) -> Value {
        timeout(Duration::from_secs(4), self.notices.recv())
            .await
            .unwrap()
            .unwrap()
    }
    async fn stop(self) {
        self.worker.stop.send(()).unwrap();
        self.worker.task.await.unwrap();
    }
}

#[tokio::test]
async fn initialize_diagnostics_completion_hover_definition_unsaved_utf16() {
    let mut fake = Fake::start().await;
    fake.query(Action::Sync, "中😀", 1).await.unwrap();
    assert_eq!(fake.notice().await, json!({"editor":"editor","version":1}));
    let items = fake.query(Action::Diagnostics, "", 1).await.unwrap();
    assert_eq!(items.as_array().unwrap().len(), 200);
    assert_eq!(items[0]["message"], "中😀");
    assert_eq!(
        fake.query(Action::Completion, "unsaved", 2).await.unwrap()[0]["label"],
        "unsaved"
    );
    assert_eq!(
        fake.query(Action::Hover, "unsaved", 2).await.unwrap()["contents"],
        "unsaved"
    );
    assert_eq!(
        fake.query(Action::Definition, "unsaved", 2).await.unwrap()["character"],
        3
    );
    assert_eq!(
        fake.query(Action::Sync, "old", 1).await.unwrap_err(),
        "LSP_STALE"
    );
    fake.stop().await;
}

#[tokio::test]
async fn crash_restarts_and_reopens_buffer() {
    let mut fake = Fake::start().await;
    assert_eq!(
        fake.query(Action::Hover, "crash", 1).await.unwrap_err(),
        "LSP_STOPPED"
    );
    fake.notice().await;
    fake.notice().await;
    assert_eq!(
        fake.query(Action::Hover, "crash", 1).await.unwrap()["contents"],
        "crash"
    );
    fake.stop().await;
}

#[tokio::test]
async fn timeout_and_explicit_cancellation() {
    let fake = Fake::start().await;
    assert_eq!(
        fake.query(Action::Hover, "hang", 1).await.unwrap_err(),
        "LSP_TIMEOUT"
    );
    let (reply, cancel) = tokio::join!(fake.query(Action::Hover, "hang", 1), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        fake.query(Action::Cancel, "", 1).await
    });
    cancel.unwrap();
    assert_eq!(reply.unwrap_err(), "LSP_CANCELLED");
    assert!(tokio::fs::try_exists(fake.temp.path().join("cancelled"))
        .await
        .unwrap());
    fake.stop().await;
}

#[tokio::test]
async fn falls_back_when_a_server_cannot_start_and_pulls_diagnostics() {
    let mut fake = Fake::with(&[&["-I", "fake.py", "refuse"], &["-I", "fake.py", "pull"]]).await;
    fake.query(Action::Sync, "one", 1).await.unwrap();
    assert_eq!(fake.notice().await["version"], 1);
    fake.query(Action::Sync, "two", 2).await.unwrap();
    assert_eq!(fake.notice().await["version"], 2);
    let items = fake.query(Action::Diagnostics, "", 2).await.unwrap();
    assert_eq!(items[0]["message"], "two");
    fake.stop().await;
}

#[test]
fn only_typescript_seven_serves_through_tsc() {
    let temp = tempfile::tempdir().unwrap();
    let package = temp.path().join("typescript");
    std::fs::create_dir_all(package.join("bin")).unwrap();
    let tsc = package.join("bin/tsc");
    std::fs::write(&tsc, "").unwrap();
    assert!(!tsc_serves_lsp(&tsc));
    for (version, expected) in [("5.9.3", false), ("7.0.2", true), ("10.1.0", true)] {
        let manifest = json!({"name":"typescript","version":version}).to_string();
        std::fs::write(package.join("package.json"), manifest).unwrap();
        assert_eq!(tsc_serves_lsp(&tsc), expected, "{version}");
    }
}

#[test]
fn accepts_a_worktree_inside_a_project_as_root() {
    let temp = tempfile::tempdir().unwrap();
    let tree = temp.path().join(".se/worktrees/feat");
    std::fs::create_dir_all(&tree).unwrap();
    let req = request(&tree, Action::Sync);
    std::fs::write(&req.path, "").unwrap();
    let reg = ProjectRegistry::new();
    assert_eq!(
        validate(&req, &reg, Some(temp.path())).unwrap_err(),
        OUTSIDE
    );
    std::fs::write(tree.join(".git"), "gitdir: elsewhere").unwrap();
    assert!(validate(&req, &reg, Some(temp.path())).is_ok());
}

#[tokio::test]
async fn closing_the_last_file_marks_a_server_idle() {
    let fake = Fake::start().await;
    fake.query(Action::Sync, "one", 1).await.unwrap();
    fake.query(Action::Diagnostics, "", 1).await.unwrap();
    assert!(!fake.worker.idle.load(Ordering::Relaxed));
    fake.query(Action::Close, "", 1).await.unwrap();
    // The reply to a second request proves that the first one is finished.
    fake.query(Action::Diagnostics, "", 1).await.unwrap();
    assert!(fake.worker.idle.load(Ordering::Relaxed));
    fake.stop().await;
}

#[tokio::test]
async fn a_full_registry_gives_up_only_a_server_without_open_files() {
    let mut workers = Workers::new();
    for index in 0..MAX_WORKERS {
        assert!(make_room(&mut workers).is_ok());
        let worker = worker::start(Launch {
            root: PathBuf::new(),
            language: "rust",
            programs: Vec::new(),
            search: OsString::new(),
        });
        workers.insert((PathBuf::from(index.to_string()), "rust"), worker);
    }
    assert_eq!(make_room(&mut workers), Err("LSP_BUSY"));
    let key = (PathBuf::from("7"), "rust");
    workers[&key].idle.store(true, Ordering::Relaxed);
    assert!(make_room(&mut workers).is_ok());
    assert_eq!(workers.len(), MAX_WORKERS - 1);
    assert!(!workers.contains_key(&key));
}
