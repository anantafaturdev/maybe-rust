//! Talks to an OpenAI-compatible service. The chat uses Chat Completions with streaming, because most such services
//! have nothing newer. Categories and merchants use the Responses API with a JSON schema, like the Rails app.

use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

use serde_json::{Value, json};
use ureq::config::ConfigBuilder;
use ureq::typestate::AgentScope;

use crate::config;
use crate::error::{Error, Result};
use crate::http;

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

/// A model to ask, at its own service and with its own token.
#[derive(Clone, Copy)]
pub struct Model<'a> {
    pub name: &'a str,
    token: &'a str,
    base_url: &'a str,
}

/// Why there is no answer.
#[derive(Debug)]
pub struct Failure {
    pub error: Error,
    /// The service was too busy, broken or too slow, or its answer is of no use, so another model may do better. Not for
    /// a wrong key or a question that the service does not accept.
    pub is_worth_another_try: bool,
}

impl Failure {
    fn of_model(error: impl Into<Error>) -> Self {
        Self {
            error: error.into(),
            is_worth_another_try: true,
        }
    }
}

/// Anything else that goes wrong, such as saving what was answered.
impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self {
            error,
            is_worth_another_try: false,
        }
    }
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        failure.error
    }
}

/// A question whose answer has the form of a JSON schema.
pub struct Question<'a> {
    pub instructions: &'a str,
    pub input: &'a str,
    /// Names the schema.
    pub name: &'a str,
    pub schema: &'a Value,
    /// How long each model may take.
    pub at_most: Duration,
}

/// Puts the pieces of a streamed answer together.
#[derive(Default)]
struct Stream {
    reply: Reply,
    is_finished: bool,
    /// Another model can still be asked, so a refusal or an empty answer is a failure instead of the answer.
    has_other: bool,
}

