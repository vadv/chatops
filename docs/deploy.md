# Deploy: the `chatops` service on `fedora`

Nothing here is automated: there is no CI, no deploy script and no timer. A deploy is a handful of
commands someone types. This page is where those commands live, because the machine they run on
holds no copy of them.

Run `make check` locally first: the deploy build runs the same gate (`npm run build` is
`tsc --noEmit -p . && vite build`), and it fails faster and cheaper here than on the host.

## What is where

| | |
| --- | --- |
| Build tree | `~/chatops-src` on `fedora` (192.168.0.20) — a **copy** of this repo, no `.git` |
| Build | on `fedora` itself: `make build` = `cd web && npm run build` then `cargo build --release` (`build.rs` embeds `web/dist` in the binary) |
| Installed binary | `/usr/local/bin/chatops`, root-owned |
| Unit | `/etc/systemd/system/chatops.service`, enabled: `User=vadv`, `SupplementaryGroups=docker` (for the engine socket), `Restart=on-failure`, `ProtectHome=read-only`, `ReadWritePaths=/var/chatopts` |
| Runtime | `--data-dir /var/chatopts --listen 0.0.0.0:7878` |
| State | `/var/chatopts`: `chats/ jobs/ prompts/ trash/ secrets/ keys providers.age notifications.age secrets.key` |
| Public edge | nginx on the `router`: `/etc/nginx/conf.d/chatops.conf` → `chatops.vadv-router.duckdns.org`, ACME cert (dns_duckdns), **mTLS** (`ssl_verify_client on`, CA `/etc/nginx/clients/ca.crt`) → `http://192.168.0.20:7878`, with `proxy_buffering off` and `proxy_read_timeout 1d` so SSE streams are not cut |

`~/chatops-deploy` is an older build tree of the same kind, kept around. Neither tree is a checkout,
so nothing on the host says which commit is running — see "what is live" below.

## A deploy

From this repo, on the machine you pushed to:

```sh
rsync -a --delete --exclude .git --exclude target --exclude data --exclude chat.log \
      --exclude web/node_modules --exclude web/dist ./ fedora:~/chatops-src/

ssh fedora 'cd ~/chatops-src && (cd web && npm ci) && make build'

ssh fedora 'sudo install -m 0755 ~/chatops-src/target/release/chat /usr/local/bin/chatops \
            && sudo systemctl restart chatops'
```

Then check that the binary actually changed, before installing it. `npm run build` typechecks every
file in `web/src`, tests included, and there is no `@types/node` - so one test reaching for node APIs
aborts `make build` in the vite step, cargo never runs, and the install copies yesterday's binary
while the shell still looks green:

```sh
ssh fedora 'sha256sum ~/chatops-src/target/release/chat /usr/local/bin/chatops'
```

Two different hashes is what "built" means. Then check the service:

```sh
ssh fedora 'systemctl is-active chatops && journalctl -u chatops -n 30 --no-pager'
```

A restart drops every open browser's event stream. Clients since `f981471` refetch everything when
the stream reconnects; a client older than that keeps showing whatever it had, silently, which is
what a "the page never updates after a deploy" report means.

## What is live

The binary reports only `chat 0.1.0` — the Cargo version, no commit — so identify it by fingerprint:

```sh
ssh fedora 'cat ~/chatops-src/src/engine/turn/mod.rs' > /tmp/live.rs
for c in $(git log --format=%H --all -- src/engine/turn/mod.rs | head -40); do
  git show "$c:src/engine/turn/mod.rs" | cmp -s - /tmp/live.rs && { echo "$c $(git log -1 --format=%s $c)"; break; }
done
```

Fingerprint two or three files before believing the first match; a file that no commit touches was
edited on the host, which is also worth knowing. `systemctl show chatops -p ExecMainStartTimestamp`
says how long the running binary has been up, and `rpm`/packages know nothing about it — it is not
packaged.

## Sharp edges

- **No rollback.** One file is replaced in place. Keep the previous one (`sudo cp -a` before the
  install) if a rollback would matter.
- **No git on the host**, so a stray edit in `~/chatops-src` survives `rsync` only as long as the
  file is not in the repo — and `--delete` removes everything else in the tree, including anything
  you meant to keep there.
- **Root by hand**: the install needs `sudo`, and `ProtectSystem=full` means the service cannot
  write anywhere but `/var/chatopts`, so a path fix in a chat will not show up as a permission
  problem — it will show up as the file not existing.
- `/var/chatopts` is spelled with an extra `o`. The unit, the docs and any script must agree.
