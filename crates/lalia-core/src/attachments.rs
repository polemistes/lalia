// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Attachments: their content, saving them, and thumbnails.
//!
//! Attachments are indexed when a message is added (name, type, size and
//! the SHA-256 of the decoded content, so the same file sent in many mails
//! is recognized). Their content is decoded from the stored message when
//! asked for, and checked against that hash.
//!
//! Files are saved under the name they were sent with, changed only where
//! the system cannot have it. A file that exists is replaced only when the
//! caller says so, and then in one step.
//!
//! Thumbnails are made for images (PNG, JPEG, GIF, WebP, BMP), at most
//! [`THUMB_SIZE`] pixels on the longer side, and kept in `thumbnails/` in
//! the data directory, one file per distinct content. An attachment whose
//! image cannot be read is marked so that it is not tried again.

use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::mail::parse::part_data;
use crate::store::hash_bytes;
use crate::{Core, Error, ErrorKind, Result};

/// Longest side of a thumbnail, in pixels.
pub const THUMB_SIZE: u32 = 256;

/// Image types thumbnails are made for.
const THUMB_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/jpg",
    "image/gif",
    "image/webp",
    "image/bmp",
    "image/tiff",
];

/// The decoded content of an attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentContent {
    pub filename: String,
    pub mime_type: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SavedAttachment {
    /// Where the file was written.
    pub path: String,
    pub size: u64,
}

/// An attachment that could not be saved with the others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UnsavedAttachment {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub id: i64,
    pub error: String,
}

/// What came of saving several attachments into one folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SavedAttachments {
    pub folder: String,
    pub saved: Vec<SavedAttachment>,
    pub failed: Vec<UnsavedAttachment>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ThumbnailReport {
    /// Thumbnails made from image data.
    pub made: u64,
    /// Attachments that got the thumbnail of an identical file.
    pub reused: u64,
    /// Images that could not be read (marked, not tried again).
    pub failed: u64,
    /// Images still without a thumbnail after this run.
    pub remaining: u64,
}

/// Characters a file name cannot have here, or that would make it look like
/// something else: path separators (of any system, since the name comes
/// from the sender's), control characters, and the marks that turn the
/// direction of text ("gpj.exe" shown as "exe.jpg").
fn unfit_for_a_name(c: char) -> bool {
    matches!(c, '/' | '\\')
        || c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        || (cfg!(any(windows, target_os = "macos", target_os = "android")) && c == ':')
        || (cfg!(any(windows, target_os = "android"))
            && matches!(c, '*' | '?' | '"' | '<' | '>' | '|'))
}

/// A file name that can be created in a directory: the given one where that
/// is possible, with no path in it, not empty, not a dot name, not too long.
pub fn safe_file_name(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if unfit_for_a_name(c) { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    let mut out = if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    };
    // Keep it under common file system limits (255 bytes), keeping the
    // extension.
    if out.len() > 200 {
        let ext = Path::new(&out)
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .filter(|e| e.len() <= 16);
        let mut cut = 180;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        if let Some(e) = ext {
            out.push('.');
            out.push_str(&e);
        }
    }
    out
}

/// `dir/name`, or `dir/name (2).ext` and so on if that exists.
fn free_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(name);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (2..)
        .map(|i| dir.join(format!("{stem} ({i}){ext}")))
        .find(|c| !c.exists())
        .expect("some name is free")
}

/// Write `data` to `path` without ever replacing an existing file.
fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| Error::io("create the file", e))?;
    f.write_all(data)
        .map_err(|e| Error::io("write the file", e))?;
    f.sync_all().map_err(|e| Error::io("write the file", e))?;
    Ok(())
}

/// Write `data` to `path`, in the place of the file that may be there. The
/// old file stays whole until the new one is complete.
fn write_over(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".lalia-{}.part", uuid::Uuid::new_v4().simple()));
    let done = write_new(&tmp, data)
        .and_then(|()| fs::rename(&tmp, path).map_err(|e| Error::io("replace the file", e)));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

/// What to call an attachment that was sent without a name.
fn nameless(id: i64, mime_type: &str) -> String {
    let ext = match mime_type {
        "message/rfc822" => return format!("message-{id}.eml"),
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/tiff" => "tiff",
        "image/heic" => "heic",
        "text/plain" => "txt",
        "text/html" => "html",
        "text/csv" => "csv",
        "text/calendar" => "ics",
        "text/vcard" | "text/x-vcard" => "vcf",
        _ => return format!("attachment-{id}"),
    };
    format!("attachment-{id}.{ext}")
}

