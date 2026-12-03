//! Scheduled injections: the records as the API shows them, the scheduler that looks
//! every few seconds, and the running of one — a message into a thread, or a script in
//! the sandbox with its memory and a way to wake threads.

use super::*;

impl App {
    /// The job as the UI sees it: with its message and the names of where it points.
    pub async fn job_api(&self, job: &Job, prompt: &str) -> Value {
        let mut value = serde_json::to_value(job).unwrap_or(Value::Null);
        let thread_title = match self.peek(&job.thread) {
            Some(h) => h.meta().title,
            None => self
                .store
                .read_thread_state(&job.chat, &job.thread)
                .await
                .map(|(m, _)| m.title)
                .unwrap_or_default(),
        };
        let chat_title = self
            .store
            .read_chat_meta(&job.chat)
            .await
            .map(|c| c.title)
            .unwrap_or_default();
        if let Some(obj) = value.as_object_mut() {
            obj.insert("prompt".into(), json!(prompt));
            obj.insert("thread_title".into(), json!(thread_title));
            obj.insert("chat_title".into(), json!(chat_title));
            // How the schedule reads, or why it does not parse.
            let readable = cron::parse(&job.schedule)
                .map(|s| cron::readable(&s, &job.schedule))
                .unwrap_or_else(|e| e);
            obj.insert("schedule_text".into(), json!(readable));
        }
        value
    }

    /// Every injection, the one due first at the top.
    pub async fn jobs_api(&self) -> Vec<Value> {
        let ids: Vec<String> = self
            .jobs
            .read()
            .await
            .iter()
            .map(|j| j.id.clone())
            .collect();
        let mut out = Vec::new();
        for id in ids {
            if let Ok((job, prompt)) = self.job_store.read(&id).await {
                out.push(self.job_api(&job, &prompt).await);
            }
        }
        out.sort_by(|a, b| a["next_run"].as_str().cmp(&b["next_run"].as_str()));
        out
    }

    async fn save_job(&self, job: Job, prompt: &str) -> Result<Value, AppError> {
        self.job_store.write(&job, prompt).await?;
        {
            let mut jobs = self.jobs.write().await;
            match jobs.iter_mut().find(|j| j.id == job.id) {
                Some(existing) => *existing = job.clone(),
                None => jobs.push(job.clone()),
            }
        }
        self.jobs_changed.notify_one();
        let value = self.job_api(&job, prompt).await;
        self.bus.send(json!({ "type": "job", "data": value }));
        Ok(value)
    }

    pub async fn delete_job(&self, id: &str) -> Result<(), AppError> {
        self.job_store.read(id).await?; // 404 when it is not there
        self.job_store.delete(id).await?;
        self.jobs.write().await.retain(|j| j.id != id);
        self.bus
            .send(json!({ "type": "job_deleted", "data": { "id": id } }));
        Ok(())
    }

