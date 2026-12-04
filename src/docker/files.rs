//! Reading and writing files inside a running container, through the tar endpoints.

use super::*;

impl Engine {
    /// Put a file inside a container, wherever it lives — `/etc/app/config.yaml`, a
    /// script in the agent's home. No shell, no quoting; and a path its user could not
    /// write from inside is no obstacle. Folders on the way are made.
    pub async fn put_file(
        &self,
        container: &str,
        path: &str,
        bytes: &[u8],
        mode: u32,
        owner: Option<(u32, u32)>,
    ) -> Result<(), String> {
        let (parent, name) = inside_path(path)?;
        let archive = || -> Result<Bytes, String> {
            let mut archive = tar::Builder::new(Vec::new());
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(mode);
            if let Some((uid, gid)) = owner {
                header.set_uid(u64::from(uid));
                header.set_gid(u64::from(gid));
            }
            header.set_cksum();
            archive
                .append_data(&mut header, &name, bytes)
                .map_err(|e| e.to_string())?;
            Ok(Bytes::from(
                archive.into_inner().map_err(|e| e.to_string())?,
            ))
        };
        let options = q::UploadToContainerOptionsBuilder::default()
            .path(&parent)
            .build();
        match self
            .docker
            .upload_to_container(container, Some(options), body_full(archive()?))
            .await
        {
            Ok(()) => Ok(()),
            // The folder was not there yet ("Could not find the file /opt/x in
            // container …", a 404): make it and try once more.
            Err(e) => {
                let not_found = status_of(&e) == Some(404);
                let message = why(e);
                if !not_found && !message.contains("no such directory") {
                    return Err(message);
                }
                self.run_detached(container, &["mkdir", "-p", &parent])
                    .await?;
                let options = q::UploadToContainerOptionsBuilder::default()
                    .path(&parent)
                    .build();
                self.docker
                    .upload_to_container(container, Some(options), body_full(archive()?))
                    .await
                    .map_err(why)
            }
        }
    }

    /// A file out of a container: its bytes, or none when there is no such file.
    pub async fn get_file(&self, container: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
        let options = q::DownloadFromContainerOptionsBuilder::default()
            .path(path)
            .build();
        let mut stream = self
            .docker
            .download_from_container(container, Some(options));
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(chunk) => {
                    bytes.extend_from_slice(&chunk);
                    if bytes.len() > 8 << 20 {
                        return Err("the file is over 8 MiB".into());
                    }
                }
                Err(e) if is_not_found(&e) => return Ok(None),
                Err(e) => return Err(why(e)),
            }
        }
        let mut archive = tar::Archive::new(bytes.as_slice());
        let mut found = None;
        for entry in archive.entries().map_err(|e| e.to_string())? {
            let mut entry = entry.map_err(|e| e.to_string())?;
            if entry.header().entry_type().is_dir() {
                return Err("that is a folder, not a file".into());
            }
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut data).map_err(|e| e.to_string())?;
            found = Some(data);
        }
        Ok(found)
    }

    // ---- sessions: an exec made to order, for the page's console
}
