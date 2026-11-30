//! The small pictures of the explorer: images and the first page of PDF files, at most 256 pixels on their longer
//! side, made once and kept in `state_dir/thumbs` (named by a hash of the share, the path, the date and the size of the
//! file: a changed file gets a new picture, and one person's names never point to another's pictures).
//!
//! Images are read here, in Rust: a JPEG is decoded already reduced (to 1/2, 1/4 or 1/8 of its size, which costs a
//! fraction of a full decoding: what makes it bearable on an ARMv5); its EXIF orientation is applied. PNG, GIF, WebP
//! and BMP are decoded whole, within limits of size and memory. PDF files go through `pdftoppm` (Debian package
//! `poppler-utils`, optional), run as `nobody` with limits, the file given on its standard input. Office documents
//! show the picture of their first page they hold (LibreOffice always saves one; Word, Excel and PowerPoint only
//! when asked to): read out of the document, which is a ZIP file, with nothing to install.

use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use blake2::{Blake2b512, Digest};

/// The longer side of a picture, in pixels.
pub const SIZE: u32 = 256;
/// Images wider or higher than this are not decoded whole (a JPEG is always decoded reduced).
const MAX_SIDE: u32 = 10_000;
/// Memory one decoding may take.
const MAX_ALLOC: u64 = 192 * 1024 * 1024;
/// Files above this size get no picture (except JPEG, read reduced, and PDF, of which one page is drawn).
const MAX_FILE: u64 = 64 * 1024 * 1024;
/// Pictures not shown for this many days are removed.
pub const KEEP_DAYS: i64 = 30;

/// What a file is, for its picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Jpeg,
    Other(image::ImageFormat),
    Pdf,
    /// A document of LibreOffice or of Microsoft Office, with the picture it may hold.
    Office,
}

/// The kind of picture a name can have, from its extension.
#[must_use]
pub fn kind_of(name: &str) -> Option<Kind> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" => Kind::Jpeg,
        "png" => Kind::Other(image::ImageFormat::Png),
        "gif" => Kind::Other(image::ImageFormat::Gif),
        "webp" => Kind::Other(image::ImageFormat::WebP),
        "bmp" => Kind::Other(image::ImageFormat::Bmp),
        "pdf" => Kind::Pdf,
        "odt" | "ods" | "odp" | "odg" | "ott" | "ots" | "otp" | "otg" | "docx" | "docm"
        | "dotx" | "xlsx" | "xlsm" | "xltx" | "pptx" | "pptm" | "potx" | "ppsx" => Kind::Office,
        _ => return None,
    })
}

/// A made picture: its bytes and their type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

/// The name of the picture of a file in the cache (without directory).
#[must_use]
pub fn key(share: &str, path: &str, modified: i64, size: u64) -> String {
    let mut h = Blake2b512::new();
    // the parts are separated by a byte no name holds
    for part in [share.as_bytes(), path.as_bytes()] {
        h.update(part);
        h.update([0]);
    }
    h.update(modified.to_le_bytes());
    h.update(size.to_le_bytes());
    h.update(SIZE.to_le_bytes());
    h.finalize()[..20]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The cache of pictures.
pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    #[must_use]
    pub fn new(state_dir: &Path) -> Self {
        Self {
            dir: state_dir.join("thumbs"),
        }
    }

    /// The picture kept under `key`, if any (`Some(None)`: the file was tried and gives none).
    #[must_use]
    pub fn get(&self, key: &str) -> Option<Option<Picture>> {
        for (ext, mime) in [("jpg", "image/jpeg"), ("png", "image/png")] {
            let p = self.dir.join(format!("{key}.{ext}"));
            if let Ok(bytes) = std::fs::read(&p) {
                touch(&p);
                return Some(Some(Picture { bytes, mime }));
            }
        }
        let failed = self.dir.join(format!("{key}.none"));
        if failed.exists() {
            touch(&failed);
            return Some(None);
        }
        None
    }

    /// Keeps a picture (or the fact that there is none) under `key`. Failures are ignored: the picture is made again.
    pub fn put(&self, key: &str, picture: Option<&Picture>) {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir);
        let ext = match picture {
            Some(p) if p.mime == "image/png" => "png",
            Some(_) => "jpg",
            None => "none",
        };
        let target = self.dir.join(format!("{key}.{ext}"));
        let temp = self.dir.join(format!(".{key}.{ext}.part"));
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temp)
            .and_then(|mut f| f.write_all(picture.map_or(&[][..], |p| &p.bytes)));
        if written.is_ok() {
            let _ = std::fs::rename(&temp, &target);
        } else {
            let _ = std::fs::remove_file(&temp);
        }
    }

    /// Removes the pictures not shown for `KEEP_DAYS` days. Returns how many.
    pub fn sweep(&self, now: i64) -> usize {
        let Ok(list) = std::fs::read_dir(&self.dir) else {
            return 0;
        };
        let mut removed = 0;
        for entry in list.flatten() {
            let p = entry.path();
            let old = rustix::fs::stat(&p).is_ok_and(|s| now - s.st_mtime > KEEP_DAYS * 86_400);
            if old && std::fs::remove_file(&p).is_ok() {
                removed += 1;
            }
        }
        removed
    }
}