    pub async fn create_job(self: &Arc<Self>, patch: JobPatch) -> Result<Value, AppError> {
        let thread_id = patch
            .thread
            .as_deref()
            .ok_or_else(|| AppError::bad_request("field `thread` is required"))?;
        let thread = self.thread(thread_id).await?;
        let kind = jobs::check_kind(patch.kind.as_deref()).map_err(AppError::bad_request)?;
        // The body is a message, or a script that at least parses.
        let body = patch
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .ok_or_else(|| {
                AppError::bad_request(if kind == jobs::KIND_SCRIPT {
                    "field `prompt` is required: the Lua script"
                } else {
                    "field `prompt` is required: the message to inject"
                })
            })?
            .to_string();
        if kind == jobs::KIND_SCRIPT {
            sandbox::check(&body).map_err(AppError::bad_request)?;
        }
        let schedule = patch.schedule.clone().unwrap_or_default();
        let parsed = cron::parse(&schedule).map_err(AppError::bad_request)?;
        check_not_past(&parsed)?;
        // A model in a loop stops here.
        let count = self
            .jobs
            .read()
            .await
            .iter()
            .filter(|j| j.chat == thread.chat_id)
            .count();
        if count >= jobs::MAX_PER_CHAT {
            return Err(AppError::conflict(format!(
                "this chat already has {} injections, the most one chat may have",
                jobs::MAX_PER_CHAT
            )));
        }
        let name = patch
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if kind == jobs::KIND_SCRIPT {
                    jobs::name_from_script(&body)
                } else {
                    jobs::name_from(&body)
                }
            });
        let now = OffsetDateTime::now_utc();
        let job = Job {
            id: ids::ulid(),
            thread: thread_id.to_string(),
            chat: thread.chat_id.clone(),
            name,
            schedule,
            enabled: patch.enabled.unwrap_or(true),
            // A script's message waits for the thread; a message's run may be dropped.
            if_busy: match patch.if_busy.as_deref() {
                Some(_) => check_if_busy(patch.if_busy.as_deref())?,
                None if kind == jobs::KIND_SCRIPT => jobs::QUEUE_IF_BUSY.to_string(),
                None => jobs::SKIP_IF_BUSY.to_string(),
            },
            created: ids::now_rfc3339(),
            updated: ids::now_rfc3339(),
            next_run: parsed.next_after(now).map(|t| cron::stamp(&t)),
            last_run: None,
            last_status: None,
            runs: 0,
            kind,
            last_output: None,
            failures: 0,
            state: Value::Null,
        };
        self.save_job(job, &body).await
    }

    pub async fn update_job(
        self: &Arc<Self>,
        id: &str,
        patch: JobPatch,
    ) -> Result<Value, AppError> {
        let (mut job, mut body) = self.job_store.read(id).await?;
        if let Some(thread_id) = patch.thread {
            let thread = self.thread(&thread_id).await?;
            job.thread = thread_id;
            job.chat = thread.chat_id.clone();
        }
        if let Some(kind) = patch.kind {
            job.kind = jobs::check_kind(Some(&kind)).map_err(AppError::bad_request)?;
        }
        let body_changed = if let Some(text) = patch
            .prompt
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
        {
            body = text;
            true
        } else {
            false
        };
        if job.is_script() {
            // Said now, rather than by a run that wakes nobody.
            sandbox::check(&body).map_err(AppError::bad_request)?;
        }
        if body_changed {
            // A script that was changed is given a clean slate.
            job.failures = 0;
        }
        if let Some(name) = patch
            .name
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
        {
            job.name = name;
        }
        if patch.if_busy.is_some() {
            job.if_busy = check_if_busy(patch.if_busy.as_deref())?;
        }
        // A changed schedule, or switching the job back on, starts counting from now.
        let mut recount = false;
        if let Some(schedule) = patch.schedule.filter(|s| *s != job.schedule) {
            check_not_past(&cron::parse(&schedule).map_err(AppError::bad_request)?)?;
            job.schedule = schedule;
            recount = true;
        }
        if let Some(enabled) = patch.enabled {
            recount |= enabled && !job.enabled;
            job.enabled = enabled;
        }
        if recount {
            let parsed = cron::parse(&job.schedule).map_err(AppError::bad_request)?;
            job.next_run = parsed
                .next_after(OffsetDateTime::now_utc())
                .map(|t| cron::stamp(&t));
        }
        job.updated = ids::now_rfc3339();
        self.save_job(job, &body).await
    }

    /// Run an injection right away, without touching its schedule.
    pub async fn run_job_now(self: &Arc<Self>, id: &str) -> Result<Value, AppError> {
        let (job, body) = self.job_store.read(id).await?;
        self.fire(&job, &body, false).await
    }

    /// A dry run of a script: it runs now, as it would on its schedule, except that
    /// nothing is injected and nothing is kept — no record, no memory.
    pub async fn dry_run(self: &Arc<Self>, thread_id: &str, code: &str) -> Result<Value, AppError> {
        let thread = self.thread(thread_id).await?;
        sandbox::check(code).map_err(AppError::bad_request)?;
        let job = Job {
            id: DRY_RUN.into(),
            thread: thread_id.to_string(),
            chat: thread.chat_id.clone(),
            name: jobs::name_from_script(code),
            schedule: String::new(),
            enabled: false,
            if_busy: jobs::QUEUE_IF_BUSY.to_string(),
            created: String::new(),
            updated: String::new(),
            next_run: None,
            last_run: None,
            last_status: None,
            runs: 0,
            kind: jobs::KIND_SCRIPT.to_string(),
            last_output: None,
            failures: 0,
            state: Value::Null,
        };
        let (out, mut trace) = tools::LiveOutput::channel();
        let ctx = ToolCtx {
            app: self.clone(),
            chat_id: job.chat.clone(),
            thread_id: job.thread.clone(),
            cancel: CancellationToken::new(),
            out,
        };
        let inject: Inject = {
            let (app, job) = (self.clone(), job.clone());
            Arc::new(move |args| {
                let (app, job) = (app.clone(), job.clone());
                Box::pin(async move { app.inject_from(&job, args).await })
            })
        };
        let outcome = sandbox::run_with(
            ctx,
            code.to_string(),
            Extras {
                state: Value::Null,
                inject: Some(inject),
            },
        )
        .await;
        let mut called = String::new();
        while let Ok(line) = trace.try_recv() {
            called.push_str(&line);
            called.push('\n');
        }
        let outcome = outcome.unwrap_or_else(|why| sandbox::Outcome {
            output: why.clone(),
            error: Some(why),
            ..Default::default()
        });
        Ok(json!({
            "ok": outcome.error.is_none(),
            "error": outcome.error,
            "output": self.masker(&job.chat).await.text(&outcome.output),
            "calls": called,
            "injected": outcome.injected,
        }))
    }

    /// Put the message into the thread — unless the thread is busy and the job skips —
    /// and write down how it went. A scheduled run also moves `next_run` forward.
    async fn fire(
        self: &Arc<Self>,
        job: &Job,
        body: &str,
        scheduled: bool,
    ) -> Result<Value, AppError> {
        if job.is_script() {
            return self.fire_script(job, body, scheduled).await;
        }
        let mut next = job.clone();
        let now = ids::now_rfc3339();
        let status: &str = match self.thread(&job.thread).await {
            Err(_) => {
                // Nothing to inject into any more; stop trying until someone says otherwise.
                next.enabled = false;
                "thread gone"
            }
            Ok(h) => match h.status().as_str() {
                CLOSED => "thread closed",
                RUNNING if job.if_busy == jobs::SKIP_IF_BUSY => "skipped",
                _ => match self.inject(&h, job, body.to_string()).await {
                    Ok(()) => "injected",
                    Err(_) => "failed",
                },
            },
        };
        next.last_run = Some(now.clone());
        next.last_status = Some(status.to_string());
        next.runs += 1;
        next.updated = now;
        if scheduled {
            advance(&mut next);
        }
        self.save_job(next, body).await
    }

    /// Run a job's script: in the sandbox, with its memory and a way to wake threads.
    /// One at a time — a run still going is not run over — and the outcome is written
    /// into the record as it is then, not as it was when the run began.
    async fn fire_script(
        self: &Arc<Self>,
        job: &Job,
        code: &str,
        scheduled: bool,
    ) -> Result<Value, AppError> {
        if !self
            .running_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(job.id.clone())
        {
            return self
                .record_script(
                    job,
                    "skipped",
                    "skipped: the previous run was still going",
                    None,
                )
                .await;
        }
        let _running = Running(&self.running_jobs, job.id.clone());

        // The schedule moves on before the run, so that a restart in the middle costs this
        // one run and not a storm of them.
        let mut opened = job.clone();
        opened.last_run = Some(ids::now_rfc3339());
        opened.last_status = Some(jobs::RUNNING_STATUS.to_string());
        opened.runs += 1;
        opened.updated = ids::now_rfc3339();
        if scheduled {
            advance(&mut opened);
        }
        self.save_job(opened, code).await?;

        let (out, mut trace) = tools::LiveOutput::channel();
        let ctx = ToolCtx {
            app: self.clone(),
            chat_id: job.chat.clone(),
            thread_id: job.thread.clone(),
            cancel: CancellationToken::new(),
            out,
        };
        let inject: Inject = {
            let (app, job) = (self.clone(), job.clone());
            Arc::new(move |args| {
                let (app, job) = (app.clone(), job.clone());
                Box::pin(async move { app.inject_from(&job, args).await })
            })
        };
        let outcome = sandbox::run_with(
            ctx,
            code.to_string(),
            Extras {
                state: job.state.clone(),
                inject: Some(inject),
            },
        )
        .await;
        let mut called = String::new();
        while let Ok(line) = trace.try_recv() {
            called.push_str(&line);
            called.push('\n');
        }
        let outcome = outcome.unwrap_or_else(|why| sandbox::Outcome {
            output: why.clone(),
            error: Some(why),
            ..Default::default()
        });
        // The page keeps the script's own words, then what it called — masked like
        // everything a chat's secrets touch.
        let mut shown = outcome.output.clone();
        if !called.trim().is_empty() {
            shown.push_str("\n— calls:\n");
            shown.push_str(&called);
        }
        let shown = self.masker(&job.chat).await.text(&shown);
        let status = match &outcome.error {
            Some(_) if outcome.timed_out => "timeout",
            Some(_) => "failed",
            None if outcome.injected > 0 => "injected",
            None => "ran",
        };
        self.record_script(job, status, &shown, outcome.state).await
    }

    /// Write how a script's run went into its record — as the record is now: edited,
    /// paused or deleted while the script ran. The memory is kept only from a run that
    /// finished. After so many failures in a row, the job's own thread is told.
    async fn record_script(
        self: &Arc<Self>,
        job: &Job,
        status: &str,
        output: &str,
        state: Option<Value>,
    ) -> Result<Value, AppError> {
        let Ok((mut current, body)) = self.job_store.read(&job.id).await else {
            // Deleted while it ran: nothing left to tell.
            return Ok(Value::Null);
        };
        let now = ids::now_rfc3339();
        // A run begins by writing `runs`; one that was skipped for an earlier one counts too.
        if status == "skipped" {
            current.runs += 1;
        }
        current.last_run = Some(now.clone());
        current.updated = now;
        current.last_status = Some(status.to_string());
        current.last_output = Some(cut(output, jobs::MAX_OUTPUT));
        match status {
            "failed" | "timeout" => current.failures += 1,
            "ran" | "injected" => current.failures = 0,
            _ => {}
        }
        if let Some(state) = state.filter(|_| matches!(status, "ran" | "injected")) {
            let bytes =
                serde_json::to_vec(&state).map_err(|e| AppError::internal(e.to_string()))?;
            if bytes.len() > jobs::MAX_STATE {
                current.failures += 1;
                current.last_status = Some("failed".into());
                current.last_output = Some(format!(
                    "the script's memory is {} KB after this run; the most it may keep is {} — keep less in `state`",
                    bytes.len() >> 10,
                    jobs::MAX_STATE >> 10
                ));
            } else {
                current.state = state;
            }
        }
        let noticed = current.clone();
        let value = self.save_job(current, &body).await?;
        if noticed.failures > 0 && noticed.failures % jobs::NOTICE_EVERY == 0 {
            self.tell_of_failures(&noticed).await;
        }
        Ok(value)
    }

    /// A watcher that stopped working is worse than none: every so many failed runs in
    /// a row, the job's own thread hears of it.
    async fn tell_of_failures(self: &Arc<Self>, job: &Job) {
        let Ok(h) = self.thread(&job.thread).await else {
            return;
        };
        if h.status() == CLOSED {
            return;
        }
        let output: String = job
            .last_output
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(1500)
            .collect();
        let text = format!(
            "The script “{}” failed {} times in a row.\n\nIts last output:\n{}",
            job.name, job.failures, output
        );
        if let Err(e) = self.inject(&h, job, text).await {
            tracing::warn!(job = %job.id, error = %e.message, "could not tell the thread of a failing script");
        }
    }

    /// `inject{ … }` from a job's script: the job's own chat and thread unless it names
    /// another; the job's own `if_busy` when that thread is busy.
    async fn inject_from(
        self: &Arc<Self>,
        job: &Job,
        args: InjectArgs,
    ) -> Result<Injected, String> {
        // A dry run shows what it would do, and does none of it.
        if job.id == DRY_RUN {
            if args.text.trim().is_empty() {
                return Err("`text` is empty: nothing to inject".into());
            }
            return Ok(Injected::DryRun);
        }
        let thread_id = args.thread.clone().unwrap_or_else(|| job.thread.clone());
        let thread = self
            .thread(&thread_id)
            .await
            .map_err(|_| format!("no thread `{thread_id}`"))?;
        if let Some(chat) = &args.chat
            && thread.chat_id != *chat
        {
            return Err(format!(
                "thread `{thread_id}` is not in chat `{chat}`: it is in `{}`",
                thread.chat_id
            ));
        }
        match thread.status().as_str() {
            CLOSED => Ok(Injected::Closed),
            RUNNING if job.if_busy == jobs::SKIP_IF_BUSY => Ok(Injected::Skipped),
            _ => self
                .inject(&thread, job, args.text)
                .await
                .map(|()| Injected::Queued)
                .map_err(|e| e.message),
        }
    }

    /// Put a job's message into a thread's queue, marked as coming from that job.
    async fn inject(
        self: &Arc<Self>,
        h: &Arc<ThreadHandle>,
        job: &Job,
        text: String,
    ) -> Result<(), AppError> {
        {
            let mut inner = h.lock();
            if inner.meta.status == CLOSED {
                return Err(AppError::conflict("thread is closed"));
            }
            inner.queue.push_back(Queued {
                when: crate::store::Delivery::Queue,
                id: ids::ulid(),
                ts: ids::now_rfc3339(),
                text,
                job: Some(JobRef {
                    id: job.id.clone(),
                    name: job.name.clone(),
                    kind: job.kind.clone(),
                }),
                attachments: Vec::new(),
            });
            inner.meta.updated = ids::now_rfc3339();
            emit_status(&mut inner);
        }
        h.persist(&self.store).await;
        super::turn::kick(self.clone(), h.clone());
        Ok(())
    }

    pub(super) async fn run_due_jobs(self: &Arc<Self>) {
        let now = OffsetDateTime::now_utc();
        let due: Vec<Job> = self
            .jobs
            .read()
            .await
            .iter()
            .filter(|job| {
                job.enabled
                    && job
                        .next_run
                        .as_deref()
                        .and_then(|next| OffsetDateTime::parse(next, &Rfc3339).ok())
                        .is_some_and(|next| next <= now)
            })
            .cloned()
            .collect();
        for job in due {
            // A script may take a minute: on a task of its own, so that it holds up
            // nobody else. A message is over in a blink, where it stands.
            let script = job.is_script();
            let app = self.clone();
            let run = async move {
                match app.job_store.read(&job.id).await {
                    Ok((job, body)) => {
                        if let Err(e) = app.fire(&job, &body, true).await {
                            tracing::error!(job = %job.id, error = %e.message, "injection failed");
                        }
                    }
                    Err(e) => {
                        tracing::error!(job = %job.id, error = %e.message, "cannot read injection")
                    }
                }
            };
            if script {
                tokio::spawn(run);
            } else {
                run.await;
            }
        }
    }

    /// Looks every few seconds whether an injection is due — and at once when one is added.
    pub fn start_scheduler(self: &Arc<Self>) {
        let app = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(15));
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = app.jobs_changed.notified() => {}
                }
                app.run_due_jobs().await;
            }
        });
    }
}

