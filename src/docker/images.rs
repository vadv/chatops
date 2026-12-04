//! Images: building the workspace image, and knowing whether an image is already here.

use super::*;

impl Engine {
    /// Pull a public image when the engine does not have it. An image of this chat's own
    /// is never pulled: it exists because container_build made it.
    pub(super) async fn ensure_image(&self, chat: &str, image: &str) -> Result<(), String> {
        match self
            .docker
            .inspect_image(image, None::<q::InspectImageOptions>)
            .await
        {
            Ok(_) => return Ok(()),
            Err(e) if is_not_found(&e) => {}
            Err(e) => return Err(why(e)),
        }
        if image.starts_with(&image_prefix(chat)) {
            return Err(format!(
                "image `{image}` is not built; container_build makes it"
            ));
        }
        let options = q::CreateImageOptionsBuilder::default()
            .from_image(image)
            .build();
        let mut stream = self.docker.create_image(Some(options), None, None);
        let mut last = String::new();
        while let Some(item) = stream.next().await {
            match item {
                Ok(info) => {
                    if let Some(err) = info.error_detail {
                        return Err(format!(
                            "could not pull `{image}`: {}",
                            err.message.unwrap_or_else(|| "the registry refused".into())
                        ));
                    }
                    if let Some(status) = info.status {
                        last = status;
                    }
                }
                Err(e) => return Err(format!("could not pull `{image}`: {}", why(e))),
            }
        }
        match self
            .docker
            .inspect_image(image, None::<q::InspectImageOptions>)
            .await
        {
            Ok(_) => Ok(()),
            Err(_) => Err(format!("could not pull `{image}`: {}", last)),
        }
    }

    /// Build one of the chat's images from a Dockerfile in `context`, the workspace's
    /// own `.dockerignore` respected. Output comes back as it streams; the tail of the
    /// log is what is returned.
    pub async fn build(
        &self,
        chat: &str,
        tag: &str,
        context: &Path,
        dockerfile: &str,
        on_output: &mut (dyn FnMut(String) + Send),
    ) -> Result<String, String> {
        let dir = context.to_path_buf();
        let dockerfile_name = dockerfile.to_string();
        let tarball = tokio::task::spawn_blocking(move || {
            context_tarball(&dir, &NEVER_IN_AN_IMAGE, &dockerfile_name)
        })
        .await
        .map_err(|e| e.to_string())??;
        let mut args = HashMap::new();
        // A Dockerfile can make a user that owns the workspace files the same way the
        // service does, so files written from inside and outside do not fight over uids.
        if let Some((uid, gid)) = file_owner(context) {
            args.insert("CHAT_UID".to_string(), uid.to_string());
            args.insert("CHAT_GID".to_string(), gid.to_string());
        }
        let tags = HashMap::from([
            (LABEL_MANAGED.to_string(), "true".to_string()),
            (LABEL_CHAT.to_string(), chat.to_string()),
            (LABEL_DATA.to_string(), self.data.clone()),
            (LABEL_INSTALL.to_string(), self.install.clone()),
        ]);
        // BuildKit on a loaded or freshly restarted engine sometimes answers "no active
        // sessions" mid-metadata — a transient of its own, on any platform. One retry,
        // and the failure that remains is the real one.
        for attempt in 0..2 {
            let options = q::BuildImageOptionsBuilder::default()
                .dockerfile(dockerfile)
                .t(&image_tag(chat, tag))
                .buildargs(&args)
                .labels(&tags)
                // BuildKit: cache mounts and secret mounts in Dockerfiles need it.
                .version(q::BuilderVersion::BuilderBuildKit)
                .build();
            let mut stream = self.docker.build_image(
                options,
                None,
                Some(body_full(Bytes::from(tarball.clone()))),
            );
            let mut log = Tail::new(48 * 1024);
            let mut seen = HashSet::new();
            let mut failure: Option<String> = None;
            while let Some(item) = stream.next().await {
                match item {
                    Ok(info) => {
                        if let Some(err) = info.error_detail {
                            let message = err.message.unwrap_or_else(|| "the build failed".into());
                            failure = Some(format!(
                                "{}\n\nLast output:\n{}",
                                message.trim(),
                                log.finish()
                            ));
                            break;
                        }
                        for line in build_lines(info, &mut seen) {
                            on_output(line.clone());
                            log.push(line.as_bytes());
                        }
                    }
                    Err(e) => {
                        failure = Some(format!("{}\n\nLast output:\n{}", why(e), log.finish()));
                        break;
                    }
                }
            }
            let Some(message) = failure else {
                return Ok(log.finish());
            };
            if attempt == 0 && message.contains("no active sessions") {
                on_output("BuildKit lost its session; trying once more…".to_string());
                tokio::time::sleep(Duration::from_millis(800)).await;
                continue;
            }
            if message.contains("no active session") {
                // Docker 28's BuildKit cannot resolve a cold base image's metadata
                // without a gRPC session, which only the CLI speaks. The engine API
                // stays the way; on this failure the CLI does the build instead.
                on_output("This engine's BuildKit cannot fetch the base metadata over the API; building with the docker CLI…".to_string());
                return self
                    .build_via_cli(
                        &BuildSpec {
                            chat,
                            tag,
                            context,
                            dockerfile,
                            args: &args,
                            labels: &tags,
                        },
                        on_output,
                    )
                    .await;
            }
            return Err(message);
        }
        unreachable!()
    }

