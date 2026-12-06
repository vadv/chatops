//! Browser notifications: VAPID identity, per-browser subscriptions, and Web Push delivery.
//!
//! Everything secret is in `<data>/notifications.age`, sealed by the same identity as the
//! providers. The browser gets only the public VAPID key. Subscription endpoints are capability
//! URLs, so they are never logged and never leave this file except to make their own request.
use std::{path::PathBuf, sync::Arc, time::Duration};

use base64::{
    Engine as _,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use futures::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock};
use web_push_native::{
    Auth, WebPushBuilder,
    jwt_simple::algorithms::{ECDSAP256PublicKeyLike, ES256KeyPair},
    p256::PublicKey,
};

use crate::{
    error::{ApiResult, AppError},
    ids,
    secrets::Key,
    store::{PendingQuestion, ThreadMeta},
};

/// A subscription is not worth showing hours after the work finished.
const PUSH_TTL: Duration = Duration::from_secs(60 * 60);
/// An authenticated key can add browsers, but not grow the file without limit.
const MAX_SUBSCRIPTIONS: usize = 128;
/// The VAPID contact is a required JWT claim, not a delivery address. This service has no
/// configured administrator mailbox, so use a deliberately non-deliverable one.
const VAPID_CONTACT: &str = "mailto:chatops@example.invalid";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubscriptionKeys {
    pub p256dh: String,
    pub auth: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Subscription {
    pub endpoint: String,
    pub keys: SubscriptionKeys,
    #[serde(default)]
    pub created: String,
}

/// Which events the operator wants, shared by every subscribed browser. Enabling a browser and
/// choosing the events are deliberately separate settings.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct NotificationEvents {
    #[serde(default = "enabled")]
    pub finished: bool,
    #[serde(default = "enabled")]
    pub failed: bool,
    #[serde(default = "enabled")]
    pub waiting: bool,
    #[serde(default = "enabled")]
    pub agent: bool,
}

fn enabled() -> bool {
    true
}

