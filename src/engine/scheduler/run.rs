//! The scheduler at work: firing due jobs, running scripts and injecting what they say.

use super::*;

impl App {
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
