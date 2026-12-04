use std::{
    collections::{HashMap, HashSet},
    future::Future,
};

use bollard::query_parameters as q;

use super::{
    Engine, LABEL_CHAT, LABEL_DATA, LABEL_INSTALL, LABEL_MANAGED, is_not_found, slug, why, why_at,
};

/// Every object this service made, across all chats.
fn managed() -> HashMap<String, Vec<String>> {
    let mut filters = HashMap::new();
    filters.insert("label".to_string(), vec![format!("{LABEL_MANAGED}=true")]);
    filters
}

/// What a sweep did: what it removed, what the engine refused to hand back, and —
/// in place of both — the reason it declined to touch anything at all.
#[derive(Debug)]
pub struct Leftovers {
    pub removed: Vec<String>,
    pub refused: Vec<String>,
    pub declined: Option<String>,
}

/// Whether an object carries this install's mark, whatever chat it names.
///
/// Two independent marks have to agree: the id inside the data folder and the
/// folder's absolute path. Either one alone is not enough. The path alone let two
/// services that both use the default relative `--data-dir data` read as one, and
/// told a service reached over `tcp://` that a folder on the machine at the other
/// end was its own. The id alone is inherited by every copy of a data folder, so a
/// restored or cloned store would authorise itself to delete the live objects of the
/// store it was copied from. Together they mean: this folder, this install, no other.
fn ours(labels: &HashMap<String, String>, install: &str, data: &str) -> bool {
    !install.is_empty()
        && labels.get(LABEL_INSTALL).map(String::as_str) == Some(install)
        && labels.get(LABEL_DATA).map(String::as_str) == Some(data)
}

/// Whether an object is ours and names a chat that `known` does not list. That is
/// the only thing counted as left over.
///
/// A folder that is missing, renamed or unmounted is not part of this: a path that
/// cannot be seen says nothing about who owns what, and deleting on that reading is
/// how a cleanup turns into live data loss. Objects carrying any other mark — another
/// install, another folder, or none at all from before these labels existed — are
/// kept for a human.
pub(super) fn left_over(
    labels: &HashMap<String, String>,
    install: &str,
    data: &str,
    known: &HashSet<String>,
) -> bool {
    ours(labels, install, data)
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
    /// An empty inventory is not an answer, though: startup recreates the chats
    /// folder, so a store whose folder was renamed or lost its mount arrives looking
    /// perfectly empty, and every object of this install would then satisfy
    /// `left_over`. When that happens the sweep declines and says why, rather than
    /// deleting the lot.
    ///
    /// `Err` means the sweep saw too little to decide — an engine that will not
    /// answer a listing — and nothing was removed on that basis.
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

        // How much of this engine is ours, before anyone is deleted: an empty
        // inventory next to a non-zero answer is the shape of a lost chats folder.
        let owned = containers
            .iter()
            .filter(|c| {
                ours(
                    &c.labels.clone().unwrap_or_default(),
                    &self.install,
                    &self.data,
                )
            })
            .count()
            + volumes
                .iter()
                .filter(|v| ours(&v.labels, &self.install, &self.data))
                .count()
            + networks
                .iter()
                .filter(|n| {
                    ours(
                        &n.labels.clone().unwrap_or_default(),
                        &self.install,
                        &self.data,
                    )
                })
                .count()
            + images
                .iter()
                .filter(|i| ours(&i.labels, &self.install, &self.data))
                .count();
        // Everything the engine held when we looked is now in hand; only now is it
        // safe to ask the store which chats it has.
        let known = inventory.await?;
        if known.is_empty() && owned > 0 {
            return Ok(Leftovers {
                removed: Vec::new(),
                refused: Vec::new(),
                declined: Some(format!(
                    "the store names no chats at all while {owned} objects carry this \
                     install's mark. That is what a chats folder that was renamed, \
                     restored or lost its mount looks like, and it is not proof that \
                     every chat is gone, so nothing was removed."
                )),
            });
        }

        let mut removed = Vec::new();
        let mut refused = Vec::new();

        // Containers first: one holds a volume, a network and an image at once.
        for container in &containers {
            if !left_over(
                &container.labels.clone().unwrap_or_default(),
                &self.install,
                &self.data,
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
            if !left_over(&volume.labels, &self.install, &self.data, &known) {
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
                &self.data,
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
            let labels = &image.labels;
            if !left_over(labels, &self.install, &self.data, &known) {
                continue;
            }
            // Only this chat's own tags. An image retagged under another chat's name
            // is that chat's image now, and removing it by id would take it away from
            // a live chat; if no tag is ours, the image stays.
            let Some(chat) = labels.get(LABEL_CHAT) else {
                continue;
            };
            let prefix = format!("chat-{}:", slug(chat));
            let references: Vec<String> = image
                .repo_tags
                .iter()
                .filter(|tag| tag.starts_with(&prefix))
                .cloned()
                .collect();
            for reference in references {
                match self.remove_image(&reference).await {
                    Ok(()) => removed.push(format!("image {reference}")),
                    Err(e) => refused.push(format!("image {reference}: {e}")),
                }
            }
        }

        Ok(Leftovers {
            removed,
            refused,
            declined: None,
        })
    }
}
