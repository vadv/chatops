//! The containers themselves: what is running, and what it takes to start one and stop it.

use super::*;

impl Engine {
    pub async fn list(&self, chat: &str) -> Result<Vec<Container>, String> {
        let mut filters = HashMap::new();
        filters.insert("label".to_string(), vec![format!("{LABEL_CHAT}={chat}")]);
        let options = q::ListContainersOptionsBuilder::default()
            .all(true)
            .filters(&filters)
            .build();
        let summaries = self
            .docker
            .list_containers(Some(options))
            .await
            .map_err(|e| why_at("listing the chat's containers", e))?;
        let mut out = Vec::new();
        for summary in summaries {
            let Some(labels) = summary.labels.as_ref() else {
                continue;
            };
            let Some(name) = labels.get(LABEL_NAME) else {
                continue;
            };
            let state = summary
                .state
                .and_then(|s| serde_json::to_value(s).ok())
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            let mut exit_code = None;
            if state != "running" && state != "paused" {
                // Only the full view knows why a container is no longer running.
                if let Ok(full) = self
                    .docker
                    .inspect_container(summary.id.as_deref().unwrap_or_default(), None)
                    .await
                {
                    exit_code = full.state.and_then(|s| s.exit_code);
                }
            }
            out.push(Container {
                name: name.clone(),
                id: summary
                    .id
                    .as_deref()
                    .unwrap_or_default()
                    .chars()
                    .take(12)
                    .collect(),
                image: summary.image.clone().unwrap_or_default(),
                state,
                status: summary.status.clone().unwrap_or_default(),
                role: labels.get(LABEL_ROLE).cloned().unwrap_or_default(),
                command: summary.command.clone(),
                ports: summary
                    .ports
                    .iter()
                    .flatten()
                    .filter(|p| p.ip.as_deref() == Some("127.0.0.1"))
                    .filter_map(|p| p.public_port)
                    .map(u32::from)
                    .collect(),
                secrets: labels
                    .get(LABEL_SECRETS)
                    .map(|s| {
                        s.split(',')
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                workspace: labels.get(LABEL_WORKSPACE).is_some_and(|v| v == "true"),
                internet: labels.get(LABEL_INTERNET).is_some_and(|v| v == "true"),
                thread: labels.get(LABEL_THREAD).cloned(),
                exit_code,
            });
        }
        Ok(out)
    }

    pub async fn find(&self, chat: &str, name: &str) -> Result<Option<Container>, String> {
        Ok(self.list(chat).await?.into_iter().find(|c| c.name == name))
    }

    /// The full engine name of one of the chat's containers; the chat's label, not the
    /// name alone, decides what may be addressed.
    pub async fn resolve(&self, chat: &str, name: &str) -> Result<String, String> {
        self.find(chat, name)
            .await?
            .map(|c| container_name(chat, &c.name))
            .ok_or_else(|| {
                format!("no container `{name}` in this chat; container_list shows what there is")
            })
    }

    pub async fn stop(&self, chat: &str, name: &str) -> Result<(), String> {
        let full = container_name(chat, name);
        let options = q::StopContainerOptionsBuilder::default().t(10).build();
        match self.docker.stop_container(&full, Some(options)).await {
            Ok(_) => Ok(()),
            Err(e) if status_of(&e) == Some(304) => Ok(()), // was not running
            Err(e) => Err(why(e)),
        }
    }

    pub async fn start(&self, chat: &str, name: &str) -> Result<(), String> {
        let full = self.resolve(chat, name).await?;
        self.docker
            .start_container(&full, None)
            .await
            .map(|_| ())
            .map_err(why)
    }

    pub async fn remove(&self, chat: &str, name: &str) -> Result<(), String> {
        let full = self.resolve(chat, name).await?;
        let options = q::RemoveContainerOptionsBuilder::default()
            .force(true)
            .v(true)
            .build();
        self.docker
            .remove_container(&full, Some(options))
            .await
            .map_err(why)
    }

    pub async fn logs(&self, chat: &str, name: &str, tail: u32) -> Result<String, String> {
        let full = self.resolve(chat, name).await?;
        let options = q::LogsOptionsBuilder::default()
            .stdout(true)
            .stderr(true)
            .tail(&tail.to_string())
            .build();
        let mut stream = self.docker.logs(&full, Some(options));
        let mut out = Tail::new(64 * 1024);
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(chunk) => out.push(&chunk.into_bytes()),
                Err(e) if is_not_found(&e) => break, // created, never started: no logs yet
                Err(e) => return Err(why(e)),
            }
        }
        Ok(out.finish())
    }

