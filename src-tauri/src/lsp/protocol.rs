//! Bounded stdio framing. Only the reader task consumes stdout: losing a
//! select! race while processing a keystroke must never discard half a frame.
use super::*;
use std::process::Stdio;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

const MAX_FRAME: usize = 4 * 1024 * 1024;
const INVALID: &str = "LSP_INVALID_FRAME";

pub(super) async fn read_frame(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Value> {
    let mut header = Vec::new();
    let mut length = None;
    loop {
        let start = header.len();
        let n = (&mut *reader)
            .take(8192 - start as u64)
            .read_until(b'\n', &mut header)
            .await
            .map_err(|_| INVALID)?;
        if n == 0 {
            return Err("LSP_EOF");
        }
        let line = std::str::from_utf8(&header[start..])
            .map_err(|_| INVALID)?
            .trim();
        if line.is_empty() {
            break;
        }
        let (key, value) = line.split_once(':').ok_or(INVALID)?;
        if key.eq_ignore_ascii_case("Content-Length") {
            length = Some(value.trim().parse::<usize>().map_err(|_| INVALID)?);
        }
    }
    let mut buf = vec![0; length.filter(|n| *n <= MAX_FRAME).ok_or(INVALID)?];
    reader.read_exact(&mut buf).await.map_err(|_| INVALID)?;
    serde_json::from_slice(&buf).map_err(|_| INVALID)
}

pub(super) struct Peer {
    child: Child,
    input: ChildStdin,
    output: mpsc::Receiver<Value>,
    reader: tokio::task::JoinHandle<()>,
    pub incremental: bool,
    pub pull: bool,
    /// npm starts servers through a `.cmd` file, so the child is only a wrapper.
    #[cfg(windows)]
    _job: Option<crate::pty::windows::KillOnCloseJob>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.reader.abort();
        // TypeScript and other servers can start additional worker processes.
        #[cfg(unix)]
        if let Some(id) = self.child.id() {
            // SAFETY: the unreaped child is the leader of its own process group.
            if unsafe { libc::kill(-(id as i32), libc::SIGKILL) } != 0 {
                log::debug!("[lsp] process group already closed");
            }
        }
        // kill_on_drop is the cross-platform backstop; Tokio reaps the child.
    }
}

impl Peer {
    pub fn spawn(launch: &Launch, program: &Installed) -> Result<Self> {
        let mut cmd = Command::new(&program.executable);
        cmd.args(program.args)
            .current_dir(&launch.root)
            .env("PATH", &launch.search)
            .env("RUSTUP_AUTO_INSTALL", "0")
            .env("GOTOOLCHAIN", "local")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let mut child = cmd.spawn().map_err(|_| "LSP_SPAWN_FAILED")?;
        #[cfg(windows)]
        let job = child.raw_handle().and_then(|process| {
            // SAFETY: the child was just started and keeps this handle open.
            unsafe { crate::pty::windows::KillOnCloseJob::assign(process) }
        });
        let input = child.stdin.take().ok_or("LSP_STDIN")?;
        let mut stdout = BufReader::new(child.stdout.take().ok_or("LSP_STDOUT")?);
        let (tx, output) = mpsc::channel(8);
        let reader = tokio::spawn(async move {
            while let Ok(frame) = read_frame(&mut stdout).await {
                if tx.send(frame).await.is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            input,
            output,
            reader,
            incremental: false,
            pull: program.pull,
            #[cfg(windows)]
            _job: job,
        })
    }

    pub async fn recv(&mut self) -> Result<Value> {
        self.output.recv().await.ok_or("LSP_DISCONNECTED")
    }

    pub async fn send(&mut self, mut message: Value) -> Result<()> {
        message["jsonrpc"] = json!("2.0");
        let data = serde_json::to_vec(&message).map_err(|_| INVALID)?;
        if data.len() > MAX_FRAME {
            return Err(INVALID);
        }
        let header = format!("Content-Length: {}\r\n\r\n", data.len());
        timeout(Duration::from_secs(2), async {
            self.input.write_all(header.as_bytes()).await?;
            self.input.write_all(&data).await
        })
        .await
        .map_err(|_| "LSP_WRITE_TIMEOUT")?
        .map_err(|_| "LSP_BROKEN_PIPE")
    }

    pub async fn answer(&mut self, msg: &Value) -> Result<()> {
        let Some(id) = msg.get("id") else {
            return Ok(());
        };
        let response = match msg["method"].as_str() {
            Some("workspace/configuration") => {
                let count = msg["params"]["items"]
                    .as_array()
                    .map_or(0, |a| a.len().min(256));
                json!({"id":id,"result":vec![Value::Null;count]})
            }
            _ => json!({"id":id,"error":{"code":-32601,"message":"Unsupported"}}),
        };
        self.send(response).await
    }

    pub async fn initialize(&mut self, root: &Path) -> Result<()> {
        let uri = Url::from_directory_path(root).map_err(|_| OUTSIDE)?;
        self.send(json!({"id":0,"method":"initialize","params":{
            "processId":std::process::id(),"rootUri":uri.as_str(),
            "workspaceFolders":[{"uri":uri.as_str(),"name":"project"}],
            "capabilities":{"general":{"positionEncodings":["utf-16"]},
                "textDocument":{"publishDiagnostics":{"versionSupport":true},
                "hover":{"contentFormat":["plaintext","markdown"]},
                "completion":{"completionItem":{"snippetSupport":false}}}}
        }}))
        .await?;
        loop {
            let msg = self.recv().await?;
            if msg.get("method").is_some() {
                self.answer(&msg).await?;
                continue;
            }
            if msg["id"] != 0 {
                continue;
            }
            let caps = &msg["result"]["capabilities"];
            if !caps.is_object() {
                return Err("LSP_INIT_FAILED");
            }
            // CodeMirror offsets and the LSP default are both UTF-16 code units.
            if caps["positionEncoding"]
                .as_str()
                .is_some_and(|s| s != "utf-16")
            {
                return Err("LSP_ENCODING");
            }
            let sync = &caps["textDocumentSync"];
            self.incremental = sync == 2 || sync["change"] == 2;
            return self.send(json!({"method":"initialized","params":{}})).await;
        }
    }
}

pub(super) async fn definition(root: &Path, result: Value) -> Result<Value> {
    let target = result
        .as_array()
        .and_then(|list| list.first())
        .unwrap_or(&result);
    let Some(uri) = target
        .get("uri")
        .or_else(|| target.get("targetUri"))
        .and_then(Value::as_str)
    else {
        return Ok(Value::Null);
    };
    let url = Url::parse(uri).map_err(|_| OUTSIDE)?;
    if url.scheme() != "file" || url.host().is_some() {
        return Err(OUTSIDE);
    }
    let path = url.to_file_path().map_err(|_| OUTSIDE)?;
    let path = tokio::fs::canonicalize(path).await.map_err(|_| OUTSIDE)?;
    if !path.starts_with(root) || !tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_file()) {
        return Err(OUTSIDE);
    }
    let range = target
        .get("targetSelectionRange")
        .unwrap_or(&target["range"]);
    let position: Position = serde_json::from_value(range["start"].clone()).map_err(|_| INVALID)?;
    Ok(json!({"path":path,"line":position.line,"character":position.character}))
}
