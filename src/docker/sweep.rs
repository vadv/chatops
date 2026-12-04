use std::{
    collections::{HashMap, HashSet},
    future::Future,
};

use bollard::query_parameters as q;

use super::{
    Engine, LABEL_CHAT, LABEL_DATA, LABEL_INSTALL, LABEL_MANAGED, is_not_found, owns_tag, why,
    why_at,
};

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

/// Whether an object carries this install's mark, whatever chat it names.
///
/// Two independent marks have to agree: the id inside the data folder and the
/// folder's absolute path. Either one alone is not enough. The path alone let two
/// services that both use the default relative `--data-dir data` read as one, and
/// told a service reached over `tcp://` that a folder on the machine at the other
/// end was its own. The id alone is inherited by every copy of a data folder.
/// Together they narrow the field to this folder and this install — which is still
/// only half of what is needed, and `left_over` asks for the other half.
fn ours(labels: &HashMap<String, String>, install: &str, data: &str) -> bool {
    !install.is_empty()
        && labels.get(LABEL_INSTALL).map(String::as_str) == Some(install)
        && labels.get(LABEL_DATA).map(String::as_str) == Some(data)
}

/// Whether an object may go: it is ours, and its chat was deleted here — a live
/// record of the same id outweighs a tombstone, because a restored chat is a chat.
///
/// Being unmentioned by the store is deliberately not enough. That reading was tried
/// and it destroys live data in ways that are hard to see coming: a chats folder
/// restored from an older backup leaves nineteen chats unmentioned; a second store on
/// another machine that spells its data directory exactly like ours and shares one
/// `tcp://` daemon has an inventory that simply does not know the other's chats; a
/// copy of our own folder carries our id and our path. All three look identical to
/// "the user deleted it", and all three would have their containers removed.
///
/// A tombstone is different in kind: it is something the store has, put there by the
/// delete itself. Nothing else grants removal, so the sweep's worst remaining error is
/// to leave something behind.
pub(super) fn left_over(
    labels: &HashMap<String, String>,
    install: &str,
    data: &str,
    live: &HashSet<String>,
    deleted: &HashSet<String>,
) -> bool {
    ours(labels, install, data)
        && labels
            .get(LABEL_CHAT)
            .is_some_and(|chat| deleted.contains(chat) && !live.contains(chat))
}

impl Engine {
    /// Remove what this install made for chats it has deleted.
    ///
    /// `inventory` yields the chats the store has and the chats it has deleted, and
    /// it is awaited only after the engine has been listed. The order is not what
    /// keeps a fresh chat safe — a chat created since last Tuesday has no tombstone,
    /// and removal needs one — but reading the store after the listing means a chat
    /// deleted while we were listing is left for the next look rather than judged
    /// from a half-seen world.
    ///
    /// `Err` means the store or the engine could not be read through, which is a
    /// reason to do nothing. A refusal to remove one object is reported and left for
    /// the next look.
    pub async fn sweep<F>(&self, inventory: F) -> Result<Leftovers, String>
    where
        F: Future<Output = Result<(HashSet<String>, HashSet<String>), String>>,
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

        let (live, deleted) = inventory.await?;

        let mut removed = Vec::new();
        let mut refused = Vec::new();

        // Containers first: one holds a volume, a network and an image at once.
        for container in &containers {
            if !left_over(
                &container.labels.clone().unwrap_or_default(),
                &self.install,
                &self.data,
                &live,
                &deleted,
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
            if !left_over(&volume.labels, &self.install, &self.data, &live, &deleted) {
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
                &live,
                &deleted,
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
            if !left_over(labels, &self.install, &self.data, &live, &deleted) {
                continue;
            }
            let Some(chat) = labels.get(LABEL_CHAT) else {
                continue;
            };
            for reference in image.repo_tags.iter().filter(|tag| owns_tag(chat, tag)) {
                match self.remove_image(reference).await {
                    Ok(()) => removed.push(format!("image {reference}")),
                    Err(e) => refused.push(format!("image {reference}: {e}")),
                }
            }
        }

        Ok(Leftovers { removed, refused })
    }
}
