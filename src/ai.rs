//! Connects to the AI that translates: OpenAI or Gemini with a key of the user, or a
//! server on this computer such as Ollama or LM Studio. Only text goes out, and the models to
//! choose from always come from the service itself.
use crate::check;
use anyhow::{anyhow, bail, Context, Result};
use reqwest::{header::HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    future::Future,
    path::PathBuf,
    sync::{atomic::AtomicBool, Mutex},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    #[default]
    OpenAi,
    Gemini,
    Local,
}
impl Provider {
    pub const ALL: [Self; 3] = [Self::OpenAi, Self::Gemini, Self::Local];
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Google Gemini",
            Self::Local => "내 PC의 서버 · Ollama, LM Studio",
        }
    }
    /// The name its key is stored under.
    fn id(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Gemini => "gemini",
            Self::Local => "local",
        }
    }
    fn base(self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            Self::Local => "http://localhost:11434",
        }
    }
    /// Where the user gets a key and sees the prices.
    pub fn pages(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::OpenAi => Some((
                "https://platform.openai.com/api-keys",
                "https://developers.openai.com/api/docs/pricing",
            )),
            Self::Gemini => Some((
                "https://aistudio.google.com/apikey",
                "https://ai.google.dev/gemini-api/docs/pricing",
            )),
            Self::Local => None,
        }
    }
    /// How much thinking can be asked for. Not every model takes every step.
    pub fn efforts(self) -> &'static [Effort] {
        use Effort::*;
        match self {
            Self::OpenAi | Self::Local => &[Usual, Off, Low, Medium, High],
            Self::Gemini => &[Usual, Low, Medium, High],
        }
    }
    /// Subtitles in one request. Models at home have less room for text.
    pub fn lines(self) -> usize {
        match self {
            Self::Local => 12,
            _ => 40,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    /// Whatever the model does by itself; nothing is sent.
    #[default]
    Usual,
    Off,
    Low,
    Medium,
    High,
}
impl Effort {
    pub fn label(self) -> &'static str {
        match self {
            Self::Usual => "모델 기본값",
            Self::Off => "끄기",
            Self::Low => "적게",
            Self::Medium => "보통",
            Self::High => "많이",
        }
    }
    fn name(self) -> Option<&'static str> {
        match self {
            Self::Usual => None,
            Self::Off => Some("none"),
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
        }
    }
}
/// What is chosen for one provider. Each keeps its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub model: String,
    pub effort: Effort,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub provider: Provider,
    pub choices: BTreeMap<Provider, Choice>,
    /// Address of the server on this computer.
    pub server: String,
    /// Names, terms and tone the user wants.
    pub notes: String,
    /// Translate as soon as subtitles are extracted.
    pub auto: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            provider: Provider::default(),
            choices: BTreeMap::new(),
            server: Provider::Local.base().into(),
            notes: String::new(),
            auto: false,
        }
    }
}
impl Config {
    pub fn choice(&self) -> Choice {
        self.choices
            .get(&self.provider)
            .cloned()
            .unwrap_or_default()
    }
    pub fn choice_mut(&mut self) -> &mut Choice {
        self.choices.entry(self.provider).or_default()
    }
}
/// The address of a server the way people type it: without `http://` or with `/v1`.
fn address(typed: &str) -> Result<String> {
    let typed = typed.trim();
    let full = match typed.contains("://") {
        true => typed.to_string(),
        false => format!("http://{typed}"),
    };
    let url = reqwest::Url::parse(&full).ok();
    let url = url.filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
    if typed.is_empty() || url.is_none() {
        bail!("서버 주소를 확인하세요. 예: http://localhost:11434");
    }
    let full = full.trim_end_matches('/');
    Ok(full.strip_suffix("/v1").unwrap_or(full).into())
}