/// The id of the record a dry run never writes.
const DRY_RUN: &str = "dry-run";

/// A script's run, for as long as it lasts: the job is not run over meanwhile.
struct Running<'a>(&'a Mutex<HashSet<String>>, String);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.1);
    }
}

/// A `once` in the past would sit there enabled and never run: said, not scheduled.
fn check_not_past(schedule: &Schedule) -> Result<(), AppError> {
    match schedule {
        Schedule::Once(at) if *at < OffsetDateTime::now_utc() => Err(AppError::bad_request(
            "that time is in the past: give a time to come, as in `once 2026-12-02T09:00:00Z`",
        )),
        _ => Ok(()),
    }
}

/// A scheduled run over: the next one is counted from now, and `once` has had its run.
fn advance(job: &mut Job) {
    let schedule = cron::parse(&job.schedule);
    job.next_run = schedule
        .as_ref()
        .ok()
        .and_then(|s| s.next_after(OffsetDateTime::now_utc()))
        .map(|t| cron::stamp(&t));
    if matches!(schedule, Ok(Schedule::Once(_))) {
        job.enabled = false;
        job.next_run = None;
    }
}

/// The start of a text, to a point, with a word of what is left out.
fn cut(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    let left = text.chars().count().saturating_sub(max);
    if left > 0 {
        out.push_str(&format!("\n… [+{left} characters]"));
    }
    out
}

