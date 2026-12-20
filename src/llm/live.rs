//! The real samples endpoint: any OpenAI-compatible chat completions API.
//!
//! Local servers such as Ollama, LM Studio and llama.cpp speak it, and so do
//! the hosted APIs, so one client covers a model on the same machine and a
//! hosted one alike. It is
//! not Advent of Code, so nothing here is throttled; the site's own pages
//! reach this module only as text a caller already holds.

use super::{Llm, LlmError, Prompt};
use reqwest::{blocking::Client, header::CONTENT_TYPE};
use serde_json::{Value, json};
use std::{error::Error as StdError, time::Duration};

/// How long one completion may take. A local model on modest hardware can
/// spend minutes on a long puzzle.
const TIMEOUT: Duration = Duration::from_secs(600);

/// How this tool names itself to the endpoint.
const USER_AGENT: &str = concat!("aoc-runtime/", env!("CARGO_PKG_VERSION"));

/// A client for one model behind one endpoint.
pub struct LiveLlm {
    client: Client,
    url: String,
    model: String,
    key: Option<String>,
}

/// Reports only whether a key is present, so the key never reaches a log.
impl std::fmt::Debug for LiveLlm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveLlm")
            .field("url", &self.url)
            .field("model", &self.model)
            .field("has_key", &self.key.is_some())
            .finish_non_exhaustive()
    }
}

impl LiveLlm {
    /// Creates a client for `model` at `endpoint`, the API's base URL such as
    /// `http://localhost:11434/v1`.
    ///
    /// # Errors
    ///
    /// Returns [`LlmError::Transport`] if the HTTP client cannot be built.
    pub fn new(endpoint: &str, model: &str, key: Option<&str>) -> Result<Self, LlmError> {
        let client = Client::builder()
            .timeout(TIMEOUT)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|error| LlmError::Transport(chained(&error)))?;

        Ok(Self {
            client,
            url: format!("{}/chat/completions", endpoint.trim_end_matches('/')),
            model: model.to_owned(),
            key: key.map(ToOwned::to_owned),
        })
    }

    fn send(&self, body: &Value) -> Result<String, LlmError> {
        let mut request = self
            .client
            .post(&self.url)
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string());

        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }

        let response = request
            .send()
            .map_err(|error| LlmError::Transport(chained(&error)))?;
        let status = response.status();
        let text = response
            .text()
            .map_err(|error| LlmError::Transport(chained(&error)))?;

        if status.is_success() {
            Ok(text)
        } else {
            Err(LlmError::Status {
                status: status.as_u16(),
                body: text.chars().take(300).collect(),
            })
        }
    }
}

impl Llm for LiveLlm {
    fn complete(&self, prompt: &Prompt) -> Result<String, LlmError> {
        let structured = json!({
            "model": self.model,
            "temperature": 0,
            "messages": [
                { "role": "system", "content": prompt.system },
                { "role": "user", "content": prompt.user },
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": {
                    "name": prompt.schema_name,
                    "strict": true,
                    "schema": prompt.schema,
                },
            },
        });

        let reply = match self.send(&structured) {
            // Not every OpenAI-compatible server supports structured output.
            // The prompt asks for JSON in words as well, so the request is
            // repeated once without it before giving up.
            Err(LlmError::Status {
                status: 400 | 422, ..
            }) => {
                let mut plain = structured;
                if let Some(fields) = plain.as_object_mut() {
                    fields.remove("response_format");
                }
                self.send(&plain)?
            }
            reply => reply?,
        };

        content(&reply)
    }
}

/// The model's message in a chat completion reply.
fn content(reply: &str) -> Result<String, LlmError> {
    let reply: Value =
        serde_json::from_str(reply).map_err(|error| LlmError::Reply(error.to_string()))?;

    reply
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| LlmError::Reply("the reply holds no message".to_owned()))
}

