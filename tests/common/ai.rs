//! A small server that plays the AI services.
#![allow(dead_code)]
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug)]
pub struct Asked {
    /// Method and path.
    pub line: String,
    pub headers: String,
    pub body: Value,
}
pub struct Fake {
    pub url: String,
    asked: Arc<Mutex<Vec<Asked>>>,
}
impl Fake {
    /// Answers each request with a status, extra headers and a body.
    pub fn new(answer: impl Fn(usize, &Asked) -> (u16, String, Value) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                let (mut headers, mut length) = (String::new(), 0);
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    let header = header.trim().to_ascii_lowercase();
                    if header.is_empty() {
                        break;
                    }
                    if let Some(n) = header.strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    headers += &header;
                    headers.push('\n');
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let line = line.trim().trim_end_matches(" HTTP/1.1").to_string();
                let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let request = Asked {
                    line,
                    headers,
                    body,
                };
                let number = {
                    let mut log = log.lock().unwrap();
                    log.push(request.clone());
                    log.len()
                };
                let (status, extra, body) = answer(number, &request);
                let body = body.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{extra}\r\n{body}",
                    body.len()
                );
            }
        });
        Self { url, asked }
    }
    pub fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }
}
pub fn ok(body: Value) -> (u16, String, Value) {
    (200, String::new(), body)
}
/// Translates every line it is asked for as the number of the request.
pub fn translator() -> Fake {
    Fake::new(|n, asked| {
        let Some(question) = asked.body["messages"][1]["content"].as_str() else {
            return ok(Value::Null);
        };
        let lines = question.split_once("Translate:\n").unwrap().1.lines();
        let lines = lines.map(|l| {
            let (number, text) = l.split_once(' ').unwrap();
            match text.contains("<c1>") {
                true => format!("{number} <c1>강조</c1>된 번역 {n}"),
                false => format!("{number} 번역 {n}"),
            }
        });
        let text = lines.collect::<Vec<_>>().join("\n");
        ok(json!({ "choices": [{ "message": { "content": text } }],
                   "usage": { "prompt_tokens": 5, "completion_tokens": 1 } }))
    })
}
