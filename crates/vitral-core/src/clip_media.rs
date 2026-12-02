use crate::{clip::ClipboardMedia, error::VitralError, sync::sha256_hex};
use image::{DynamicImage, GenericImageView, ImageFormat, ImageReader};
use serde::Serialize;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub const DEFAULT_MEDIA_QUOTA_MB: u64 = 200;
pub const DEFAULT_MEDIA_TTL_DAYS: u64 = 14;
pub const DEFAULT_CLOUD_IMAGE_MAX_MB: u64 = 10;
pub const THUMB_MAX_EDGE: u32 = 256;
const MAX_DECODED_IMAGE_BYTES: u64 = 128 * 1024 * 1024;
#[cfg(test)]
std::thread_local! { static DECODE_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
pub(crate) fn decode_calls() -> u64 {
    DECODE_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
std::thread_local! {
    static DECODE_GATE: std::cell::RefCell<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
pub(crate) fn gate_next_decode(
    hit: std::sync::mpsc::Sender<()>,
    resume: std::sync::mpsc::Receiver<()>,
) {
    DECODE_GATE.with(|gate| *gate.borrow_mut() = Some((hit, resume)));
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn io_error(error: std::io::Error) -> VitralError {
    VitralError::Io(error.to_string())
}
fn image_error(error: image::ImageError) -> VitralError {
    VitralError::InvalidArgument(error.to_string())
}

pub fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn is_valid_cloud_blob(name: &str) -> bool {
    if is_valid_sha256(name) {
        return true;
    }
    let Some((sha, suffix)) = name.split_once('_') else {
        return false;
    };
    is_valid_sha256(sha)
        && (16..=32).contains(&suffix.len())
        && suffix
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn is_supported_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif"
            )
        })
}

fn decode(raw: &[u8]) -> Result<DynamicImage, VitralError> {
    #[cfg(test)]
    DECODE_CALLS.with(|count| count.set(count.get() + 1));
    #[cfg(test)]
    DECODE_GATE.with(|gate| {
        if let Some((hit, resume)) = gate.borrow_mut().take() {
            hit.send(()).unwrap();
            resume.recv_timeout(Duration::from_secs(5)).unwrap();
        }
    });
    if raw.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err(VitralError::InvalidArgument(
            "clipboard image exceeds 20 MiB".into(),
        ));
    }
    let mut reader = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(io_error)?;
    if !matches!(
        reader.format(),
        Some(
            ImageFormat::Png
                | ImageFormat::Jpeg
                | ImageFormat::WebP
                | ImageFormat::Bmp
                | ImageFormat::Gif
        )
    ) {
        return Err(VitralError::InvalidArgument(
            "unsupported clipboard image format".into(),
        ));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(MAX_DECODED_IMAGE_BYTES);
    reader.limits(limits);
    let image = reader.decode().map_err(image_error)?;
    if image.width() == 0 || image.height() == 0 {
        return Err(VitralError::InvalidArgument("empty clipboard image".into()));
    }
    Ok(image)
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>, VitralError> {
    let mut bytes = Cursor::new(Vec::new());
    if matches!(
        image.color(),
        image::ColorType::Rgb8 | image::ColorType::Rgba8
    ) {
        image
            .write_to(&mut bytes, ImageFormat::Png)
            .map_err(image_error)?;
    } else {
        if u64::from(image.width()) * u64::from(image.height()) * 4 > MAX_DECODED_IMAGE_BYTES {
            return Err(VitralError::InvalidArgument(
                "image conversion exceeds decoded memory limit".into(),
            ));
        }
        DynamicImage::ImageRgba8(image.to_rgba8())
            .write_to(&mut bytes, ImageFormat::Png)
            .map_err(image_error)?;
    }
    let bytes = bytes.into_inner();
    if bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err(VitralError::InvalidArgument(
            "normalized clipboard image exceeds 20 MiB".into(),
        ));
    }
    Ok(bytes)
}

pub fn normalize_image_bytes_to_png(raw: &[u8]) -> Result<(Vec<u8>, u32, u32), VitralError> {
    let image = decode(raw)?;
    let (width, height) = image.dimensions();
    let png = if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        raw.to_vec()
    } else {
        encode_png(&image)?
    };
    Ok((png, width, height))
}