/// Make a thumbnail: JPEG for opaque images, PNG for ones with
/// transparency. Returns the bytes and the file extension.
pub fn make_thumbnail(data: &[u8]) -> Result<(Vec<u8>, &'static str)> {
    // Image decoders see whatever a sender attached; a panic in one is an
    // unreadable picture, not a failed import.
    std::panic::catch_unwind(|| make_thumbnail_unguarded(data)).unwrap_or_else(|_| {
        Err(Error::new(
            ErrorKind::Parse,
            "unreadable image: the decoder failed",
        ))
    })
}

fn make_thumbnail_unguarded(data: &[u8]) -> Result<(Vec<u8>, &'static str)> {
    let bad = |e: image::ImageError| Error::new(ErrorKind::Parse, format!("unreadable image: {e}"));
    let mut reader = image::ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| Error::io("read image", e))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(512 << 20);
    reader.limits(limits);
    let img = reader.decode().map_err(bad)?;
    let thumb = img.thumbnail(THUMB_SIZE, THUMB_SIZE);
    let mut out = Vec::new();
    if thumb.color().has_alpha() {
        thumb
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .map_err(bad)?;
        Ok((out, "png"))
    } else {
        let rgb = thumb.to_rgb8();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
            .encode_image(&rgb)
            .map_err(bad)?;
        Ok((out, "jpg"))
    }
}

/// Checks a thumbnail file name: `<64 hex>.jpg` or `.png`.
fn valid_thumb_name(name: &str) -> bool {
    let Some((hash, ext)) = name.split_once('.') else {
        return false;
    };
    hash.len() == 64
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
        && (ext == "jpg" || ext == "png")
}

impl Core {
    fn thumbs_dir(&self) -> PathBuf {
        self.data_dir().join("thumbnails")
    }

    /// The path of a thumbnail file by its name (as in an attachment row).
    pub fn thumbnail_path(&self, name: &str) -> Result<PathBuf> {
        if !valid_thumb_name(name) {
            return Err(Error::invalid("not a thumbnail name"));
        }
        Ok(self.thumbs_dir().join(&name[..2]).join(name))
    }

