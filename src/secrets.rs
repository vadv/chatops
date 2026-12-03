//! A chat's secrets: credentials its agent uses, kept apart from its files. Encrypted
//! at rest with the service's age identity — the file is armored ciphertext, readable
//! by hand with the same key — and plain only in memory on the way into a container.
//! The agent knows names; the page shows names, and a value when asked.

use std::{path::PathBuf, sync::Arc};

use age::{secrecy::ExposeSecret, x25519};
use serde::Serialize;

use crate::{doc, ids, store::atomic_write, workspace};

/// The folder beside the workspace; never mounted anywhere.
pub const DIR: &str = "secrets";
/// Largest secret kept, in bytes.
pub const MAX_BYTES: usize = 256 * 1024;
/// Below this length a value is not worth masking: too likely to be plain words.
const MIN_TO_MASK: usize = 6;

/// Secret names: what a file under `/run/secrets` can be called.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !name.starts_with('.')
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Meta {
    pub name: String,
    pub description: String,
    pub created: String,
    pub updated: String,
}

#[derive(Clone, Debug)]
pub struct Secret {
    pub meta: Meta,
    pub value: Vec<u8>,
}

/// The service's identity: the one key every secret of every chat is sealed to.
#[derive(Clone)]
pub struct Key {
    identity: x25519::Identity,
    public: String,
}

impl Key {
    /// The key file named at startup. A missing file is made — once, at that path — so
    /// the first start only has to name where the key should live.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let identity = x25519::Identity::generate();
                let text = identity.to_string().expose_secret().to_string();
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let write = std::fs::write(path, format!("{text}\n"));
                #[cfg(unix)]
                let write = write.and_then(|_| {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                });
                write.map_err(|e| format!("{}: {e}", path.display()))?;
                tracing::info!(key = %path.display(), public = %identity.to_public(), "secrets key made");
                text
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let identity = text.trim().parse::<x25519::Identity>().map_err(|_| {
            format!(
                "{} is not an age identity (it should hold AGE-SECRET-KEY-1…)",
                path.display()
            )
        })?;
        let public = identity.to_public().to_string();
        Ok(Self { identity, public })
    }

    /// The public half: what a person needs to seal a file to this service by hand.
    pub fn public(&self) -> &str {
        &self.public
    }

    /// Seal a value to this identity, armored. The service uses this for its own credentials
    /// — the model servers' keys — so its settings file never holds plaintext.
    pub fn seal(&self, plaintext: &str) -> Result<String, String> {
        age::encrypt_and_armor(&self.identity.to_public(), plaintext.as_bytes())
            .map_err(|e| format!("cannot seal: {e}"))
    }

    /// Open something this identity sealed.
    pub fn open(&self, armored: &str) -> Result<String, String> {
        age::decrypt(&self.identity, armored.as_bytes())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .map_err(|e| format!("cannot open: {e}"))
    }

    /// Whether this is armored age ciphertext rather than a value written in the clear.
    pub fn is_sealed(text: &str) -> bool {
        text.contains("BEGIN AGE ENCRYPTED FILE")
    }
}

/// One chat's secrets, a file each under `secrets/` beside its workspace.
pub struct Store {
    dir: PathBuf,
    key: Arc<Key>,
}

impl Store {
    pub fn new(dir: PathBuf, key: Arc<Key>) -> Self {
        Self { dir, key }
    }

    /// Where a secret lives, checked to stay in the folder; `create` allows the file
    /// to be new.
    async fn path(&self, name: &str, create: bool) -> Result<PathBuf, String> {
        if !valid_name(name) {
            return Err(format!(
                "`{name}` is not a secret name: 1–64 characters of a-z A-Z 0-9 . _ -, starting with a letter or digit"
            ));
        }
        let (path, _) = workspace::confine(&self.dir, &format!("{name}.md"), create).await?;
        Ok(path)
    }