/// Keeps the keys out of the app's own files, which are copied and shared.
pub enum Keys {
    /// The Credential Manager of Windows or the keychain of macOS.
    System,
    /// Forgotten with the program, for tests.
    Memory(Mutex<BTreeMap<Provider, String>>),
}
impl Keys {
    fn entry(of: Provider) -> Result<keyring::Entry> {
        keyring::Entry::new("japanese-subtitle-ocr", of.id())
            .context("Windows 자격 증명 관리자를 열지 못했습니다.")
    }
    pub fn get(&self, of: Provider) -> Result<Option<String>> {
        match self {
            Self::Memory(all) => Ok(all.lock().unwrap().get(&of).cloned()),
            Self::System => match Self::entry(of)?.get_password() {
                Ok(key) => Ok(Some(key)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(e).context("저장한 API 키를 읽지 못했습니다."),
            },
        }
    }
    /// Stores a key, or removes it when it is blank.
    pub fn set(&self, of: Provider, key: &str) -> Result<()> {
        let key = key.trim();
        match self {
            Self::Memory(all) => {
                let mut all = all.lock().unwrap();
                all.remove(&of);
                if !key.is_empty() {
                    all.insert(of, key.into());
                }
            }
            Self::System if key.is_empty() => match Self::entry(of)?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(e) => return Err(e).context("API 키를 지우지 못했습니다."),
            },
            Self::System => Self::entry(of)?
                .set_password(key)
                .context("API 키를 저장하지 못했습니다.")?,
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub id: String,
    /// What the service calls it, if that is not the id.
    pub name: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub text: String,
    /// Tokens, which is what is paid for.
    pub input: u64,
    pub output: u64,
    /// The service would not answer because of the content.
    pub refused: bool,
}
/// The services list everything they have; these words mark what does not write text.
const OTHER_KINDS: &[&str] = &[
    "audio",
    "babbage",
    "banana",
    "computer",
    "dall",
    "davinci",
    "embed",
    "embedding",
    "embeddings",
    "image",
    "imagen",
    "instruct",
    "live",
    "lyria",
    "moderation",
    "realtime",
    "robotics",
    "sora",
    "transcribe",
    "tts",
    "veo",
    "whisper",
];
fn writes_text(id: &str) -> bool {
    !id.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| OTHER_KINDS.contains(&word.to_ascii_lowercase().as_str()))
}

/// One provider, ready to be asked.
pub struct Client {
    provider: Provider,
    choice: Choice,
    /// Names, terms and tone the user wants.
    notes: String,
    key: Option<String>,
    /// Without a slash at the end.
    base: String,
    http: reqwest::Client,
    /// Answers are kept here, so that work that was cut short goes on without paying twice.
    cache: Option<PathBuf>,
    /// Taken only when this goes away.
    runtime: Option<tokio::runtime::Runtime>,
    /// The first pause after a failure; it doubles from there.
    pause: Duration,
}
impl Drop for Client {
    fn drop(&mut self) {
        // Otherwise a name that cannot be looked up would hold up whoever cancelled.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}
/// What went wrong with a request, and whether trying again can help.
struct Failure {
    error: anyhow::Error,
    again: bool,
    /// When the service wants to be asked again.
    after: Option<Duration>,
}
impl Client {
    const TRIES: u32 = 5;
    /// The longest pause a service may ask for before it counts as out of quota.
    const LONGEST: Duration = Duration::from_secs(70);

    pub fn new(config: &Config, key: Option<String>) -> Result<Self> {
        let provider = config.provider;
        let local = provider == Provider::Local;
        let key = key.filter(|k| !k.trim().is_empty());
        if key.is_none() && !local {
            bail!(
                "{} API 키가 없습니다. 오른쪽 설정의 ‘AI 번역’에서 키를 저장하세요.",
                provider.label()
            );
        }
        let base = match local {
            true => address(&config.server)?,
            false => provider.base().into(),
        };
        let mut http = reqwest::Client::builder()
            // A key must not follow a redirect to somewhere else.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            // A model at home that runs on the processor needs its time.
            .timeout(Duration::from_secs(if local { 1800 } else { 600 }));
        if local {
            http = http.no_proxy();
        }
        Ok(Self {
            provider,
            choice: config.choice(),
            notes: config.notes.trim().into(),
            key,
            base,
            http: http.build().context("인터넷 연결을 준비하지 못했습니다.")?,
            cache: None,
            runtime: Some(
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?,
            ),
            pause: Duration::from_secs(2),
        })
    }
    /// Keeps answers in this folder.
    pub fn cached(mut self, folder: impl Into<PathBuf>) -> Self {
        self.cache = Some(folder.into());
        self
    }
    /// Asks another address, without long pauses, for tests.
    pub fn at(mut self, base: &str) -> Self {
        self.base = base.into();
        self.pause = Duration::from_millis(10);
        self
    }
    pub fn provider(&self) -> Provider {
        self.provider
    }
    pub fn model(&self) -> &str {
        self.choice.model.trim()
    }
    pub fn notes(&self) -> &str {
        &self.notes
    }
    /// Whether it shares the graphics card with the OCR model.
    pub fn is_local(&self) -> bool {
        self.provider == Provider::Local
    }
    /// Complains before any work is done if no model is chosen.
    pub fn with_model(self) -> Result<Self> {
        if self.model().is_empty() {
            bail!("번역할 모델을 고르지 않았습니다. 오른쪽 설정의 ‘AI 번역’에서 모델 목록을 불러와 고르세요.");
        }
        Ok(self)
    }
    /// Runs a request until it is done or the user cancels.
    fn run<T>(&self, cancel: &AtomicBool, work: impl Future<Output = Result<T>>) -> Result<T> {
        let runtime = self.runtime.as_ref().expect("taken only on drop");
        runtime.block_on(async {
            let mut work = std::pin::pin!(work);
            loop {
                match tokio::time::timeout(Duration::from_millis(100), work.as_mut()).await {
                    Ok(done) => return done,
                    Err(_) => check(cancel)?,
                }
            }
        })
    }
    /// A complaint in the user's words. What the service says comes along, but never the key.
    fn complaint(&self, status: u16, said: &str) -> anyhow::Error {
        let mut said = said.trim().to_string();
        if let Some(key) = &self.key {
            said = said.replace(key.trim(), "***");
        }
        let said: String = said.chars().take(300).collect();
        let who = self.provider.label();
        // Gemini calls a wrong key a bad request.
        let key = status == 400 && said.to_lowercase().contains("api key");
        let what = match status {
            _ if key || matches!(status, 401 | 403) => format!("{who}에서 API 키를 받아들이지 않았습니다. 키가 맞는지, 이 모델을 쓸 권한이 있는지 확인하세요."),
            402 => format!("{who} 잔액이 부족합니다."),
            404 => format!(
                "{who}에 ‘{}’ 모델이 없습니다. 모델 목록을 다시 불러와 고르세요.",
                self.choice.model
            ),
            429 => format!("{who} 사용 한도를 넘었습니다. 잠시 뒤 다시 하거나 한도와 잔액을 확인하세요."),
            500.. => format!("{who} 서버에 문제가 있습니다. 잠시 뒤 다시 하세요."),
            _ => format!("{who}에서 요청을 거절했습니다."),
        };
        anyhow!("{what} (HTTP {status}) {said}")
    }
    fn unreachable(&self, timed_out: bool) -> anyhow::Error {
        match (self.is_local(), timed_out) {
            (true, false) => anyhow!("{} 서버에 연결하지 못했습니다. Ollama나 LM Studio의 서버가 켜져 있는지, 주소가 맞는지 확인하세요.", self.base),
            (_, true) => anyhow!(
                "{}의 답을 기다리다 시간이 지났습니다.",
                self.provider.label()
            ),
            _ => anyhow!(
                "{}에 연결하지 못했습니다. 인터넷 연결을 확인하세요.",
                self.provider.label()
            ),
        }
    }
    fn failure(&self, status: StatusCode, headers: &HeaderMap, body: &str) -> Failure {
        let body: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        // Gemini wraps its complaint in a list.
        let error = &body.get(0).unwrap_or(&body)["error"];
        let said = error["message"].as_str().or(error.as_str()).unwrap_or("");
        let details = error["details"].as_array().into_iter().flatten();
        let after = headers
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.parse::<f64>().ok())
            .or_else(|| {
                let wait = details.filter_map(|d| d["retryDelay"].as_str()).next()?;
                wait.trim_end_matches('s').parse().ok()
            })
            .filter(|s| s.is_finite() && *s >= 0.)
            .map(|s| Duration::from_secs_f64(s.min(1e6)));
        let broke = error["code"] == "insufficient_quota";
        Failure {
            error: self.complaint(status.as_u16(), said),
            again: !broke
                && matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504 | 529)
                && after.is_none_or(|a| a <= Self::LONGEST),
            after,
        }
    }
    async fn once(&self, request: reqwest::RequestBuilder) -> Result<Value, Failure> {
        let lost = |e: reqwest::Error| Failure {
            error: self.unreachable(e.is_timeout()),
            // A server that is not running will not start by itself.
            again: !self.is_local() && !e.is_timeout(),
            after: None,
        };
        let answer = request.send().await.map_err(lost)?;
        let (status, headers) = (answer.status(), answer.headers().clone());
        let body = answer.text().await.map_err(lost)?;
        if !status.is_success() {
            return Err(self.failure(status, &headers, &body));
        }
        serde_json::from_str(&body).map_err(|_| Failure {
            error: anyhow!(
                "{}에서 알아볼 수 없는 답이 왔습니다. 주소가 맞는지 확인하세요.",
                self.provider.label()
            ),
            again: false,
            after: None,
        })
    }
    /// Sends a request, again if the service is busy.
    async fn send(&self, request: impl Fn() -> reqwest::RequestBuilder) -> Result<Value> {
        let mut pause = self.pause;
        for _ in 1..Self::TRIES {
            match self.once(request()).await {
                Err(failure) if failure.again => {
                    tokio::time::sleep(failure.after.unwrap_or(pause)).await;
                    pause *= 2;
                }
                done => return done.map_err(|f| f.error),
            }
        }
        self.once(request()).await.map_err(|f| f.error)
    }
    fn signed(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.key {
            Some(key) => request.bearer_auth(key.trim()),
            None => request,
        }
    }
    /// The models that can translate, as the service lists them now.
    pub fn models(&self, cancel: &AtomicBool) -> Result<Vec<Model>> {
        self.run(cancel, async {
            let mut found = match self.provider {
                Provider::Gemini => self.gemini_models().await?,
                Provider::OpenAi | Provider::Local => {
                    let path = if self.is_local() {
                        "/v1/models"
                    } else {
                        "/models"
                    };
                    let url = format!("{}{path}", self.base);
                    let list = self.send(|| self.signed(self.http.get(&url))).await?;
                    let ids = list["data"].as_array().into_iter().flatten();
                    ids.filter_map(|m| m["id"].as_str())
                        .map(|id| Model {
                            id: id.into(),
                            name: None,
                        })
                        .collect()
                }
            };
            found.retain(|m| writes_text(&m.id) || (self.is_local() && !m.id.contains("embed")));
            if found.is_empty() {
                bail!(match self.provider {
                    Provider::Local => "서버에 받아 둔 모델이 없습니다. Ollama나 LM Studio에서 모델을 먼저 받으세요.",
                    _ => "이 키로 쓸 수 있는 모델이 없습니다.",
                });
            }
            Ok(found)
        })
    }
    async fn gemini_models(&self) -> Result<Vec<Model>> {
        let mut found = Vec::new();
        let mut page = String::new();
        loop {
            let url = format!("{}/models?pageSize=1000&pageToken={page}", self.base);
            let key = self.key.as_deref().unwrap_or("").trim();
            let list = self
                .send(|| self.http.get(&url).header("x-goog-api-key", key))
                .await?;
            for m in list["models"].as_array().into_iter().flatten() {
                let methods = m["supportedGenerationMethods"].as_array();
                let writes = methods.is_some_and(|all| all.iter().any(|x| x == "generateContent"));
                let Some(id) = m["name"].as_str().filter(|_| writes) else {
                    continue;
                };
                found.push(Model {
                    id: id.trim_start_matches("models/").into(),
                    name: m["displayName"].as_str().map(Into::into),
                });
            }
            match list["nextPageToken"].as_str().filter(|t| !t.is_empty()) {
                Some(next) if next != page => page = next.into(),
                _ => return Ok(found),
            }
        }
    }
    fn stored(&self, system: &str, user: &str) -> Option<PathBuf> {
        let asked = json!([self.provider, self.base, self.choice, system, user]);
        let name = format!("{}.json", crate::sorted_key(&asked));
        self.cache.as_ref().map(|folder| folder.join(name))
    }
    /// The answer from before, which was paid for then.
    pub fn known(&self, system: &str, user: &str) -> Option<Reply> {
        let reply = crate::read_cache::<Reply>(&self.stored(system, user)?)?;
        Some(Reply {
            input: 0,
            output: 0,
            ..reply
        })
    }
    /// Remembers an answer that was of use. Another try may do better than one that was not.
    pub fn keep(&self, system: &str, user: &str, reply: &Reply) {
        if let (Some(file), Ok(text)) = (self.stored(system, user), serde_json::to_vec(reply)) {
            // Without it the next run only costs more.
            let _ = std::fs::create_dir_all(file.parent().unwrap())
                .and_then(|()| std::fs::write(file, text));
        }
    }
    /// Asks the model.
    pub fn ask(&self, system: &str, user: &str, cancel: &AtomicBool) -> Result<Reply> {
        self.run(cancel, async {
            match self.provider {
                Provider::OpenAi => self.ask_openai(system, user).await,
                Provider::Gemini | Provider::Local => self.ask_chat(system, user).await,
            }
        })
    }
    /// The Responses API, which every text model of OpenAI has.
    async fn ask_openai(&self, system: &str, user: &str) -> Result<Reply> {
        let mut body = json!({
            "model": self.model(),
            "instructions": system,
            "input": user,
            // Not to be kept there for later requests.
            "store": false,
        });
        if let Some(effort) = self.choice.effort.name() {
            body["reasoning"] = json!({ "effort": effort });
        }
        let url = format!("{}/responses", self.base);
        let answer = self
            .send(|| self.signed(self.http.post(&url)).json(&body))
            .await?;
        let parts = || {
            let items = answer["output"].as_array().into_iter().flatten();
            items.flat_map(|item| item["content"].as_array().into_iter().flatten())
        };
        let text = parts().filter(|p| p["type"] == "output_text");
        Ok(Reply {
            text: text.filter_map(|p| p["text"].as_str()).collect(),
            refused: parts().any(|p| p["type"] == "refusal")
                || answer["incomplete_details"]["reason"] == "content_filter",
            input: answer["usage"]["input_tokens"].as_u64().unwrap_or(0),
            output: answer["usage"]["output_tokens"].as_u64().unwrap_or(0),
        })
    }
    /// Chat Completions, which Gemini, Ollama and LM Studio offer as well.
    async fn ask_chat(&self, system: &str, user: &str) -> Result<Reply> {
        let mut body = json!({
            "model": self.model(),
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": user },
            ],
            "stream": false,
        });
        if let Some(effort) = self.choice.effort.name() {
            body["reasoning_effort"] = effort.into();
        }
        if self.is_local() {
            // Small models sometimes repeat themselves without end.
            body["max_tokens"] = 8192.into();
        }
        let path = match self.is_local() {
            true => "/v1/chat/completions",
            false => "/openai/chat/completions",
        };
        let url = format!("{}{path}", self.base);
        let answer = self
            .send(|| self.signed(self.http.post(&url)).json(&body))
            .await?;
        let choice = &answer["choices"][0];
        Ok(Reply {
            text: choice["message"]["content"].as_str().unwrap_or("").into(),
            refused: choice["finish_reason"] == "content_filter",
            input: answer["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
            output: answer["usage"]["completion_tokens"].as_u64().unwrap_or(0),
        })
    }
    /// Has Ollama give the graphics card back, which it would otherwise hold for minutes. Other
    /// servers do not know this request and ignore it.
    pub fn release(&self) {
        if self.is_local() {
            let url = format!("{}/api/generate", self.base);
            let body = json!({ "model": self.model(), "keep_alive": 0 });
            let request = self.signed(self.http.post(url)).json(&body);
            let request = request.timeout(Duration::from_secs(5));
            let _ = self.run(&AtomicBool::new(false), async { Ok(request.send().await?) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses_are_read_the_way_they_are_typed() {
        for typed in [
            "localhost:1234",
            " http://localhost:1234/ ",
            "http://localhost:1234/v1",
            "http://localhost:1234/v1/",
        ] {
            assert_eq!(address(typed).unwrap(), "http://localhost:1234", "{typed}");
        }
        assert_eq!(address("https://pc:8/x").unwrap(), "https://pc:8/x");
        for typed in ["", "  ", "ftp://localhost", "http://", "file:///etc"] {
            assert!(address(typed).is_err(), "{typed}");
        }
    }
    #[test]
    fn only_models_that_write_are_offered() {
        for id in [
            "gpt-6.3-astra",
            "gpt-6-luna",
            "gpt-5.5-pro",
            "gpt-4o-mini",
            "chat-latest",
            "gemini-helium",
            "gemini-4-carbon",
            "gemma-4-27b-it",
        ] {
            assert!(writes_text(id), "{id}");
        }
        for id in [
            "text-embedding-3-large",
            "gpt-image-2.6-flare",
            "gpt-realtime-2.1",
            "gpt-live-1.2",
            "whisper-1",
            "tts-1-hd",
            "gpt-4o-mini-tts",
            "omni-moderation-latest",
            "sora-2",
            "gpt-audio-1.5",
            "gpt-4o-transcribe",
            "gemini-live-1",
            "imagen-4.0-generate-001",
        ] {
            assert!(!writes_text(id), "{id}");
        }
    }
}
