use crate::settings::Settings;
use std::{
    collections::HashMap,
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak, atomic::{AtomicBool, Ordering}},
};

pub static MODELS: AtomicBool = AtomicBool::new(false);
pub static TEXTURES: AtomicBool = AtomicBool::new(false);

pub fn configure(s: &Settings) {
    MODELS.store(s.persistent_cache && s.disk_models, Ordering::Relaxed);
    TEXTURES.store(s.persistent_cache && s.disk_textures, Ordering::Relaxed);
}

pub fn root() -> PathBuf {
    #[cfg(test)]
    return std::env::temp_dir().join(format!("uemodel-cache-test-{}", std::process::id()));
    #[cfg(not(test))]
    std::env::temp_dir().join("uemodel_viewer_cache")
}

pub fn clear() -> std::io::Result<()> {
    match fs::remove_dir_all(root()) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub fn hash(value: impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

pub fn stamp(path: &Path) -> u64 {
    let meta = fs::metadata(path).ok();
    hash((std::path::absolute(path).ok(), meta.as_ref().map(fs::Metadata::len), meta.and_then(|m| m.modified().ok())))
}

// Only cache successful decodes. A stale, damaged or unwritable cache is a miss.
pub fn decode<T: serde::Serialize + serde::de::DeserializeOwned>(
    enabled: &AtomicBool, key: impl FnOnce() -> u64, read: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    if !enabled.load(Ordering::Relaxed) {
        return read();
    }
    let path = root().join(format!("v1_{:016x}.bin", hash((std::any::type_name::<T>(), key()))));
    if let Ok(bytes) = fs::read(&path) {
        if bytes.len() >= 8 && bytes[..8] == hash(&bytes[8..]).to_le_bytes() {
            if let Ok(value) = bincode::deserialize(&bytes[8..]) {
                return Ok(value);
            }
        }
    }
    let value = read()?;
    let mut bytes = vec![0; 8];
    if bincode::serialize_into(&mut bytes, &value).is_ok() {
        let sum = hash(&bytes[8..]);
        bytes[..8].copy_from_slice(&sum.to_le_bytes());
        if let Err(e) = fs::create_dir_all(root()).and_then(|_| fs::write(path, bytes)) {
            crate::console::warn(format!("Could not cache decoded data: {e}"));
        }
    }
    Ok(value)
}

// Material references own the pixels. Existing map selectors and GPU uploads
// use their path as an identifier, even before a Blender export creates it.
static IMAGES: LazyLock<Mutex<HashMap<PathBuf, Weak<image::RgbaImage>>>> = LazyLock::new(Default::default);

pub fn image(path: &Path) -> Option<Arc<image::RgbaImage>> {
    IMAGES.lock().unwrap().get(path)?.upgrade()
}

pub fn register(path: &mut PathBuf, w: usize, h: usize, pixels: Vec<u8>) -> Arc<image::RgbaImage> {
    let id = hash((w, h, &pixels));
    *path = path.parent().unwrap().join(format!("{id:x}")).join(path.file_name().unwrap());
    let mut images = IMAGES.lock().unwrap();
    if let Some(existing) = images.get(path).and_then(Weak::upgrade) {
        return existing;
    }
    let data = Arc::new(image::RgbaImage::from_raw(w as u32, h as u32, pixels).unwrap());
    images.insert(path.clone(), Arc::downgrade(&data));
    data
}

pub fn prune() {
    IMAGES.lock().unwrap().retain(|_, pixels| pixels.strong_count() > 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_default_to_ram_and_choices_round_trip() {
        let mut s: Settings = serde_json::from_str("{}").unwrap();
        assert!(!s.persistent_cache && !s.disk_models && !s.disk_textures);
        s.persistent_cache = true;
        s.disk_textures = true;
        let saved: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(saved.persistent_cache && saved.disk_textures && !saved.disk_models);
    }

    #[test]
    fn model_cache_reuses_valid_entries_and_recovers_from_damage() {
        let enabled = AtomicBool::new(false);
        let read = || Ok(crate::uemodel::Model { name: "sample".into(), ..Default::default() });
        let _ = decode(&enabled, || panic!("RAM must skip the disk key"), read).unwrap();
        assert!(!root().exists());
        enabled.store(true, Ordering::Relaxed);
        decode(&enabled, || 42, read).unwrap();
        let hit: crate::uemodel::Model = decode(&enabled, || 42, || panic!("expected a hit")).unwrap();
        assert_eq!(hit.name, "sample");
        let file = fs::read_dir(root()).unwrap().next().unwrap().unwrap().path();
        fs::write(file, b"truncated").unwrap();
        assert_eq!(decode(&enabled, || 42, read).unwrap().name, "sample");
        let mut path = root().join("color.png");
        let pixels = register(&mut path, 1, 1, vec![1, 2, 3, 255]);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        pixels.save(&path).unwrap();
        clear().unwrap();
        assert!(!root().exists());
        assert_eq!(image(&path).unwrap().as_raw(), &[1, 2, 3, 255]);
        drop(pixels);
        assert!(image(&path).is_none());
    }
}