    async fn read_at(&self, path: &std::path::Path) -> Result<Secret, String> {
        let src = tokio::fs::read_to_string(path)
            .await
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let doc = doc::split(&src);
        let value = age::decrypt(&self.key.identity, doc.body.as_bytes()).map_err(|_| {
            format!(
                "{} cannot be opened with this service's key",
                path.display()
            )
        })?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .trim_end_matches(".md")
            .to_string();
        Ok(Secret {
            meta: Meta {
                name,
                description: doc
                    .meta
                    .get("description")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                created: doc
                    .meta
                    .get("created")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                updated: doc
                    .meta
                    .get("updated")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
            value,
        })
    }

    /// Every secret of the chat by name and description, without their values.
    pub async fn list(&self) -> Result<Vec<Meta>, String> {
        let mut out = Vec::new();
        let mut rd = match tokio::fs::read_dir(&self.dir).await {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e.to_string()),
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let path = entry.path();
            if !path.extension().is_some_and(|e| e == "md") {
                continue;
            }
            // A file that cannot be opened is listed as such, not hidden.
            match self.read_at(&path).await {
                Ok(secret) => out.push(secret.meta),
                Err(why) => {
                    let name = path
                        .file_stem()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default()
                        .to_string();
                    out.push(Meta {
                        name,
                        description: format!("(unreadable: {why})"),
                        created: String::new(),
                        updated: String::new(),
                    });
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    pub async fn read(&self, name: &str) -> Result<Secret, String> {
        let path = self
            .path(name, false)
            .await
            .map_err(|_| format!("no secret `{name}`; secret_list shows what there is"))?;
        match self.read_at(&path).await {
            Ok(secret) => Ok(secret),
            Err(why) if why.contains("No such file") => Err(format!(
                "no secret `{name}`; secret_list shows what there is"
            )),
            Err(why) => Err(why),
        }
    }

    /// Every secret, values included — for masking and for containers.
    pub async fn all(&self) -> Result<Vec<Secret>, String> {
        let mut out = Vec::new();
        for meta in self.list().await? {
            if let Ok(secret) = self.read(&meta.name).await {
                out.push(secret);
            }
        }
        Ok(out)
    }

    /// Create or replace. An existing description stays when none is given.
    pub async fn write(
        &self,
        name: &str,
        value: &[u8],
        description: Option<&str>,
        replace: bool,
    ) -> Result<Meta, String> {
        if value.is_empty() {
            return Err("a secret cannot be empty".into());
        }
        if value.len() > MAX_BYTES {
            return Err(format!("the secret is over {} KiB", MAX_BYTES >> 10));
        }
        let path = self.path(name, true).await?;
        let previous = match tokio::fs::symlink_metadata(&path).await {
            Ok(_) => {
                if !replace {
                    return Err(format!(
                        "a secret `{name}` already exists; secret_put replaces it"
                    ));
                }
                self.read_at(&path).await.ok()
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        let now = ids::now_rfc3339();
        let meta = Meta {
            name: name.to_string(),
            description: description
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    previous
                        .as_ref()
                        .map(|p| p.meta.description.clone())
                        .unwrap_or_default()
                }),
            created: previous
                .as_ref()
                .map(|p| p.meta.created.clone())
                .unwrap_or_else(|| now.clone()),
            updated: now,
        };
        let sealed = age::encrypt_and_armor(&self.key.identity.to_public(), value)
            .map_err(|e| e.to_string())?;
        let front = serde_json::json!({
            "description": meta.description,
            "created": meta.created,
            "updated": meta.updated,
            "cipher": "age",
        });
        let text = doc::render(
            front.as_object().ok_or("metadata is not an object")?,
            &sealed,
        );
        tokio::fs::create_dir_all(&self.dir)
            .await
            .map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ =
                tokio::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700)).await;
        }
        atomic_write(&path, text.as_bytes())
            .await
            .map_err(|e| e.message)?;
        Ok(meta)
    }

    pub async fn delete(&self, name: &str) -> Result<(), String> {
        let path = self
            .path(name, false)
            .await
            .map_err(|_| format!("no secret `{name}`"))?;
        match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(format!("no secret `{name}`"))
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

/// What `secret_generate` can make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 24 characters, letters and digits, no look-alikes: a password.
    Password,
    /// 32 random bytes, base64url: an API token.
    Token,
    /// 32 random bytes in hex.
    Hex,
    /// An SSH key pair; the private key is the secret.
    SshEd25519,
}

impl Kind {
    pub fn parse(kind: &str) -> Result<Self, String> {
        match kind {
            "password" => Ok(Self::Password),
            "token" => Ok(Self::Token),
            "hex" => Ok(Self::Hex),
            "ssh-ed25519" => Ok(Self::SshEd25519),
            other => Err(format!(
                "`kind` must be one of password, token, hex, ssh-ed25519; got `{other}`"
            )),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Token => "token",
            Self::Hex => "hex",
            Self::SshEd25519 => "ssh-ed25519",
        }
    }

    /// The secret itself, and what may be shown: the public key of a pair, nothing else.
    pub fn generate(self) -> Result<(Vec<u8>, Option<String>), String> {
        // UUIDv4 comes from the operating system's generator; two of them are 32 bytes.
        let mut bytes = [0u8; 32];
        for chunk in bytes.chunks_mut(16) {
            chunk.copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        }
        Ok(match self {
            Self::Password => {
                const ALPHABET: &[u8] =
                    b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
                let value: String = bytes
                    .iter()
                    .take(24)
                    .map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char)
                    .collect();
                (value.into_bytes(), None)
            }
            Self::Token => (base64url(&bytes).into_bytes(), None),
            Self::Hex => (
                bytes
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
                    .into_bytes(),
                None,
            ),
            Self::SshEd25519 => {
                let private = ssh_key::PrivateKey::random(
                    &mut ssh_key::rand_core::OsRng,
                    ssh_key::Algorithm::Ed25519,
                )
                .map_err(|e| e.to_string())?;
                let public = private
                    .public_key()
                    .to_openssh()
                    .map_err(|e| e.to_string())?;
                let text = private
                    .to_openssh(ssh_key::LineEnding::LF)
                    .map_err(|e| e.to_string())?;
                (text.to_string().into_bytes(), Some(public))
            }
        })
    }
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[n as usize & 63] as char);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// Masking

/// Replaces the chat's secret values wherever they turn up in text meant for the
/// transcript or the page. The model gets its tool results as they are; what is kept
/// and shown is not.
#[derive(Clone, Debug, Default)]
pub struct Masker {
    /// Needle → what it becomes. Longest first, so a value inside its own encoding goes.
    needles: Vec<(Vec<u8>, String)>,
    /// The longest needle minus one: how much of a stream to hold back to be sure.
    pub hold: usize,
}

impl Masker {
    pub fn new(secrets: &[Secret]) -> Self {
        let mut needles = Vec::new();
        for secret in secrets {
            let label = format!("‹secret:{}›", secret.meta.name);
            needles.push((secret.value.clone(), label.clone()));
            // A line of a many-lined secret may be printed on its own, encoded too.
            for line in String::from_utf8_lossy(&secret.value)
                .lines()
                .filter(|l| l.len() >= 8)
            {
                for variant in variants(line.trim().as_bytes()) {
                    needles.push((variant, label.clone()));
                }
            }
        }
        needles.sort_by_key(|(needle, _)| std::cmp::Reverse(needle.len()));
        needles.dedup_by(|a, b| a.0 == b.0);
        let hold = needles
            .first()
            .map_or(0, |(n, _)| n.len().saturating_sub(1));
        Self { needles, hold }
    }

