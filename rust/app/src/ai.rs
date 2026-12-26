//! Talks to an OpenAI-compatible service. The chat uses Chat Completions with streaming, because most such services
//! have nothing newer. Categories and merchants use the Responses API with a JSON schema, like the Rails app.

use std::io::{BufRead, BufReader, Read};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use crate::config;
use crate::error::{Error, Result};

/// Far more than any answer of a model.
const MAX_ANSWER: u64 = 4 * 1024 * 1024;

/// What the model wants done: a function and its arguments, as JSON text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// One answer of the chat: text, or functions to call, or both.
#[derive(Debug, Default, PartialEq)]
pub struct Reply {
    pub id: String,
    pub text: String,
    pub calls: Vec<Call>,
}

impl Reply {
    /// The message as it is sent back in the next request.
    pub fn message(&self) -> Value {
        if self.calls.is_empty() {
            return json!({ "role": "assistant", "content": self.text });
        }
        let calls: Vec<Value> = self
            .calls
            .iter()
            .map(|call| {
                let function = json!({ "name": call.name, "arguments": call.arguments });
                json!({ "id": call.id, "type": "function", "function": function })
            })
            .collect();
        let content = (!self.text.is_empty()).then_some(&self.text);
        json!({ "role": "assistant", "content": content, "tool_calls": calls })
    }
}

/// Puts the pieces of a streamed answer together.
#[derive(Default)]
struct Stream {
    reply: Reply,
    is_finished: bool,
}

impl Stream {
    /// Takes one line of the stream, and passes on new text.
    fn line(&mut self, line: &str, on_text: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            return Ok(());
        };
        if data == "[DONE]" {
            return Ok(());
        }
        let chunk: Value = serde_json::from_str(data).map_err(|_| unreadable())?;
        if let Some(problem) = chunk.get("error").filter(|error| !error.is_null()) {
            return Err(refused(200, problem));
        }
        if self.reply.id.is_empty() {
            chunk
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .clone_into(&mut self.reply.id);
        }
        let Some(choice) = chunk.pointer("/choices/0") else {
            return Ok(());
        };
        for part in ["/delta/content", "/delta/refusal"] {
            if let Some(text) = choice.pointer(part).and_then(Value::as_str)
                && !text.is_empty()
            {
                self.reply.text.push_str(text);
                on_text(text)?;
            }
        }
        let calls = choice
            .pointer("/delta/tool_calls")
            .and_then(Value::as_array);
        for call in calls.into_iter().flatten() {
            let index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
            // A model asks for a handful of functions, not for more.
            let index = usize::try_from(index).unwrap_or(0).min(31);
            while self.reply.calls.len() <= index {
                self.reply.calls.push(Call::default());
            }
            let Some(known) = self.reply.calls.get_mut(index) else {
                continue;
            };
            let text = |path| {
                call.pointer(path)
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
            };
            if let Some(id) = text("/id") {
                id.clone_into(&mut known.id);
            }
            if let Some(name) = text("/function/name") {
                name.clone_into(&mut known.name);
            }
            known
                .arguments
                .push_str(text("/function/arguments").unwrap_or(""));
        }
        if choice.get("finish_reason").is_some_and(Value::is_string) {
            self.is_finished = true;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Reply> {
        if !self.is_finished {
            return Err("the AI service stopped before the answer was complete".into());
        }
        self.reply.calls.retain(|call| !call.name.is_empty());
        Ok(self.reply)
    }
}

pub struct Ai {
    settings: config::Ai,
}

impl Ai {
    pub fn new(settings: &config::Ai) -> Self {
        Self {
            settings: settings.clone(),
        }
    }

    /// The model of the chat.
    pub fn model(&self) -> &str {
        &self.settings.model
    }