impl Stream {
    /// Takes one line of the stream, and passes on new text.
    fn line(
        &mut self,
        line: &str,
        on_text: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<(), Failure> {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            return Ok(());
        };
        if data == "[DONE]" {
            return Ok(());
        }
        let chunk: Value = serde_json::from_str(data).map_err(|_| unreadable())?;
        if let Some(problem) = chunk.get("error").filter(|error| !error.is_null()) {
            return Err(Failure::of_model(refused(200, problem)));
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
                if self.has_other && part == "/delta/refusal" && self.reply.text.is_empty() {
                    return Err(declined());
                }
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
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            if self.has_other && reason == "content_filter" && self.reply.text.is_empty() {
                return Err(declined());
            }
            self.is_finished = true;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Reply, Failure> {
        if !self.is_finished {
            return Err(Failure::of_model(
                "the AI service stopped before the answer was complete",
            ));
        }
        self.reply.calls.retain(|call| !call.name.is_empty());
        if self.has_other && self.reply.calls.is_empty() && self.reply.text.trim().is_empty() {
            return Err(Failure::of_model("the AI service gave no answer"));
        }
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

    /// The chat model at the service that is set up for it.
    pub fn chat_model(&self) -> Model<'_> {
        self.primary(&self.settings.model)
    }

    /// The model that is asked when this one fails, if there is another one.
    pub fn fallback_for<'a>(&'a self, model: Model<'a>) -> Option<Model<'a>> {
        let fallback = self.settings.fallback.as_ref()?;
        (fallback.model != model.name).then(|| Model {
            name: &fallback.model,
            token: &fallback.token,
            base_url: &fallback.base_url,
        })
    }

    fn primary<'a>(&'a self, name: &'a str) -> Model<'a> {
        Model {
            name,
            token: &self.settings.token,
            base_url: &self.settings.base_url,
        }
    }

    /// Asks a chat model, and passes on the text while it is written. Without tools the model cannot ask for more.
    /// With `has_other`, the caller can ask another model, so an answer that is no help is a failure.
    pub fn chat(
        &self,
        model: Model<'_>,
        messages: &[Value],
        tools: &[Value],
        at_most: Duration,
        has_other: bool,
        on_text: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<Reply, Failure> {
        let mut body = json!({ "model": model.name, "messages": messages, "stream": true });
        if !tools.is_empty()
            && let Some(object) = body.as_object_mut()
        {
            object.insert("tools".into(), tools.into());
        }
        let mut client = http::client(at_most);
        if has_other {
            // A stream begins soon. Nobody should wait ten minutes for the other model.
            client = client.timeout_recv_response(Some(at_most.min(Duration::from_secs(60))));
        }
        let answer = self.post(model, "/chat/completions", &body, client)?;
        let mut lines = BufReader::new(answer.take(MAX_ANSWER));
        let mut stream = Stream {
            has_other,
            ..Stream::default()
        };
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

    /// Asks the fast model, and once more the fallback model if that fails. `read` takes what is needed out of the
    /// answer, or nothing if the answer is of no use.
    pub fn structured<T>(
        &self,
        question: &Question<'_>,
        read: impl Fn(&Value) -> Option<T>,
    ) -> Result<T> {
        let ask = |model: Model<'_>| {
            let answer = self.ask(model, question)?;
            read(&answer).ok_or_else(unreadable)
        };
        let model = self.primary(&self.settings.fast_model);
        match (ask(model), self.fallback_for(model)) {
            (Err(failure), Some(other)) if failure.is_worth_another_try => {
                eprintln!("AI: asking the fallback model, because {}", failure.error);
                Ok(ask(other)?)
            }
            (answer, _) => Ok(answer?),
        }
    }

    fn ask(&self, model: Model<'_>, question: &Question<'_>) -> Result<Value, Failure> {
        let format = json!({
            "type": "json_schema", "name": question.name, "strict": true, "schema": question.schema
        });
        let body = json!({
            "model": model.name,
            "input": [{ "role": "developer", "content": question.input }],
            "text": { "format": format },
            "instructions": question.instructions,
        });
        let mut text = String::new();
        self.post(model, "/responses", &body, http::client(question.at_most))?
            .take(MAX_ANSWER)
            .read_to_string(&mut text)
            .map_err(|_| unreachable())?;
        structured_answer(&text)
    }

    fn post(
        &self,
        model: Model<'_>,
        path: &str,
        body: &Value,
        client: ConfigBuilder<AgentScope>,
    ) -> Result<Box<dyn Read>, Failure> {
        let base = model.base_url.trim_end_matches('/');
        // Like the library of the Rails app: an address that already names the version keeps it.
        let version = if base.contains("/v1") { "" } else { "/v1" };
        let response = client
            .build()
            .new_agent()
            .post(format!("{base}{version}{path}"))
            .header("Authorization", &format!("Bearer {}", model.token))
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
        Err(Failure {
            error: refused(status, answer.get("error").unwrap_or(&Value::Null)),
            // 408 is a timeout as well.
            is_worth_another_try: matches!(status, 408 | 429 | 500..),
        })
    }
}

/// The JSON that a model wrote as its answer. Reasoning models put their thoughts before it.
fn structured_answer(text: &str) -> Result<Value, Failure> {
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

fn unreachable() -> Failure {
    Failure::of_model("the AI service could not be reached")
}

fn unreadable() -> Failure {
    Failure::of_model("the AI service gave an answer that cannot be read")
}

fn declined() -> Failure {
    Failure::of_model("the AI model declined to answer")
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

    fn read(stream: &str) -> (Result<Reply, Failure>, Vec<String>) {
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
        assert!(problem.unwrap_err().error.to_string().contains("Too busy"));
    }

    #[test]
    fn categories_of_a_recorded_answer() {
        let answer = structured_answer(CATEGORIES).unwrap();
        assert_eq!(answer["categorizations"][0]["category_name"], "Fast Food");
        assert_eq!(answer["categorizations"][5]["category_name"], "null");
        assert!(structured_answer("{\"output\":[]}").is_err());
    }
}
