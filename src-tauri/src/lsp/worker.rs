use super::{protocol::Peer, *};
use tokio::time::{sleep, Instant};

const IDLE: Duration = Duration::from_secs(180);
const DEADLINE: Duration = Duration::from_secs(5);

struct Document {
    editor: String,
    version: u32,
    serial: u64,
    text: String,
    diagnostics: Value,
    notify: Notify,
}

impl Document {
    fn publish(&mut self, items: &[Value]) {
        self.diagnostics = Value::Array(
            items
                .iter()
                .take(200)
                .map(
                    |d| json!({"range":d["range"],"severity":d["severity"],"message":d["message"]}),
                )
                .collect(),
        );
        (self.notify)(json!({"editor":self.editor,"version":self.version}));
    }

    async fn open(&self, peer: &mut Peer, uri: &str, language: &str) -> Result<()> {
        let language = match language {
            "typescript" if uri.ends_with(".tsx") => "typescriptreact",
            "javascript" if uri.ends_with(".jsx") => "javascriptreact",
            other => other,
        };
        peer.send(
            json!({"method":"textDocument/didOpen","params":{"textDocument":{
                "uri":uri,"version":self.serial,"languageId":language,"text":self.text
            }}}),
        )
        .await
    }
}

struct Pending {
    job: Job,
    serial: u64,
    deadline: Instant,
}

#[derive(Default)]
struct Session {
    docs: HashMap<String, Document>,
    pending: HashMap<u64, Pending>,
    /// Outstanding diagnostic pulls: request id to document and its serial.
    pulls: HashMap<u64, (String, u64)>,
    serial: u64,
    ready: bool,
    idle: Arc<AtomicBool>,
}

pub(super) fn start(launch: Launch) -> Worker {
    let (tx, mut rx) = mpsc::channel(32);
    let (stop, stopped) = oneshot::channel();
    let idle = Arc::new(AtomicBool::new(false));
    let session = Session {
        idle: idle.clone(),
        ..Session::default()
    };
    let task = tokio::spawn(async move {
        tokio::select! {
            _ = stopped => {},
            _ = supervise(launch, session, &mut rx) => {},
        }
    });
    Worker {
        tx,
        stop,
        task,
        idle,
    }
}

async fn supervise(launch: Launch, mut session: Session, rx: &mut mpsc::Receiver<Job>) {
    let mut programs = launch.programs.iter().peekable();
    let mut attempt = 0;
    while let Some(program) = programs.peek() {
        log::debug!("[lsp] starting {} attempt={attempt}", program.binary);
        let Err(code) = session.run(&launch, program, rx).await else {
            return;
        };
        let server = program.binary;
        log::warn!("[lsp] disconnected server={server} code={code}");
        tracing::warn!(server, code, "lsp disconnected");
        session.pending.clear();
        session.pulls.clear();
        if !session.ready && programs.len() > 1 {
            programs.next();
            continue;
        }
        attempt += 1;
        if attempt > 2 {
            break;
        }
        sleep(Duration::from_millis(300 * attempt * attempt)).await;
    }
    // Keep a closed slot for a cooldown; edits cannot create a crash loop.
    rx.close();
    while let Some(job) = rx.recv().await {
        finish(job, Err("LSP_STOPPED"));
    }
    sleep(Duration::from_secs(60)).await;
}

fn finish(job: Job, value: Result<Value>) {
    if job.reply.send(value).is_err() {
        log::trace!("[lsp] caller gone");
    }
}

fn end(text: &str) -> Value {
    let line = text.bytes().filter(|b| *b == b'\n').count();
    let last = text.rsplit('\n').next().unwrap_or_default();
    json!({"line":line,"character":last.encode_utf16().count()})
}

impl Session {
    async fn run(
        &mut self,
        launch: &Launch,
        program: &Installed,
        rx: &mut mpsc::Receiver<Job>,
    ) -> Result<()> {
        self.ready = false;
        let mut peer = Peer::spawn(launch, program)?;
        timeout(Duration::from_secs(10), peer.initialize(&launch.root))
            .await
            .map_err(|_| "LSP_INIT_TIMEOUT")??;
        for (uri, doc) in &self.docs {
            doc.open(&mut peer, uri, launch.language).await?;
        }
        self.ready = true;
        self.pull(&mut peer).await?;
        let mut idle = Instant::now() + IDLE;
        loop {
            let next = self
                .pending
                .values()
                .map(|p| p.deadline)
                .min()
                .unwrap_or(idle);
            tokio::select! {
                msg = peer.recv() => self.receive(&mut peer, &launch.root, msg?).await?,
                job = rx.recv() => {
                    let Some(job) = job else { return Ok(()) };
                    if job.reply.is_closed() { continue; }
                    idle = Instant::now() + IDLE;
                    self.handle(&mut peer,launch.language,job).await?;
                    self.idle.store(self.docs.is_empty(), Ordering::Relaxed);
                }
                _ = tokio::time::sleep_until(next) => {
                    if Instant::now() >= idle { return Ok(()); }
                    self.cancel(&mut peer, |p| p.deadline <= Instant::now(), "LSP_TIMEOUT").await?;
                }
            }
        }
    }

    /// An edit can change what every open file reports, so ask for all of them.
    async fn pull(&mut self, peer: &mut Peer) -> Result<()> {
        if !peer.pull {
            return Ok(());
        }
        self.pulls.clear();
        for (uri, doc) in &self.docs {
            self.serial += 1;
            self.pulls.insert(self.serial, (uri.clone(), doc.serial));
            peer.send(json!({"id":self.serial,"method":"textDocument/diagnostic","params":{"textDocument":{"uri":uri}}})).await?;
        }
        Ok(())
    }