/// Marks a picture as just used (its date is the one of its last use; the sweep looks at it).
fn touch(p: &Path) {
    let now = rustix::fs::Timespec {
        tv_sec: feroxd_core::time::now(),
        tv_nsec: 0,
    };
    let _ = rustix::fs::utimensat(
        rustix::fs::CWD,
        p,
        &rustix::fs::Timestamps {
            last_access: now,
            last_modification: now,
        },
        rustix::fs::AtFlags::empty(),
    );
}

/// Makes the picture of a file of `kind` and `size` bytes read from `file`.
///
/// # Errors
/// The file is too big, damaged, of a kind not read, or the PDF tool is missing or fails.
pub fn make(kind: Kind, file: std::fs::File, size: u64) -> Result<Picture, String> {
    match kind {
        Kind::Jpeg => jpeg(file),
        Kind::Other(format) => {
            if size > MAX_FILE {
                return Err("too big".into());
            }
            other(file, format)
        }
        Kind::Pdf => pdf(file),
        Kind::Office => office(file),
    }
}

/// Where the picture of the first page is in a document: LibreOffice, then Microsoft Office.
const OFFICE_PICTURES: [&str; 4] = [
    "Thumbnails/thumbnail.png",
    "docProps/thumbnail.jpeg",
    "docProps/thumbnail.jpg",
    "docProps/thumbnail.png",
];
/// The largest picture read out of a document.
const MAX_HELD: usize = 8 * 1024 * 1024;

fn office(mut file: std::fs::File) -> Result<Picture, String> {
    let held =
        zip_member(&mut file, &OFFICE_PICTURES, MAX_HELD).ok_or("no picture in the document")?;
    if held.starts_with(b"\x89PNG") {
        other(std::io::Cursor::new(held), image::ImageFormat::Png)
    } else if held.starts_with(&[0xff, 0xd8]) {
        jpeg(std::io::Cursor::new(held))
    } else {
        Err("the picture of the document is of a kind not read here".into())
    }
}

