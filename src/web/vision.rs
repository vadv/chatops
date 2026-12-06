//! Looking at an image and saying what is in it.

use super::*;

impl Web {
    /// What is in an image, in words — the agent's eyes.
    pub async fn describe(
        &self,
        key: &str,
        image: &[u8],
        mime: &str,
        question: Option<&str>,
    ) -> Result<String, WebError> {
        self.look(
            Eyes {
                base: &self.base(),
                key: Some(key),
                model: MODEL,
                deepseek: true,
            },
            image,
            mime,
            question,
        )
        .await
    }

    /// The active model has eyes of its own: it looks for itself, whatever its provider.
    pub async fn describe_with(
        &self,
        base: &str,
        key: Option<&str>,
        model: &str,
        image: &[u8],
        mime: &str,
        question: Option<&str>,
    ) -> Result<String, WebError> {
        self.look(
            Eyes {
                base,
                key,
                model,
                deepseek: false,
            },
            image,
            mime,
            question,
        )
        .await
    }

    /// One look at one image, through `eyes`.
    async fn look(
        &self,
        eyes: Eyes<'_>,
        image: &[u8],
        mime: &str,
        question: Option<&str>,
    ) -> Result<String, WebError> {
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD.encode(image);
        let ask = match question {
            Some(q) if !q.trim().is_empty() => format!(
                "Look at the image and answer, exactly and completely: {q}. Quote any text in the image verbatim; say what cannot be made out."
            ),
            _ => "Describe this image in full for someone who cannot see it: the text in it verbatim, the layout and every element, charts with their values, colours only where they carry meaning, and anything unreadable said to be unreadable.".to_string(),
        };
        let mut body = json!({
            "model": eyes.model,
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": ask },
                    { "type": "image_url", "image_url": { "url": format!("data:{mime};base64,{data}") } },
                ],
            }],
            "max_tokens": MAX_ANSWER,
        });
        if eyes.deepseek {
            // Looking is not reasoning. With thinking on, DeepSeek spends most of a small
            // budget before it answers, and sometimes all of it: the answer comes back empty.
            body["thinking"] = json!({ "type": "disabled" });
        }
        let got = self
            .post_at(
                eyes.base,
                eyes.key,
                "/chat/completions",
                &body,
                CALL_TIMEOUT,
            )
            .await?;
        let choice = &got["choices"][0];
        let answer = choice["message"]["content"].as_str().unwrap_or("").trim();
        if answer.is_empty() {
            // Not an empty success: the model would take it for a blank image.
            return Err(WebError::Later("no description came back".into()));
        }
        Ok(if choice["finish_reason"].as_str() == Some("length") {
            format!(
                "{answer}\n\n(The description was cut at the model's limit: ask about one part of the image.)"
            )
        } else {
            answer.to_string()
        })
    }
}