    /// Everything the chat owns on the engine, gone: containers, networks, volumes, images.
    /// Returns what was removed, so a failure somewhere is seen, not felt.
    pub async fn remove_chat(&self, chat: &str) -> Vec<String> {
        let mut done = Vec::new();
        for container in self.list(chat).await.unwrap_or_default() {
            let full = container_name(chat, &container.name);
            let options = q::RemoveContainerOptionsBuilder::default()
                .force(true)
                .v(true)
                .build();
            match self.docker.remove_container(&full, Some(options)).await {
                Ok(()) => done.push(format!("container {}", container.name)),
                Err(e) if is_not_found(&e) => {}
                Err(e) => done.push(format!(
                    "container {} could not be removed: {}",
                    container.name,
                    why(e)
                )),
            }
        }
        for net in [network(chat), egress_network(chat), publish_network(chat)] {
            match self.docker.remove_network(&net).await {
                Ok(()) => done.push(format!("network {net}")),
                Err(e) if is_not_found(&e) => {}
                Err(e) => done.push(format!("network {net} could not be removed: {}", why(e))),
            }
        }
        let filter = |value: String| {
            let mut filters = HashMap::new();
            filters.insert("label".to_string(), vec![value]);
            filters
        };
        if let Ok(volumes) = self
            .docker
            .list_volumes(Some(
                q::ListVolumesOptionsBuilder::default()
                    .filters(&filter(format!("{LABEL_CHAT}={chat}")))
                    .build(),
            ))
            .await
        {
            for volume in volumes.volumes.unwrap_or_default() {
                let name = volume.name;
                {
                    match self
                        .docker
                        .remove_volume(&name, None::<q::RemoveVolumeOptions>)
                        .await
                    {
                        Ok(()) => done.push(format!("volume {name}")),
                        Err(e) if is_not_found(&e) => {}
                        Err(e) => {
                            done.push(format!("volume {name} could not be removed: {}", why(e)))
                        }
                    }
                }
            }
        }
        if let Ok(images) = self.images(chat).await {
            for image in images {
                // Only this chat's own tags. A tag carried under another chat's name
                // belongs to that chat now, whatever the image's labels still say
                // about who built it.
                if !owns_tag(chat, &image.tag) {
                    continue;
                }
                if self.remove_image(&image.tag).await.is_ok() {
                    done.push(format!("image {}", image.tag));
                }
            }
        }
        done
    }

    // ---- running