/// The first of `wanted` that a ZIP file holds, whole, when it is stored or deflated, not locked, and at most `limit`
/// bytes. Only the directory at the end of the file and that one member are read.
fn zip_member<R: Read + Seek>(file: &mut R, wanted: &[&str], limit: usize) -> Option<Vec<u8>> {
    let u16_at =
        |b: &[u8], at: usize| Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?));
    let u32_at =
        |b: &[u8], at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
    let len = file.seek(SeekFrom::End(0)).ok()?;
    // the end record: 22 bytes, after a comment of at most 65 535
    let tail_len = len.min(22 + 65_535);
    file.seek(SeekFrom::Start(len - tail_len)).ok()?;
    let mut tail = vec![0; usize::try_from(tail_len).ok()?];
    file.read_exact(&mut tail).ok()?;
    let end = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| tail[i..].starts_with(&[0x50, 0x4b, 0x05, 0x06]))?;
    let dir_size = u32_at(&tail, end + 12)?;
    let dir_at = u32_at(&tail, end + 16)?;
    if dir_size > 16 * 1024 * 1024 || u64::from(dir_at) + u64::from(dir_size) > len {
        return None;
    }
    file.seek(SeekFrom::Start(u64::from(dir_at))).ok()?;
    let mut dir = vec![0; dir_size as usize];
    file.read_exact(&mut dir).ok()?;
    // (name, flags, method, packed size, size, where its header is)
    let mut members = Vec::new();
    let mut at = 0;
    while dir.get(at..at + 4) == Some(&[0x50, 0x4b, 0x01, 0x02]) {
        let name_len = usize::from(u16_at(&dir, at + 28)?);
        let next = at
            + 46
            + name_len
            + usize::from(u16_at(&dir, at + 30)?)
            + usize::from(u16_at(&dir, at + 32)?);
        let name = dir.get(at + 46..at + 46 + name_len)?;
        members.push((
            name.to_vec(),
            u16_at(&dir, at + 8)?,
            u16_at(&dir, at + 10)?,
            u32_at(&dir, at + 20)?,
            u32_at(&dir, at + 24)?,
            u32_at(&dir, at + 42)?,
        ));
        at = next;
    }
    let (_, flags, method, packed, size, header) = wanted
        .iter()
        .find_map(|w| members.iter().find(|m| m.0 == w.as_bytes()))?;
    // locked, or too big (and the 0xFFFFFFFF of ZIP64)
    if flags & 1 != 0 || *packed as usize > limit || *size as usize > limit {
        return None;
    }
    let mut local = [0u8; 30];
    file.seek(SeekFrom::Start(u64::from(*header))).ok()?;
    file.read_exact(&mut local).ok()?;
    if !local.starts_with(&[0x50, 0x4b, 0x03, 0x04]) {
        return None;
    }
    let skip = i64::from(u16_at(&local, 26)?) + i64::from(u16_at(&local, 28)?);
    file.seek(SeekFrom::Current(skip)).ok()?;
    let mut data = vec![0; *packed as usize];
    file.read_exact(&mut data).ok()?;
    match method {
        0 => Some(data),
        8 => miniz_oxide::inflate::decompress_to_vec_with_limit(&data, limit).ok(),
        _ => None,
    }
}

fn jpeg<R: Read>(file: R) -> Result<Picture, String> {
    let mut d = jpeg_decoder::Decoder::new(BufReader::new(file));
    d.set_max_decoding_buffer_size(MAX_ALLOC as usize);
    d.read_info().map_err(|e| e.to_string())?;
    // decoded at the smallest scale that is still at least SIZE wide or high
    let (w, h) = d
        .scale(SIZE as u16, SIZE as u16)
        .map_err(|e| e.to_string())?;
    let pixels = d.decode().map_err(|e| e.to_string())?;
    let info = d.info().ok_or("no picture in the file")?;
    let orientation = d.exif_data().map_or(1, orientation);
    let (w, h) = (u32::from(w), u32::from(h));
    let rgb: image::RgbImage = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => image::RgbImage::from_raw(w, h, pixels),
        jpeg_decoder::PixelFormat::L8 => image::GrayImage::from_raw(w, h, pixels)
            .map(|g| image::DynamicImage::ImageLuma8(g).to_rgb8()),
        jpeg_decoder::PixelFormat::L16 => {
            let grey: Vec<u8> = pixels.chunks_exact(2).map(|c| c[0]).collect();
            image::GrayImage::from_raw(w, h, grey)
                .map(|g| image::DynamicImage::ImageLuma8(g).to_rgb8())
        }
        jpeg_decoder::PixelFormat::CMYK32 => {
            let rgb: Vec<u8> = pixels
                .chunks_exact(4)
                .flat_map(|c| {
                    let k = u16::from(c[3]);
                    [c[0], c[1], c[2]].map(|v| (u16::from(v) * k / 255) as u8)
                })
                .collect();
            image::RgbImage::from_raw(w, h, rgb)
        }
    }
    .ok_or("the picture does not have the size it says")?;
    let small = image::DynamicImage::ImageRgba8(fit(&image::DynamicImage::ImageRgb8(rgb)));
    encode(oriented(small, orientation))
}

