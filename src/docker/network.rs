//! The networks and volumes this service creates for itself and keeps alive.

use super::*;

impl Engine {
    /// The networks of a chat. `network(chat)` is **internal**: no default route at
    /// all, so even a host that NATs everything outbound cannot leak a container on
    /// it. `publish_network(chat)` carries the published ports (no masquerade);
    /// `egress_network(chat)` is the way out when a container asks for the internet.
    pub(super) async fn ensure_network(&self, chat: &str, egress: bool) -> Result<(), String> {
        let name = if egress {
            egress_network(chat)
        } else {
            network(chat)
        };
        self.ensure_network_kind(chat, &name, !egress, !egress)
            .await
    }

    /// The publishable network: created the first time a container of the chat asks
    /// for a port. On a host that NATs everything, a container on it may still reach
    /// out — a published service is a service; the isolated network is the strict one.
    pub(super) async fn ensure_publish_network(&self, chat: &str) -> Result<(), String> {
        self.ensure_network_kind(chat, &publish_network(chat), false, true)
            .await
    }

    async fn ensure_network_kind(
        &self,
        chat: &str,
        name: &str,
        internal: bool,
        no_masquerade: bool,
    ) -> Result<(), String> {
        match self.docker.inspect_network(name, None).await {
            Ok(_) => return Ok(()),
            Err(e) if is_not_found(&e) => {}
            Err(e) => return Err(why(e)),
        }
        let mut net_labels = labels(chat, "", "", None, &self.data);
        net_labels.remove(LABEL_NAME);
        net_labels.remove(LABEL_ROLE);
        net_labels.insert(LABEL_MANAGED.to_string(), "true".into());
        let request = NetworkCreateRequest {
            name: name.to_string(),
            driver: Some("bridge".to_string()),
            labels: Some(net_labels),
            internal: internal.then_some(true),
            // No masquerading where there must be none (the isolated and the publishable
            // networks); the egress network keeps the NAT — it IS the way out.
            options: no_masquerade.then(|| {
                HashMap::from([(
                    "com.docker.network.bridge.enable_ip_masquerade".to_string(),
                    "false".to_string(),
                )])
            }),
            ..Default::default()
        };
        match self.docker.create_network(request).await {
            Ok(_) => Ok(()),
            // Two containers racing to be first: one of them made it.
            Err(e) if status_of(&e) == Some(409) => Ok(()),
            Err(e) => Err(why(e)),
        }
    }

    /// A named volume, labelled as the chat's, made if it is not there yet. Its engine
    /// name is what gets mounted.
    pub async fn ensure_volume(&self, chat: &str, name: &str) -> Result<String, String> {
        if !valid_name(name) {
            return Err(format!(
                "`{name}` is not a volume name: 1–40 characters of a-z, 0-9 and '-'"
            ));
        }
        let full = volume_name(chat, name);
        match self.docker.inspect_volume(&full).await {
            Ok(_) => return Ok(full),
            Err(e) if is_not_found(&e) => {}
            Err(e) => return Err(why(e)),
        }
        let request = VolumeCreateRequest {
            name: Some(full.clone()),
            labels: Some(labels(chat, name, "", None, &self.data)),
            ..Default::default()
        };
        match self.docker.create_volume(request).await {
            Ok(_) => Ok(full),
            // Two containers racing to be first: one of them made it.
            Err(e)
                if status_of(&e) == Some(409)
                    || self.docker.inspect_volume(&full).await.is_ok() =>
            {
                Ok(full)
            }
            Err(e) => Err(why(e)),
        }
    }
}