    pub async fn run(&self, chat: &str, spec: RunSpec, replace: bool) -> Result<Container, String> {
        if !valid_name(&spec.name) {
            return Err("`name` must be 1–40 characters of a-z, 0-9 and '-', starting with a letter or digit".into());
        }
        if !valid_image(&spec.image) {
            return Err("`image` must be an image reference such as postgres:17".into());
        }
        if let Some(existing) = self.find(chat, &spec.name).await? {
            if !replace {
                return Err(format!(
                    "a container named `{}` already exists in this chat; pass replace=true to recreate it",
                    spec.name
                ));
            }
            self.remove(chat, &existing.name).await?;
        }
        self.ensure_image(chat, &spec.image).await?;
        self.ensure_network(chat, false).await?;
        if spec.internet {
            self.ensure_network(chat, true).await?;
        }
        if !spec.ports.is_empty() {
            self.ensure_publish_network(chat).await?;
        }

        let full = container_name(chat, &spec.name);
        let mut mounts = Vec::new();
        if let Some(dir) = &spec.workspace {
            mounts.push(Mount {
                typ: Some(MountType::BIND),
                source: Some(dir.to_string_lossy().into_owned()),
                target: Some(WORKSPACE_MOUNT.to_string()),
                read_only: Some(false),
                ..Default::default()
            });
        }
        // Read-only artifact mount: only the agent's own container, never a service.
        if spec.role == crate::docker::ROLE_WORKSPACE {
            if let Some(dir) = &spec.artifacts {
                let _ = std::fs::create_dir_all(dir);
                mounts.push(Mount {
                    typ: Some(MountType::BIND),
                    source: Some(dir.to_string_lossy().into_owned()),
                    target: Some(crate::docker::ARTIFACTS_MOUNT.to_string()),
                    read_only: Some(true),
                    ..Default::default()
                });
            }
        }
        for (volume, target) in &spec.volumes {
            mounts.push(Mount {
                typ: Some(MountType::VOLUME),
                source: Some(volume.clone()),
                target: Some(target.clone()),
                read_only: Some(false),
                ..Default::default()
            });
        }
        let mut port_bindings = HashMap::new();
        for port in &spec.ports {
            port_bindings.insert(
                format!("{port}/tcp"),
                Some(vec![PortBinding {
                    host_ip: Some("127.0.0.1".into()),
                    host_port: Some(String::new()),
                }]),
            );
        }
        let env = spec
            .env
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>();
        let mut label_map = self.labels(chat, &spec.name, spec.role, spec.thread.as_deref());
        if spec.workspace.is_some() {
            label_map.insert(LABEL_WORKSPACE.to_string(), "true".into());
        }
        if spec.internet {
            label_map.insert(LABEL_INTERNET.to_string(), "true".into());
        }
        let secrets: Vec<&str> = spec.secrets.iter().map(|(name, _)| name.as_str()).collect();
        if !secrets.is_empty() {
            label_map.insert(LABEL_SECRETS.to_string(), secrets.join(","));
        }
        let command_text = spec.command.clone();
        let config = ContainerCreateBody {
            image: Some(spec.image.clone()),
            cmd: spec
                .command
                .map(|line| vec!["sh".to_string(), "-c".to_string(), line]),
            env: Some(env),
            labels: Some(label_map),
            working_dir: spec.workspace.as_ref().map(|_| WORKSPACE_MOUNT.to_string()),
            // The binding alone is not enough for every engine: name the ports exposed
            // too, or a native Docker never assigns the published host port.
            exposed_ports: (!spec.ports.is_empty()).then(|| {
                spec.ports
                    .iter()
                    .map(|p| format!("{p}/tcp"))
                    .collect::<Vec<_>>()
            }),
            host_config: Some(HostConfig {
                init: Some(true),
                // One capability, named here, and only when asked. A list a model may fill
                // in is an invitation to reach for SYS_ADMIN.
                cap_add: spec.net_admin.then(|| vec!["NET_ADMIN".to_string()]),
                devices: (!spec.devices.is_empty()).then(|| {
                    spec.devices
                        .iter()
                        .map(|node| DeviceMapping {
                            path_on_host: Some(node.clone()),
                            path_in_container: Some(node.clone()),
                            cgroup_permissions: Some("rwm".into()),
                        })
                        .collect()
                }),
                // The engine's own capabilities, so that root inside is root and a stock
                // image (`postgres` switching to its own user) starts as it should.
                // no-new-privileges stays on the services; the agent's own container is the
                // comfortable one: it works as the workspace's owner and sudo takes it to
                // root, which the no-new-privileges flag would make impossible.
                security_opt: Some(if spec.role == ROLE_WORKSPACE {
                    vec![]
                } else {
                    vec!["no-new-privileges:true".to_string()]
                }),
                pids_limit: Some(PID_LIMIT),
                memory: Some(MEMORY_BYTES),
                // No more swap than memory: nothing to swap to.
                memory_swap: Some(MEMORY_BYTES),
                nano_cpus: Some(NANO_CPUS),
                ulimits: Some(vec![ResourcesUlimits {
                    name: Some("nofile".into()),
                    soft: Some(NOFILE),
                    hard: Some(NOFILE),
                }]),
                log_config: Some(HostConfigLogConfig {
                    typ: Some("json-file".into()),
                    config: Some(HashMap::from([
                        ("max-size".to_string(), "10m".to_string()),
                        ("max-file".to_string(), "3".to_string()),
                    ])),
                }),
                restart_policy: Some(RestartPolicy {
                    name: Some(RestartPolicyNameEnum::UNLESS_STOPPED),
                    maximum_retry_count: None,
                }),
                mounts: Some(mounts),
                port_bindings: Some(port_bindings),
                ..Default::default()
            }),
            networking_config: Some(NetworkingConfig {
                endpoints_config: Some(HashMap::from([(
                    // The first network gives the default route: the way out when there is
                    // one, the chat's own network otherwise. The other joins after the
                    // start, with a lower claim on that route.
                    if spec.internet {
                        egress_network(chat)
                    } else {
                        network(chat)
                    },
                    EndpointSettings {
                        aliases: Some(vec![spec.name.clone()]),
                        gw_priority: spec.internet.then_some(1),
                        ..Default::default()
                    },
                )])),
            }),
            ..Default::default()
        };
        let options = q::CreateContainerOptionsBuilder::default()
            .name(&full)
            .build();
        let created = self
            .docker
            .create_container(Some(options), config)
            .await
            .map_err(|e| why_at("creating the container", e))?;
        let cleanup = |docker: Docker, id: String| async move {
            let options = q::RemoveContainerOptionsBuilder::default()
                .force(true)
                .v(true)
                .build();
            let _ = docker.remove_container(&id, Some(options)).await;
        };
        if !spec.secrets.is_empty() {
            let archive = match secrets_archive(
                &spec.secrets,
                if spec.role == ROLE_WORKSPACE {
                    spec.workspace.as_deref().and_then(file_owner)
                } else {
                    None
                },
            ) {
                Ok(bytes) => body_full(Bytes::from(bytes)),
                Err(e) => {
                    cleanup(self.docker.clone(), created.id.clone()).await;
                    return Err(e);
                }
            };
            // The archive holds a `secrets/` folder; it lands under `/run`.
            let options = q::UploadToContainerOptionsBuilder::default()
                .path(SECRETS_DIR.trim_end_matches("/secrets"))
                .build();
            if let Err(e) = self
                .docker
                .upload_to_container(&created.id, Some(options), archive)
                .await
            {
                cleanup(self.docker.clone(), created.id.clone()).await;
                return Err(format!("secrets could not be placed: {}", why(e)));
            }
        }
        if let Err(e) = self.docker.start_container(&created.id, None).await {
            cleanup(self.docker.clone(), created.id.clone()).await;
            return Err(format!(
                "`{}` did not start: {}",
                spec.name,
                why_at("starting it", e)
            ));
        }
        // The other networks join after the start, with a lower claim on the route:
        // the isolated one for the names, the publishable one for the ports.
        let mut join = Vec::new();
        if spec.internet {
            join.push(network(chat));
        }
        if !spec.ports.is_empty() {
            join.push(publish_network(chat));
        }
        for net in join {
            // Joining a network can only fail on an engine bug; the container runs either way.
            let _ = self
                .docker
                .connect_network(
                    &net,
                    NetworkConnectRequest {
                        container: full.clone(),
                        endpoint_config: Some(EndpointSettings {
                            aliases: Some(vec![spec.name.clone()]),
                            gw_priority: Some(-1),
                            ..Default::default()
                        }),
                    },
                )
                .await;
        }
        // The engine names the ports a moment after the start. Reading the container
        // back is the least important call of the lot — it is made and running by now —
        // so a hiccup here is retried, and never fails the run.
        for _ in 0..40 {
            match self.find(chat, &spec.name).await {
                Ok(Some(container)) if container.ports.len() >= spec.ports.len() => {
                    return Ok(container);
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(error = %error, "reading the new container back"),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(self
            .find(chat, &spec.name)
            .await
            .ok()
            .flatten()
            .unwrap_or(Container {
                name: spec.name.clone(),
                id: String::new(),
                image: spec.image.clone(),
                state: "running".into(),
                status: "just started".into(),
                role: spec.role.to_string(),
                command: command_text,
                ports: vec![],
                secrets: spec.secrets.iter().map(|(name, _)| name.clone()).collect(),
                workspace: spec.workspace.is_some(),
                internet: spec.internet,
                thread: spec.thread.clone(),
                exit_code: None,
            }))
    }
}
