//! The LLM boundary `aoc samples` works through.
//!
//! Everything that talks to the configured endpoint goes through [`Llm`], so
//! extracting samples and editing a solution can be exercised with canned
//! replies. Like the Advent of Code client, there is no LLM at all unless an
//! endpoint and a model are configured.

pub mod live;

/// One request to a chat model, whose reply must be a JSON document.
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    /// What the model is and the rules it follows.
    pub system: String,
    /// The material for this one request.
    pub user: String,
    /// A short name for the reply's shape, which some endpoints require.
    pub schema_name: &'static str,
    /// The JSON schema the reply has to follow.
    pub schema: serde_json::Value,
}

/// Sends prompts to a chat model.
pub trait Llm {
    /// Sends `prompt` and returns the model's reply, which should be a JSON
    /// document following [`Prompt::schema`].
    ///
    /// # Errors
    ///
    /// Returns [`LlmError`] if the endpoint cannot be reached, refuses the
    /// request, or replies with something that holds no answer.
    fn complete(&self, prompt: &Prompt) -> Result<String, LlmError>;
}

/// Errors produced while talking to the samples endpoint.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LlmError {
    /// The request could not be completed.
    #[error("the samples endpoint could not be reached: {0}")]
    Transport(String),

    /// The endpoint refused the request.
    #[error("the samples endpoint replied with status {status}: {body}")]
    Status {
        /// The HTTP status code.
        status: u16,
        /// The opening of the reply.
        body: String,
    },

    /// The reply did not hold what was asked for.
    #[error("the samples endpoint's reply could not be read: {0}")]
    Reply(String),
}

/// The JSON document inside a model's reply.
///
/// Models that were not held to a schema like to wrap their JSON in a
/// Markdown code fence, so one is taken off if it is there.
#[must_use]
pub fn unfenced(reply: &str) -> &str {
    let reply = reply.trim();
    let Some(fenced) = reply.strip_prefix("```") else {
        return reply;
    };

    let body = fenced.split_once('\n').map_or("", |(_language, body)| body);
    body.trim_end().strip_suffix("```").unwrap_or(body).trim()
}

#[cfg(test)]
pub(crate) mod fake {
    use super::{Llm, LlmError, Prompt};
    use std::{cell::RefCell, collections::VecDeque};

    /// Replays queued replies and records every prompt it was sent.
    #[derive(Debug, Default)]
    pub(crate) struct FakeLlm {
        replies: RefCell<VecDeque<Result<String, LlmError>>>,
        prompts: RefCell<Vec<Prompt>>,
    }

    impl FakeLlm {
        pub(crate) fn new() -> Self {
            Self::default()
        }

        pub(crate) fn push(&self, reply: &str) -> &Self {
            self.replies.borrow_mut().push_back(Ok(reply.to_owned()));
            self
        }

        pub(crate) fn push_error(&self, error: LlmError) -> &Self {
            self.replies.borrow_mut().push_back(Err(error));
            self
        }

        pub(crate) fn prompts(&self) -> Vec<Prompt> {
            self.prompts.borrow().clone()
        }
    }

    impl Llm for FakeLlm {
        fn complete(&self, prompt: &Prompt) -> Result<String, LlmError> {
            self.prompts.borrow_mut().push(prompt.clone());
            self.replies
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Err(LlmError::Transport("no reply queued".to_owned())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_reply_is_taken_as_it_is() {
        assert_eq!(unfenced("  {\"samples\": []}\n"), "{\"samples\": []}");
    }

    #[test]
    fn a_fenced_reply_loses_its_fence() {
        assert_eq!(
            unfenced("```json\n{\"samples\": []}\n```\n"),
            "{\"samples\": []}"
        );
        assert_eq!(unfenced("```\n{}\n```"), "{}");
    }
}