/// An error and its causes, flattened onto one line.
fn chained(error: &dyn StdError) -> String {
    let mut message = error.to_string();
    let mut source = error.source();

    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }

    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead as _, BufReader, Read as _, Write as _},
        net::TcpListener,
        thread,
    };

    /// A request as the loopback server saw it.
    struct Seen {
        head: String,
        body: Value,
    }

    /// Serves one canned reply per connection, in order, and hands back what
    /// each request looked like.
    fn serve(replies: Vec<(u16, String)>) -> (String, thread::JoinHandle<Vec<Seen>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let endpoint = format!("http://{}/v1", listener.local_addr().expect("address"));

        let server = thread::spawn(move || {
            let mut seen = Vec::new();

            for (status, reply) in replies {
                let (stream, _) = listener.accept().expect("accept");
                let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));

                let mut head = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).expect("read header");
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().expect("length");
                    }
                    if line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }

                let mut body = vec![0; length];
                reader.read_exact(&mut body).expect("read body");
                seen.push(Seen {
                    head,
                    body: serde_json::from_slice(&body).expect("json body"),
                });

                let mut stream = stream;
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .expect("write reply");
            }

            seen
        });

        (endpoint, server)
    }

    fn completion(content: &str) -> String {
        json!({ "choices": [{ "message": { "role": "assistant", "content": content } }] })
            .to_string()
    }

    fn prompt() -> Prompt {
        Prompt {
            system: "be brief".to_owned(),
            user: "extract".to_owned(),
            schema_name: "samples",
            schema: json!({ "type": "object" }),
        }
    }

    #[test]
    fn a_completion_asks_for_structured_output_and_returns_the_message() {
        let (endpoint, server) = serve(vec![(200, completion("{\"samples\":[]}"))]);
        let llm = LiveLlm::new(&endpoint, "small-model", Some("secret-key")).expect("client");

        let reply = llm.complete(&prompt()).expect("the server replies");
        let seen = server.join().expect("server thread");

        assert_eq!(reply, "{\"samples\":[]}");
        assert!(seen[0].head.starts_with("POST /v1/chat/completions "));
        assert!(
            seen[0]
                .head
                .to_ascii_lowercase()
                .contains("authorization: bearer secret-key")
        );
        assert_eq!(seen[0].body["model"], "small-model");
        assert_eq!(seen[0].body["messages"][0]["content"], "be brief");
        assert_eq!(seen[0].body["messages"][1]["content"], "extract");
        assert_eq!(
            seen[0].body["response_format"]["json_schema"]["name"],
            "samples"
        );
    }

    #[test]
    fn a_server_without_structured_output_is_asked_again_without_it() {
        let (endpoint, server) = serve(vec![
            (
                400,
                "{\"error\":\"response_format is not supported\"}".to_owned(),
            ),
            (200, completion("{}")),
        ]);
        let llm = LiveLlm::new(&endpoint, "small-model", None).expect("client");

        let reply = llm
            .complete(&prompt())
            .expect("the second request succeeds");
        let seen = server.join().expect("server thread");

        assert_eq!(reply, "{}");
        assert_eq!(seen.len(), 2);
        assert!(seen[1].body.get("response_format").is_none());
        assert!(!seen[0].head.to_ascii_lowercase().contains("authorization"));
    }

    #[test]
    fn a_refusal_carries_the_status_and_what_the_server_said() {
        let (endpoint, server) = serve(vec![(401, "{\"error\":\"bad key\"}".to_owned())]);
        let llm = LiveLlm::new(&endpoint, "small-model", Some("wrong")).expect("client");

        let error = llm.complete(&prompt()).expect_err("the key was refused");
        server.join().expect("server thread");

        assert_eq!(
            error,
            LlmError::Status {
                status: 401,
                body: "{\"error\":\"bad key\"}".to_owned()
            }
        );
    }

    #[test]
    fn the_key_never_appears_in_debug_output() {
        let llm = LiveLlm::new("http://localhost:1/v1", "m", Some("secret-key")).expect("client");

        let debug = format!("{llm:?}");

        assert!(!debug.contains("secret-key"), "{debug}");
        assert!(debug.contains("has_key: true"), "{debug}");
    }
}