fn other<R: Read + Seek>(file: R, format: image::ImageFormat) -> Result<Picture, String> {
    let mut reader = image::ImageReader::with_format(BufReader::new(file), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    reader.limits(limits);
    let img = reader.decode().map_err(|e| e.to_string())?;
    encode(image::DynamicImage::ImageRgba8(fit(&img)))
}

/// The image made at most SIZE pixels on its longer side (never larger than it was).
fn fit(img: &image::DynamicImage) -> image::RgbaImage {
    let (w, h) = (img.width(), img.height());
    let ratio = f64::from(SIZE) / f64::from(w.max(h));
    if ratio >= 1.0 {
        return img.to_rgba8();
    }
    let nw = ((f64::from(w) * ratio).round() as u32).max(1);
    let nh = ((f64::from(h) * ratio).round() as u32).max(1);
    image::imageops::thumbnail(img, nw, nh)
}

/// A picture with transparency as PNG (the explorer shows through it), any other as JPEG.
fn encode(img: image::DynamicImage) -> Result<Picture, String> {
    let rgba = img.to_rgba8();
    if rgba.pixels().any(|p| p[3] < 255) {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(rgba)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        return Ok(Picture {
            bytes: out,
            mime: "image/png",
        });
    }
    let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, 80)
        .encode(
            rgb.as_raw(),
            rgb.width() as u16,
            rgb.height() as u16,
            jpeg_encoder::ColorType::Rgb,
        )
        .map_err(|e| e.to_string())?;
    Ok(Picture {
        bytes: out,
        mime: "image/jpeg",
    })
}

