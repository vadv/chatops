//! Shells that live in the service, not in the page: a TTY exec in a container, kept
//! alive while nobody is looking at it, with what it said so far. A page attaches to a
//! shell, gets the backlog and then the live output, and detaching closes nothing: the
//! shell is there on the next visit, and what it printed with it.

use std::{
    collections::{HashMap, VecDeque},
    pin::Pin,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

use bollard::{exec::StartExecResults, models::ExecConfig};
use futures::StreamExt;
use serde::Serialize;
use tokio::{io::AsyncWriteExt, sync::broadcast};

use crate::docker::Engine;

/// What a shell said before anyone attached is kept, up to this much.
const BACKLOG: usize = 256 * 1024;
/// How many chunks a slow page may fall behind before it is told it missed some.
const LIVE_WINDOW: usize = 4096;

/// What a shell tells its pages.
pub enum Event {
    Out(Vec<u8>),
    /// The shell's output ended: it has exited.
    Exited,
}

pub struct Shell {
    pub id: String,
    pub chat: String,
    /// The container's short name, as the chat calls it.
    pub name: String,
    /// The container as the engine names it.
    pub container: String,
    /// Where the shell wrote its own pid, so that it can be ended from outside.
    pub pidfile: String,
    pub exec: String,
    pub created: String,
    /// The shell's stdin. Taken away to end the shell: with stdin gone, it exits.
    /// Held by a tokio mutex: a write to it awaits, and the page's task must stay `Send`.
    input: tokio::sync::Mutex<Option<Pin<Box<dyn tokio::io::AsyncWrite + Send>>>>,
    backlog: Mutex<VecDeque<u8>>,
    live: broadcast::Sender<Arc<Event>>,
    /// Set before `Event::Exited` is sent, so an attacher that misses the event sees the flag.
    exited: AtomicBool,
}

/// What the page lists a shell by.
#[derive(Clone, Debug, Serialize)]
pub struct ShellInfo {
    pub id: String,
    pub name: String,
    pub created: String,
    pub exited: bool,
}

/// Every shell the service is keeping, by id.
#[derive(Default)]
pub struct Shells {
    by_id: RwLock<HashMap<String, Arc<Shell>>>,
}

impl Shells {
    pub fn list(&self, chat: &str) -> Vec<ShellInfo> {
        let mut found: Vec<ShellInfo> = self
            .by_id
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|s| s.chat == chat)
            .map(|s| s.info())
            .collect();
        found.sort_by(|a, b| a.created.cmp(&b.created));
        found
    }

    pub fn get(&self, id: &str) -> Option<Arc<Shell>> {
        self.by_id
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub fn insert(&self, shell: Arc<Shell>) {
        self.by_id
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(shell.id.clone(), shell);
    }

    pub fn remove(&self, id: &str) -> Option<Arc<Shell>> {
        self.by_id
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
    }

    /// Take every shell of a chat — to end them with the chat.
    pub fn remove_chat(&self, chat: &str) -> Vec<Arc<Shell>> {
        let mut by_id = self.by_id.write().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<String> = by_id
            .values()
            .filter(|s| s.chat == chat)
            .map(|s| s.id.clone())
            .collect();
        ids.into_iter().filter_map(|id| by_id.remove(&id)).collect()
    }
}

/// Open a shell in one of the chat's containers: the engine's exec with a TTY, the shell
/// of the container as a login shell, in the chat's folder when it has one. Whatever the
/// shell prints from now on is kept and relayed, whoever is looking.
pub async fn open(
    engine: &Engine,
    chat: &str,
    name: &str,
    owner: Option<(u32, u32)>,
) -> Result<Arc<Shell>, String> {
    let full = engine.resolve(chat, name).await?;
    let container = engine.find(chat, name).await?.ok_or("no such container")?;
    // Only the agent's own container: a shell there belongs to the workspace's owner,
    // so files made by hand and by the agent keep one uid on any host. A service
    // container keeps its image's user; root is a sudo away in the workspace image.
    let user = if container.role == crate::docker::ROLE_WORKSPACE {
        owner.map(|(uid, gid)| format!("{uid}:{gid}"))
    } else {
        None
    };
    let id = crate::ids::ulid();
    // The shell writes its own pid first, then `exec` puts bash in its place: the pid
    // stays the shell's. Dropping stdin does not end a shell on a TTY — it just waits —
    // so ending one is a kill by that pid.
    let pidfile = pidfile_of(&id);
    let exec = engine
        .create_session(
            &full,
            ExecConfig {
                attach_stdin: Some(true),
                attach_stdout: Some(true),
                attach_stderr: Some(true),
                tty: Some(true),
                cmd: Some(vec![
                    "sh".to_string(),
                    "-c".to_string(),
                    format!(
                        "echo $$ > {pidfile}; exec \"$(command -v bash 2>/dev/null || echo sh)\" -l"
                    ),
                ]),
                // `PROMPT_COMMAND` makes bash say where it is before every prompt (OSC 7), so
                // the page can show the folder; a shell without bash simply says nothing.
                env: Some({
                    let mut env = vec![
                        // UTF-8, so a typed word in any language stays a word: readline in a
                        // C locale escapes every byte outside ASCII as \NNN.
                        "LANG=C.UTF-8".to_string(),
                        "LC_ALL=C.UTF-8".to_string(),
                        "TERM=xterm-256color".to_string(),
                        format!("CHAT_CONTAINER={name}"),
                        format!("PROMPT_COMMAND={}", prompt_command(name)),
                    ];
                    if user.is_some() {
                        // A numeric uid has no home in a stock image; a login bash in the
                        // workspace image finds the agent's own.
                        env.push("HOME=/tmp".to_string());
                    }
                    env
                }),
                user,
                working_dir: container
                    .workspace
                    .then(|| crate::docker::WORKSPACE_MOUNT.to_string()),
                ..Default::default()
            },
        )
        .await?;
    let shell = Arc::new(Shell {
        id,
        chat: chat.to_string(),
        name: name.to_string(),
        container: full.clone(),
        pidfile,
        exec,
        created: crate::ids::now_rfc3339(),
        input: tokio::sync::Mutex::new(None),
        backlog: Mutex::new(VecDeque::new()),
        live: broadcast::Sender::new(LIVE_WINDOW),
        exited: AtomicBool::new(false),
    });
    match engine.start_session_tty(&shell.exec).await? {
        StartExecResults::Attached { output, input } => {
            *shell.input.lock().await = Some(input);
            tokio::spawn(pump(shell.clone(), output));
        }
        StartExecResults::Detached => return Err("the engine would not attach to the shell".into()),
    }
    Ok(shell)
}

/// Where the shell with this id wrote its own pid.
pub fn pidfile_of(id: &str) -> String {
    format!("/tmp/.chat-shell-{id}.pid")
}

/// `printf` of the OSC 7 sequence with the host and the folder, as bash runs it before each prompt.
fn prompt_command(host: &str) -> String {
    format!("printf '\\033]7;file://{host}%s\\033\\\\' \"$PWD\"")
}

/// Read the shell's output for as long as it has any: keep it, relay it, and say when it ended.
async fn pump(
    shell: Arc<Shell>,
    mut output: Pin<
        Box<
            dyn futures::Stream<
                    Item = Result<bollard::container::LogOutput, bollard::errors::Error>,
                > + Send,
        >,
    >,
) {
    while let Some(Ok(chunk)) = output.next().await {
        let bytes = chunk.into_bytes().to_vec();
        if bytes.is_empty() {
            continue;
        }
        shell.record(&bytes);
        // A page that fell too far behind is told so by its own receiver; this one only forwards.
        let _ = shell.live.send(Arc::new(Event::Out(bytes)));
    }
    shell.finish();
}

impl Shell {
    pub fn info(&self) -> ShellInfo {
        ShellInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            created: self.created.clone(),
            exited: self.exited(),
        }
    }

    /// What the shell said, from as far back as is kept.
    pub fn backlog(&self) -> Vec<u8> {
        self.backlog
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .collect()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Event>> {
        self.live.subscribe()
    }

    /// True once the shell's output ended.
    pub fn exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }

    fn record(&self, bytes: &[u8]) {
        let mut backlog = self.backlog.lock().unwrap_or_else(|e| e.into_inner());
        backlog.extend(bytes);
        while backlog.len() > BACKLOG {
            backlog.pop_front();
        }
    }

    fn finish(&self) {
        self.exited.store(true, Ordering::Release);
        let _ = self.live.send(Arc::new(Event::Exited));
    }

    /// Send the page's keystrokes to the shell.
    pub async fn write(&self, bytes: &[u8]) -> Result<(), String> {
        let mut guard = self.input.lock().await;
        match guard.as_mut() {
            Some(input) => input
                .write_all(bytes)
                .await
                .map_err(|_| "the shell is gone".to_string()),
            None => Err("the shell is closed".to_string()),
        }
    }

    /// End the shell and whatever it is running, by the pid it wrote; then its stdin goes.
    pub async fn end(&self, engine: &Engine) {
        engine.end_shell(&self.container, &self.pidfile).await;
        self.drop_input().await;
    }

    /// Only the stdin goes. A shell at its prompt notices nothing; one that is reading
    /// gets EOF. For when the engine cannot be reached.
    pub async fn drop_input(&self) {
        drop(self.input.lock().await.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(id: &str, chat: &str, created: &str) -> Arc<Shell> {
        Arc::new(Shell {
            id: id.into(),
            chat: chat.into(),
            name: "ubuntu".into(),
            container: "chat-c-ubuntu".into(),
            pidfile: "/tmp/.chat-shell-e1.pid".into(),
            exec: "e1".into(),
            created: created.into(),
            input: tokio::sync::Mutex::new(None),
            backlog: Mutex::new(VecDeque::new()),
            live: broadcast::Sender::new(LIVE_WINDOW),
            exited: AtomicBool::new(false),
        })
    }

    #[test]
    fn a_prompt_command_names_the_folder_of_every_prompt() {
        assert_eq!(
            prompt_command("box"),
            "printf '\\033]7;file://box%s\\033\\\\' \"$PWD\""
        );
    }

    #[test]
    fn what_a_shell_said_is_kept_up_to_a_point() {
        let s = shell("s1", "c1", "2026-12-01T10:00:00Z");
        s.record(b"hello ");
        s.record(&vec![b'x'; BACKLOG + 10]);
        let kept = s.backlog();
        assert_eq!(kept.len(), BACKLOG, "the oldest goes first");
        assert!(kept.ends_with(&[b'x'; 10]));
        assert!(!s.exited());
        s.finish();
        assert!(s.exited(), "finished is seen by the next attacher");
        assert_eq!(
            s.backlog().last(),
            Some(&b'x'),
            "and the backlog is only what was printed"
        );
    }

    #[tokio::test]
    async fn a_subscriber_hears_the_output_and_the_end() {
        let s = shell("s1", "c1", "2026-12-01T10:00:00Z");
        let mut live = s.subscribe();
        s.record(b"one");
        let _ = s.live.send(Arc::new(Event::Out(b"one".to_vec())));
        match live.recv().await.unwrap().as_ref() {
            Event::Out(bytes) => assert_eq!(bytes, b"one"),
            Event::Exited => panic!("output first"),
        }
        s.finish();
        assert!(matches!(live.recv().await.unwrap().as_ref(), Event::Exited));
    }

    #[test]
    fn the_registry_keeps_shells_by_chat() {
        let shells = Shells::default();
        shells.insert(shell("s1", "c1", "2026-12-01T10:00:00Z"));
        shells.insert(shell("s2", "c2", "2026-12-01T09:00:00Z"));
        shells.insert(shell("s3", "c1", "2026-12-01T08:00:00Z"));
        let listed: Vec<String> = shells.list("c1").into_iter().map(|s| s.id).collect();
        assert_eq!(listed, vec!["s3", "s1"], "oldest first");
        assert_eq!(shells.get("s1").unwrap().name, "ubuntu");
        assert_eq!(shells.remove_chat("c2").len(), 1, "gone with the chat");
        assert!(shells.get("s2").is_none());
        assert_eq!(shells.remove("s1").unwrap().name, "ubuntu");
        assert_eq!(shells.list("c1").len(), 1);
    }
}