    async fn cancel(
        &mut self,
        peer: &mut Peer,
        matches: impl Fn(&Pending) -> bool,
        reason: &'static str,
    ) -> Result<()> {
        let ids: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| matches(p))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(p) = self.pending.remove(&id) {
                finish(p.job, Err(reason));
                peer.send(json!({"method":"$/cancelRequest","params":{"id":id}}))
                    .await?;
            }
        }
        Ok(())
    }

    async fn handle(&mut self, peer: &mut Peer, language: &str, mut job: Job) -> Result<()> {
        let uri = &job.uri;
        let req = &mut job.req;
        let existing = self.docs.get(uri).filter(|d| d.editor == req.editor);
        if req.action == Action::Cancel {
            self.cancel(
                peer,
                |p| p.job.uri == *uri && p.job.req.editor == req.editor && p.job.req.id == req.id,
                "LSP_CANCELLED",
            )
            .await?;
            finish(job, Ok(Value::Null));
            return Ok(());
        }
        if existing.is_some_and(|d| d.version > req.version) {
            finish(job, Err("LSP_STALE"));
            return Ok(());
        }
        match req.action {
            Action::Diagnostics => {
                let value = existing
                    .filter(|d| d.version == req.version)
                    .map(|d| d.diagnostics.clone())
                    .unwrap_or_default();
                finish(job, Ok(value));
                return Ok(());
            }
            Action::Close => {
                if existing.is_some() {
                    self.docs.remove(uri);
                    self.cancel(peer, |p| p.job.uri == *uri, "LSP_CANCELLED")
                        .await?;
                    peer.send(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}})).await?;
                }
                finish(job, Ok(Value::Null));
                return Ok(());
            }
            _ => {}
        }
        if existing.is_none_or(|d| d.version != req.version) {
            let Some(text) = req.text.take() else {
                finish(job, Err("LSP_NEEDS_TEXT"));
                return Ok(());
            };
            if self.docs.len() >= 64 && !self.docs.contains_key(uri) {
                finish(job, Err("LSP_BUSY"));
                return Ok(());
            }
            self.cancel(peer, |p| p.job.uri == *uri, "LSP_STALE")
                .await?;
            self.serial += 1;
            let doc = Document {
                editor: req.editor.clone(),
                version: req.version,
                text,
                serial: self.serial,
                notify: job.notify.clone(),
                diagnostics: Value::Null,
            };
            if let Some(previous) = self.docs.get(uri) {
                let mut change = json!({"text":doc.text});
                if peer.incremental {
                    change["range"] =
                        json!({"start":{"line":0,"character":0},"end":end(&previous.text)});
                }
                peer.send(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":self.serial},"contentChanges":[change]}})).await?;
            } else {
                doc.open(peer, uri, language).await?;
            }
            self.docs.insert(uri.clone(), doc);
        }
        let method = match req.action {
            Action::Completion => "textDocument/completion",
            Action::Hover => "textDocument/hover",
            Action::Definition => "textDocument/definition",
            _ => {
                finish(job, Ok(json!(true)));
                return self.pull(peer).await;
            }
        };
        let Some(pos) = req.position else {
            finish(job, Err("LSP_POSITION"));
            return Ok(());
        };
        if self.pending.len() >= 32 {
            finish(job, Err("LSP_BUSY"));
            return Ok(());
        }
        self.serial += 1;
        let id = self.serial;
        peer.send(json!({"id":id,"method":method,"params":{"textDocument":{"uri":uri},"position":{"line":pos.line,"character":pos.character}}})).await?;
        let serial = self.docs[uri].serial;
        req.text = None;
        self.pending.insert(
            id,
            Pending {
                job,
                serial,
                deadline: Instant::now() + DEADLINE,
            },
        );
        Ok(())
    }

    async fn receive(&mut self, peer: &mut Peer, root: &Path, mut msg: Value) -> Result<()> {
        if msg["method"] == "textDocument/publishDiagnostics" {
            let params = &msg["params"];
            let Some(uri) = params["uri"].as_str() else {
                return Ok(());
            };
            if let Some(doc) = self.docs.get_mut(uri) {
                if params["version"].as_u64().is_some_and(|v| v != doc.serial) {
                    return Ok(());
                }
                if let Some(items) = params["diagnostics"].as_array() {
                    doc.publish(items);
                }
            }
        } else if msg.get("method").is_some() {
            peer.answer(&msg).await?;
        } else if let Some((uri, serial)) = msg["id"].as_u64().and_then(|id| self.pulls.remove(&id))
        {
            let doc = self.docs.get_mut(&uri).filter(|d| d.serial == serial);
            if let (Some(doc), Some(items)) = (doc, msg["result"]["items"].as_array()) {
                doc.publish(items);
            } else if msg.get("error").is_some() {
                log::debug!("[lsp] diagnostic pull failed");
            }
        } else if let Some(p) = msg["id"].as_u64().and_then(|id| self.pending.remove(&id)) {
            let result = msg["result"].take();
            let value = if self
                .docs
                .get(&p.job.uri)
                .is_none_or(|d| d.serial != p.serial)
            {
                Err("LSP_STALE")
            } else if msg.get("error").is_some() {
                Err("LSP_REQUEST_FAILED")
            } else if p.job.req.action == Action::Definition {
                protocol::definition(root, result).await
            } else {
                Ok(result)
            };
            finish(p.job, value);
        }
        Ok(())
    }
}
