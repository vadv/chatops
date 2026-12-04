use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use bollard::query_parameters as q;

use super::{Engine, LABEL_CHAT, LABEL_DATA, LABEL_MANAGED, is_not_found, why};

/// Every object this service made, across all chats.
fn managed() -> HashMap<String, Vec<String>> {
    let mut filters = HashMap::new();
    filters.insert("label".to_string(), vec![format!("{LABEL_MANAGED}=true")]);
    filters
}

/// Whether an object is left over, which is only ever true for one of two
/// provable reasons:
///
/// - the data folder that owned it is gone, so the service that made it is gone
///   with it — a test's temporary folder, a data directory deleted by hand;
/// - it names a chat this service no longer has, which is what deleting a chat
///   looks like when the engine was unreachable at that moment.
///
/// A folder that is still on disk belongs to a service that is still around, so
/// its objects are never judged by anyone else: that is how two services sharing
/// one engine keep their own containers. An object that never named a folder —
/// made before either label existed — is nobody's to judge.
pub(super) fn left_over(
    labels: &HashMap<String, String>,
    data: &str,
    known: &HashSet<String>,
) -> bool {
    let Some(folder) = labels.get(LABEL_DATA).filter(|folder| !folder.is_empty()) else {
        return false;
    };
    if !Path::new(folder).exists() {
        return true;
    }
    folder == data
        && labels
            .get(LABEL_CHAT)
            .is_some_and(|chat| !known.contains(chat))
}

impl Engine {
    /// Remove what this service made and has no further use for: objects whose own
    /// data folder is gone, and objects naming a chat that `known` does not list.
    /// Meant for startup, away from the request path; every removal is named, so the
    /// log says what went and what refused.
    ///
    /// Nothing here is judged by age or by idleness, so a chat the agent left
    /// paused — containers stopped, volumes full, images built for a slow rebuild —
    /// keeps all of it. A live chat's objects go only when that chat is deleted,
    /// and an object belonging to another service whose folder is still on disk is
    /// never touched.
    pub async fn sweep(&self, known: &HashSet<String>) -> Vec<String> {
        let mut done = Vec::new();

        // Containers first: one holds a volume, a network and an image at once.
        let containers = match self
            .docker
            .list_containers(Some(
                q::ListContainersOptionsBuilder::default()
                    .all(true)
                    .filters(&managed())
                    .build(),
            ))
            .await
        {
            Ok(containers) => containers,
            Err(e) => return vec![format!("sweep could not list containers: {}", why(e))],
        };
        for container in &containers {
            if !left_over(
                &container.labels.clone().unwrap_or_default(),
                &self.data,
                known,
            ) {
                continue;
            }
            let Some(name) = container
                .names
                .as_ref()
                .and_then(|names| names.first())
                .map(|name| name.trim_start_matches('/').to_string())
            else {
                continue;
            };
            let options = q::RemoveContainerOptionsBuilder::default()
                .force(true)
                .v(true)
                .build();
            match self.docker.remove_container(&name, Some(options)).await {
                Ok(()) => done.push(format!("container {name}")),
                Err(e) if is_not_found(&e) => {}
                Err(e) => done.push(format!("container {name} could not be removed: {}", why(e))),
            }
        }

        if let Ok(list) = self
            .docker
            .list_volumes(Some(
                q::ListVolumesOptionsBuilder::default()
                    .filters(&managed())
                    .build(),
            ))
            .await
        {
            for volume in list.volumes.unwrap_or_default() {
                if !left_over(&volume.labels, &self.data, known) {
                    continue;
                }
                let name = volume.name;
                match self
                    .docker
                    .remove_volume(&name, None::<q::RemoveVolumeOptions>)
                    .await
                {
                    Ok(()) => done.push(format!("volume {name}")),
                    Err(e) if is_not_found(&e) => {}
                    Err(e) => done.push(format!("volume {name} could not be removed: {}", why(e))),
                }
            }
        }

        if let Ok(networks) = self
            .docker
            .list_networks(Some(
                q::ListNetworksOptionsBuilder::default()
                    .filters(&managed())
                    .build(),
            ))
            .await
        {
            for network in networks {
                if !left_over(
                    &network.labels.clone().unwrap_or_default(),
                    &self.data,
                    known,
                ) {
                    continue;
                }
                let Some(name) = network.name else { continue };
                match self.docker.remove_network(&name).await {
                    Ok(()) => done.push(format!("network {name}")),
                    Err(e) if is_not_found(&e) => {}
                    Err(e) => done.push(format!("network {name} could not be removed: {}", why(e))),
                }
            }
        }

        // Images last: by now the containers that ran from them are gone, so
        // nothing still holds a tag.
        if let Ok(images) = self
            .docker
            .list_images(Some(
                q::ListImagesOptionsBuilder::default()
                    .filters(&managed())
                    .build(),
            ))
            .await
        {
            for image in images {
                if !left_over(&image.labels, &self.data, known) {
                    continue;
                }
                let references = if image.repo_tags.is_empty() {
                    vec![image.id.clone()]
                } else {
                    image.repo_tags.clone()
                };
                for reference in references {
                    if self.remove_image(&reference).await.is_ok() {
                        done.push(format!("image {reference}"));
                    }
                }
            }
        }

        done
    }
}
