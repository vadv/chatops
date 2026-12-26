//! Scheduled injections as the admin edits them: their record and their schedule.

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

    /// A late run must not resurrect a deleted job or undo a change of owner.
    pub(super) async fn save_job(&self, job: Job, prompt: &str) -> Result<Value, AppError> {
        let owner = job.thread.clone();
        self.publish_job(job, prompt, Some(&owner)).await
    }

    async fn publish_job(
        &self,
        job: Job,
        prompt: &str,
        previous_owner: Option<&str>,
    ) -> Result<Value, AppError> {
        let value = self.job_api(&job, prompt).await;
        let _moves = self.moves.read().await;
        let mut jobs = self.jobs.write().await;
        let existing = jobs.iter_mut().find(|known| known.id == job.id);
        if let Some(owner) = previous_owner {
            let current = existing
                .as_ref()
                .ok_or_else(|| AppError::not_found("injection"))?;
            if current.thread != owner {
                return Err(AppError::conflict("injection owner changed"));
            }
        }
        // A new owner may have gone to the trash while the request was being validated.
        if previous_owner != Some(job.thread.as_str())
            && !self.thread_in_chat(&job.chat, &job.thread)
        {
            return Err(AppError::not_found("thread"));
        }
        self.job_store.write(&job, prompt).await?;
        match existing {
            Some(current) => *current = job,
            None => jobs.push(job),
        }
        self.jobs_changed.notify_one();
        self.bus.send(json!({ "type": "job", "data": value }));
        Ok(value)
    }

    pub async fn delete_job(&self, id: &str) -> Result<(), AppError> {
        let mut jobs = self.jobs.write().await;
        self.job_store.read(id).await?; // 404 when it is not there
        self.job_store.delete(id).await?;
        jobs.retain(|j| j.id != id);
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
            // Where a run's message lands; a patch without it, and every record from
            // before the field existed, is the old `thread`.
            target: check_target(patch.target.as_deref())?,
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
        self.publish_job(job, &body, None).await
    }

    pub async fn update_job(
        self: &Arc<Self>,
        id: &str,
        patch: JobPatch,
    ) -> Result<Value, AppError> {
        let (mut job, mut body) = self.job_store.read(id).await?;
        let owner = job.thread.clone();
        if let Some(thread_id) = patch.thread {
            let thread = self.thread(&thread_id).await?;
            job.thread = thread_id;
            job.chat = thread.chat_id.clone();
        }
        if let Some(kind) = patch.kind {
            job.kind = jobs::check_kind(Some(&kind)).map_err(AppError::bad_request)?;
        }
        if let Some(target) = patch.target {
            job.target = check_target(Some(&target))?;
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
        self.publish_job(job, &body, Some(&owner)).await
    }
}
