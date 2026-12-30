//! The OCR model, which runs in a Python process of its own.
use crate::{
    cache::sorted_key,
    process::{check, command, install_hint, packaged, terminate_process},
    Settings,
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Recognition {
    pub text: String,
    pub elapsed_ms: f64,
    pub confidence: Option<f32>,
    pub model: String,
    pub revision: String,
    pub device: String,
}
/// What the process says about some pictures: their texts, and what holds for each of them.
#[derive(Deserialize)]
struct Texts {
    texts: Vec<String>,
    elapsed_ms: f64,
    confidence: Option<f32>,
    model: String,
    revision: String,
    device: String,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Capabilities {
    pub input: String,
    pub gpu: bool,
    pub confidence: bool,
    pub max_concurrency: u32,
    pub internal_grayscale: bool,
    pub multiline_reliable: bool,
}
pub trait OcrBackend {
    fn capabilities(&self) -> Capabilities;
    fn identity(&self) -> String;
    fn recognize(&mut self, image: &Path, c: &AtomicBool) -> Result<Recognition>;
    /// How many pictures it reads faster at once than one by one.
    fn together(&self) -> usize {
        1
    }
    /// Reads some pictures, not more than `together`. The answers have the same order.
    fn recognize_all(&mut self, images: &[PathBuf], c: &AtomicBool) -> Result<Vec<Recognition>> {
        images.iter().map(|i| self.recognize(i, c)).collect()
    }
    /// False once the backend has failed and has to be loaded again.
    fn usable(&self) -> bool {
        true
    }
}
pub struct Worker {
    child: Child,
    input: ChildStdin,
    rx: Receiver<String>,
    id: u64,
    /// Last request the process has replied to.
    answered: u64,
    usable: bool,
    pub info: serde_json::Value,
}
impl Worker {
    /// Whether the process is still there.
    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
    pub fn start(s: &Settings, c: &AtomicBool) -> Result<Self> {
        check(c)?;
        // A bare `python` would start whatever Windows finds, often only a link to its store.
        if packaged() && !Path::new(s.python_executable()).is_file() {
            bail!(install_hint("Python", true));
        }
        fs::create_dir_all(".cache")?;
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(".cache/worker.log")?;
        let mut child = command(s.python_executable())
            .arg("-u")
            .arg(&s.worker)
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log))
            .spawn()
            .with_context(|| install_hint("Python", packaged()))?;
        let input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut w = Self {
            child,
            input,
            rx,
            id: 0,
            answered: 0,
            usable: true,
            info: serde_json::Value::Null,
        };
        w.info = w.rpc(
            serde_json::json!({"op":"init","model":s.model,"revision":s.revision,"device":s.device,"max_pixels":s.vl_max_pixels,"max_new_tokens":s.vl_max_tokens,"detect":s.detect_text && s.beside_paddle(),"outlined_only":s.outlined_only}),
            c,
            1800,
        )?;
        let _: Capabilities = serde_json::from_value(w.info["capabilities"].clone())
            .context("Invalid OCR capabilities")?;
        Ok(w)
    }
    fn rpc(
        &mut self,
        mut req: serde_json::Value,
        c: &AtomicBool,
        timeout: u64,
    ) -> Result<serde_json::Value> {
        // Every way out except an answer or a first cancellation leaves the process unreliable.
        self.usable = false;
        self.id += 1;
        req["id"] = self.id.into();
        writeln!(self.input, "{req}")?;
        self.input.flush()?;
        let start = Instant::now();
        loop {
            if c.load(Ordering::Relaxed) {
                // Loading the model takes far longer than the one image in progress, so let it
                // finish; the next request drops its answer. If an earlier cancelled image is
                // still unanswered too, the process is stuck.
                if self.id - self.answered == 1 {
                    self.usable = true;
                } else {
                    terminate_process(&mut self.child);
                }
                bail!("Cancelled");
            }
            if start.elapsed() > Duration::from_secs(timeout) {
                terminate_process(&mut self.child);
                bail!("OCR timed out; reload worker");
            }
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => {
                    let v: serde_json::Value =
                        serde_json::from_str(&line).context("Invalid JSON from OCR worker")?;
                    match v["id"].as_u64() {
                        Some(id) if id == self.id => self.answered = id,
                        Some(id) if self.answered < id && id < self.id => {
                            self.answered = id;
                            continue;
                        }
                        _ => bail!("OCR response ID mismatch"),
                    }
                    if v["ok"] != true {
                        bail!("OCR: {}", v["error"]);
                    }
                    self.usable = true;
                    return Ok(v["result"].clone());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("OCR worker exited unexpectedly")
                }
                Err(_) => {}
            }
        }
    }
}
impl OcrBackend for Worker {
    fn capabilities(&self) -> Capabilities {
        serde_json::from_value(self.info["capabilities"].clone())
            .expect("validated worker capabilities")
    }
    fn identity(&self) -> String {
        format!(
            "{}:{}:{}:worker-v2:{}",
            self.info["model"],
            self.info["revision"],
            self.info["device"],
            sorted_key(&self.info["inference"])
        )
    }
    fn recognize(&mut self, image: &Path, c: &AtomicBool) -> Result<Recognition> {
        let mut answers = self.recognize_all(&[image.into()], c)?;
        Ok(answers.remove(0))
    }
    fn together(&self) -> usize {
        let together = self.info["capabilities"]["together"].as_u64();
        together.map_or(1, |n| n.clamp(1, 32) as usize)
    }
    fn recognize_all(&mut self, images: &[PathBuf], c: &AtomicBool) -> Result<Vec<Recognition>> {
        let paths: Vec<_> = images
            .iter()
            .map(fs::canonicalize)
            .collect::<Result<_, _>>()?;
        // A repetition loop plus its block-by-block retry takes ~40s per generation.
        let answer = self.rpc(serde_json::json!({"op":"ocr","images":paths}), c, 600)?;
        let read: Texts = serde_json::from_value(answer)?;
        if read.texts.len() != images.len() {
            bail!(
                "OCR: {} answers for {} pictures",
                read.texts.len(),
                images.len()
            );
        }
        let one = |text| Recognition {
            text,
            elapsed_ms: read.elapsed_ms,
            confidence: read.confidence,
            model: read.model.clone(),
            revision: read.revision.clone(),
            device: read.device.clone(),
        };
        Ok(read.texts.into_iter().map(one).collect())
    }
    fn usable(&self) -> bool {
        self.usable
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = writeln!(self.input, "{{\"id\":0,\"op\":\"shutdown\"}}");
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(300) {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        terminate_process(&mut self.child);
    }
}
