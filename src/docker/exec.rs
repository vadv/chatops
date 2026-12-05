//! Running a command inside a container, and the interactive shell sessions the terminal dock holds.

use super::*;

impl Engine {
    /// Run something inside a running container and wait for it, for at most `limit`.
    /// Whatever it is runs in a process that writes its pid down first, so a command that
    /// overruns the limit (or a thread that is stopped) can be killed to the root of its
    /// tree.
    pub async fn exec(
        &self,
        container: &str,
        what: Exec<'_>,
        opts: ExecOptions<'_>,
    ) -> Result<ExecOutcome, String> {
        let ExecOptions {
            env,
            workdir,
            limit,
            cancel,
            on_output,
            user,
            grep,
            tail,
        } = opts;
        // The pid of what runs, for the kill; the script file, for a script on stdin.
        let token = crate::ids::random(8);
        let pidfile = format!("/tmp/.chat-exec-{token}.pid");
        let script_file = format!("/tmp/.chat-exec-{token}.sh");
        let mut env_full = vec![format!("CHAT_EXEC_PIDFILE={pidfile}")];
        let (cmd, attach_stdin, stdin) = match what {
            // One shell line, run as it stands: the shell sees it once, from the model.
            Exec::Line(line) => (
                vec![
                    "sh".to_string(),
                    "-c".to_string(),
                    "echo $$ > \"$CHAT_EXEC_PIDFILE\"; exec \"$@\"".to_string(),
                    "chat-exec".to_string(),
                    "sh".to_string(),
                    "-c".to_string(),
                    line.to_string(),
                ],
                false,
                None,
            ),
            // A whole script, fed on stdin: no quoting layer anywhere. It lands in a
            // file and runs with bash when the container has it, with sh otherwise.
            Exec::Script(script) => {
                env_full.push(format!("CHAT_EXEC_SCRIPT={script_file}"));
                (
                    vec![
                        "sh".to_string(),
                        "-c".to_string(),
                        "echo $$ > \"$CHAT_EXEC_PIDFILE\"; cat > \"$CHAT_EXEC_SCRIPT\"; \
                         exec \"$(command -v bash 2>/dev/null || echo sh)\" \"$CHAT_EXEC_SCRIPT\""
                            .to_string(),
                    ],
                    true,
                    Some(script.to_string()),
                )
            }
            // A script already in the container.
            Exec::File(path) => (
                vec![
                    "sh".to_string(),
                    "-c".to_string(),
                    "echo $$ > \"$CHAT_EXEC_PIDFILE\"; exec \"$(command -v bash 2>/dev/null || echo sh)\" \"$1\"".to_string(),
                    "chat-exec".to_string(),
                    path.to_string(),
                ],
                false,
                None,
            ),
        };
        // A numeric uid has no home of its own in a stock image: /tmp always works;
        // an explicit env still wins over it.
        if user.is_some() {
            env_full.push("HOME=/tmp".to_string());
        }
        env_full.extend(env.iter().map(|(k, v)| format!("{k}={v}")));
        let exec = self
            .docker
            .create_exec(
                container,
                ExecConfig {
                    attach_stdout: Some(true),
                    attach_stderr: Some(true),
                    attach_stdin: Some(attach_stdin),
                    env: Some(env_full),
                    cmd: Some(cmd),
                    working_dir: workdir.map(str::to_string),
                    user,
                    ..Default::default()
                },
            )
            .await
            .map_err(why)?;
        let mut output = match self
            .docker
            .start_exec(
                &exec.id,
                Some(StartExecOptions {
                    detach: false,
                    tty: false,
                    output_capacity: None,
                }),
            )
            .await
            .map_err(why)?
        {
            StartExecResults::Attached { output, input } => {
                if let Some(script) = stdin {
                    // The script goes in whole; closing the stream is its end.
                    use tokio::io::AsyncWriteExt;
                    let mut input = input;
                    input
                        .write_all(script.as_bytes())
                        .await
                        .map_err(|e| e.to_string())?;
                    input.shutdown().await.map_err(|e| e.to_string())?;
                }
                output
            }
            StartExecResults::Detached => return Err("the command came back detached".into()),
        };
        let mut text = Tail::new(48 * 1024);
        // `grep` and `tail` are applied line by line as the output arrives, so a
        // matching line in the middle of a huge output is not lost to the middle cut.
        let line_wise = grep.is_some() || tail.is_some();
        let mut pending: Vec<u8> = Vec::new();
        let mut last: VecDeque<Vec<u8>> = VecDeque::new();
        let mut cut_short = false;
        let deadline = tokio::time::sleep(limit);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                item = output.next() => match item {
                    Some(Ok(chunk)) => {
                        let bytes = chunk.into_bytes();
                        on_output(String::from_utf8_lossy(&bytes).into_owned());
                        if !line_wise {
                            text.push(&bytes);
                            continue;
                        }
                        pending.extend_from_slice(&bytes);
                        let mut start = 0;
                        for i in 0..pending.len() {
                            if pending[i] != b'\n' {
                                continue;
                            }
                            let line = &pending[start..=i];
                            let keep = grep
                                .as_ref()
                                .is_none_or(|re| re.is_match(&String::from_utf8_lossy(line)));
                            if keep {
                                match tail {
                                    Some(n) => {
                                        last.push_back(line.to_vec());
                                        if last.len() > n {
                                            last.pop_front();
                                        }
                                    }
                                    None => text.push(line),
                                }
                            }
                            start = i + 1;
                        }
                        pending.drain(..start);
                    }
                    Some(Err(e)) => return Err(format!("the stream from the container broke: {}", why(e))),
                    None => break,
                },
                _ = &mut deadline => { cut_short = true; break; }
                _ = cancel.cancelled() => {
                    self.kill_tree(container, &pidfile).await;
                    return Err("cancelled".into());
                }
            }
        }
        if cut_short {
            self.kill_tree(container, &pidfile).await;
        }
        let exit_code = self
            .docker
            .inspect_exec(&exec.id)
            .await
            .ok()
            .and_then(|s| s.exit_code);
        if line_wise && !pending.is_empty() {
            // A last line with no newline is a line too.
            let keep = grep
                .as_ref()
                .is_none_or(|re| re.is_match(&String::from_utf8_lossy(&pending)));
            if keep {
                match tail {
                    Some(n) => {
                        last.push_back(pending.clone());
                        if last.len() > n {
                            last.pop_front();
                        }
                    }
                    None => text.push(&pending),
                }
            }
        }
        let output = if tail.is_some() {
            let joined: Vec<u8> = last.into_iter().flatten().collect();
            String::from_utf8_lossy(&joined).into_owned()
        } else {
            text.finish()
        };
        Ok(ExecOutcome {
            exit_code,
            output,
            cut_short,
        })
    }

    pub async fn create_session(
        &self,
        container: &str,
        config: ExecConfig,
    ) -> Result<String, String> {
        self.docker
            .create_exec(container, config)
            .await
            .map(|exec| exec.id)
            .map_err(why)
    }

    pub async fn start_session_tty(&self, id: &str) -> Result<StartExecResults, String> {
        self.docker
            .start_exec(
                id,
                Some(StartExecOptions {
                    detach: false,
                    tty: true,
                    output_capacity: None,
                }),
            )
            .await
            .map_err(why)
    }

    pub async fn resize_session(&self, id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let options = q::ResizeExecOptionsBuilder::default()
            .h(i32::from(rows))
            .w(i32::from(cols))
            .build();
        self.docker.resize_exec(id, options).await.map_err(why)
    }

    /// Start a short command without waiting for it.
    pub(super) async fn run_detached(&self, container: &str, cmd: &[&str]) -> Result<(), String> {
        let exec = self
            .docker
            .create_exec(
                container,
                ExecConfig {
                    cmd: Some(cmd.iter().map(|c| c.to_string()).collect()),
                    ..Default::default()
                },
            )
            .await
            .map_err(why)?;
        self.docker
            .start_exec(
                &exec.id,
                Some(StartExecOptions {
                    detach: true,
                    tty: false,
                    output_capacity: None,
                }),
            )
            .await
            .map(|_| ())
            .map_err(why)
    }

    /// Terminate the process a previous `exec` left behind, and its children.
    /// End every shell of a container that is not among `keep` (pidfile names): the ones
    /// a previous run of the service left behind when it stopped — nobody can reach them.
    pub async fn sweep_shells(&self, container: &str, keep: &[String]) {
        const SWEEP: &str = r#"
            keep=" $1 "
            for f in /tmp/.chat-shell-*.pid; do
                [ -f "$f" ] || continue
                case "$keep" in *" $f "*) continue;; esac
                p=$(cat "$f" 2>/dev/null); [ -n "$p" ] && kill -KILL "$p" 2>/dev/null
                rm -f "$f"
            done"#;
        let Ok(exec) = self
            .docker
            .create_exec(
                container,
                ExecConfig {
                    cmd: Some(vec![
                        "sh".to_string(),
                        "-c".to_string(),
                        SWEEP.to_string(),
                        "chat-sweep-shells".to_string(),
                        keep.join(" ").to_string(),
                    ]),
                    ..Default::default()
                },
            )
            .await
            .map_err(why)
        else {
            return;
        };
        let _ = self
            .docker
            .start_exec(
                &exec.id,
                Some(StartExecOptions {
                    detach: true,
                    tty: false,
                    output_capacity: None,
                }),
            )
            .await;
    }

    /// End an interactive shell by the pid it wrote, with what it runs: the children get
    /// TERM, the shell itself KILL — an interactive bash ignores TERM, found live.
    pub async fn end_shell(&self, container: &str, pidfile: &str) {
        const END: &str = r#"
            p=$(cat "$1" 2>/dev/null); [ -n "$p" ] || exit 0
            for c in $(pgrep -P "$p" 2>/dev/null); do kill -TERM "$c" 2>/dev/null; done
            kill -KILL "$p" 2>/dev/null; rm -f "$1""#;
        let Ok(exec) = self
            .docker
            .create_exec(
                container,
                ExecConfig {
                    cmd: Some(vec![
                        "sh".to_string(),
                        "-c".to_string(),
                        END.to_string(),
                        "chat-end-shell".to_string(),
                        pidfile.to_string(),
                    ]),
                    ..Default::default()
                },
            )
            .await
            .map_err(why)
        else {
            return;
        };
        let _ = self
            .docker
            .start_exec(
                &exec.id,
                Some(StartExecOptions {
                    detach: true,
                    tty: false,
                    output_capacity: None,
                }),
            )
            .await;
    }

    pub(crate) async fn kill_tree(&self, container: &str, pidfile: &str) {
        const KILL: &str = r#"
            p=$(cat "$1" 2>/dev/null); [ -n "$p" ] || exit 0
            for c in $(pgrep -P "$p" 2>/dev/null); do
                pkill -TERM -P "$c" 2>/dev/null; kill -TERM "$c" 2>/dev/null
            done
            kill -TERM "$p" 2>/dev/null; rm -f "$1""#;
        let Ok(exec) = self
            .docker
            .create_exec(
                container,
                ExecConfig {
                    cmd: Some(vec![
                        "sh".to_string(),
                        "-c".to_string(),
                        KILL.to_string(),
                        "chat-kill".to_string(),
                        pidfile.to_string(),
                    ]),
                    ..Default::default()
                },
            )
            .await
        else {
            return;
        };
        let _ = self
            .docker
            .start_exec(
                &exec.id,
                Some(StartExecOptions {
                    detach: true,
                    tty: false,
                    output_capacity: None,
                }),
            )
            .await;
    }
}