impl Default for NotificationEvents {
    fn default() -> Self {
        Self {
            finished: true,
            failed: true,
            waiting: true,
            agent: true,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct PushFile {
    vapid_private: String,
    #[serde(default)]
    subscriptions: Vec<Subscription>,
    #[serde(default)]
    events: NotificationEvents,
}

impl PushFile {
    fn fresh() -> Self {
        let pair = ES256KeyPair::generate();
        Self {
            vapid_private: URL_SAFE_NO_PAD.encode(pair.to_bytes()),
            subscriptions: Vec::new(),
            events: NotificationEvents::default(),
        }
    }

    fn key_pair(&self) -> Result<ES256KeyPair, String> {
        let bytes = decode(&self.vapid_private)
            .map_err(|_| "the VAPID private key is not base64url".to_string())?;
        ES256KeyPair::from_bytes(&bytes).map_err(|e| format!("the VAPID key is invalid: {e}"))
    }
}

fn decode(value: &str) -> Result<Vec<u8>, base64::DecodeError> {
    URL_SAFE_NO_PAD
        .decode(value)
        .or_else(|_| URL_SAFE.decode(value))
}

/// What the last turn did. A user stop and an interrupt deliberately have no variant: neither
/// is news worth pushing to another device.
pub enum Completion {
    Finished,
    Waiting(PendingQuestion),
    /// Replace the question on every device, removing its buttons after an answer.
    Resolved {
        question_id: String,
        answer: String,
    },
    /// An explicit `notify(message)` tool call, independent of the turn's final outcome.
    Message(String),
    Failed(String),
}

pub struct Notifications {
    path: PathBuf,
    key: Option<Arc<Key>>,
    state: RwLock<PushFile>,
    vapid: Option<ES256KeyPair>,
    public_key: Option<String>,
    load_error: Option<String>,
    writing: Mutex<()>,
    client: reqwest::Client,
}

impl Notifications {
    /// Read the identity synchronously because `App::new` is synchronous. The file is tiny and
    /// this happens once at startup; all request-path mutations use async IO.
    pub fn load(path: PathBuf, key: Option<Arc<Key>>, client: reqwest::Client) -> Self {
        let mut load_error = None;
        let state = match std::fs::read_to_string(&path) {
            Ok(raw) => match key.as_ref() {
                None => {
                    load_error = Some(format!(
                        "{} holds browser subscriptions, but the identity that opens them is unavailable",
                        path.display()
                    ));
                    PushFile::fresh()
                }
                Some(key) => match key
                    .open(&raw)
                    .map_err(|e| format!("{} cannot be opened: {e}", path.display()))
                    .and_then(|json| {
                        serde_json::from_str::<PushFile>(&json).map_err(|e| {
                            format!("{} is not a notification config: {e}", path.display())
                        })
                    }) {
                    Ok(state) => state,
                    Err(error) => {
                        load_error = Some(error);
                        PushFile::fresh()
                    }
                },
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if key.is_none() {
                    load_error =
                        Some("notifications need the service identity in secrets.key".into());
                }
                PushFile::fresh()
            }
            Err(e) => {
                load_error = Some(format!("{} could not be read: {e}", path.display()));
                PushFile::fresh()
            }
        };
        let vapid = match state.key_pair() {
            Ok(pair) => Some(pair),
            Err(error) => {
                load_error = Some(format!("{}: {error}", path.display()));
                None
            }
        };
        let public_key = vapid.as_ref().map(|pair| {
            URL_SAFE_NO_PAD.encode(pair.public_key().public_key().to_bytes_uncompressed())
        });
        if let Some(error) = &load_error {
            tracing::warn!(%error, "browser notifications are unavailable");
        }
        Self {
            path,
            key,
            state: RwLock::new(state),
            vapid,
            public_key,
            load_error,
            writing: Mutex::new(()),
            client,
        }
    }

    pub async fn public_json(&self) -> Value {
        json!({
            "available": self.load_error.is_none(),
            "public_key": self.public_key,
            "error": self.load_error,
            "events": self.state.read().await.events,
        })
    }

    pub async fn set_events(&self, events: NotificationEvents) -> ApiResult<()> {
        self.ready()?;
        self.mutate(|state| {
            state.events = events;
            Ok(())
        })
        .await
    }

    fn ready(&self) -> ApiResult<()> {
        match &self.load_error {
            Some(error) => Err(AppError::internal(error.clone())),
            None => Ok(()),
        }
    }

    /// Add or replace one browser's subscription. Re-subscribing the same endpoint is idempotent.
    pub async fn subscribe(&self, subscription: Subscription) -> ApiResult<()> {
        self.ready()?;
        validate(&subscription)?;
        self.mutate(|state| {
            if let Some(old) = state
                .subscriptions
                .iter_mut()
                .find(|old| old.endpoint == subscription.endpoint)
            {
                old.keys = subscription.keys.clone();
                return Ok(());
            }
            if state.subscriptions.len() >= MAX_SUBSCRIPTIONS {
                return Err(AppError::conflict(format!(
                    "at most {MAX_SUBSCRIPTIONS} browsers can subscribe"
                )));
            }
            let mut subscription = subscription.clone();
            subscription.created = ids::now_rfc3339();
            state.subscriptions.push(subscription);
            Ok(())
        })
        .await
    }

    pub async fn unsubscribe(&self, endpoint: &str) -> ApiResult<()> {
        self.ready()?;
        self.mutate(|state| {
            state.subscriptions.retain(|s| s.endpoint != endpoint);
            Ok(())
        })
        .await
    }

    /// One serialized read-modify-write. Publishing only after the encrypted rename means a
    /// failed save leaves both the old file and the old in-memory list in force.
    async fn mutate<F>(&self, change: F) -> ApiResult<()>
    where
        F: FnOnce(&mut PushFile) -> ApiResult<()>,
    {
        let _guard = self.writing.lock().await;
        let mut next = self.state.read().await.clone();
        change(&mut next)?;
        self.save(&next).await?;
        *self.state.write().await = next;
        Ok(())
    }

    async fn save(&self, state: &PushFile) -> ApiResult<()> {
        let key = self
            .key
            .as_ref()
            .ok_or_else(|| AppError::internal("notifications need secrets.key"))?;
        let json = serde_json::to_string_pretty(state)?;
        let sealed = key
            .seal(&json)
            .map_err(|e| AppError::internal(format!("cannot seal notifications: {e}")))?;
        let tmp = self.path.with_file_name(format!(
            ".notifications.age.{}.{}",
            std::process::id(),
            ids::random(8)
        ));
        let written = async {
            tokio::fs::write(&tmp, sealed.as_bytes()).await?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).await?;
            }
            tokio::fs::rename(&tmp, &self.path).await?;
            Ok::<(), AppError>(())
        }
        .await;
        if written.is_err() {
            tokio::fs::remove_file(&tmp).await.ok();
        }
        written
    }

    /// Send after the thread has really become idle. The detached caller does not wait for push
    /// services, and a push outage never changes the turn's outcome.
    pub fn completed(self: &Arc<Self>, thread: ThreadMeta, completion: Completion) {
        self.dispatch(thread, completion);
    }

    /// An explicit agent message goes out immediately, while its turn may still be running.
    pub fn notify(self: &Arc<Self>, thread: ThreadMeta, message: String) {
        self.dispatch(thread, Completion::Message(message));
    }

    /// Replace the actionable notification everywhere; `tag` is the question id, so the old
    /// buttons disappear instead of lingering on another device.
    pub fn question_answered(
        self: &Arc<Self>,
        thread: ThreadMeta,
        question_id: String,
        answer: String,
    ) {
        self.dispatch(
            thread,
            Completion::Resolved {
                question_id,
                answer,
            },
        );
    }

    fn dispatch(self: &Arc<Self>, thread: ThreadMeta, completion: Completion) {
        let this = self.clone();
        tokio::spawn(async move {
            if let Err(error) = this.send(thread, completion).await {
                tracing::warn!(%error, "browser notification delivery failed");
            }
        });
    }

    async fn send(&self, thread: ThreadMeta, completion: Completion) -> Result<(), String> {
        if self.load_error.is_some() {
            return Ok(());
        }
        let (subscriptions, events) = {
            let state = self.state.read().await;
            (state.subscriptions.clone(), state.events)
        };
        let enabled = match &completion {
            Completion::Finished => events.finished,
            Completion::Failed(_) => events.failed,
            Completion::Waiting(_) => events.waiting,
            Completion::Message(_) => events.agent,
            // A resolution is cleanup of a notification that may already exist, not a new
            // question. It must still go out if Waiting was switched off after the question.
            Completion::Resolved { .. } => true,
        };
        if subscriptions.is_empty() || !enabled {
            return Ok(());
        }
        let pair = self
            .vapid
            .as_ref()
            .ok_or_else(|| "the VAPID key is unavailable".to_string())?;
        let title = if thread.title.trim().is_empty() {
            "Untitled thread".to_string()
        } else {
            thread.title.chars().take(160).collect()
        };
        let tag = match &completion {
            Completion::Message(_) => format!("message:{}:{}", thread.id, ids::ulid()),
            Completion::Waiting(question) => format!("question:{}", question.id),
            Completion::Resolved { question_id, .. } => format!("question:{question_id}"),
            _ => format!("turn:{}:{}", thread.id, thread.updated),
        };
        let body = match &completion {
            Completion::Finished => "Finished".to_string(),
            Completion::Waiting(pending) => format!("Waiting for you: {}", pending.question)
                .chars()
                .take(240)
                .collect(),
            Completion::Message(message) => message.chars().take(240).collect(),
            Completion::Failed(error) => format!("Stopped with an error: {error}")
                .chars()
                .take(240)
                .collect(),
            Completion::Resolved { answer, .. } => {
                format!("Answered: {answer}").chars().take(240).collect()
            }
        };
        let mut payload = json!({
            "title": title,
            "body": body,
            "tag": tag,
            "thread": thread.id,
            "url": format!("/t/{}", thread.id),
        });
        if let Completion::Waiting(question) = &completion
            && !question.choices.is_empty()
        {
            payload["question"] = json!(question.id);
            payload["token"] = json!(question.action_token);
            payload["actions"] = json!(
                question
                    .choices
                    .iter()
                    .map(|choice| { json!({ "action": choice.id, "title": choice.title }) })
                    .collect::<Vec<_>>()
            );
        }
        if matches!(&completion, Completion::Resolved { .. }) {
            payload["resolved"] = json!(true);
        }
        let payload = payload.to_string();

        let requests = subscriptions.iter().map(|subscription| async {
            let result = self.send_one(pair, subscription, &payload).await;
            // Successes matter as much as refusals while a browser is silent: one accepted
            // subscription and one stale one are otherwise indistinguishable in the journal.
            if let Ok((status, _)) = &result
                && (200..300).contains(status)
            {
                tracing::info!(status, created = %subscription.created, "a push service accepted a notification");
            }
            (subscription.endpoint.clone(), result)
        });
        let outcomes = join_all(requests).await;
        let dead: Vec<String> = outcomes
            .into_iter()
            .filter_map(|(endpoint, result)| match result {
                Ok((404 | 410, _)) => Some(endpoint),
                Ok((status, reason)) if !(200..300).contains(&status) => {
                    // Which service said no, and why: the answer is the only way to tell a key
                    // that does not match from a token a service will not take.
                    let service = reqwest::Url::parse(&endpoint)
                        .ok()
                        .and_then(|url| url.host_str().map(str::to_owned))
                        .unwrap_or_default();
                    tracing::warn!(status, service, %reason, "a push service refused a notification");
                    None
                }
                Ok(_) => None,
                Err(error) => {
                    tracing::warn!(%error, "a push service could not be reached");
                    None
                }
            })
            .collect();
        if !dead.is_empty() {
            self.mutate(|state| {
                state.subscriptions.retain(|s| !dead.contains(&s.endpoint));
                Ok(())
            })
            .await
            .map_err(|e| e.message)?;
            tracing::info!(
                removed = dead.len(),
                "removed expired browser push subscriptions"
            );
        }
        Ok(())
    }

    async fn send_one(
        &self,
        pair: &ES256KeyPair,
        subscription: &Subscription,
        payload: &str,
    ) -> Result<(u16, String), String> {
        let endpoint: reqwest::Url = subscription
            .endpoint
            .parse()
            .map_err(|e| format!("invalid subscription endpoint: {e}"))?;
        let endpoint: http::Uri = endpoint
            .as_str()
            .parse()
            .map_err(|e| format!("invalid subscription URI: {e}"))?;
        let public = PublicKey::from_sec1_bytes(
            &decode(&subscription.keys.p256dh).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("invalid subscription public key: {e}"))?;
        let auth_bytes = decode(&subscription.keys.auth).map_err(|e| e.to_string())?;
        if auth_bytes.len() != 16 {
            return Err("a subscription auth secret must be 16 bytes".into());
        }
        let builder = WebPushBuilder::new(endpoint, public, Auth::clone_from_slice(&auth_bytes))
            .with_valid_duration(PUSH_TTL)
            .with_vapid(pair, VAPID_CONTACT);
        let request = builder
            .build(payload.as_bytes().to_vec())
            .map_err(|e| format!("cannot build a push request: {e}"))?;
        let mut request = reqwest::Request::try_from(request)
            .map_err(|e| format!("cannot adapt a push request: {e}"))?;
        *request.timeout_mut() = Some(Duration::from_secs(10));
        let response = self
            .client
            .execute(request)
            .await
            .map_err(|e| format!("push request failed: {}", e.without_url()))?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            return Ok((status, String::new()));
        }
        let reason = response
            .text()
            .await
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
        Ok((status, reason))
    }
}