    /// The decoded content of an attachment, checked against its hash.
    pub fn attachment_content(&self, id: i64) -> Result<AttachmentContent> {
        let (filename, mime_type, part, content_hash, msg_hash): (
            String,
            String,
            String,
            Option<String>,
            Option<String>,
        ) = self
            .db()
            .conn()
            .query_row(
                "SELECT a.filename, a.mime_type, a.part, a.content_hash, m.hash
                 FROM attachments a JOIN messages m ON m.id = a.message_id WHERE a.id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?
            .ok_or_else(|| Error::not_found(format!("no attachment {id}")))?;
        let msg_hash = msg_hash.ok_or_else(|| {
            Error::new(
                ErrorKind::Unsupported,
                "the message has not been downloaded",
            )
        })?;
        let raw = self.store().get(&msg_hash)?;
        let data = part_data(&raw, &part).ok_or_else(|| {
            Error::new(
                ErrorKind::Integrity,
                "the attachment is missing from its message",
            )
        })?;
        if let Some(h) = content_hash
            && hash_bytes(&data) != h
        {
            return Err(Error::new(
                ErrorKind::Integrity,
                "the attachment does not match its recorded hash",
            ));
        }
        Ok(AttachmentContent {
            filename,
            mime_type,
            data,
        })
    }

    /// The name an attachment is saved under: its own, as far as the system
    /// can have it.
    pub fn attachment_file_name(&self, id: i64) -> Result<String> {
        let (name, mime): (String, String) = self
            .db()
            .conn()
            .query_row(
                "SELECT filename, mime_type FROM attachments WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| Error::not_found(format!("no attachment {id}")))?;
        Ok(safe_file_name(&name, &nameless(id, &mime)))
    }

    /// Save an attachment. If `dest` is a directory, the file goes in it
    /// under the attachment's own name, numbered if that name is taken;
    /// otherwise `dest` is the file to write. A file that is there already
    /// is replaced only with `replace`.
    pub fn save_attachment(&self, id: i64, dest: &Path, replace: bool) -> Result<SavedAttachment> {
        let c = self.attachment_content(id)?;
        let path = if dest.is_dir() {
            let path = free_path(dest, &self.attachment_file_name(id)?);
            write_new(&path, &c.data)?;
            path
        } else {
            if !dest.exists() {
                write_new(dest, &c.data)?;
            } else if replace {
                write_over(dest, &c.data)?;
            } else {
                return Err(Error::invalid("the file exists already"));
            }
            dest.to_path_buf()
        };
        Ok(SavedAttachment {
            path: path.to_string_lossy().into_owned(),
            size: c.data.len() as u64,
        })
    }

    /// Save several attachments into a folder, each under its own name,
    /// numbered if that name is taken. One that cannot be saved does not
    /// stop the others.
    pub fn save_attachments(&self, ids: &[i64], folder: &Path) -> Result<SavedAttachments> {
        if !folder.is_dir() {
            return Err(Error::not_found(format!(
                "there is no folder {}",
                folder.display()
            )));
        }
        let mut out = SavedAttachments {
            folder: folder.to_string_lossy().into_owned(),
            ..Default::default()
        };
        for &id in ids {
            match self.save_attachment(id, folder, false) {
                Ok(s) => out.saved.push(s),
                Err(e) => out.failed.push(UnsavedAttachment {
                    id,
                    error: e.message,
                }),
            }
        }
        Ok(out)
    }

    /// The thumbnail of one attachment, made now if needed. None when the
    /// attachment is not an image or its image cannot be read.
    pub fn ensure_thumbnail(&self, id: i64) -> Result<Option<String>> {
        let (mime, thumb, hash): (String, Option<String>, Option<String>) = self
            .db()
            .conn()
            .query_row(
                "SELECT mime_type, thumbnail, content_hash FROM attachments WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or_else(|| Error::not_found(format!("no attachment {id}")))?;
        match thumb.as_deref() {
            Some("") => return Ok(None),
            Some(name) if self.thumbnail_path(name)?.is_file() => return Ok(Some(name.to_owned())),
            _ => {}
        }
        if !THUMB_TYPES.contains(&mime.as_str()) || hash.is_none() {
            return Ok(None);
        }
        let mut report = ThumbnailReport::default();
        self.thumbnail_one(id, hash.as_deref().expect("checked"), &mut report)
    }

    fn thumbnail_one(
        &self,
        id: i64,
        content_hash: &str,
        report: &mut ThumbnailReport,
    ) -> Result<Option<String>> {
        // An identical file may have one already.
        let existing: Option<String> = self
            .db()
            .conn()
            .query_row(
                "SELECT thumbnail FROM attachments WHERE content_hash = ?1 AND thumbnail IS NOT NULL AND thumbnail != '' LIMIT 1",
                [content_hash],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(name) = existing
            && self.thumbnail_path(&name)?.is_file()
        {
            self.db().conn().execute(
                "UPDATE attachments SET thumbnail = ?2 WHERE content_hash = ?1 AND thumbnail IS NULL",
                params![content_hash, name],
            )?;
            report.reused += 1;
            return Ok(Some(name));
        }
        let made = self
            .attachment_content(id)
            .and_then(|c| make_thumbnail(&c.data));
        let (bytes, ext) = match made {
            Ok(t) => t,
            Err(e) if matches!(e.kind, ErrorKind::Parse | ErrorKind::Integrity) => {
                self.db().conn().execute(
                    "UPDATE attachments SET thumbnail = '' WHERE content_hash = ?1 AND thumbnail IS NULL",
                    [content_hash],
                )?;
                report.failed += 1;
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let name = format!("{content_hash}.{ext}");
        let path = self.thumbnail_path(&name)?;
        let dir = path.parent().expect("has a parent");
        fs::create_dir_all(dir).map_err(|e| Error::io("create the thumbnail folder", e))?;
        let tmp = dir.join(format!(".{name}.tmp"));
        fs::write(&tmp, &bytes).map_err(|e| Error::io("write a thumbnail", e))?;
        fs::rename(&tmp, &path).map_err(|e| Error::io("write a thumbnail", e))?;
        self.db().conn().execute(
            "UPDATE attachments SET thumbnail = ?2 WHERE content_hash = ?1 AND (thumbnail IS NULL OR thumbnail != ?2)",
            params![content_hash, name],
        )?;
        report.made += 1;
        Ok(Some(name))
    }

    /// Make thumbnails for up to `limit` images that have none yet.
    pub fn make_thumbnails(&self, limit: u64) -> Result<ThumbnailReport> {
        let in_types = THUMB_TYPES
            .iter()
            .map(|t| format!("'{t}'"))
            .collect::<Vec<_>>()
            .join(",");
        let todo_sql = format!(
            "FROM attachments a JOIN messages m ON m.id = a.message_id
             WHERE a.thumbnail IS NULL AND a.content_hash IS NOT NULL AND m.hash IS NOT NULL AND a.mime_type IN ({in_types})"
        );
        let todo: Vec<(i64, String)> = self
            .db()
            .conn()
            .prepare(&format!(
                "SELECT a.id, a.content_hash {todo_sql} ORDER BY m.date DESC, a.id LIMIT ?1"
            ))?
            .query_map([limit.min(i64::MAX as u64) as i64], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut report = ThumbnailReport::default();
        for (id, hash) in todo {
            // An earlier one in this run may have covered this content.
            let still: bool = self.db().conn().query_row(
                "SELECT thumbnail IS NULL FROM attachments WHERE id = ?1",
                [id],
                |r| r.get(0),
            )?;
            if still {
                self.thumbnail_one(id, &hash, &mut report)?;
            } else {
                report.reused += 1;
            }
        }
        report.remaining =
            self.db()
                .conn()
                .query_row(&format!("SELECT count(*) {todo_sql}"), [], |r| {
                    r.get::<_, i64>(0)
                })? as u64;
        Ok(report)
    }

    /// Remove thumbnail files no attachment refers to any more.
    pub(crate) fn remove_unused_thumbnails(&self, names: &[String]) -> Result<()> {
        for name in names {
            if !valid_thumb_name(name) {
                continue;
            }
            let used: bool = self.db().conn().query_row(
                "SELECT EXISTS (SELECT 1 FROM attachments WHERE thumbnail = ?1)",
                [name],
                |r| r.get(0),
            )?;
            if !used {
                let _ = fs::remove_file(self.thumbnail_path(name)?);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_names() {
        assert_eq!(safe_file_name("../../etc/passwd", "x"), "_.._etc_passwd");
        assert_eq!(safe_file_name("a\u{0}b\r\nc.pdf", "x"), "a_b__c.pdf");
        assert_eq!(safe_file_name("  ..  ", "fallback"), "fallback");
        assert_eq!(safe_file_name("", "fallback"), "fallback");
        // A name is kept as it is where the system can have it.
        let odd = "Report: ready? \"v2\" <final>.pdf";
        if cfg!(windows) {
            assert_eq!(safe_file_name(odd, "f"), "Report_ ready_ _v2_ _final_.pdf");
        } else if cfg!(target_os = "linux") {
            assert_eq!(safe_file_name(odd, "f"), odd);
        }
        assert!(!safe_file_name("C:\\x.txt", "f").contains('\\'));
        // Shown as "invoice_exe.pdf" if the mark were kept.
        assert_eq!(
            safe_file_name("invoice_\u{202e}fdp.exe", "f"),
            "invoice__fdp.exe"
        );
        assert_eq!(safe_file_name("Søknad.pdf", "f"), "Søknad.pdf");
        let long = format!("{}.pdf", "ø".repeat(300));
        let s = safe_file_name(&long, "f");
        assert!(s.len() <= 200 && s.ends_with(".pdf"), "{}", s.len());
    }

    #[test]
    fn thumbnail_names() {
        let h = "a".repeat(64);
        assert!(valid_thumb_name(&format!("{h}.jpg")));
        assert!(valid_thumb_name(&format!("{h}.png")));
        assert!(!valid_thumb_name(&format!("{h}.exe")));
        assert!(!valid_thumb_name("../x.jpg"));
        assert!(!valid_thumb_name(&format!("../{}.jpg", &h[3..])));
    }

    fn encoded(format: image::ImageFormat) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(60, 40, |x, y| {
            image::Rgba([(x * 4) as u8, (y * 6) as u8, 128, 255])
        });
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), format)
            .unwrap();
        out
    }

    /// Found in real mail: TIFF scans sent as image/png. The format is
    /// recognized from the bytes, not the label.
    #[test]
    fn tiff_images_get_thumbnails() {
        let tiff = encoded(image::ImageFormat::Tiff);
        assert!(tiff.starts_with(b"II*\0") || tiff.starts_with(b"MM\0*"));
        let (thumb, ext) = make_thumbnail(&tiff).unwrap();
        assert_eq!(ext, "png");
        assert!(!thumb.is_empty());
    }

    /// Found in real mail: a PNG cut short by the sender. It fails cleanly.
    #[test]
    fn truncated_png_fails_cleanly() {
        let png = encoded(image::ImageFormat::Png);
        let cut = &png[..png.len() * 2 / 3];
        let e = make_thumbnail(cut).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Parse);
    }

    #[test]
    fn rejects_garbage_and_huge_images() {
        assert!(make_thumbnail(b"not an image").is_err());
        // A PNG header claiming 100000 x 100000 pixels.
        let mut png = vec![
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
        ];
        png.extend_from_slice(&100_000u32.to_be_bytes());
        png.extend_from_slice(&100_000u32.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        assert!(make_thumbnail(&png).is_err());
    }
}