fn read_image_file(path: &Path) -> Result<(Vec<u8>, String), VitralError> {
    let metadata = fs::metadata(path).map_err(io_error)?;
    if !metadata.is_file()
        || !is_supported_image_extension(path)
        || metadata.len() > MAX_CLIPBOARD_IMAGE_BYTES as u64
    {
        return Err(VitralError::InvalidArgument(
            "expected a supported image file of at most 20 MiB".into(),
        ));
    }
    let mut file = fs::File::open(path).map_err(io_error)?;
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err(VitralError::InvalidArgument(
            "expected a regular image file".into(),
        ));
    }
    let mut raw = Vec::new();
    (&mut file)
        .take(MAX_CLIPBOARD_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(io_error)?;
    Ok((
        raw,
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    ))
}

pub fn normalize_image_file_to_png(
    path: &Path,
) -> Result<(Vec<u8>, u32, u32, String), VitralError> {
    let (raw, name) = read_image_file(path)?;
    let (png, width, height) = normalize_image_bytes_to_png(&raw)?;
    Ok((png, width, height, name))
}

pub fn normalize_bytes_to_prepared(
    raw: &[u8],
    source_name: Option<String>,
    source_url: Option<String>,
) -> Result<(Vec<u8>, PreparedClipboardImage), VitralError> {
    let image = decode(raw)?;
    let png = if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        raw.to_vec()
    } else {
        encode_png(&image)?
    };
    let prepared = prepare_decoded_png(&png, &image, source_name, source_url)?;
    Ok((png, prepared))
}

pub fn normalize_file_to_prepared(
    path: &Path,
    source_name: Option<String>,
    source_url: Option<String>,
) -> Result<(Vec<u8>, PreparedClipboardImage), VitralError> {
    let (raw, name) = read_image_file(path)?;
    normalize_bytes_to_prepared(&raw, source_name.or(Some(name)), source_url)
}

pub fn encode_thumbnail_png(png_bytes: &[u8]) -> Result<Vec<u8>, VitralError> {
    thumbnail_png(&decode(png_bytes)?)
}

fn thumbnail_png(image: &DynamicImage) -> Result<Vec<u8>, VitralError> {
    if image.width().max(image.height()) > THUMB_MAX_EDGE {
        encode_png(&image.thumbnail(THUMB_MAX_EDGE, THUMB_MAX_EDGE))
    } else {
        encode_png(image)
    }
}

pub struct PreparedClipboardImage {
    pub media: ClipboardMedia,
    pub thumbnail_png: Vec<u8>,
    write_blob: bool,
}

pub(crate) fn prepare_png(
    png_bytes: &[u8],
    source_name: Option<String>,
    source_url: Option<String>,
) -> Result<PreparedClipboardImage, VitralError> {
    if !png_bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(VitralError::InvalidArgument(
            "expected normalized PNG".into(),
        ));
    }
    let image = decode(png_bytes)?;
    prepare_decoded_png(png_bytes, &image, source_name, source_url)
}