fn validate(subscription: &Subscription) -> ApiResult<()> {
    if subscription.endpoint.len() > 4096 {
        return Err(AppError::bad_request("the push endpoint is too long"));
    }
    let url: reqwest::Url = subscription
        .endpoint
        .parse()
        .map_err(|_| AppError::bad_request("the push endpoint is not a URL"))?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "::1"));
    if !(url.scheme() == "https" || (url.scheme() == "http" && local))
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(AppError::bad_request(
            "a push endpoint must be an HTTPS URL without credentials or a fragment",
        ));
    }
    let public = decode(&subscription.keys.p256dh)
        .map_err(|_| AppError::bad_request("p256dh is not base64url"))?;
    PublicKey::from_sec1_bytes(&public)
        .map_err(|_| AppError::bad_request("p256dh is not a P-256 public key"))?;
    let auth = decode(&subscription.keys.auth)
        .map_err(|_| AppError::bad_request("the push auth secret is not base64url"))?;
    if auth.len() != 16 {
        return Err(AppError::bad_request(
            "the push auth secret must be 16 bytes",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use http::StatusCode;
    use std::path::Path;
    #[test]
    fn a_fresh_vapid_key_has_the_uncompressed_form_the_browser_requires() {
        let state = PushFile::fresh();
        let pair = state.key_pair().unwrap();
        let public = pair.public_key().public_key().to_bytes_uncompressed();
        assert_eq!(public.len(), 65);
        assert_eq!(public[0], 4);
        assert_eq!(pair.to_bytes().len(), 32);
    }

    fn subscription_with_secret(
        endpoint: String,
    ) -> (Subscription, web_push_native::p256::SecretKey) {
        use web_push_native::p256::elliptic_curve::{rand_core::OsRng, sec1::ToEncodedPoint};
        let secret = web_push_native::p256::SecretKey::random(&mut OsRng);
        let public = secret.public_key().to_encoded_point(false);
        (
            Subscription {
                endpoint,
                keys: SubscriptionKeys {
                    p256dh: URL_SAFE_NO_PAD.encode(public.as_bytes()),
                    auth: URL_SAFE_NO_PAD.encode([7u8; 16]),
                },
                created: String::new(),
            },
            secret,
        )
    }

    fn subscription(endpoint: String) -> Subscription {
        let pair = ES256KeyPair::generate();
        Subscription {
            endpoint,
            keys: SubscriptionKeys {
                p256dh: URL_SAFE_NO_PAD
                    .encode(pair.public_key().public_key().to_bytes_uncompressed()),
                auth: URL_SAFE_NO_PAD.encode([7u8; 16]),
            },
            created: String::new(),
        }
    }

    fn thread() -> ThreadMeta {
        ThreadMeta {
            id: "01THREAD".into(),
            chat: "01CHAT".into(),
            title: "Deploy".into(),
            status: crate::store::IDLE.into(),
            created: ids::now_rfc3339(),
            updated: ids::now_rfc3339(),
            digest_upto: 0,
            last_error: None,
            waiting_for_user: None,
            provider: None,
        }
    }

    fn bed(dir: &Path) -> Arc<Notifications> {
        let key = Arc::new(Key::load(&dir.join("secrets.key")).unwrap());
        Arc::new(Notifications::load(
            dir.join("notifications.age"),
            Some(key),
            reqwest::Client::new(),
        ))
    }

    #[tokio::test]
    async fn subscriptions_round_trip_encrypted_and_re_subscribing_does_not_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let notifications = bed(dir.path());
        let public_key = notifications.public_key.clone().unwrap();
        let subscription = subscription("https://push.example/secret-capability".into());
        notifications.subscribe(subscription.clone()).await.unwrap();
        notifications.subscribe(subscription.clone()).await.unwrap();
        assert_eq!(notifications.state.read().await.subscriptions.len(), 1);

        let raw = std::fs::read_to_string(dir.path().join("notifications.age")).unwrap();
        assert!(raw.starts_with("-----BEGIN AGE ENCRYPTED FILE-----"));
        assert!(!raw.contains("secret-capability"));
        assert!(!raw.contains("vapid_private"));

        let key = Arc::new(Key::load(&dir.path().join("secrets.key")).unwrap());
        let reloaded = Notifications::load(
            dir.path().join("notifications.age"),
            Some(key),
            reqwest::Client::new(),
        );
        assert_eq!(reloaded.public_key.as_deref(), Some(public_key.as_str()));
        assert_eq!(reloaded.state.read().await.subscriptions.len(), 1);
        reloaded.unsubscribe(&subscription.endpoint).await.unwrap();
        assert!(reloaded.state.read().await.subscriptions.is_empty());
    }

    #[tokio::test]
    async fn a_push_is_signed_encrypted_and_limited_to_one_hour() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(201))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let notifications = bed(dir.path());
        notifications
            .subscribe(subscription(format!("{}/push", server.uri())))
            .await
            .unwrap();
        notifications
            .send(thread(), Completion::Finished)
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request.headers.get("ttl").unwrap().as_bytes(), b"3600");
        assert_eq!(
            request.headers.get("content-encoding").unwrap().as_bytes(),
            b"aes128gcm"
        );
        let authorization = request
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(authorization.starts_with("vapid t="), "{authorization}");
        assert!(!String::from_utf8_lossy(&request.body).contains("Deploy"));
    }

    #[tokio::test]
    async fn a_gone_subscription_is_removed_and_an_http_push_service_is_not_accepted() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(410))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let notifications = bed(dir.path());
        notifications
            .subscribe(subscription(format!("{}/push", server.uri())))
            .await
            .unwrap();
        notifications
            .send(thread(), Completion::Finished)
            .await
            .unwrap();
        assert!(notifications.state.read().await.subscriptions.is_empty());

        let error = notifications
            .subscribe(subscription("http://push.example/insecure".into()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn an_actionable_push_decrypts_to_choices_and_its_resolution_removes_them() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(201))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let notifications = bed(dir.path());
        let (subscription, secret) = subscription_with_secret(format!("{}/push", server.uri()));
        notifications.subscribe(subscription).await.unwrap();
        let pending = PendingQuestion {
            id: "q1".into(),
            question: "Start VPN?".into(),
            choices: vec![crate::store::QuestionChoice {
                id: "approve".into(),
                title: "Approve".into(),
            }],
            expires: "2099-01-01T00:00:00.000Z".into(),
            action_token: "question-secret".into(),
        };
        notifications
            .send(thread(), Completion::Waiting(pending))
            .await
            .unwrap();
        notifications
            .set_events(NotificationEvents {
                waiting: false,
                ..Default::default()
            })
            .await
            .unwrap();
        notifications
            .send(
                thread(),
                Completion::Resolved {
                    question_id: "q1".into(),
                    answer: "Approve".into(),
                },
            )
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        let auth = Auth::clone_from_slice(&[7u8; 16]);
        let question: Value = serde_json::from_slice(
            &web_push_native::decrypt(requests[0].body.clone(), &secret, &auth).unwrap(),
        )
        .unwrap();
        assert_eq!(question["thread"], "01THREAD");
        assert_eq!(question["question"], "q1");
        assert_eq!(question["token"], "question-secret");
        assert_eq!(question["actions"][0]["action"], "approve");
        assert_eq!(question["tag"], "question:q1");

        let resolved: Value = serde_json::from_slice(
            &web_push_native::decrypt(requests[1].body.clone(), &secret, &auth).unwrap(),
        )
        .unwrap();
        assert_eq!(resolved["tag"], "question:q1");
        assert_eq!(resolved["resolved"], true);
        assert_eq!(resolved["body"], "Answered: Approve");
        assert!(
            resolved.get("actions").is_none(),
            "the answered question has no buttons"
        );
        assert!(
            resolved.get("token").is_none(),
            "the one-time token is not sent again"
        );
    }
}
