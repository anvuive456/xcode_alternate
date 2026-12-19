use anyhow::{Context, Result, anyhow, bail};
use futures::{
    FutureExt,
    channel::{mpsc, oneshot},
};
use gpui_kit::BackgroundExecutor;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc as blocking,
    },
    thread,
    time::Duration,
};

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>;

pub struct Rpc {
    child: Option<Child>,
    outgoing: blocking::Sender<Value>,
    pending: Pending,
    next_id: AtomicU64,
}

impl Rpc {
    pub fn start(root: &Path, arguments: &[String]) -> Result<(Self, mpsc::UnboundedReceiver<Value>)> {
        let mut child = Command::new("xcrun")
            .arg("sourcekit-lsp")
            .args(arguments)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Could not launch SourceKit-LSP")?;
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (outgoing, messages) = blocking::channel::<Value>();
        let (events, incoming) = mpsc::unbounded();
        let pending = Pending::default();
        thread::spawn(move || {
            for message in messages {
                let bytes = message.to_string();
                if write!(stdin, "Content-Length: {}\r\n\r\n", bytes.len())
                    .and_then(|_| stdin.write_all(bytes.as_bytes()))
                    .and_then(|_| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        let responses = pending.clone();
        let reply = outgoing.clone();
        thread::spawn(move || {
            while let Ok(message) = read_message(&mut stdout) {
                if let Some(method) = message["method"].as_str() {
                    if let Some(id) = message.get("id") {
                        let response = match method {
                            "workspace/configuration" => {
                                let count =
                                    message["params"]["items"].as_array().map_or(0, Vec::len);
                                json!({"result": vec![Value::Null; count]})
                            }
                            "window/workDoneProgress/create"
                            | "workspace/diagnostic/refresh"
                            | "workspace/semanticTokens/refresh"
                            | "workspace/inlayHint/refresh" => {
                                let _ = events.unbounded_send(message.clone());
                                json!({"result": null})
                            }
                            _ => {
                                json!({"error":{"code":-32601,"message":"Client method unsupported"}})
                            }
                        };
                        let mut response = response;
                        response["jsonrpc"] = json!("2.0");
                        response["id"] = id.clone();
                        let _ = reply.send(response);
                    } else {
                        let _ = events.unbounded_send(message);
                    }
                } else if message["id"].as_u64() == Some(0) {
                    let _ = reply.send(json!({"jsonrpc":"2.0","method":"exit"}));
                } else if let Some(id) = message["id"].as_u64()
                    && let Some(sender) = responses.lock().unwrap().remove(&id)
                {
                    let result = if let Some(error) = message.get("error") {
                        Err(anyhow!("SourceKit-LSP: {error}"))
                    } else {
                        Ok(message["result"].clone())
                    };
                    let _ = sender.send(result);
                }
            }
            responses.lock().unwrap().clear();
        });
        Ok((
            Self {
                child: Some(child),
                outgoing,
                pending,
                next_id: AtomicU64::new(1),
            },
            incoming,
        ))
    }

    pub fn notify(&self, method: &str, params: Value) {
        let _ = self
            .outgoing
            .send(json!({"jsonrpc":"2.0","method":method,"params":params}));
    }

    pub fn request(
        &self,
        method: &str,
        params: Value,
        executor: &BackgroundExecutor,
    ) -> impl Future<Output = Result<Value>> + use<> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (send, receive) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, send);
        let guard = RequestGuard {
            id,
            pending: self.pending.clone(),
            outgoing: self.outgoing.clone(),
        };
        let sent = self
            .outgoing
            .send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .is_ok();
        let timeout = executor.timer(Duration::from_secs(30));
        async move {
            let _guard = guard;
            if !sent {
                bail!("SourceKit-LSP disconnected");
            }
            futures::select! {
                result = receive.fuse() => result.context("SourceKit-LSP disconnected")?,
                _ = timeout.fuse() => Err(anyhow!("SourceKit-LSP request timed out")),
            }
        }
    }
}

struct RequestGuard {
    id: u64,
    pending: Pending,
    outgoing: blocking::Sender<Value>,
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        if self.pending.lock().unwrap().remove(&self.id).is_some() {
            let _ = self.outgoing.send(json!({
                "jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":self.id}
            }));
        }
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        let _ = self
            .outgoing
            .send(json!({"jsonrpc":"2.0","id":0,"method":"shutdown"}));
        let Some(mut child) = self.child.take() else {
            return;
        };
        // Let SourceKit-LSP exit after acknowledging shutdown without blocking the editor.
        thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(1);
            while std::time::Instant::now() < deadline {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Err(_) => break,
                    Ok(None) => thread::sleep(Duration::from_millis(30)),
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}

fn read_message(input: &mut impl BufRead) -> Result<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if input.take(8192).read_line(&mut line)? == 0 {
            bail!("SourceKit-LSP closed stdout");
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("Content-Length")
        {
            length = Some(value.trim().parse::<usize>()?);
        }
    }
    let length = length.context("Missing LSP message length")?;
    if length > 32 * 1024 * 1024 {
        bail!("LSP message exceeds size limit");
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
