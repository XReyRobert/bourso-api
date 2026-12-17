use crate::snapshot::Snapshot;
use anyhow::{ensure, Context, Result};
use chacha20poly1305::{
    aead::{Aead, AeadCore, KeyInit, OsRng},
    XChaCha20Poly1305,
};
use std::{fs, io::Write, path::Path};
use tempfile::NamedTempFile;

pub fn write(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    let dir = path.parent().context("Missing parent")?;
    let mut tmp = NamedTempFile::new_in(if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    })?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    if replace {
        tmp.persist(path)?;
    } else {
        tmp.persist_noclobber(path)?;
    }
    Ok(())
}

pub fn cipher(path: &Path) -> Result<XChaCha20Poly1305> {
    let bytes = fs::read(path)?;
    XChaCha20Poly1305::new_from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("Expected exactly 32 random key bytes"))
}

pub fn read(path: &Path, cipher: &XChaCha20Poly1305) -> Result<Snapshot> {
    let data = fs::read(path)?;
    ensure!(data.len() >= 40, "Truncated snapshot");
    let (nonce, body) = data.split_at(24);
    let bytes = cipher
        .decrypt(nonce.into(), body)
        .map_err(|_| anyhow::anyhow!("Snapshot authentication failed"))?;
    Ok(serde_json::from_slice(&bytes)?)
}
pub fn publish(path: &Path, cipher: &XChaCha20Poly1305, snapshot: &Snapshot) -> Result<()> {
    if path.try_exists()? {
        snapshot.validate_replacement(&read(path, cipher)?)?;
    }
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let mut data = nonce.to_vec();
    data.extend(
        cipher
            .encrypt(&nonce, serde_json::to_vec(snapshot)?.as_slice())
            .map_err(|_| anyhow::anyhow!("Snapshot encryption failed"))?,
    );
    write(path, &data, true)
}

pub fn lock(dir: &Path, name: &str) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(name))?;
    file.try_lock()
        .context("Another operation is in progress")?;
    Ok(file)
}