    pub fn is_empty(&self) -> bool {
        self.needles.is_empty()
    }

    pub fn text(&self, text: &str) -> String {
        if self.needles.is_empty() || text.is_empty() {
            return text.to_string();
        }
        let (masked, _) = self.mask(text.as_bytes(), text.len());
        // Needles are whole characters or whole lines, so the result is still text.
        String::from_utf8(masked)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    }

    /// The bytes with every needle lying whole before `cut` replaced by its label, and
    /// how many bytes of input that covered. A needle that reaches past `cut` is left
    /// whole and untouched, and so is everything from its start on: nothing is cut in two.
    fn mask(&self, bytes: &[u8], cut: usize) -> (Vec<u8>, usize) {
        let cut = cut.min(bytes.len());
        let mut out = Vec::with_capacity(bytes.len());
        let mut at = 0;
        while at < cut {
            match self.next_needle(bytes, at) {
                Some((start, needle, label)) => {
                    // Up to the needle — or up to the cut, if the needle lies beyond it.
                    let head = start.min(cut);
                    out.extend_from_slice(&bytes[at..head]);
                    at = head;
                    // Not whole before the cut: it stays in the buffer, untouched.
                    if start + needle.len() > cut {
                        break;
                    }
                    out.extend_from_slice(label.as_bytes());
                    at = start + needle.len();
                }
                None => {
                    out.extend_from_slice(&bytes[at..cut]);
                    at = cut;
                }
            }
        }
        (out, at)
    }