    /// Asks the chat model, and passes on the text while it is written. Without tools the model cannot ask for more.
    pub fn chat(
        &self,
        model: &str,
        messages: &[Value],
        tools: &[Value],
        on_text: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<Reply> {
        let mut body = json!({ "model": model, "messages": messages, "stream": true });
        if !tools.is_empty()
            && let Some(object) = body.as_object_mut()
        {
            object.insert("tools".into(), tools.into());
        }
        // A long answer of a slow model can take minutes.
        let answer = self.post("/chat/completions", &body, Duration::from_secs(10 * 60))?;
        let mut lines = BufReader::new(answer.take(MAX_ANSWER));
        let mut stream = Stream::default();
        let mut line = String::new();
        loop {
            line.clear();
            if lines.read_line(&mut line).map_err(|_| unreachable())? == 0 {
                break;
            }
            stream.line(line.trim_end(), on_text)?;
        }
        stream.finish()
    }

    /// Asks the fast model for an answer in the form of a JSON schema.
    pub fn structured(
        &self,
        instructions: &str,
        input: &str,
        name: &str,
        schema: &Value,
    ) -> Result<Value> {
        let format =
            json!({ "type": "json_schema", "name": name, "strict": true, "schema": schema });
        let body = json!({
            "model": self.settings.fast_model,
            "input": [{ "role": "developer", "content": input }],
            "text": { "format": format },
            "instructions": instructions,
        });
        let mut text = String::new();
        self.post("/responses", &body, Duration::from_secs(3 * 60))?
            .take(MAX_ANSWER)
            .read_to_string(&mut text)
            .map_err(|_| unreachable())?;
        structured_answer(&text)
    }

    fn post(&self, path: &str, body: &Value, timeout: Duration) -> Result<Box<dyn Read>> {
        let base = self.settings.base_url.trim_end_matches('/');
        // Like the library of the Rails app: an address that already names the version keeps it.
        let version = if base.contains("/v1") { "" } else { "/v1" };
        // The same as for email and prices. ureq has no other choice built in.
        #[expect(deprecated)]
        let ring = Arc::new(rustls::crypto::ring::default_provider());
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::WebPki)
            .unversioned_rustls_crypto_provider(ring)
            .build();
        let agent: Agent = Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            // The key must not be sent on to another address.
            .max_redirects(0)
            .timeout_global(Some(timeout))
            .build()
            .into();
        let response = agent
            .post(format!("{base}{version}{path}"))
            .header("Authorization", &format!("Bearer {}", self.settings.token))
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .map_err(|_| unreachable())?;
        let status = response.status().as_u16();
        let body = response.into_body().into_reader();
        if (200..300).contains(&status) {
            return Ok(Box::new(body));
        }
        let mut text = String::new();
        let _ = body.take(64 * 1024).read_to_string(&mut text);
        let answer: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        Err(refused(status, answer.get("error").unwrap_or(&Value::Null)))
    }
}

/// The JSON that a model wrote as its answer. Reasoning models put their thoughts before it.
fn structured_answer(text: &str) -> Result<Value> {
    let answer: Value = serde_json::from_str(text).map_err(|_| unreadable())?;
    let items = answer.get("output").and_then(Value::as_array);
    let message = items
        .into_iter()
        .flatten()
        .find(|item| item.get("type").and_then(Value::as_str) == Some("message"));
    let parts = message.and_then(|message| message.get("content")?.as_array());
    let written = parts
        .into_iter()
        .flatten()
        .find_map(|part| part.get("text")?.as_str());
    serde_json::from_str(written.ok_or_else(unreadable)?).map_err(|_| unreadable())
}

fn unreachable() -> Error {
    "the AI service could not be reached".into()
}

fn unreadable() -> Error {
    "the AI service gave an answer that cannot be read".into()
}

fn refused(status: u16, problem: &Value) -> Error {
    let said = problem.get("message").and_then(Value::as_str).unwrap_or("");
    let said: String = said.chars().take(500).collect();
    format!("the AI service refused with status {status}: {said}").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = include_str!("../tests/data/openai/chat_answer.sse");
    const CALLS: &str = include_str!("../tests/data/openai/chat_tool_calls.sse");
    const CATEGORIES: &str = include_str!("../tests/data/openai/auto_categorize.json");

    fn read(stream: &str) -> (Result<Reply>, Vec<String>) {
        let mut pieces = Vec::new();
        let mut state = Stream::default();
        for line in stream.lines() {
            let taken = state.line(line, &mut |text| {
                pieces.push(text.to_owned());
                Ok(())
            });
            if let Err(error) = taken {
                return (Err(error), pieces);
            }
        }
        (state.finish(), pieces)
    }

    #[test]
    fn an_answer_arrives_in_pieces() {
        let (reply, pieces) = read(ANSWER);
        assert_eq!(pieces, ["Your net worth ", "is $1,000."]);
        let reply = reply.unwrap();
        assert_eq!(reply.text, "Your net worth is $1,000.");
        assert!(reply.calls.is_empty());
    }

    #[test]
    fn function_calls_are_put_together() {
        let reply = read(CALLS).0.unwrap();
        let call = |id: &str, name: &str, arguments: &str| Call {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        };
        assert_eq!(
            reply.calls,
            [
                call("call_a", "get_accounts", "{}"),
                call(
                    "call_b",
                    "get_income_statement",
                    r#"{"start_date":"2026-01-01","end_date":"2026-01-31"}"#
                ),
            ]
        );
        assert_eq!(reply.message()["tool_calls"][1]["id"], "call_b");
        assert_eq!(reply.message()["content"], Value::Null);
    }

    #[test]
    fn an_answer_that_breaks_off_is_an_error() {
        let half = &ANSWER[..ANSWER.find("is $1,000").unwrap()];
        let half = &half[..half.rfind("data:").unwrap()];
        assert!(read(half).0.is_err());
        let problem = read("data: {\"error\":{\"message\":\"Too busy\"}}").0;
        assert!(problem.unwrap_err().to_string().contains("Too busy"));
    }

    #[test]
    fn categories_of_a_recorded_answer() {
        let answer = structured_answer(CATEGORIES).unwrap();
        assert_eq!(answer["categorizations"][0]["category_name"], "Fast Food");
        assert_eq!(answer["categorizations"][5]["category_name"], "null");
        assert!(structured_answer("{\"output\":[]}").is_err());
    }
}