fn check_if_busy(value: Option<&str>) -> Result<String, AppError> {
    match value {
        None => Ok(jobs::SKIP_IF_BUSY.to_string()),
        Some(v) if v == jobs::SKIP_IF_BUSY || v == jobs::QUEUE_IF_BUSY => Ok(v.to_string()),
        Some(_) => Err(AppError::bad_request("`if_busy` must be `skip` or `queue`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::testkit::*;

    #[tokio::test]
    async fn a_due_injection_puts_its_message_into_the_thread() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let h = app
            .create_thread(&chat.id, Some("Ops".to_string()))
            .await
            .unwrap();

        let job = app
            .create_job(JobPatch {
                thread: Some(h.id.clone()),
                prompt: Some("Check the certificates before anyone wakes up".into()),
                schedule: Some("0 6 * * *".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            job["name"], "Check the certificates before anyone wakes up",
            "named after its message"
        );
        assert_eq!(job["thread_title"], "Ops");
        assert!(
            job["next_run"].as_str().unwrap().contains("T06:00:00"),
            "first run tomorrow at six"
        );
        assert_eq!(job["schedule_text"], "Every day at 06:00 UTC");

        // Pull the next run into the past, as it would be after a restart.
        pull_due(&app, 0).await;
        app.run_due_jobs().await;
        assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);

        let blocks = h.blocks();
        assert_eq!(blocks[0].attrs["job"], job["id"]);
        assert_eq!(blocks[0].attrs["job_name"], job["name"]);
        assert_eq!(
            blocks[0].text,
            "Check the certificates before anyone wakes up"
        );

        let (stored, prompt) = app
            .job_store
            .read(job["id"].as_str().unwrap())
            .await
            .unwrap();
        assert_eq!(stored.last_status.as_deref(), Some("injected"));
        assert_eq!(stored.runs, 1);
        assert!(stored.next_run.as_deref().unwrap() > "2000");
        assert_eq!(prompt, "Check the certificates before anyone wakes up");
    }

    #[tokio::test]
    async fn a_busy_thread_is_left_alone_unless_the_job_waits() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with("c", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();
        let id = app
            .create_job(JobPatch {
                thread: Some(h.id.clone()),
                prompt: Some("scheduled".into()),
                schedule: Some("every 10m".into()),
                ..Default::default()
            })
            .await
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        app.post_message(&h, "first".into()).await.unwrap();
        assert!(wait_until(Duration::from_secs(30), || h.status() == RUNNING).await);

        // Due while the thread works, and the job skips: nothing is injected.
        pull_due(&app, 0).await;
        app.run_due_jobs().await;
        assert_eq!(
            app.job_store
                .read(&id)
                .await
                .unwrap()
                .0
                .last_status
                .as_deref(),
            Some("skipped")
        );
        assert!(h.queue().is_empty());

        // Told to wait instead, it joins the conversation at the next step.
        app.update_job(
            &id,
            JobPatch {
                if_busy: Some("queue".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        pull_due(&app, 0).await;
        app.run_due_jobs().await;
        assert_eq!(
            app.job_store
                .read(&id)
                .await
                .unwrap()
                .0
                .last_status
                .as_deref(),
            Some("injected")
        );
        // It joins the running turn at its next step, so the whole thing ends as one turn
        // with one final answer — not as a second turn.
        assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);
        let blocks = h.blocks();
        let at = blocks
            .iter()
            .position(|b| {
                b.kind == Kind::User
                    && b.attrs.get("job").and_then(Value::as_str) == Some(id.as_str())
            })
            .expect("injected");
        assert_eq!(
            blocks[at - 1].kind,
            Kind::Tool,
            "delivered right after a tool result"
        );
        assert!(
            blocks[at + 1..]
                .iter()
                .any(|b| b.kind == Kind::Assistant && !b.tool_calls().is_empty()),
            "the model picked it up"
        );
    }

    #[tokio::test]
    async fn a_one_shot_injection_switches_itself_off_after_running() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app.store.create_chat("c", "default").await.unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();
        let id = app
            .create_job(JobPatch {
                thread: Some(h.id.clone()),
                prompt: Some("once".into()),
                schedule: Some("once 2999-01-01T00:00:00Z".into()),
                ..Default::default()
            })
            .await
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        pull_due(&app, 0).await;
        app.run_due_jobs().await;
        let (job, _) = app.job_store.read(&id).await.unwrap();
        assert!(!job.enabled);
        assert!(job.next_run.is_none());
        assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);
    }

    #[tokio::test]
    async fn a_bad_injection_is_refused_with_a_reason() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app.store.create_chat("c", "default").await.unwrap();
        let h = app.create_thread(&chat.id, None).await.unwrap();
        let err = |r: Result<Value, AppError>| r.err().map(|e| e.message).unwrap_or_default();
        let base = JobPatch {
            thread: Some(h.id.clone()),
            prompt: Some("x".into()),
            ..Default::default()
        };
        assert!(
            err(app
                .create_job(JobPatch {
                    schedule: Some("whenever".into()),
                    ..base.clone()
                })
                .await)
            .contains("five fields")
        );
        assert!(
            err(app
                .create_job(JobPatch {
                    schedule: Some("every 30s".into()),
                    ..base.clone()
                })
                .await)
            .contains("m, h, d or w")
        );
        assert!(
            err(app
                .create_job(JobPatch {
                    schedule: Some("every 0h".into()),
                    ..base.clone()
                })
                .await)
            .contains("once a minute")
        );
        assert!(
            err(app
                .create_job(JobPatch {
                    schedule: Some("0 6 * * *".into()),
                    if_busy: Some("hope".into()),
                    ..base.clone()
                })
                .await)
            .contains("skip")
        );
        assert!(
            err(app
                .create_job(JobPatch {
                    schedule: Some("0 6 * * *".into()),
                    thread: Some("nope".into()),
                    ..base.clone()
                })
                .await)
            .contains("not found")
        );
        assert!(app.jobs_api().await.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_script_job_runs_with_its_memory_and_wakes_its_thread() {
        let (_dir, app, _chat, h) = script_bed().await;
        let id = make_script(
            &app,
            &h.id,
            "-- Ticker\nstate.n = (state.n or 0) + 1\ninject{ text = \"tick \" .. state.n }\nreturn \"run \" .. state.n",
            "every 1h",
        )
        .await;
        let (job, _) = record(&app, &id).await;
        assert_eq!(job.name, "Ticker");
        assert_eq!(job.if_busy, jobs::QUEUE_IF_BUSY);
        assert_eq!(job.kind, jobs::KIND_SCRIPT);

        let run = app.run_job_now(&id).await.unwrap();
        assert_eq!(run["last_status"], "injected");
        assert!(
            run["last_output"]
                .as_str()
                .unwrap()
                .starts_with("run 1\n— calls:\n→ inject: queued"),
            "{run}"
        );
        let (job, _) = record(&app, &id).await;
        assert_eq!(job.state, json!({ "n": 1 }));
        assert_eq!((job.failures, job.runs), (0, 1));
        let block = message_from(&h, "Ticker", Duration::from_secs(30))
            .await
            .expect("the thread heard");
        assert_eq!(block.text, "tick 1");
        assert_eq!(block.attrs["job_kind"], "script");

        // The next run remembers.
        app.run_job_now(&id).await.unwrap();
        let (job, _) = record(&app, &id).await;
        assert_eq!(job.state, json!({ "n": 2 }));
        assert!(job.last_output.as_deref().unwrap().contains("run 2"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failing_script_keeps_its_memory_and_after_three_tells_its_thread() {
        let (_dir, app, _chat, h) = script_bed().await;
        let id = make_script(
            &app,
            &h.id,
            "-- Watcher\nerror(\"boom \" .. tostring(state.n))",
            "every 1h",
        )
        .await;
        let (mut job, code) = record(&app, &id).await;
        job.state = json!({ "n": 0 });
        app.job_store.write(&job, &code).await.unwrap();

        for round in 1..=2 {
            app.run_job_now(&id).await.unwrap();
            let (job, _) = record(&app, &id).await;
            assert_eq!(
                (job.failures, job.last_status.as_deref()),
                (round, Some("failed"))
            );
            // The memory never moved, so every run sees the same `n`.
            assert!(
                job.last_output.as_deref().unwrap().contains("boom 0"),
                "{job:?}"
            );
            assert_eq!(job.state, json!({ "n": 0 }), "a failed run keeps nothing");
        }
        assert!(
            message_from(&h, "Watcher", Duration::from_millis(400))
                .await
                .is_none(),
            "not yet"
        );

        // The third: the job's own thread hears that its script stopped working.
        app.run_job_now(&id).await.unwrap();
        let (job, _) = record(&app, &id).await;
        assert_eq!(job.failures, 3);
        let notice = message_from(&h, "Watcher", Duration::from_secs(30))
            .await
            .expect("told");
        assert!(
            notice
                .text
                .starts_with("The script “Watcher” failed 3 times in a row.\n\nIts last output:\n"),
            "{}",
            notice.text
        );
        assert!(notice.text.contains("boom 0"));

        // Fixed: the next good run starts the count over.
        app.update_job(
            &id,
            JobPatch {
                prompt: Some("state.n = 1 return \"fixed\"".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let (job, _) = record(&app, &id).await;
        assert_eq!((job.failures, job.state.clone()), (0, json!({ "n": 0 })));
        app.run_job_now(&id).await.unwrap();
        let (job, _) = record(&app, &id).await;
        assert_eq!((job.failures, job.state.clone()), (0, json!({ "n": 1 })));
        assert_eq!(job.last_status.as_deref(), Some("ran"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_memory_too_large_is_not_kept_and_the_run_counts_as_failed() {
        let (_dir, app, _chat, _h) = script_bed().await;
        let id = make_script(
            &app,
            &_h.id,
            "state.big = string.rep('x', 70000) return \"big\"",
            "every 1h",
        )
        .await;
        app.run_job_now(&id).await.unwrap();
        let (job, _) = record(&app, &id).await;
        assert_eq!(job.last_status.as_deref(), Some("failed"));
        assert_eq!(job.failures, 1);
        assert!(
            job.last_output.as_deref().unwrap().starts_with(
                "the script's memory is 68 KB after this run; the most it may keep is 64"
            ),
            "{job:?}"
        );
        assert_eq!(job.state, Value::Null);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_long_script_is_not_run_over_and_its_record_is_not_clobbered() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};
        let (_dir, app, _chat, _h) = script_bed().await;
        let server = MockServer::start().await;
        Mock::given(path("/slow"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string("slow")
                    .set_delay(Duration::from_millis(600)),
            )
            .mount(&server)
            .await;
        let id = make_script(
            &app,
            &_h.id,
            &format!(
                "local r = http.request{{ url = \"{}/slow\" }} return r.text",
                server.uri()
            ),
            "every 1h",
        )
        .await;

        // The first run is still going when the second is asked for: skipped, and said.
        let app2 = app.clone();
        let id2 = id.clone();
        let first = tokio::spawn(async move { app2.run_job_now(&id2).await });
        // The first run has opened its record and is at work.
        let job = wait_status(&app, &id, |s| s == jobs::RUNNING_STATUS).await;
        assert_eq!(job.last_status.as_deref(), Some(jobs::RUNNING_STATUS));
        let second = app.run_job_now(&id).await.unwrap();
        assert_eq!(second["last_status"], "skipped");
        assert_eq!(
            second["last_output"],
            "skipped: the previous run was still going"
        );

        // Edited while it ran: the edit stays, the outcome lands beside it.
        app.update_job(
            &id,
            JobPatch {
                name: Some("Renamed while running".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let first = first.await.unwrap().unwrap();
        assert_eq!(first["last_status"], "ran");
        assert!(
            first["last_output"].as_str().unwrap().contains("slow"),
            "{first}"
        );
        let (job, _) = record(&app, &id).await;
        assert_eq!(job.name, "Renamed while running");
        assert_eq!(
            (job.runs, job.failures, job.last_status.as_deref()),
            (2, 0, Some("ran"))
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_once_script_is_spent_before_it_runs() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};
        let (_dir, app, _chat, _h) = script_bed().await;
        let server = MockServer::start().await;
        Mock::given(path("/slow"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string("slow")
                    .set_delay(Duration::from_millis(400)),
            )
            .mount(&server)
            .await;
        let id = make_script(
            &app,
            &_h.id,
            &format!(
                "http.request{{ url = \"{}/slow\" }} return \"once\"",
                server.uri()
            ),
            "once 2999-01-01T00:00:00Z",
        )
        .await;
        pull_due(&app, 0).await;
        app.run_due_jobs().await;
        // The schedule moved on before the script did its work: a restart now costs this
        // one run, not the next one.
        let job = wait_status(&app, &id, |s| s == jobs::RUNNING_STATUS).await;
        assert!(!job.enabled && job.next_run.is_none(), "{job:?}");
        let job = wait_status(&app, &id, |s| s != jobs::RUNNING_STATUS).await;
        assert_eq!(job.last_status.as_deref(), Some("ran"));
        assert!(!job.enabled);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn scripts_are_checked_before_they_are_scheduled() {
        let (_dir, app, _chat, h) = script_bed().await;
        let bad = app
            .create_job(JobPatch {
                thread: Some(h.id.clone()),
                kind: Some(jobs::KIND_SCRIPT.to_string()),
                prompt: Some("local x = = 1".into()),
                schedule: Some("every 1h".into()),
                ..Default::default()
            })
            .await;
        assert!(
            bad.unwrap_err()
                .message
                .contains("the script does not parse: script:1:")
        );
        let bad = app
            .create_job(JobPatch {
                thread: Some(h.id.clone()),
                kind: Some("poem".into()),
                prompt: Some("roses are red".into()),
                schedule: Some("every 1h".into()),
                ..Default::default()
            })
            .await;
        assert!(
            bad.unwrap_err()
                .message
                .contains("`kind` must be `message` or `script`")
        );
        let bad = app
            .create_job(JobPatch {
                thread: Some(h.id.clone()),
                kind: Some(jobs::KIND_SCRIPT.to_string()),
                prompt: Some("  ".into()),
                schedule: Some("every 1h".into()),
                ..Default::default()
            })
            .await;
        assert!(bad.unwrap_err().message.contains("the Lua script"));
        // A message keeps its old default.
        let message = app
            .create_job(JobPatch {
                thread: Some(h.id.clone()),
                prompt: Some("Check the certificates".into()),
                schedule: Some("every 1h".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(message["kind"], "message");
        assert_eq!(message["if_busy"], "skip");
        // An edited script is checked too, and a bad one is refused.
        let id = make_script(&app, &h.id, "return 1", "every 1h").await;
        let bad = app
            .update_job(
                &id,
                JobPatch {
                    prompt: Some("return +".into()),
                    ..Default::default()
                },
            )
            .await;
        assert!(bad.unwrap_err().message.contains("does not parse"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_script_may_wake_another_chat_and_is_told_where_it_cannot() {
        let (_dir, app, _chat, _h) = script_bed().await;
        let other = app
            .store
            .create_chat_with("d", "default", crate::store::MODE_ACT, vec![])
            .await
            .unwrap();
        let theirs = app
            .create_thread(&other.id, Some("Theirs".to_string()))
            .await
            .unwrap();
        let id = make_script(
            &app,
            &_h.id,
            &format!(
                "local a = inject{{ thread = \"{}\", text = \"to theirs\" }}\nlocal b = inject{{ thread = \"01M8RVHNQA1QYYNERHG1329049\", text = \"nowhere\" }}\nlocal c = inject{{ thread = \"{}\", chat = \"01M8RJR12SK8949W10V93J134Z\", text = \"wrong chat\" }}\nreturn a .. \" | \" .. b .. \" | \" .. c",
                theirs.id, theirs.id
            ),
            "every 1h",
        )
        .await;
        let run = app.run_job_now(&id).await.unwrap();
        assert_eq!(run["last_status"], "injected");
        let out = run["last_output"].as_str().unwrap();
        assert!(
            out.contains("queued | no thread `01M8RVHNQA1QYYNERHG1329049` | thread `"),
            "{out}"
        );
        assert!(
            out.contains("` is not in chat `01M8RJR12SK8949W10V93J134Z`: it is in `"),
            "{out}"
        );
        let block = message_from(
            &theirs,
            run["name"].as_str().unwrap(),
            Duration::from_secs(30),
        )
        .await
        .expect("theirs heard");
        assert_eq!(block.text, "to theirs");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_a_script_prints_of_a_secret_is_masked_in_its_record() {
        let (_dir, app, chat, _h) = script_bed().await;
        app.secrets(&chat.id)
            .await
            .unwrap()
            .write("token", b"hunter2-token", None, false)
            .await
            .unwrap();
        let id = make_script(
            &app,
            &_h.id,
            "print(tools.secret_read{ name = \"token\" }) return \"done\"",
            "every 1h",
        )
        .await;
        app.run_job_now(&id).await.unwrap();
        let (job, _) = record(&app, &id).await;
        let out = job.last_output.as_deref().unwrap();
        assert!(out.contains("‹secret:token›"), "{out}");
        assert!(!out.contains("hunter2"), "{out}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_dry_run_shows_an_injection_and_does_none_of_it() {
        let (_dir, app, _chat, h) = script_bed().await;
        let dry = app
            .dry_run(&h.id, "local a = inject{ text = \"would wake\" } state.kept = true return a .. \" | kept\"")
            .await
            .unwrap();
        assert_eq!(dry["ok"], true);
        assert_eq!(dry["output"], "dry run: not injected | kept");
        assert_eq!(dry["calls"], "→ inject: dry run: not injected\n");
        assert_eq!(dry["injected"], 0);
        assert!(
            h.blocks().iter().all(|b| b.attrs.get("job_name").is_none()),
            "nothing was injected"
        );
        assert_eq!(app.jobs.read().await.len(), 0, "no record was made");
        let bad = app.dry_run(&h.id, "return +").await;
        assert!(bad.unwrap_err().message.contains("does not parse"));
    }
}
