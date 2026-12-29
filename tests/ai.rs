//! Checks what goes over the wire, against a small server that plays the services.
use japanese_subtitle_ocr::{ai::*, ai_translate, Segment};
use serde_json::{json, Value};
use std::{
    net::TcpListener,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
#[path = "common/ai.rs"]
mod fake;
use fake::{ok, translator, Fake};

fn config(provider: Provider, effort: Effort) -> Config {
    let mut config = Config {
        provider,
        ..Default::default()
    };
    *config.choice_mut() = Choice {
        model: "some-model".into(),
        effort,
    };
    config
}
const KEY: &str = "sk-very-secret";
fn client(provider: Provider, effort: Effort, fake: &Fake) -> Client {
    let client = Client::new(&config(provider, effort), Some(format!(" {KEY}\n"))).unwrap();
    client.at(&fake.url)
}
fn go() -> AtomicBool {
    AtomicBool::new(false)
}

#[test]
fn openai_is_asked_without_being_told_to_remember() {
    let fake = Fake::new(|_, _| {
        ok(json!({
            "status": "completed",
            "output": [
                { "type": "reasoning", "summary": [] },
                { "type": "message", "content": [{ "type": "output_text", "text": "[1] 안녕" }] },
            ],
            "usage": { "input_tokens": 12, "output_tokens": 3 },
        }))
    });
    let ai = client(Provider::OpenAi, Effort::Low, &fake);
    let reply = ai.ask("규칙", "질문", &go()).unwrap();
    let expected = Reply {
        text: "[1] 안녕".into(),
        input: 12,
        output: 3,
        refused: false,
    };
    assert_eq!(reply, expected);
    let asked = &fake.asked()[0];
    assert_eq!(asked.line, "POST /responses");
    assert!(asked
        .headers
        .contains(&format!("authorization: bearer {KEY}\n")));
    let body = json!({
        "model": "some-model", "instructions": "규칙", "input": "질문", "store": false,
        "reasoning": { "effort": "low" },
    });
    assert_eq!(asked.body, body);
}
#[test]
fn gemini_and_a_server_at_home_speak_the_same_way() {
    let answer = json!({
        "choices": [{ "finish_reason": "stop", "message": { "content": "[1] 안녕" } }],
        "usage": { "prompt_tokens": 7, "completion_tokens": 2 },
    });
    let messages = json!([
        { "role": "system", "content": "규칙" },
        { "role": "user", "content": "질문" },
    ]);
    let fake = Fake::new(move |_, _| ok(answer.clone()));
    let gemini = client(Provider::Gemini, Effort::Usual, &fake);
    let reply = gemini.ask("규칙", "질문", &go()).unwrap();
    assert_eq!(
        (reply.text.as_str(), reply.input, reply.output),
        ("[1] 안녕", 7, 2)
    );
    let mut home = config(Provider::Local, Effort::Off);
    home.server = format!("{}/v1/", fake.url);
    let home = Client::new(&home, None).unwrap();
    home.ask("규칙", "질문", &go()).unwrap();
    home.release();
    let asked = fake.asked();
    assert_eq!(asked[0].line, "POST /openai/chat/completions");
    assert!(asked[0]
        .headers
        .contains(&format!("authorization: bearer {KEY}\n")));
    let body = json!({ "model": "some-model", "messages": messages, "stream": false });
    assert_eq!(asked[0].body, body);
    assert_eq!(asked[1].line, "POST /v1/chat/completions");
    assert!(!asked[1].headers.contains("authorization"));
    assert_eq!(asked[1].body["reasoning_effort"], "none");
    assert_eq!(asked[2].line, "POST /api/generate");
    assert_eq!(
        asked[2].body,
        json!({ "model": "some-model", "keep_alive": 0 })
    );
}
#[test]
fn a_refusal_is_told_from_an_answer() {
    let fake = Fake::new(|_, asked| {
        ok(match asked.line.as_str() {
            "POST /responses" => json!({ "output": [
                { "type": "message", "content": [{ "type": "refusal", "refusal": "no" }] },
            ] }),
            _ => json!({ "choices": [{ "finish_reason": "content_filter", "message": {} }] }),
        })
    });
    for provider in [Provider::OpenAi, Provider::Gemini] {
        let ai = client(provider, Effort::Usual, &fake);
        let reply = ai.ask("규칙", "질문", &go()).unwrap();
        assert!(reply.refused && reply.text.is_empty(), "{provider:?}");
    }
}
fn ids(models: Vec<Model>) -> Vec<String> {
    models.into_iter().map(|m| m.id).collect()
}
#[test]
fn the_models_come_from_the_service() {
    let fake = Fake::new(|_, _| {
        ok(json!({ "object": "list", "data": [
            { "id": "gpt-9-nova" }, { "id": "gpt-image-9" }, { "id": "nomic-embed-text:latest" },
            { "id": "whisper-1" }, { "id": "gpt-6-luna" },
        ] }))
    });
    let openai = client(Provider::OpenAi, Effort::Usual, &fake);
    assert_eq!(
        ids(openai.models(&go()).unwrap()),
        ["gpt-9-nova", "gpt-6-luna"]
    );
    let home = client(Provider::Local, Effort::Usual, &fake);
    // Names at home are up to the user, so only those for searching are left out.
    let expected = ["gpt-9-nova", "gpt-image-9", "whisper-1", "gpt-6-luna"];
    assert_eq!(ids(home.models(&go()).unwrap()), expected);
    let lines: Vec<_> = fake.asked().into_iter().map(|a| a.line).collect();
    assert_eq!(lines, ["GET /models", "GET /v1/models"]);

    let fake = Fake::new(|n, _| {
        let model = |id: &str, method: &str| {
            json!({ "name": format!("models/{id}"), "displayName": id.to_uppercase(),
                    "supportedGenerationMethods": [method] })
        };
        match n {
            1 => ok(json!({ "nextPageToken": "zwei", "models": [
                model("gemini-helium", "generateContent"),
                model("gemini-live-1", "generateContent"),
                model("gemini-embedding-2", "embedContent"),
            ] })),
            _ => ok(json!({ "models": [model("gemini-next", "generateContent")] })),
        }
    });
    let gemini = client(Provider::Gemini, Effort::Usual, &fake);
    let found = gemini.models(&go()).unwrap();
    assert_eq!(found[0].name.as_deref(), Some("GEMINI-HELIUM"));
    assert_eq!(ids(found), ["gemini-helium", "gemini-next"]);
    let asked = fake.asked();
    assert!(asked[0]
        .headers
        .contains(&format!("x-goog-api-key: {KEY}\n")));
    // A key in an address would end up in logs.
    assert!(asked.iter().all(|a| !a.line.contains(KEY)));
    assert!(asked[1].line.ends_with("pageToken=zwei"));
}
#[test]
fn a_busy_service_is_asked_again_but_not_one_that_says_no() {
    let error =
        |message: &str, code: &str| json!({ "error": { "message": message, "code": code } });
    let answer = json!({ "output": [{ "content": [{ "type": "output_text", "text": "네" }] }] });
    let busy = error("slow down", "rate_limit");
    let fake = Fake::new(move |n, _| match n {
        1 => (429, "retry-after: 0\r\n".into(), busy.clone()),
        2 => (503, String::new(), Value::Null),
        _ => ok(answer.clone()),
    });
    let ai = client(Provider::OpenAi, Effort::Usual, &fake);
    assert_eq!(ai.ask("a", "b", &go()).unwrap().text, "네");
    assert_eq!(fake.asked().len(), 3);
    // Neither a wrong key nor an empty account gets better by asking again. What the service
    // says is shown, but not the key it may repeat.
    let cases = [
        (
            401,
            format!("Incorrect API key: {KEY}"),
            "invalid_api_key",
            "API 키",
        ),
        (429, "no credit".into(), "insufficient_quota", "한도"),
        (404, "no such model".into(), "model_not_found", "some-model"),
        (400, "bad effort".into(), "unsupported", "bad effort"),
        (400, "Please pass a valid API key".into(), "", "권한"),
    ];
    for (status, said, code, told) in cases {
        let body = error(&said, code);
        let fake = Fake::new(move |_, _| (status, String::new(), body.clone()));
        for provider in [Provider::OpenAi, Provider::Gemini] {
            let ai = client(provider, Effort::Usual, &fake);
            let e = format!("{:#}", ai.ask("a", "b", &go()).unwrap_err());
            assert!(e.contains(told) && !e.contains(KEY), "{e}");
        }
        assert_eq!(fake.asked().len(), 2, "{status}");
    }
    // A quota that returns tomorrow is not waited for.
    let body =
        json!([{ "error": { "message": "per day", "details": [{ "retryDelay": "40000s" }] } }]);
    let fake = Fake::new(move |_, _| (429, String::new(), body.clone()));
    let ai = client(Provider::Gemini, Effort::Usual, &fake);
    let e = format!("{:#}", ai.ask("a", "b", &go()).unwrap_err());
    assert!(e.contains("per day"), "{e}");
    assert_eq!(fake.asked().len(), 1);
}
#[test]
fn the_key_does_not_follow_a_redirect() {
    let other = Fake::new(|_, _| ok(Value::Null));
    let to = format!("location: {}/x\r\n", other.url);
    let fake = Fake::new(move |_, _| (307, to.clone(), Value::Null));
    for provider in Provider::ALL {
        let ai = client(provider, Effort::Usual, &fake);
        assert!(ai.ask("a", "b", &go()).is_err());
        assert!(ai.models(&go()).is_err());
    }
    assert!(other.asked().is_empty());
}
#[test]
fn waiting_can_be_cancelled_and_a_missing_server_is_explained() {
    // It takes requests but never answers.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", silent.local_addr().unwrap());
    for provider in Provider::ALL {
        let ai = Client::new(&config(provider, Effort::Usual), Some("k".into()));
        let ai = ai.unwrap().at(&url);
        let cancel = Arc::new(AtomicBool::new(false));
        let later = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            later.store(true, Ordering::Relaxed);
        });
        let start = Instant::now();
        assert!(ai.ask("a", "b", &cancel).is_err());
        drop(ai);
        assert!(start.elapsed() < Duration::from_secs(2), "{provider:?}");
    }
    drop(silent);
    let ai = Client::new(&config(Provider::Local, Effort::Usual), None);
    let e = ai.unwrap().at(&url).models(&go()).unwrap_err().to_string();
    assert!(e.contains(&url) && e.contains("Ollama"), "{e}");
}
#[test]
fn nothing_starts_without_a_key_or_a_model() {
    let blank = Config::default();
    for key in [None, Some("  ".into())] {
        let e = Client::new(&blank, key).err().unwrap().to_string();
        assert!(e.contains("API 키"), "{e}");
    }
    let ai = Client::new(&blank, Some("k".into())).unwrap();
    let e = ai.with_model().err().unwrap().to_string();
    assert!(e.contains("모델"), "{e}");
    // What is stored for the next start never has a key in it.
    let keys = Keys::Memory(Default::default());
    keys.set(Provider::OpenAi, " abc \n").unwrap();
    assert_eq!(keys.get(Provider::OpenAi).unwrap().as_deref(), Some("abc"));
    assert_eq!(keys.get(Provider::Gemini).unwrap(), None);
    keys.set(Provider::OpenAi, "").unwrap();
    assert_eq!(keys.get(Provider::OpenAi).unwrap(), None);
    let stored = serde_json::to_value(config(Provider::Gemini, Effort::Low)).unwrap();
    let mut fields: Vec<_> = stored.as_object().unwrap().keys().cloned().collect();
    fields.sort();
    assert_eq!(fields, ["auto", "choices", "notes", "provider", "server"]);
    let back: Config = serde_json::from_value(stored).unwrap();
    assert_eq!(back, config(Provider::Gemini, Effort::Low));
}