    /// The needle that starts first at or after `from`; the longest of those that start
    /// at the same place.
    fn next_needle(&self, bytes: &[u8], from: usize) -> Option<(usize, &[u8], &str)> {
        let mut best: Option<(usize, usize)> = None;
        for (i, (needle, _)) in self.needles.iter().enumerate() {
            if needle.len() < MIN_TO_MASK {
                continue;
            }
            if let Some(at) = find(bytes, from, needle) {
                let better = best.is_none_or(|(b_at, b_i)| {
                    at < b_at || (at == b_at && self.needles[b_i].0.len() < needle.len())
                });
                if better {
                    best = Some((at, i));
                }
            }
        }
        best.map(|(at, i)| (at, self.needles[i].0.as_slice(), self.needles[i].1.as_str()))
    }

    /// A block as the transcript and the page keep it.
    pub fn block(&self, block: &crate::transcript::Block) -> crate::transcript::Block {
        let mut b = block.clone();
        for part in &mut b.parts {
            part.text = self.text(&part.text);
        }
        b.output = self.text(&b.output);
        b
    }
}

/// The ways the same value is likely to be printed.
fn variants(piece: &[u8]) -> Vec<Vec<u8>> {
    let mut out = vec![piece.to_vec()];
    if let Ok(text) = std::str::from_utf8(piece)
        && !text.contains(['\n', '\r'])
    {
        out.push(base64url(piece).into_bytes());
        out.push(hex(piece));
        out.push(url_encode(piece));
        out.push(text.replace('\\', "\\\\").replace('"', "\\\"").into_bytes());
    }
    out
}

fn hex(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .flat_map(|b| {
            [
                if b >> 4 < 10 {
                    b'0' + (b >> 4)
                } else {
                    b'a' + (b >> 4) - 10
                },
                if b & 15 < 10 {
                    b'0' + (b & 15)
                } else {
                    b'a' + (b & 15) - 10
                },
            ]
        })
        .collect()
}

fn url_encode(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for &b in bytes {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b),
            _ => out.extend_from_slice(format!("%{b:02X}").as_bytes()),
        }
    }
    out
}

/// A stream filter: lets text through only once no secret can be cut in two by the
/// end of it. What is held back comes out with `flush`.
pub struct HoldBack {
    masker: Arc<Masker>,
    pending: Vec<u8>,
}

impl HoldBack {
    pub fn new(masker: Arc<Masker>) -> Self {
        Self {
            masker,
            pending: Vec::new(),
        }
    }

    pub fn push(&mut self, text: &str) -> String {
        self.pending.extend_from_slice(text.as_bytes());
        // Everything but what a needle could still be reaching into.
        let cut = self.pending.len().saturating_sub(self.masker.hold);
        self.release(floor_boundary(&self.pending, cut))
    }

    pub fn flush(&mut self) -> String {
        let cut = self.pending.len();
        self.release(cut)
    }

    fn release(&mut self, cut: usize) -> String {
        let (out, consumed) = self.masker.mask(&self.pending, cut);
        self.pending.drain(..consumed);
        String::from_utf8_lossy(&out).into_owned()
    }
}

fn floor_boundary(bytes: &[u8], at: usize) -> usize {
    let mut at = at.min(bytes.len());
    // A boundary is where the next byte does not continue a character; the end is one.
    while at > 0 && at < bytes.len() && bytes[at] & 0b1100_0000 == 0b1000_0000 {
        at -= 1;
    }
    at
}

