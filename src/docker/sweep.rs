use std::{
    collections::{HashMap, HashSet},
    future::Future,
};

use bollard::query_parameters as q;

use super::{Engine, LABEL_CHAT, LABEL_INSTALL, LABEL_MANAGED, is_not_found, why, why_at};

/// Every object this service made, across all chats.
fn managed() -> HashMap<String, Vec<String>> {
    let mut filters = HashMap::new();
    filters.insert("label".to_string(), vec![format!("{LABEL_MANAGED}=true")]);
    filters
}

/// What a sweep did: what it removed, and what the engine refused to hand back.
/// Kept apart so a log line never calls a refusal a cleanup.
#[derive(Debug)]
pub struct Leftovers {
    pub removed: Vec<String>,
    pub refused: Vec<String>,
}

/// Whether an object belongs to this data directory and names a chat that `known`
/// does not list. That is the only thing counted as left over.
///
/// A path plays no part, on purpose. A missing path says nothing about its owner:
/// `--data-dir data` means a different folder per working directory, a renamed or
/// unmounted folder reads as absent, and a label written by a service reached over
/// `tcp://` names a folder on that other machine. Deleting on any of those would
/// turn leftover garbage into live data loss. So an object this install cannot name
/// — made by another service, or before this label existed — is kept for a human.
pub(super) fn left_over(
    labels: &HashMap<String, String>,
    install: &str,
    known: &HashSet<String>,
) -> bool {
    !install.is_empty()
        && labels.get(LABEL_INSTALL).map(String::as_str) == Some(install)
        && labels
            .get(LABEL_CHAT)
            .is_some_and(|chat| !known.contains(chat))
}

impl Engine {
    /// Remove what this install made for a chat it no longer has.
    ///
    /// The engine is listed in full first, and `inventory` is awaited only after
    /// that, which is what closes the startup race. A chat record is written before
    /// any of its objects are made, so anything already in the listing belongs to a
    /// chat that existed when we looked; if the inventory read afterwards does not
    /// name it, that chat was deleted in between. Reading the inventory first would
    /// invert this and delete the objects of a chat created moments earlier.
    ///
    /// `Err` means the sweep saw too little to decide — an engine that will not
    /// answer a listing — and nothing was removed on that basis. An individual
    /// refusal is reported instead: the object is still there for the next look.
    pub async fn sweep<F>(&self, inventory: F) -> Result<Leftovers, String>
    where
        F: Future<Output = Result<HashSet<String>, String>>,
    {
        let containers = self
            .docker
            .list_containers(Some(
                q::ListContainersOptionsBuilder::default()
                    .all(true)
                    .filters(&managed())
                    .build(),
            ))
            .await
            .map_err(|e| why_at("listing the managed containers", e))?;
        let volumes = self
            .docker
            .list_volumes(Some(
                q::ListVolumesOptionsBuilder::default()
                    .filters(&managed())
                    .build(),
            ))
            .await
            .map_err(|e| why_at("listing the managed volumes", e))?
            .volumes
            .unwrap_or_default();
        let networks = self
            .docker
            .list_networks(Some(
                q::ListNetworksOptionsBuilder::default()
                    .filters(&managed())
                    .build(),
            ))
            .await
            .map_err(|e| why_at("listing the managed networks", e))?;
        let images = self
            .docker
            .list_images(Some(
                q::ListImagesOptionsBuilder::default()
                    .filters(&managed())
                    .build(),
            ))
            .await
            .map_err(|e| why_at("listing the managed images", e))?;

        // Everything the engine held when we looked is now in hand; only now is it
        // safe to ask the store which chats it has.
        let known = inventory.await?;

        let mut removed = Vec::new();
        let mut refused = Vec::new();

        // Containers first: one holds a volume, a network and an image at once.
        for container in &containers {
            if !left_over(
                &container.labels.clone().unwrap_or_default(),
                &self.install,
                &known,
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
                Ok(()) => removed.push(format!("container {name}")),
                Err(e) if is_not_found(&e) => {}
                Err(e) => refused.push(format!("container {name}: {}", why(e))),
            }
        }

        for volume in &volumes {
            if !left_over(&volume.labels, &self.install, &known) {
                continue;
            }
            let name = &volume.name;
            match self
                .docker
                .remove_volume(name, None::<q::RemoveVolumeOptions>)
                .await
            {
                Ok(()) => removed.push(format!("volume {name}")),
                Err(e) if is_not_found(&e) => {}
                Err(e) => refused.push(format!("volume {name}: {}", why(e))),
            }
        }

        for network in &networks {
            if !left_over(
                &network.labels.clone().unwrap_or_default(),
                &self.install,
                &known,
            ) {
                continue;
            }
            let Some(name) = network.name.as_ref() else {
                continue;
            };
            match self.docker.remove_network(name).await {
                Ok(()) => removed.push(format!("network {name}")),
                Err(e) if is_not_found(&e) => {}
                Err(e) => refused.push(format!("network {name}: {}", why(e))),
            }
        }

        // Images last: by now the containers that ran from them are gone, so nothing
        // still holds a tag.
        for image in &images {
            if !left_over(&image.labels, &self.install, &known) {
                continue;
            }
            let references = if image.repo_tags.is_empty() {
                vec![image.id.clone()]
            } else {
                image.repo_tags.clone()
            };
            for reference in references {
                match self.remove_image(&reference).await {
                    Ok(()) => removed.push(format!("image {reference}")),
                    Err(e) => refused.push(format!("image {reference}: {e}")),
                }
            }
        }

        Ok(Leftovers { removed, refused })
    }
}
