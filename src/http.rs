//! HTTP for scripts: one client and a few rules. A script integrates with an API — reads
//! an alert manager, posts to a webhook — with `http.request` and `http.json` in the
//! sandbox; this is the road underneath.
//!
//! What a script may call is what has a scheme and a host: the networks of the owner's
//! own machines included, since that is where an alert manager usually is. What it may
//! not do is wait forever or swallow the internet: a request has its time, an answer its
//! size.

use std::{sync::OnceLock, time::Duration};

/// The most one answer may carry.
pub const MAX_BODY: usize = 4 << 20;
/// Unless a request says otherwise. It covers the whole exchange — the name looked up,
/// the connection, the answer and its body.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
/// How many hops a redirect may take.
const MAX_REDIRECTS: usize = 10;
const MAX_URL: usize = 8192;

#[derive(Debug, Default)]
pub struct Request {
    /// `GET` when empty; any method reqwest knows.
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    /// Names as the wire sends them, in order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(MAX_REDIRECTS))
            .user_agent("chat/0.1 (+local agent service)")
            .build()
            .expect("an HTTP client")
    })
}

/// An address a script may call: http or https, a host, and no password in it.
pub fn check_url(url: &str) -> Result<reqwest::Url, String> {
    if url.len() > MAX_URL {
        return Err("the address is too long".into());
    }
    let parsed = reqwest::Url::parse(url.trim()).map_err(|e| format!("not an address: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("`{}` is not http or https", parsed.scheme()));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("the address has no host".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("put no password in the address: send it as a header".into());
    }
    Ok(parsed)
}

/// The crate's error in words — with the time that was actually given, since a script
/// may give its own.
fn explain(error: reqwest::Error, timeout: Duration) -> String {
    if error.is_timeout() {
        format!("no answer in time: {} s", timeout.as_secs_f64())
    } else if error.is_connect() {
        format!("could not reach it: {}", without_url(error))
    } else if error.is_redirect() {
        format!("too many redirects (more than {MAX_REDIRECTS})")
    } else if error.is_builder() {
        format!("the request is not well formed: {}", without_url(error))
    } else {
        without_url(error)
    }
}

/// The crate's words without the address repeated in them.
fn without_url(error: reqwest::Error) -> String {
    let text = error.without_url().to_string();
    text.trim_start_matches("error sending request: ")
        .to_owned()
}

/// One request, one answer. The body is read up to the limit and no further.
pub async fn send(request: Request) -> Result<Response, String> {
    let url = check_url(&request.url)?;
    let method = if request.method.trim().is_empty() {
        reqwest::Method::GET
    } else {
        reqwest::Method::from_bytes(request.method.trim().to_ascii_uppercase().as_bytes())
            .map_err(|_| format!("`{}` is not an HTTP method", request.method))?
    };
    let timeout = request.timeout.unwrap_or(DEFAULT_TIMEOUT);
    let mut outgoing = client().request(method, url).timeout(timeout);
    for (name, value) in &request.headers {
        outgoing = outgoing.header(name, value);
    }
    if let Some(body) = request.body {
        outgoing = outgoing.body(body);
    }
    let mut answer = outgoing.send().await.map_err(|e| explain(e, timeout))?;
    let status = answer.status().as_u16();
    let headers = answer
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.to_string(), value.to_string()))
        })
        .collect();
    let mut body = Vec::new();
    while let Some(chunk) = answer.chunk().await.map_err(|e| explain(e, timeout))? {
        if body.len() + chunk.len() > MAX_BODY {
            return Err(format!("the answer is larger than {} MiB", MAX_BODY >> 20));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Response {
        status,
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path, path_regex, query_param},
    };

    fn get(url: String) -> Request {
        Request {
            url,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_get_comes_back_with_its_status_headers_and_body() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/alerts"))
            .and(query_param("active", "true"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("Content-Type", "application/json")
                    .insert_header("X-Count", "3")
                    .set_body_json(json!([{ "status": "firing" }])),
            )
            .expect(1)
            .mount(&server)
            .await;
        let got = send(get(format!("{}/alerts?active=true", server.uri())))
            .await
            .unwrap();
        assert_eq!(got.status, 200);
        assert!(
            got.headers.contains(&("x-count".into(), "3".into())),
            "{:?}",
            got.headers
        );
        assert!(
            got.headers
                .contains(&("content-type".into(), "application/json".into()))
        );
        assert_eq!(got.body, br#"[{"status":"firing"}]"#);
    }

    #[tokio::test]
    async fn a_post_carries_its_headers_and_body_and_a_bad_status_is_not_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/hook"))
            .respond_with(ResponseTemplate::new(503).set_body_string("later"))
            .expect(1)
            .mount(&server)
            .await;
        let got = send(Request {
            method: "post".into(),
            url: format!("{}/hook", server.uri()),
            headers: vec![("Authorization".into(), "Bearer x".into())],
            body: Some(b"{}".to_vec()),
            ..Default::default()
        })
        .await
        .unwrap();
        assert_eq!(got.status, 503);
        assert_eq!(got.body, b"later");
    }

    #[tokio::test]
    async fn redirects_are_followed_up_to_a_point() {
        let server = MockServer::start().await;
        Mock::given(path("/start"))
            .respond_with(ResponseTemplate::new(302).insert_header("Location", "/end"))
            .mount(&server)
            .await;
        Mock::given(path("/end"))
            .respond_with(ResponseTemplate::new(200).set_body_string("arrived"))
            .expect(1)
            .mount(&server)
            .await;
        let got = send(get(format!("{}/start", server.uri()))).await.unwrap();
        assert_eq!(got.body, b"arrived");

        let server = MockServer::start().await;
        Mock::given(path_regex(".+"))
            .respond_with(ResponseTemplate::new(302).insert_header("Location", "/again"))
            .mount(&server)
            .await;
        let err = send(get(format!("{}/again", server.uri())))
            .await
            .unwrap_err();
        assert!(err.contains("too many redirects"), "{err}");
    }

    #[tokio::test]
    async fn an_answer_too_large_is_cut_off_and_said() {
        let server = MockServer::start().await;
        Mock::given(path("/big"))
            .respond_with(ResponseTemplate::new(200).set_body_string("x".repeat(MAX_BODY + 1)))
            .mount(&server)
            .await;
        let err = send(get(format!("{}/big", server.uri())))
            .await
            .unwrap_err();
        assert_eq!(err, "the answer is larger than 4 MiB");
    }

    #[tokio::test]
    async fn a_slow_answer_is_left_waiting_and_an_unreachable_one_named() {
        let server = MockServer::start().await;
        Mock::given(path("/slow"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(400)))
            .mount(&server)
            .await;
        let mut slow = get(format!("{}/slow", server.uri()));
        slow.timeout = Some(Duration::from_millis(50));
        let err = send(slow).await.unwrap_err();
        // The time the request was given, not the default.
        assert_eq!(err, "no answer in time: 0.05 s");

        // A port nothing listens on: the error names the trouble, not a stack.
        let mut gone = get("http://127.0.0.1:9/".into());
        gone.timeout = Some(Duration::from_secs(2));
        let err = send(gone).await.unwrap_err();
        assert!(err.starts_with("could not reach it"), "{err}");
    }

    #[test]
    fn an_address_is_http_with_a_host_and_no_password() {
        assert!(check_url("https://alertmanager.example:9093/api/v2/alerts").is_ok());
        assert!(check_url(" http://10.0.0.5/ ").is_ok());
        assert!(
            check_url("ftp://example.com/")
                .unwrap_err()
                .contains("not http or https")
        );
        assert!(
            check_url("not an address")
                .unwrap_err()
                .starts_with("not an address")
        );
        assert!(
            check_url("https://user:pass@example.com/")
                .unwrap_err()
                .contains("no password")
        );
        assert!(
            check_url(&format!("https://example.com/{}", "a".repeat(9_000)))
                .unwrap_err()
                .contains("too long")
        );
    }

    /// Both are refused before anything is asked of anyone — no server in these tests.
    #[tokio::test]
    async fn a_method_that_is_not_one_and_an_address_with_a_password_are_refused_first() {
        let err = send(Request {
            method: "G ET".into(),
            url: "https://example.com/".into(),
            ..Default::default()
        })
        .await
        .unwrap_err();
        assert!(err.contains("is not an HTTP method"), "{err}");
        let err = send(get("https://user:pass@example.com/".into()))
            .await
            .unwrap_err();
        assert!(err.contains("no password"), "{err}");
    }
}
