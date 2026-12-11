//! Gmail REST API actions for playbooks. OAuth tokens are refreshed by the shared OAuth
//! provider and remain in the OS credential store; message bodies are returned only via
//! `register:` and are never printed by this module.
use super::*;
use anyhow::{Result, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::blocking::{Client, RequestBuilder};
use serde_json::{Value, json};
use std::time::Duration;

const API: &str = "https://gmail.googleapis.com/gmail/v1/users/me";

fn request(
    profile: &str,
    env: &RunEnv,
    method: reqwest::Method,
    url: &str,
) -> Result<RequestBuilder> {
    let profile_config = env
        .ctx
        .config
        .profile
        .get(profile)
        .with_context(|| format!("unknown OAuth profile '{profile}'"))?;
    let token = crate::oauth::get_valid_access_token(profile, profile_config)?
        .context("OAuth profile is not configured; set profile.<name>.token_url and log in")?;
    let client = Client::builder().timeout(Duration::from_secs(30)).build()?;
    Ok(client.request(method, url).bearer_auth(token))
}

fn response(req: RequestBuilder) -> Result<Value> {
    let response = req.send().context("Gmail API request failed")?;
    let status = response.status();
    let text = response.text().unwrap_or_default();
    if !status.is_success() {
        let detail: String = text.chars().take(400).collect();
        bail!("Gmail API returned HTTP {}: {}", status.as_u16(), detail);
    }
    if text.is_empty() {
        Ok(Value::Null)
    } else {
        serde_json::from_str(&text).context("Gmail API returned invalid JSON")
    }
}

fn render_opt(value: &Option<String>, vars: &HashMap<String, String>) -> Option<String> {
    value.as_deref().map(|value| render(value, vars))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn decode_part(part: &Value, plain: &mut Vec<String>, html: &mut Vec<String>) {
    let mime = part["mimeType"].as_str().unwrap_or_default();
    if matches!(mime, "text/plain" | "text/html")
        && let Some(data) = part["body"]["data"].as_str()
        && let Ok(bytes) = URL_SAFE_NO_PAD.decode(data)
        && let Ok(text) = String::from_utf8(bytes)
    {
        if mime == "text/plain" {
            plain.push(text);
        } else {
            html.push(text);
        }
    }
    if let Some(parts) = part["parts"].as_array() {
        for child in parts {
            decode_part(child, plain, html);
        }
    }
}

fn message_body(payload: &Value) -> String {
    let mut plain = Vec::new();
    let mut html = Vec::new();
    decode_part(payload, &mut plain, &mut html);
    if !plain.is_empty() {
        return plain.join("\n");
    }
    html.iter()
        .flat_map(|part| {
            let cleaned = strip_non_content_tags(part);
            let document = scraper::Html::parse_fragment(&cleaned);
            document
                .root_element()
                .text()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_non_content_tags(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut output = String::with_capacity(html.len());
    let mut cursor = 0;
    while cursor < html.len() {
        let rest = &lower[cursor..];
        let script = rest.find("<script").map(|index| (index, "script"));
        let style = rest.find("<style").map(|index| (index, "style"));
        let next = match (script, style) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some((relative_start, tag)) = next else {
            output.push_str(&html[cursor..]);
            break;
        };
        let start = cursor + relative_start;
        output.push_str(&html[cursor..start]);
        let opening_end = lower[start..].find('>').map(|index| start + index + 1);
        let Some(opening_end) = opening_end else {
            break;
        };
        let closing = format!("</{tag}");
        let Some(closing_start) = lower[opening_end..]
            .find(&closing)
            .map(|index| opening_end + index)
        else {
            break;
        };
        let Some(closing_end) = lower[closing_start..]
            .find('>')
            .map(|index| closing_start + index + 1)
        else {
            break;
        };
        cursor = closing_end;
    }
    output
}

fn normalized_message(message: Value, include_body: bool) -> Value {
    let mut headers = serde_json::Map::new();
    if let Some(items) = message["payload"]["headers"].as_array() {
        for header in items {
            if let (Some(name), Some(value)) = (header["name"].as_str(), header["value"].as_str())
                && matches!(
                    name.to_ascii_lowercase().as_str(),
                    "from" | "to" | "reply-to" | "subject" | "date" | "message-id" | "references"
                )
            {
                headers.insert(name.to_ascii_lowercase(), Value::String(value.to_string()));
            }
        }
    }
    let mut result = json!({
        "id": message["id"],
        "thread_id": message["threadId"],
        "snippet": message["snippet"],
        "headers": headers,
    });
    if include_body {
        result["body"] = Value::String(message_body(&message["payload"]));
    }
    result
}

fn header_value<'a>(message: &'a Value, wanted: &str) -> Option<&'a str> {
    message["payload"]["headers"]
        .as_array()?
        .iter()
        .find(|header| {
            header["name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
        })?["value"]
        .as_str()
}

fn encode_header_value(value: &str) -> String {
    if value.is_ascii() {
        value.to_string()
    } else {
        format!(
            "=?UTF-8?B?{}?=",
            base64::engine::general_purpose::STANDARD.encode(value.as_bytes())
        )
    }
}

fn build_reply(message: &Value, to_override: Option<&str>, body: &str) -> Result<(String, String)> {
    let thread_id = message["threadId"]
        .as_str()
        .context("Gmail message has no threadId; cannot reply in-thread")?;
    if !valid_id(thread_id) {
        bail!("Gmail message threadId contains invalid characters");
    }
    let message_id = header_value(message, "Message-ID")
        .context("Gmail message has no Message-ID header; cannot construct an in-thread reply")?;
    let to = to_override
        .or_else(|| header_value(message, "Reply-To"))
        .or_else(|| header_value(message, "From"))
        .context("Gmail message has no From or Reply-To header")?;
    let subject = header_value(message, "Subject").unwrap_or_default();
    let subject = if subject.trim().to_ascii_lowercase().starts_with("re:") {
        subject.to_string()
    } else if subject.is_empty() {
        "Re:".to_string()
    } else {
        format!("Re: {subject}")
    };
    let mut references = header_value(message, "References")
        .unwrap_or_default()
        .trim()
        .to_string();
    if !references
        .split_whitespace()
        .any(|reference| reference == message_id)
    {
        if !references.is_empty() {
            references.push(' ');
        }
        references.push_str(message_id);
    }

    for (name, value) in [
        ("To", to),
        ("Subject", subject.as_str()),
        ("Message-ID", message_id),
        ("References", references.as_str()),
    ] {
        if value.chars().any(|c| matches!(c, '\r' | '\n')) {
            bail!("Gmail {name} header contains a newline");
        }
    }

    let encoded_body = base64::engine::general_purpose::STANDARD
        .encode(body.as_bytes())
        .as_bytes()
        .chunks(76)
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect::<Vec<_>>()
        .join("\r\n");
    let raw = format!(
        "To: {to}\r\nSubject: {}\r\nIn-Reply-To: {message_id}\r\nReferences: {references}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{encoded_body}",
        encode_header_value(&subject),
    );
    Ok((raw, thread_id.to_string()))
}

pub(crate) fn execute_gmail(
    spec: &GmailSpec,
    vars: &HashMap<String, String>,
    env: &RunEnv,
) -> Result<String> {
    let profile = render(&spec.profile, vars);
    let id = render_opt(&spec.message_id, vars);
    let result = match spec.action.as_str() {
        "search" => {
            let query = render_opt(&spec.query, vars).unwrap_or_default();
            let limit = if spec.limit == 0 {
                10
            } else {
                spec.limit.min(100)
            };
            let url = format!("{API}/messages");
            let req = request(&profile, env, reqwest::Method::GET, &url)?
                .query(&[("q", query), ("maxResults", limit.to_string())]);
            response(req)?
        }
        "get" => {
            let id = id.as_deref().context("gmail get requires message_id")?;
            if !valid_id(id) {
                bail!("gmail message_id contains invalid characters");
            }
            let url = format!("{API}/messages/{id}");
            let message = response(
                request(&profile, env, reqwest::Method::GET, &url)?.query(&[("format", "full")]),
            )?;
            normalized_message(message, spec.include_body)
        }
        "send" => {
            let to = render_opt(&spec.to, vars).context("gmail send requires to")?;
            let subject = render_opt(&spec.subject, vars).context("gmail send requires subject")?;
            let body = render_opt(&spec.body, vars).context("gmail send requires body")?;
            if [to.as_str(), subject.as_str()]
                .iter()
                .any(|value| value.chars().any(|c| matches!(c, '\r' | '\n')))
            {
                bail!("gmail to/subject cannot contain newlines");
            }
            let raw = format!(
                "To: {to}\r\nSubject: {subject}\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n{body}"
            );
            let raw = URL_SAFE_NO_PAD.encode(raw.as_bytes());
            let url = format!("{API}/messages/send");
            response(
                request(&profile, env, reqwest::Method::POST, &url)?.json(&json!({"raw": raw})),
            )?
        }
        "reply" => {
            let id = id.as_deref().context("gmail reply requires message_id")?;
            if !valid_id(id) {
                bail!("gmail message_id contains invalid characters");
            }
            let body = render_opt(&spec.body, vars).context("gmail reply requires body")?;
            let to_override = render_opt(&spec.to, vars);
            let url = format!("{API}/messages/{id}");
            let original = response(
                request(&profile, env, reqwest::Method::GET, &url)?.query(&[("format", "full")]),
            )?;
            let (raw, thread_id) = build_reply(&original, to_override.as_deref(), &body)?;
            let raw = URL_SAFE_NO_PAD.encode(raw.as_bytes());
            let url = format!("{API}/messages/send");
            response(
                request(&profile, env, reqwest::Method::POST, &url)?
                    .json(&json!({"raw": raw, "threadId": thread_id})),
            )?
        }
        "modify" => {
            let id = id.as_deref().context("gmail modify requires message_id")?;
            if !valid_id(id) {
                bail!("gmail message_id contains invalid characters");
            }
            if spec.add_labels.is_empty() && spec.remove_labels.is_empty() {
                bail!("gmail modify requires add_labels or remove_labels");
            }
            let url = format!("{API}/messages/{id}/modify");
            response(
                request(&profile, env, reqwest::Method::POST, &url)?.json(&json!({
                    "addLabelIds": spec.add_labels,
                    "removeLabelIds": spec.remove_labels,
                })),
            )?
        }
        "trash" => {
            let id = id.as_deref().context("gmail trash requires message_id")?;
            if !valid_id(id) {
                bail!("gmail message_id contains invalid characters");
            }
            let url = format!("{API}/messages/{id}/trash");
            response(request(&profile, env, reqwest::Method::POST, &url)?.body(Vec::<u8>::new()))?
        }
        "labels" => {
            let url = format!("{API}/labels");
            response(request(&profile, env, reqwest::Method::GET, &url)?)?
        }
        other => {
            bail!(
                "unsupported gmail action '{other}'; use search/get/send/reply/modify/trash/labels"
            )
        }
    };
    Ok(result.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_headers_and_decodes_nested_plain_text_parts() {
        let body = URL_SAFE_NO_PAD.encode(b"hello from gmail");
        let message = json!({
            "id": "abc123",
            "threadId": "thread1",
            "snippet": "hello",
            "payload": {
                "headers": [
                    {"name": "From", "value": "sender@example.com"},
                    {"name": "Subject", "value": "A message"},
                    {"name": "X-Private", "value": "not returned"}
                ],
                "mimeType": "multipart/alternative",
                "parts": [{
                    "mimeType": "text/plain",
                    "body": {"data": body}
                }]
            }
        });

        let normalized = normalized_message(message, true);
        assert_eq!(normalized["headers"]["from"], "sender@example.com");
        assert_eq!(normalized["headers"]["subject"], "A message");
        assert!(normalized["headers"].get("x-private").is_none());
        assert_eq!(normalized["body"], "hello from gmail");
    }

    #[test]
    fn falls_back_to_readable_text_from_html_only_messages() {
        let body = URL_SAFE_NO_PAD.encode(b"<p>Hello <b>from Gmail</b></p><script>hidden</script>");
        let message = json!({
            "id": "abc123",
            "payload": {
                "mimeType": "text/html",
                "body": {"data": body}
            }
        });
        assert_eq!(
            normalized_message(message, true)["body"],
            "Hello\nfrom Gmail"
        );
    }

    #[test]
    fn reply_targets_reply_to_and_keeps_gmail_thread_headers() {
        let original = json!({
            "threadId": "thread123",
            "payload": {
                "headers": [
                    {"name": "From", "value": "sender@example.com"},
                    {"name": "Reply-To", "value": "support@example.com"},
                    {"name": "Subject", "value": "Réunion"},
                    {"name": "Message-ID", "value": "<message@example.com>"},
                    {"name": "References", "value": "<older@example.com>"}
                ]
            }
        });
        let (raw, thread_id) = build_reply(&original, None, "Merci pour votre message.").unwrap();

        assert_eq!(thread_id, "thread123");
        assert!(raw.contains("To: support@example.com\r\n"));
        assert!(raw.contains("In-Reply-To: <message@example.com>\r\n"));
        assert!(raw.contains("References: <older@example.com> <message@example.com>\r\n"));
        assert!(raw.contains("Subject: =?UTF-8?B?UmU6IFLDqXVuaW9u?=\r\n"));
        assert!(!raw.contains("sender@example.com"));
    }

    #[test]
    fn reply_rejects_header_injection_in_recipient_override() {
        let original = json!({
            "threadId": "thread123",
            "payload": {
                "headers": [
                    {"name": "From", "value": "sender@example.com"},
                    {"name": "Message-ID", "value": "<message@example.com>"}
                ]
            }
        });
        assert!(
            build_reply(
                &original,
                Some("person@example.com\r\nBcc: other@example.com"),
                "Hi"
            )
            .is_err()
        );
    }

    #[test]
    fn message_ids_cannot_inject_url_path_segments() {
        assert!(valid_id("18abc_DEF-9"));
        assert!(!valid_id("../settings"));
        assert!(!valid_id(""));
    }
}