/// The orientation an EXIF block gives (tag 0x0112 of its first directory), 1 (as stored) when there is none.
#[must_use]
pub fn orientation(exif: &[u8]) -> u8 {
    let little = match exif.get(..4) {
        Some(b"II*\0") => true,
        Some(b"MM\0*") => false,
        _ => return 1,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b = exif.get(at..at + 2)?;
        Some(if little {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let b = exif.get(at..at + 4)?;
        Some(if little {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        })
    };
    let found = || -> Option<u8> {
        let ifd = u32_at(4)? as usize;
        let count = usize::from(u16_at(ifd)?);
        for i in 0..count.min(256) {
            let at = ifd + 2 + i * 12;
            if u16_at(at)? == 0x0112 {
                let v = u16_at(at + 8)?;
                return u8::try_from(v).ok().filter(|v| (1..=8).contains(v));
            }
        }
        None
    };
    found().unwrap_or(1)
}

/// The image turned as its EXIF orientation says it must be seen.
fn oriented(img: image::DynamicImage, orientation: u8) -> image::DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// Whether pictures of this kind can be made on this machine now (PDF files need `pdftoppm`). A kind that cannot is
/// not remembered as "no picture": it gets its pictures once the tool is installed.
#[must_use]
pub fn can_make(kind: Kind) -> bool {
    kind != Kind::Pdf || on_path("pdftoppm")
}

/// Whether a program is in one of the folders of the PATH.
fn on_path(program: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
    std::env::split_paths(&path).any(|dir| dir.join(program).is_file())
}

/// The first page of a PDF file, drawn by `pdftoppm` as `nobody`, with at most 20 seconds of processor time and
/// 512 MiB of memory, the file read from its standard input (the tool opens nothing by itself).
fn pdf(mut file: std::fs::File) -> Result<Picture, String> {
    let mut child = Command::new("prlimit")
        .args(["--cpu=20", "--as=536870912", "--"])
        .args([
            "setpriv",
            "--reuid=nobody",
            "--regid=nogroup",
            "--clear-groups",
            "--",
        ])
        .args([
            "pdftoppm",
            "-f",
            "1",
            "-l",
            "1",
            "-singlefile",
            "-jpeg",
            "-jpegopt",
            "quality=80",
        ])
        .args(["-scale-to", &SIZE.to_string(), "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("pdftoppm: {e}"))?;
    let mut input = child.stdin.take().ok_or("no input")?;
    let feeder = std::thread::spawn(move || {
        // a tool that stops reading early (it read enough) is not an error
        let _ = std::io::copy(&mut file, &mut input);
    });
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .ok_or("no output")?
        .take(8 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let status = child.wait().map_err(|e| e.to_string())?;
    let _ = feeder.join();
    if !status.success() || !bytes.starts_with(&[0xff, 0xd8]) {
        return Err("pdftoppm could not draw the page".into());
    }
    Ok(Picture {
        bytes,
        mime: "image/jpeg",
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_comes_from_the_extension() {
        assert_eq!(kind_of("a.JPG"), Some(Kind::Jpeg));
        assert_eq!(kind_of("a.pdf"), Some(Kind::Pdf));
        assert_eq!(kind_of("a.png"), Some(Kind::Other(image::ImageFormat::Png)));
        assert_eq!(kind_of("a.txt"), None);
        assert_eq!(kind_of("Budget.ODS"), Some(Kind::Office));
        assert_eq!(kind_of("lettre.docx"), Some(Kind::Office));
        assert_eq!(kind_of("png"), None);
    }

    #[test]
    fn the_key_changes_with_the_file_and_the_person_cannot_choose_it() {
        let k = key("Docs", "a.jpg", 10, 5);
        assert_eq!(k.len(), 40);
        assert_ne!(k, key("Docs", "a.jpg", 11, 5));
        assert_ne!(k, key("Docs", "a.jpg", 10, 6));
        assert_ne!(key("ab", "c", 0, 0), key("a", "bc", 0, 0));
        assert!(k.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn the_orientation_is_read_from_both_byte_orders() {
        let mut le = b"II*\0\x08\0\0\0".to_vec();
        le.extend_from_slice(&[1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0]);
        assert_eq!(orientation(&le), 6);
        let mut be = b"MM\0*\0\0\0\x08".to_vec();
        be.extend_from_slice(&[0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 8, 0, 0]);
        assert_eq!(orientation(&be), 8);
        assert_eq!(orientation(b"junk"), 1);
        assert_eq!(orientation(&le[..12]), 1, "cut short");
    }

    fn sample(w: u32, h: u32, alpha: bool) -> image::DynamicImage {
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([
                (x % 256) as u8,
                (y % 256) as u8,
                90,
                if alpha && x < 4 { 0 } else { 255 },
            ])
        });
        image::DynamicImage::ImageRgba8(img)
    }

    fn file_with(bytes: &[u8]) -> (tempfile::TempDir, std::fs::File) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, bytes).unwrap();
        let f = std::fs::File::open(&p).unwrap();
        (dir, f)
    }

    #[test]
    fn a_jpeg_is_read_reduced_and_comes_out_small() {
        let img = sample(1200, 900, false).to_rgb8();
        let mut bytes = Vec::new();
        jpeg_encoder::Encoder::new(&mut bytes, 90)
            .encode(img.as_raw(), 1200, 900, jpeg_encoder::ColorType::Rgb)
            .unwrap();
        let (_d, f) = file_with(&bytes);
        let p = make(Kind::Jpeg, f, bytes.len() as u64).unwrap();
        assert_eq!(p.mime, "image/jpeg");
        let mut d = jpeg_decoder::Decoder::new(&p.bytes[..]);
        d.read_info().unwrap();
        let info = d.info().unwrap();
        assert_eq!((info.width, info.height), (256, 192));
    }

    #[test]
    fn a_png_with_transparency_stays_png_and_a_small_one_keeps_its_size() {
        let mut bytes = Vec::new();
        sample(100, 50, true)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let (_d, f) = file_with(&bytes);
        let p = make(Kind::Other(image::ImageFormat::Png), f, bytes.len() as u64).unwrap();
        assert_eq!(p.mime, "image/png");
        let back = image::load_from_memory_with_format(&p.bytes, image::ImageFormat::Png).unwrap();
        assert_eq!((back.width(), back.height()), (100, 50));
    }

    #[test]
    fn a_damaged_file_gives_an_error_and_the_cache_remembers_it() {
        let (_d, f) = file_with(b"not a png");
        assert!(make(Kind::Other(image::ImageFormat::Png), f, 9).is_err());
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(dir.path());
        assert_eq!(cache.get("k"), None);
        cache.put("k", None);
        assert_eq!(cache.get("k"), Some(None));
        let pic = Picture {
            bytes: vec![1, 2],
            mime: "image/jpeg",
        };
        cache.put("j", Some(&pic));
        assert_eq!(cache.get("j"), Some(Some(pic)));
        assert_eq!(cache.sweep(feroxd_core::time::now()), 0, "just used");
        assert_eq!(
            cache.sweep(feroxd_core::time::now() + (KEEP_DAYS + 1) * 86_400),
            2
        );
    }

    /// A ZIP file holding `members` (name, bytes), deflated or stored, as LibreOffice or Word write them.
    fn zip_of(members: &[(&str, &[u8])], deflate: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut dir = Vec::new();
        for (name, data) in members {
            let packed = if deflate {
                miniz_oxide::deflate::compress_to_vec(data, 6)
            } else {
                data.to_vec()
            };
            let method: u16 = if deflate { 8 } else { 0 };
            let at = out.len() as u32;
            let head = |sig: &[u8], central: bool| {
                let mut h = sig.to_vec();
                if central {
                    h.extend(20u16.to_le_bytes());
                }
                h.extend(20u16.to_le_bytes());
                h.extend(0u16.to_le_bytes());
                h.extend(method.to_le_bytes());
                h.extend([0; 8]); // time, date, crc (not checked here)
                h.extend((packed.len() as u32).to_le_bytes());
                h.extend((data.len() as u32).to_le_bytes());
                h.extend((name.len() as u16).to_le_bytes());
                h.extend(0u16.to_le_bytes());
                if central {
                    h.extend([0; 6]); // comment, disk, inner attributes
                    h.extend(0u32.to_le_bytes());
                    h.extend(at.to_le_bytes());
                }
                h.extend(name.as_bytes());
                h
            };
            out.extend(head(&[0x50, 0x4b, 0x03, 0x04], false));
            out.extend(&packed);
            dir.extend(head(&[0x50, 0x4b, 0x01, 0x02], true));
        }
        let dir_at = out.len() as u32;
        out.extend(&dir);
        out.extend([0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
        out.extend((members.len() as u16).to_le_bytes());
        out.extend((members.len() as u16).to_le_bytes());
        out.extend((dir.len() as u32).to_le_bytes());
        out.extend(dir_at.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    #[test]
    fn an_office_document_shows_the_picture_it_holds() {
        let mut png = Vec::new();
        sample(400, 300, false)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        for deflate in [false, true] {
            let odt = zip_of(
                &[
                    ("mimetype", b"application/vnd.oasis.opendocument.text"),
                    ("content.xml", b"<office:document-content/>"),
                    ("Thumbnails/thumbnail.png", &png),
                ],
                deflate,
            );
            let (_d, f) = file_with(&odt);
            let p = make(Kind::Office, f, odt.len() as u64).unwrap();
            assert_eq!(p.mime, "image/jpeg");
            let mut d = jpeg_decoder::Decoder::new(&p.bytes[..]);
            d.read_info().unwrap();
            let info = d.info().unwrap();
            assert_eq!((info.width, info.height), (256, 192), "deflated: {deflate}");
        }
        // a Word document saved without its picture: none
        let docx = zip_of(&[("word/document.xml", b"<w:document/>")], true);
        let (_d, f) = file_with(&docx);
        assert!(make(Kind::Office, f, docx.len() as u64).is_err());
        let (_d, f) = file_with(b"not a zip at all");
        assert!(make(Kind::Office, f, 16).is_err());
        // too big to be read out
        let big = zip_of(&[("docProps/thumbnail.jpeg", &[0xff; 64])], false);
        assert_eq!(
            zip_member(&mut std::io::Cursor::new(&big), &OFFICE_PICTURES, 32),
            None
        );
        assert!(zip_member(&mut std::io::Cursor::new(&big), &OFFICE_PICTURES, 64).is_some());
    }
}