fn rows(texts: &[&str]) -> Vec<Segment> {
    let row = |(i, text): (usize, &&str)| {
        serde_json::from_value(json!({
            "start": i, "end": i + 1, "text": text, "model": "m", "revision": "r",
            "review": false, "frame": format!("f{i}"), "crop": format!("c{i}"),
            "elapsed_ms": 0., "confidence": null, "observations": 1
        }))
        .unwrap()
    };
    texts.iter().enumerate().map(row).collect()
}
#[test]
fn a_table_is_translated_and_again_from_the_japanese() {
    let folder = tempfile::tempdir().unwrap();
    let fake = translator();
    let mut wanted = config(Provider::Local, Effort::Usual);
    wanted.notes = " 아카 = 빨강\n".into();
    let ai = Client::new(&wanted, None).unwrap();
    let ai = ai.at(&fake.url).cached(folder.path());
    let mut table = rows(&["赤い花", "이미 한국어", "二行\n目", ""]);
    table[0].accents = serde_json::from_value(json!([
        { "text": "赤い", "colors": { "fill": [255, 0, 0], "outline": [0, 0, 0] } }
    ]))
    .unwrap();
    let before = table.clone();
    let translate = |rows: &[Segment], chosen: Option<&[usize]>| {
        ai_translate::translate(&ai, rows, chosen, &go(), |_| {})
    };
    let done = translate(&table, None);
    assert!(done.error.is_none());
    assert_eq!((done.translated, done.left, done.tokens), (2, 0, (5, 1)));
    let texts: Vec<_> = done.rows.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(texts, ["강조된 번역 1", "이미 한국어", "번역 1", ""]);
    // The coloured word took its colour along, and nothing but the text has changed.
    assert_eq!(done.rows[0].accents[0].text, "강조");
    for (old, new) in before.iter().zip(&done.rows) {
        assert_eq!(
            (old.start, old.end, &old.crop),
            (new.start, new.end, &new.crop)
        );
    }
    let asked = fake.asked();
    let system = asked[0].body["messages"][0]["content"].as_str().unwrap();
    assert!(system.ends_with("아카 = 빨강"));
    let sent = asked[0].body.to_string();
    assert!(sent.contains("[1] <c1>赤い</c1>花"), "{sent}");
    assert!(
        !sent.contains("c0") && !sent.contains("f0"),
        "only text goes out"
    );
    // Nothing waits any more, and it is stored with the results.
    assert_eq!(translate(&done.rows, None).translated, 0);
    let stored = serde_json::to_string(&done.rows).unwrap();
    let loaded: Vec<Segment> = serde_json::from_str(&stored).unwrap();
    assert!(!loaded.iter().any(ai_translate::waits));
    // Once more, from the original with its colours, and not from the first translation.
    let again = translate(&loaded, Some(&[0]));
    assert_eq!(again.rows[0].text, "강조된 번역 2");
    assert_eq!(again.rows[0].accents[0].text, "강조");
    assert_eq!(again.rows[0].original.as_ref().unwrap().text, "赤い花");
    let kept: Vec<_> = again.rows[0]
        .variants
        .iter()
        .map(|v| v.text.as_str())
        .collect();
    assert_eq!(kept, ["赤い花", "강조된 번역 1"]);
    assert_eq!(again.rows[2].text, done.rows[2].text);
    assert!(fake.asked()[1]
        .body
        .to_string()
        .contains("[1] <c1>赤い</c1>花"));
    // The same question as the first is answered from the disk, for nothing.
    let same = translate(&table, None);
    assert_eq!((same.translated, same.tokens), (2, (0, 0)));
    assert_eq!(fake.asked().len(), 2);
}
#[test]
fn an_answer_that_was_of_no_use_is_not_kept() {
    let folder = tempfile::tempdir().unwrap();
    let fake = Fake::new(|n, _| {
        let text = if n < 2 {
            "무엇을 도와드릴까요?"
        } else {
            "[1] 도쿄"
        };
        ok(json!({ "choices": [{ "message": { "content": text } }] }))
    });
    let ai = client(Provider::Gemini, Effort::Usual, &fake).cached(folder.path());
    let table = rows(&["東京"]);
    let results: Vec<_> = (0..4)
        .map(|_| ai_translate::translate(&ai, &table, None, &go(), |_| {}))
        .map(|done| (done.translated, done.left))
        .collect();
    let failed = results.iter().filter(|r| **r == (0, 1)).count();
    assert!(failed > 0 && results[3] == (1, 0), "{results:?}");
    // The good answer is asked for only once.
    assert_eq!(fake.asked().len(), failed + 1);
}