fn prepare_decoded_png(
    png_bytes: &[u8],
    image: &DynamicImage,
    source_name: Option<String>,
    source_url: Option<String>,
) -> Result<PreparedClipboardImage, VitralError> {
    let mut media = ClipboardMedia {
        sha256: sha256_hex(png_bytes),
        mime: "image/png".into(),
        width: image.width(),
        height: image.height(),
        byte_len: png_bytes.len() as u64,
        cloud_blob: None,
        source_name,
        source_url,
        ocr_text: None,
    };
    media.sanitize_sources();
    Ok(PreparedClipboardImage {
        media,
        thumbnail_png: thumbnail_png(image)?,
        write_blob: true,
    })
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct ClipboardMediaStats {
    pub blob_count: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ClipboardBlobStore {
    root: PathBuf,
}

impl ClipboardBlobStore {
    pub fn new(local_dir: impl AsRef<Path>) -> Result<Self, VitralError> {
        let root = std::path::absolute(local_dir.as_ref()).map_err(io_error)?;
        let root = if root.exists() {
            root.canonicalize().map_err(io_error)?
        } else {
            root
        };
        Ok(Self { root })
    }

    fn paths(&self, sha: &str) -> Result<(PathBuf, PathBuf), VitralError> {
        if !is_valid_sha256(sha) {
            return Err(VitralError::InvalidArgument("invalid image SHA-256".into()));
        }
        Ok((
            self.root
                .join("clipboard-blobs")
                .join(&sha[..2])
                .join(format!("{sha}.png")),
            self.root
                .join("clipboard-thumbs")
                .join(format!("{sha}.png")),
        ))
    }

    fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), VitralError> {
        fs::create_dir_all(path.parent().expect("blob parent")).map_err(io_error)?;
        let temp = path.with_extension(format!(
            "{}.{}.tmp",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temp).map_err(io_error)?;
            file.write_all(bytes).map_err(io_error)?;
            file.sync_all().map_err(io_error)?;
            fs::rename(&temp, path).map_err(io_error)
        })();
        if result.is_err() && temp.exists() {
            fs::remove_file(&temp).map_err(io_error)?;
        }
        result
    }

    pub fn put_png(
        &self,
        png_bytes: &[u8],
        source_name: Option<String>,
        source_url: Option<String>,
    ) -> Result<ClipboardMedia, VitralError> {
        let prepared = self.prepare_png(png_bytes, source_name, source_url)?;
        self.put_prepared(png_bytes, &prepared)
    }

    pub(crate) fn prepare_png(
        &self,
        png_bytes: &[u8],
        source_name: Option<String>,
        source_url: Option<String>,
    ) -> Result<PreparedClipboardImage, VitralError> {
        let mut prepared = prepare_png(png_bytes, source_name, source_url)?;
        self.prepare_write(&mut prepared)?;
        Ok(prepared)
    }

    pub(crate) fn prepare_write(
        &self,
        prepared: &mut PreparedClipboardImage,
    ) -> Result<(), VitralError> {
        prepared.write_blob = match self.read_blob(&prepared.media.sha256) {
            Ok(Some(_)) => false,
            Ok(None) | Err(VitralError::Integrity(_)) => true,
            Err(error) => return Err(error),
        };
        Ok(())
    }

    pub(crate) fn put_prepared(
        &self,
        png_bytes: &[u8],
        prepared: &PreparedClipboardImage,
    ) -> Result<ClipboardMedia, VitralError> {
        let (blob, thumb) = self.paths(&prepared.media.sha256)?;
        if prepared.write_blob || !blob.is_file() {
            Self::atomic_write(&blob, png_bytes)?;
        }
        if !thumb.is_file() {
            Self::atomic_write(&thumb, &prepared.thumbnail_png)?;
        }
        Ok(prepared.media.clone())
    }

    pub fn blob_path(&self, sha256: &str) -> Option<PathBuf> {
        self.paths(sha256).ok().map(|p| p.0).filter(|p| p.is_file())
    }
    pub fn thumb_path(&self, sha256: &str) -> Option<PathBuf> {
        self.paths(sha256).ok().map(|p| p.1).filter(|p| p.is_file())
    }
    pub fn read_blob(&self, sha256: &str) -> Result<Option<Vec<u8>>, VitralError> {
        let (path, _) = self.paths(sha256)?;
        let mut file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error)),
        };
        let size = file.metadata().map_err(io_error)?.len();
        if size > MAX_CLIPBOARD_IMAGE_BYTES as u64 {
            return Err(VitralError::Integrity(
                "clipboard blob exceeds size limit".into(),
            ));
        }
        let mut bytes = Vec::with_capacity(size as usize);
        (&mut file)
            .take(MAX_CLIPBOARD_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES || sha256_hex(&bytes) != sha256 {
            return Err(VitralError::Integrity(
                "clipboard blob SHA-256 mismatch".into(),
            ));
        }
        Ok(Some(bytes))
    }
    pub fn export_blob(&self, sha256: &str, dest: &Path) -> Result<(), VitralError> {
        let bytes = self
            .read_blob(sha256)?
            .ok_or_else(|| VitralError::NotFound("clipboard image not available locally".into()))?;
        Self::atomic_write(dest, &bytes)
    }

    fn blobs(&self) -> Result<Vec<(String, PathBuf, fs::Metadata)>, VitralError> {
        let root = self.root.join("clipboard-blobs");
        if !root.exists() {
            return Ok(Vec::new());
        }
        let mut blobs = Vec::new();
        for dir in fs::read_dir(root).map_err(io_error)? {
            let dir = dir.map_err(io_error)?;
            if !dir.file_type().map_err(io_error)?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(dir.path()).map_err(io_error)? {
                let entry = entry.map_err(io_error)?;
                let path = entry.path();
                let sha = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                if path.extension().is_some_and(|s| s == "png")
                    && is_valid_sha256(sha)
                    && entry.file_type().map_err(io_error)?.is_file()
                {
                    blobs.push((sha.to_owned(), path, entry.metadata().map_err(io_error)?));
                }
            }
        }
        Ok(blobs)
    }

    pub fn usage_stats(&self) -> ClipboardMediaStats {
        match self.blobs() {
            Ok(blobs) => ClipboardMediaStats {
                blob_count: blobs.len() as u64,
                total_bytes: blobs.iter().map(|b| b.2.len()).sum(),
            },
            Err(error) => {
                eprintln!("Vitral: clipboard media stats: {error}");
                ClipboardMediaStats::default()
            }
        }
    }

    pub fn gc(
        &self,
        referenced: &HashSet<String>,
        protected: &HashSet<String>,
        max_bytes: u64,
        ttl_days: u64,
    ) -> Result<(), VitralError> {
        let mut blobs = self.blobs()?;
        blobs.sort_by_key(|b| b.2.modified().unwrap_or(SystemTime::UNIX_EPOCH));
        let mut total: u64 = blobs.iter().map(|b| b.2.len()).sum();
        let ttl = Duration::from_secs(ttl_days.saturating_mul(86400));
        // Remove all orphans before considering referenced blobs against the quota.
        for orphan_pass in [true, false] {
            for (sha, path, meta) in &blobs {
                if protected.contains(sha) {
                    continue;
                }
                let orphan = !referenced.contains(sha);
                if orphan_pass != orphan {
                    continue;
                }
                let expired = meta
                    .modified()
                    .map_err(io_error)?
                    .elapsed()
                    .unwrap_or_default()
                    > ttl;
                if orphan || expired || total > max_bytes {
                    fs::remove_file(path).map_err(io_error)?;
                    let (_, thumb) = self.paths(sha)?;
                    match fs::remove_file(thumb) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(io_error(e)),
                    }
                    total = total.saturating_sub(meta.len());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn png(width: u32, height: u32, color: u8) -> Vec<u8> {
        encode_png(&DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            width,
            height,
            image::Rgba([color, 42, 17, 80]),
        )))
        .unwrap()
    }
    fn dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "vitral-clip-media-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }
    #[test]
    fn normalization_thumbnail_and_validation() {
        let raw = png(600, 300, 20);
        assert_eq!(
            normalize_image_bytes_to_png(&raw).unwrap(),
            (raw.clone(), 600, 300)
        );
        let thumb = decode(&encode_thumbnail_png(&raw).unwrap()).unwrap();
        assert_eq!(thumb.dimensions(), (256, 128));
        assert!(thumb.color().has_alpha());
        for format in [ImageFormat::Jpeg, ImageFormat::Bmp] {
            let mut encoded = Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                31,
                17,
                image::Rgb([42, 17, 80]),
            ))
            .write_to(&mut encoded, format)
            .unwrap();
            let (normalized, w, h) = normalize_image_bytes_to_png(encoded.get_ref()).unwrap();
            assert!(normalized.starts_with(b"\x89PNG"));
            assert_eq!((w, h), (31, 17));
            if format == ImageFormat::Bmp {
                assert_eq!(
                    decode(&normalized).unwrap().to_rgb8().get_pixel(0, 0).0,
                    [42, 17, 80]
                );
            }
        }
        assert!(normalize_image_bytes_to_png(b"bad").is_err());
        assert!(normalize_image_bytes_to_png(&vec![0; MAX_CLIPBOARD_IMAGE_BYTES + 1]).is_err());
        assert!(!is_valid_sha256("../bad"));
        assert!(!is_valid_sha256(&"A".repeat(64)));
        let path = dir();
        fs::write(path.join("IMAGE.PNG"), &raw).unwrap();
        assert_eq!(
            normalize_image_file_to_png(&path.join("IMAGE.PNG"))
                .unwrap()
                .0,
            raw
        );
        fs::write(path.join("bad.txt"), b"bad").unwrap();
        assert!(normalize_image_file_to_png(&path.join("bad.txt")).is_err());
        assert!(normalize_image_file_to_png(&path).is_err());
        let file = fs::File::create(path.join("large.png")).unwrap();
        file.set_len(MAX_CLIPBOARD_IMAGE_BYTES as u64 + 1).unwrap();
        assert!(normalize_image_file_to_png(&path.join("large.png")).is_err());
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn cas_dedup_quota_and_ttl_protect_pins() {
        let path = dir();
        let store = ClipboardBlobStore::new(&path).unwrap();
        let a = store.put_png(&png(32, 32, 1), None, None).unwrap();
        assert_eq!(store.put_png(&png(32, 32, 1), None, None).unwrap(), a);
        let b = store.put_png(&png(32, 32, 2), None, None).unwrap();
        let orphan = store.put_png(&png(32, 32, 3), None, None).unwrap();
        assert_eq!(store.usage_stats().blob_count, 3);
        fs::remove_file(store.thumb_path(&a.sha256).unwrap()).unwrap();
        store.put_png(&png(32, 32, 1), None, None).unwrap();
        assert!(store.thumb_path(&a.sha256).is_some());
        let refs = HashSet::from([a.sha256.clone(), b.sha256.clone()]);
        let pins = HashSet::from([a.sha256.clone()]);
        store.gc(&refs, &pins, u64::MAX, 14).unwrap();
        assert!(store.blob_path(&orphan.sha256).is_none());
        fs::File::open(store.blob_path(&b.sha256).unwrap())
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        store.gc(&refs, &pins, u64::MAX, 14).unwrap();
        assert!(store.blob_path(&b.sha256).is_none());
        store.put_png(&png(32, 32, 2), None, None).unwrap();
        store.gc(&refs, &pins, 0, 14).unwrap();
        assert!(store.blob_path(&a.sha256).is_some());
        assert_eq!(store.usage_stats().blob_count, 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(store.blob_path(&a.sha256).unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn clipboard_cloud_names_and_single_decode_preparation() {
        let sha = "a".repeat(64);
        for name in [
            sha.clone(),
            format!("{sha}_{}", "b".repeat(16)),
            format!("{sha}_{}", "c".repeat(32)),
        ] {
            assert!(is_valid_cloud_blob(&name));
        }
        for name in [
            format!("{sha}_{}", "b".repeat(15)),
            format!("{sha}_{}", "b".repeat(33)),
            format!("{sha}_{}", "B".repeat(16)),
            format!("{sha}_../bad"),
            format!("{sha}/{}", "c".repeat(32)),
        ] {
            assert!(!is_valid_cloud_blob(&name));
            let mut media = prepare_png(&png(1, 1, 1), None, None).unwrap().media;
            let mut json = serde_json::to_value(&media).unwrap();
            json["cloud_blob"] = serde_json::json!(name);
            assert!(serde_json::from_value::<ClipboardMedia>(json).is_err());
            media.cloud_blob = Some(name);
            assert!(media.cloud_object_name().is_err());
        }
        let path = dir();
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Bmp] {
            let image = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                512,
                128,
                image::Rgb([21, 42, 84]),
            ));
            let mut bytes = Cursor::new(Vec::new());
            image.write_to(&mut bytes, format).unwrap();
            let count = decode_calls();
            let (normalized, prepared) =
                normalize_bytes_to_prepared(bytes.get_ref(), Some("/private/photo".into()), None)
                    .unwrap();
            assert_eq!(decode_calls() - count, 1);
            assert_eq!((prepared.media.width, prepared.media.height), (512, 128));
            assert_eq!(prepared.media.sha256, sha256_hex(&normalized));
            assert_eq!(
                decode(&prepared.thumbnail_png).unwrap().dimensions(),
                (256, 64)
            );
            assert_eq!(prepared.media.source_name.as_deref(), Some("photo"));
            if format == ImageFormat::Png {
                assert_eq!(normalized, *bytes.get_ref());
            }
            let file = path.join("photo.PNG");
            fs::write(&file, bytes.get_ref()).unwrap();
            let count = decode_calls();
            let (from_file, prepared) = normalize_file_to_prepared(&file, None, None).unwrap();
            assert_eq!(decode_calls() - count, 1);
            assert!(from_file.starts_with(b"\x89PNG"));
            assert_eq!(prepared.media.source_name.as_deref(), Some("photo.PNG"));
        }
        let store = ClipboardBlobStore::new(path.join(".")).unwrap();
        assert_eq!(store.root, path.canonicalize().unwrap());
        let media = store.put_png(&png(2, 2, 1), None, None).unwrap();
        assert_eq!(
            store.blob_path(&media.sha256),
            Some(
                store
                    .root
                    .join("clipboard-blobs")
                    .join(&media.sha256[..2])
                    .join(format!("{}.png", media.sha256))
            )
        );
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn clipboard_decode_limits_and_portable_sources() {
        let grayscale = DynamicImage::ImageLuma8(image::GrayImage::new(8192, 8192));
        assert!(encode_png(&grayscale)
            .unwrap_err()
            .to_string()
            .contains("memory limit"));
        for (width, height) in [(16385u32, 1u32), (8192, 8192)] {
            let mut raw = png(1, 1, 1);
            raw[16..20].copy_from_slice(&width.to_be_bytes());
            raw[20..24].copy_from_slice(&height.to_be_bytes());
            let mut crc = !0u32;
            for byte in &raw[12..29] {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = (crc >> 1) ^ if crc & 1 != 0 { 0xedb88320 } else { 0 };
                }
            }
            raw[29..33].copy_from_slice(&(!crc).to_be_bytes());
            let error = normalize_image_bytes_to_png(&raw).unwrap_err();
            assert!(
                error.to_string().to_ascii_lowercase().contains("limit"),
                "{error}"
            );
        }
        let prepared = prepare_png(
            &png(1, 1, 1),
            Some("C:\\Users\\private\\image.png".into()),
            Some("FILE:///home/private/image.png".into()),
        )
        .unwrap();
        assert_eq!(prepared.media.source_name.as_deref(), Some("image.png"));
        assert!(prepared.media.source_url.is_none());
        for url in ["C:/private/image.png", "C:\\private\\image.png"] {
            assert!(prepare_png(&png(1, 1, 1), None, Some(url.into()))
                .unwrap()
                .media
                .source_url
                .is_none());
        }

        let prepared = prepare_png(
            &png(1, 1, 1),
            Some("/home/private/image.png".into()),
            Some("https://example.com/image.png".into()),
        )
        .unwrap();
        assert_eq!(prepared.media.source_name.as_deref(), Some("image.png"));
        assert!(prepared.media.source_url.is_some());
    }
}