    /// The same build through the host's `docker` CLI: its session handling is what an
    /// older BuildKit needs for a cold registry lookup. Same context, tag, args, labels.
    async fn build_via_cli(
        &self,
        spec: &BuildSpec<'_>,
        on_output: &mut (dyn FnMut(String) + Send),
    ) -> Result<String, String> {
        let BuildSpec {
            chat,
            tag,
            context,
            dockerfile,
            args,
            labels,
        } = spec;
        let mut cmd = tokio::process::Command::new("docker");
        cmd.arg("build")
            .arg("--file")
            // The CLI resolves a relative -f against ITS working directory, not the
            // context: give it the absolute path or it reads somebody else's Dockerfile.
            .arg(context.join(dockerfile))
            .arg("--tag")
            .arg(image_tag(chat, tag));
        for (k, v) in args.iter() {
            cmd.arg("--build-arg").arg(format!("{k}={v}"));
        }
        for (k, v) in labels.iter() {
            cmd.arg("--label").arg(format!("{k}={v}"));
        }
        cmd.arg(context);
        let output = cmd
            .output()
            .await
            .map_err(|e| format!("the docker CLI is not there either: {e}"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        on_output(text.clone());
        let end: String = text
            .chars()
            .rev()
            .take(2_000)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if output.status.success() {
            Ok(end)
        } else {
            Err(format!(
                "the CLI build failed too:
{end}"
            ))
        }
    }

    pub async fn images(&self, chat: &str) -> Result<Vec<Image>, String> {
        let mut filters = HashMap::new();
        filters.insert("label".to_string(), vec![format!("{LABEL_CHAT}={chat}")]);
        let options = q::ListImagesOptionsBuilder::default()
            .filters(&filters)
            .build();
        let images = self.docker.list_images(Some(options)).await.map_err(why)?;
        Ok(images
            .iter()
            .flat_map(|image| {
                image.repo_tags.iter().map(|tag| Image {
                    tag: tag.clone(),
                    id: image.id.chars().skip(7).take(12).collect(),
                    size: image.size,
                })
            })
            .collect())
    }

    pub async fn remove_image(&self, reference: &str) -> Result<(), String> {
        let options = q::RemoveImageOptionsBuilder::default()
            .force(false)
            .noprune(false)
            .build();
        self.docker
            .remove_image(reference, Some(options), None)
            .await
            .map(|_| ())
            .map_err(why)
    }

    pub async fn has_image(&self, image: &str) -> bool {
        self.docker
            .inspect_image(image, None::<q::InspectImageOptions>)
            .await
            .is_ok()
    }
}