fn find(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (from.min(haystack.len())..=haystack.len() - needle.len())
        .find(|&i| &haystack[i..i + needle.len()] == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Arc<Key> {
        Arc::new(
            Key::load(std::path::Path::new("/dev/null")).unwrap_or_else(|_| {
                let identity = x25519::Identity::generate();
                Key {
                    public: identity.to_public().to_string(),
                    identity,
                }
            }),
        )
    }

    fn secret(name: &str, value: &[u8]) -> Secret {
        Secret {
            meta: Meta {
                name: name.into(),
                description: String::new(),
                created: String::new(),
                updated: String::new(),
            },
            value: value.to_vec(),
        }
    }

    #[test]
    fn names_that_can_carry_a_file() {
        for good in ["pg_password", "vpn.conf", "id_ed25519", "TOKEN-1"] {
            assert!(valid_name(good), "{good}");
        }
        for bad in ["", ".hidden", "..", "a/b", "a b"] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn secrets_are_sealed_on_disk_and_open_with_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("secrets"), key());
        assert!(store.list().await.unwrap().is_empty());

        let meta = store
            .write("pg_password", b"s3cret-hunter2", Some("postgres"), false)
            .await
            .unwrap();
        assert_eq!(meta.description, "postgres");
        let on_disk = std::fs::read_to_string(dir.path().join("secrets/pg_password.md")).unwrap();
        assert!(
            on_disk.contains("cipher: age") && on_disk.contains("BEGIN AGE ENCRYPTED FILE"),
            "{on_disk}"
        );
        assert!(!on_disk.contains("s3cret"), "nothing plain on disk");

        // The same file with another key is so much junk.
        let other = x25519::Identity::generate();
        assert!(age::decrypt(&other, on_disk.split("---\n").nth(2).unwrap().as_bytes()).is_err());

        let read = store.read("pg_password").await.unwrap();
        assert_eq!(read.value, b"s3cret-hunter2");
        assert_eq!(read.meta.description, "postgres");
        assert_eq!(store.list().await.unwrap(), vec![meta.clone()]);

        // Replace keeps the description and the creation time.
        let replaced = store
            .write("pg_password", b"n3w-pass-9", None, true)
            .await
            .unwrap();
        assert_eq!(
            (replaced.description.as_str(), replaced.created.as_str()),
            ("postgres", meta.created.as_str())
        );
        assert!(
            store
                .write("pg_password", b"x", None, false)
                .await
                .unwrap_err()
                .contains("already exists")
        );
        assert!(store.write("pg_password", b"", None, true).await.is_err());
        assert!(store.write("../x", b"x", None, false).await.is_err());

        store.delete("pg_password").await.unwrap();
        assert!(store.list().await.unwrap().is_empty());
        assert!(store.delete("pg_password").await.is_err());
    }

    #[test]
    fn every_kind_generates_what_it_says() {
        let (password, public) = Kind::Password.generate().unwrap();
        assert_eq!(password.len(), 24);
        assert!(public.is_none() && password.iter().all(u8::is_ascii_alphanumeric));
        let (token, _) = Kind::Token.generate().unwrap();
        assert_eq!(token.len(), 43);
        let (hexed, _) = Kind::Hex.generate().unwrap();
        assert_eq!(hexed.len(), 64);
        assert!(hexed.iter().all(|b| b.is_ascii_hexdigit()));
        let (private, public) = Kind::SshEd25519.generate().unwrap();
        let private = String::from_utf8(private).unwrap();
        assert!(
            private.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"),
            "{private}"
        );
        let public = public.unwrap();
        assert!(public.starts_with("ssh-ed25519 "), "{public}");
        let parsed: ssh_key::PrivateKey = private.parse().unwrap();
        assert_eq!(parsed.public_key().to_openssh().unwrap(), public);
        assert_eq!(Kind::parse("ssh-ed25519").unwrap(), Kind::SshEd25519);
        assert!(Kind::parse("rsa").is_err());
    }

    #[test]
    fn masking_covers_the_value_and_its_common_encodings() {
        let masker = Masker::new(&[
            secret("pg", b"s3cret-hunter2"),
            secret("key", b"l1ne-one-xxxx\nl1ne-two-yyyy\n"),
        ]);
        assert_eq!(
            masker.text("PGPASSWORD=s3cret-hunter2 psql"),
            "PGPASSWORD=‹secret:pg› psql"
        );
        assert_eq!(masker.text("echo 's3cret-hunter2'"), "echo '‹secret:pg›'");
        let encoded = base64url(b"s3cret-hunter2");
        assert_ne!(encoded, "s3cret-hunter2");
        assert_eq!(
            masker.text(&format!("Authorization: {encoded}")),
            "Authorization: ‹secret:pg›"
        );
        assert_eq!(
            masker.text(&String::from_utf8(hex(b"s3cret-hunter2")).unwrap()),
            "‹secret:pg›"
        );
        assert_eq!(
            masker.text("quoted: \"s3cret-hunter2\""),
            "quoted: \"‹secret:pg›\""
        );
        // A multi-line secret is masked line by line, wherever a line of it turns up.
        assert_eq!(masker.text("key = l1ne-two-yyyy;"), "key = ‹secret:key›;");
        // Short values are words, not secrets.
        assert_eq!(Masker::new(&[secret("tiny", b"abc")]).text("abc"), "abc");
        // The longest needle is the hex form of a 14-character line.
        assert_eq!(masker.hold, 27);
    }

    #[test]
    fn a_long_stream_in_small_chunks_never_shows_the_value() {
        // As the service streams: many small pieces, the value split anywhere, and the
        // same value twice over a long text.
        let token = b"u1nLagHKTwb44fCTLepvjq3pf8X0-ZnK1640_R0F4";
        let masker = Arc::new(Masker::new(&[secret("api_token", token)]));
        let mut stream = HoldBack::new(masker);
        let whole = format!(
            "First mention: **`api_token` = `{}`** then a lot of other text goes by, line after line, \
             more than the hold, much more, so that everything before is long gone. And then again: \
             the exact value is `{}` with a capital T, the model says.\n",
            String::from_utf8_lossy(token),
            String::from_utf8_lossy(token)
        );
        let mut shown = String::new();
        for chunk in whole.as_bytes().chunks(7) {
            shown.push_str(&stream.push(std::str::from_utf8(chunk).unwrap()));
        }
        shown.push_str(&stream.flush());
        assert_eq!(shown.matches("‹secret:api_token›").count(), 2, "{shown}");
        assert!(
            !shown.contains(String::from_utf8_lossy(token).as_ref()),
            "{shown}"
        );
        assert_eq!(
            shown.matches("First mention").count(),
            1,
            "nothing duplicated"
        );
    }

    #[test]
    fn a_stream_is_held_back_just_enough() {
        let masker = Arc::new(Masker::new(&[secret("pg", b"s3cret-hunter2")]));
        assert_eq!(masker.hold, 27);
        let mut stream = HoldBack::new(masker);
        let whole = "the password is s3cret-hunter2 indeed";
        let shown = stream.push(whole);
        // Only what no needle can reach comes out before the end.
        assert!(
            !shown.contains("s3c"),
            "nothing of the secret yet: {shown:?}"
        );
        let rest = stream.flush();
        assert_eq!(
            format!("{shown}{rest}"),
            "the password is ‹secret:pg› indeed"
        );
        // Chunks may split a secret anywhere.
        let masker = Arc::new(Masker::new(&[secret("pg", b"s3cret-hunter2")]));
        let mut stream = HoldBack::new(masker);
        let (a, b) = whole.split_at(21);
        let mut shown = stream.push(a);
        shown.push_str(&stream.push(b));
        shown.push_str(&stream.flush());
        assert_eq!(shown, "the password is ‹secret:pg› indeed");
        // Nothing up the sleeve when there are no secrets.
        let mut plain = HoldBack::new(Arc::new(Masker::default()));
        assert_eq!(
            (plain.push("всё"), plain.flush()),
            ("всё".to_string(), String::new())
        );
    }
}
