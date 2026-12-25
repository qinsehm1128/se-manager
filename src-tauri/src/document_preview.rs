//! Bounded, read-only PDF and archive (zip/tar/tar.gz) preview backend shared
//! by Tauri desktop commands and HTTP web routes.
//!
//! Security invariants:
//! - Archive entries are NEVER extracted to disk; all inspection happens in memory.
//! - Archive entry paths (including those containing `..`) are treated strictly as
//!   opaque display strings and never joined onto host filesystem paths.
//! - File size, entry count, per-entry uncompressed size, total uncompressed size,
//!   gzip stream bytes, and text preview bytes are all strictly bounded to prevent
//!   zip/gzip bombs and OOM.
//! - Archive/PDF file paths reject `..`, resolve symlinks via canonicalize, reject
//!   sensitive denylisted paths, and require matching extensions on both requested
//!   and canonical target paths.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use zip::result::ZipError;

use crate::commands::IpcResult;

/// Maximum PDF file size served for preview (50 MiB).
pub const MAX_PDF_SIZE: u64 = 50 * 1024 * 1024;

/// Maximum on-disk archive file size (100 MiB).
pub const MAX_ARCHIVE_FILE_SIZE: u64 = 100 * 1024 * 1024;
/// Maximum number of entries listed from a single archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 5_000;
/// Maximum declared/uncompressed size of any single entry (128 MiB).
pub const MAX_ARCHIVE_ENTRY_SIZE: u64 = 128 * 1024 * 1024;
/// Maximum cumulative uncompressed size across all entries (512 MiB).
pub const MAX_ARCHIVE_TOTAL_UNCOMPRESSED: u64 = 512 * 1024 * 1024;
/// Maximum decompressed bytes read from a `.tar.gz` / `.tgz` gzip stream (128 MiB).
pub const MAX_ARCHIVE_GZ_STREAM_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum uncompressed bytes read when previewing a single text entry (512 KiB).
pub const MAX_ARCHIVE_PREVIEW_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct ArchiveLimits {
    pub max_file_size: u64,
    pub max_entries: usize,
    pub max_entry_size: u64,
    pub max_total_uncompressed: u64,
    pub max_gz_stream_bytes: u64,
    pub max_preview_bytes: usize,
}

impl Default for ArchiveLimits {
    fn default() -> Self {
        Self {
            max_file_size: MAX_ARCHIVE_FILE_SIZE,
            max_entries: MAX_ARCHIVE_ENTRIES,
            max_entry_size: MAX_ARCHIVE_ENTRY_SIZE,
            max_total_uncompressed: MAX_ARCHIVE_TOTAL_UNCOMPRESSED,
            max_gz_stream_bytes: MAX_ARCHIVE_GZ_STREAM_BYTES,
            max_preview_bytes: MAX_ARCHIVE_PREVIEW_BYTES,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentPreviewError {
    pub error: String,
    pub code: &'static str,
}

impl DocumentPreviewError {
    pub(crate) fn new(code: &'static str, error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            code,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
}

impl ArchiveFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::Tar => "tar",
            Self::TarGz => "tar.gz",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEntryInfo {
    pub path: String,
    pub size: u64,
    pub compressed_size: Option<u64>,
    pub is_dir: bool,
    pub has_traversal: bool,
    pub encrypted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveListing {
    pub format: String,
    pub file_size: u64,
    pub total_uncompressed_size: u64,
    pub entry_count: usize,
    pub entries: Vec<ArchiveEntryInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEntryPreview {
    pub path: String,
    pub size: u64,
    pub content: String,
    pub has_traversal: bool,
}

pub fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

pub fn detect_archive_format(path: &Path) -> Result<ArchiveFormat, DocumentPreviewError> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Ok(ArchiveFormat::TarGz)
    } else if name.ends_with(".tar") {
        Ok(ArchiveFormat::Tar)
    } else if name.ends_with(".zip") {
        Ok(ArchiveFormat::Zip)
    } else {
        Err(DocumentPreviewError::new(
            "UNSUPPORTED_ARCHIVE_FORMAT",
            format!("Unsupported archive format: {name}"),
        ))
    }
}

/// Returns true if an archive entry path contains `..` traversal components,
/// rooted slashes, or a Windows drive prefix. Such entries are displayed as
/// plain text only and never mapped onto the host filesystem.
pub fn entry_has_traversal(raw: &str) -> bool {
    if raw.starts_with('/') || raw.starts_with('\\') {
        return true;
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    raw.split(['/', '\\']).any(|seg| seg == "..")
}

fn sanitize_entry_display(raw: &str) -> String {
    if raw.contains('\0') {
        raw.replace('\0', "\u{FFFD}")
    } else {
        raw.to_string()
    }
}

fn canonicalize_regular_file(
    path: &Path,
    max_file_size: u64,
    too_large_msg: &str,
) -> Result<(PathBuf, File, u64), DocumentPreviewError> {
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(DocumentPreviewError::new(
            "PATH_TRAVERSAL",
            "Path contains '..'",
        ));
    }
    let canonical = path.canonicalize().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            DocumentPreviewError::new("NOT_FOUND", e.to_string())
        } else {
            DocumentPreviewError::new("READ_ERROR", e.to_string())
        }
    })?;
    if crate::preview_protocol::is_denied_sensitive_path(&canonical) {
        return Err(DocumentPreviewError::new(
            "FORBIDDEN",
            "Access to sensitive path is denied",
        ));
    }
    let metadata = fs::metadata(&canonical)
        .map_err(|e| DocumentPreviewError::new("READ_ERROR", e.to_string()))?;
    if !metadata.is_file() {
        return Err(DocumentPreviewError::new(
            "READ_ERROR",
            "Preview requires a regular file",
        ));
    }
    if metadata.len() > max_file_size {
        return Err(DocumentPreviewError::new("FILE_TOO_LARGE", too_large_msg));
    }
    let file = File::open(&canonical)
        .map_err(|e| DocumentPreviewError::new("READ_ERROR", e.to_string()))?;
    let opened_meta = file
        .metadata()
        .map_err(|e| DocumentPreviewError::new("READ_ERROR", e.to_string()))?;
    if !opened_meta.is_file() {
        return Err(DocumentPreviewError::new(
            "READ_ERROR",
            "Preview requires a regular file",
        ));
    }
    if opened_meta.len() > max_file_size {
        return Err(DocumentPreviewError::new("FILE_TOO_LARGE", too_large_msg));
    }
    Ok((canonical, file, opened_meta.len()))
}

/// Load bounded PDF bytes after verifying `.pdf` extension, path safety,
/// regular-file status, size ceiling, and `%PDF-` signature header.
pub fn load_pdf_preview(path: &Path) -> Result<Vec<u8>, DocumentPreviewError> {
    load_pdf_preview_with_limit(path, MAX_PDF_SIZE)
}

pub fn load_pdf_preview_with_limit(
    path: &Path,
    max_size: u64,
) -> Result<Vec<u8>, DocumentPreviewError> {
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(DocumentPreviewError::new(
            "PATH_TRAVERSAL",
            "PDF path contains '..'",
        ));
    }
    if !is_pdf_path(path) {
        return Err(DocumentPreviewError::new(
            "UNSUPPORTED_PDF_FORMAT",
            "File does not have a .pdf extension",
        ));
    }
    let (canonical, file, _) =
        canonicalize_regular_file(path, max_size, "PDF exceeds the 50 MiB preview limit")?;
    if !is_pdf_path(&canonical) {
        return Err(DocumentPreviewError::new(
            "INVALID_PDF",
            "PDF symlink target does not have a .pdf extension",
        ));
    }
    let mut bytes = Vec::new();
    file.take(max_size + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| DocumentPreviewError::new("READ_ERROR", e.to_string()))?;
    if bytes.len() as u64 > max_size {
        return Err(DocumentPreviewError::new(
            "FILE_TOO_LARGE",
            "PDF exceeds the 50 MiB preview limit",
        ));
    }
    // ISO 32000-1 §7.5.2 allows `%PDF-` header anywhere within the first 1024 bytes.
    let header_window = &bytes[..bytes.len().min(1024)];
    if !header_window.windows(5).any(|w| w == b"%PDF-") {
        return Err(DocumentPreviewError::new(
            "INVALID_PDF",
            "File is not a valid PDF document",
        ));
    }
    Ok(bytes)
}

/// Raw binary IPC for desktop PDF preview, mirroring `read_image_preview`.
#[tauri::command]
pub async fn read_pdf_preview(path: String) -> Result<tauri::ipc::Response, DocumentPreviewError> {
    let result = tauri::async_runtime::spawn_blocking(move || load_pdf_preview(Path::new(&path)))
        .await
        .map_err(|e| DocumentPreviewError::new("READ_ERROR", format!("PDF task failed: {e}")))?;
    match result {
        Ok(bytes) => Ok(tauri::ipc::Response::new(bytes)),
        Err(err) => {
            log::warn!(
                "[document_preview] read_pdf_preview rejected code={}",
                err.code
            );
            Err(err)
        }
    }
}

struct LimitedStreamReader<R> {
    inner: R,
    remaining: u64,
    exceeded: Arc<AtomicBool>,
}

impl<R: Read> LimitedStreamReader<R> {
    fn new(inner: R, limit: u64, exceeded: Arc<AtomicBool>) -> Self {
        Self {
            inner,
            remaining: limit,
            exceeded,
        }
    }
}

impl<R: Read> Read for LimitedStreamReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let max_read = (self.remaining.saturating_add(1)).min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..max_read])?;
        if n as u64 > self.remaining {
            self.remaining = 0;
            self.exceeded.store(true, Ordering::SeqCst);
            return Err(io::Error::other(
                "decompressed archive stream exceeded limit",
            ));
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

fn open_validated_archive(
    path: &Path,
    limits: ArchiveLimits,
) -> Result<(ArchiveFormat, File, u64), DocumentPreviewError> {
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(DocumentPreviewError::new(
            "PATH_TRAVERSAL",
            "Archive path contains '..'",
        ));
    }
    let requested_format = detect_archive_format(path)?;
    let (canonical, file, file_size) = canonicalize_regular_file(
        path,
        limits.max_file_size,
        "Archive exceeds the maximum preview file size",
    )?;
    let target_format = detect_archive_format(&canonical)?;
    if target_format != requested_format {
        return Err(DocumentPreviewError::new(
            "INVALID_ARCHIVE",
            "Archive symlink extension does not match its target",
        ));
    }
    if file_size == 0 {
        return Err(DocumentPreviewError::new(
            "INVALID_ARCHIVE",
            "Archive file is empty",
        ));
    }
    Ok((requested_format, file, file_size))
}

fn ensure_gzip_magic(file: &mut File) -> Result<(), DocumentPreviewError> {
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic).map_err(|_| {
        DocumentPreviewError::new("INVALID_ARCHIVE", "Corrupt or truncated gzip archive")
    })?;
    if magic != [0x1f, 0x8b] {
        return Err(DocumentPreviewError::new(
            "INVALID_ARCHIVE",
            "File is not a valid gzip-compressed tar archive",
        ));
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|e| DocumentPreviewError::new("READ_ERROR", e.to_string()))?;
    Ok(())
}

/// List archive entries read-only in memory without extracting to disk.
pub fn list_archive_entries_sync(path: &Path) -> Result<ArchiveListing, DocumentPreviewError> {
    list_archive_entries_with_limits(path, ArchiveLimits::default())
}

pub fn list_archive_entries_with_limits(
    path: &Path,
    limits: ArchiveLimits,
) -> Result<ArchiveListing, DocumentPreviewError> {
    let (format, mut file, file_size) = open_validated_archive(path, limits)?;
    match format {
        ArchiveFormat::Zip => list_zip_entries(file, file_size, limits),
        ArchiveFormat::Tar => list_tar_entries(file, ArchiveFormat::Tar, file_size, limits, None),
        ArchiveFormat::TarGz => {
            ensure_gzip_magic(&mut file)?;
            let exceeded = Arc::new(AtomicBool::new(false));
            let decoder = GzDecoder::new(file);
            let bounded = LimitedStreamReader::new(
                decoder,
                limits.max_gz_stream_bytes,
                Arc::clone(&exceeded),
            );
            list_tar_entries(
                bounded,
                ArchiveFormat::TarGz,
                file_size,
                limits,
                Some(exceeded),
            )
        }
    }
}

fn list_zip_entries(
    mut file: File,
    file_size: u64,
    limits: ArchiveLimits,
) -> Result<ArchiveListing, DocumentPreviewError> {
    preflight_zip(&mut file, limits)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| {
        DocumentPreviewError::new("INVALID_ARCHIVE", format!("Invalid zip archive: {e}"))
    })?;
    if archive.len() > limits.max_entries {
        return Err(DocumentPreviewError::new(
            "ARCHIVE_LIMIT_EXCEEDED",
            format!(
                "Archive contains too many entries ({}, max {})",
                archive.len(),
                limits.max_entries
            ),
        ));
    }
    let mut entries = Vec::with_capacity(archive.len());
    let mut total_uncompressed: u64 = 0;

    for idx in 0..archive.len() {
        let entry = archive.by_index_raw(idx).map_err(|e| {
            DocumentPreviewError::new("INVALID_ARCHIVE", format!("Corrupt zip entry: {e}"))
        })?;
        let raw_name = entry.name().to_string();
        let display_path = sanitize_entry_display(&raw_name);
        let size = entry.size();
        let compressed_size = Some(entry.compressed_size());
        let is_dir = entry.is_dir();
        let encrypted = entry.encrypted();
        if size > limits.max_entry_size {
            return Err(DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                format!(
                    "Archive entry exceeds maximum size ({size} bytes, max {})",
                    limits.max_entry_size
                ),
            ));
        }
        total_uncompressed = total_uncompressed.checked_add(size).ok_or_else(|| {
            DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive total uncompressed size overflows safety limit",
            )
        })?;
        if total_uncompressed > limits.max_total_uncompressed {
            return Err(DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                format!(
                    "Archive uncompressed size exceeds limit (max {} bytes)",
                    limits.max_total_uncompressed
                ),
            ));
        }
        entries.push(ArchiveEntryInfo {
            has_traversal: entry_has_traversal(&display_path),
            path: display_path,
            size,
            compressed_size,
            is_dir,
            encrypted,
        });
    }

    Ok(ArchiveListing {
        format: ArchiveFormat::Zip.as_str().to_string(),
        file_size,
        total_uncompressed_size: total_uncompressed,
        entry_count: entries.len(),
        entries,
    })
}

fn map_tar_io_error(
    err: io::Error,
    stream_exceeded: Option<&Arc<AtomicBool>>,
) -> DocumentPreviewError {
    if stream_exceeded.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return DocumentPreviewError::new(
            "ARCHIVE_LIMIT_EXCEEDED",
            "Archive decompressed stream exceeds safety limit",
        );
    }
    DocumentPreviewError::new("INVALID_ARCHIVE", format!("Corrupt tar archive: {err}"))
}

fn list_tar_entries<R: Read>(
    reader: R,
    format: ArchiveFormat,
    file_size: u64,
    limits: ArchiveLimits,
    stream_exceeded: Option<Arc<AtomicBool>>,
) -> Result<ArchiveListing, DocumentPreviewError> {
    let mut archive = tar::Archive::new(reader);
    let entries_iter = archive
        .entries()
        .map_err(|e| map_tar_io_error(e, stream_exceeded.as_ref()))?;

    let mut entries = Vec::new();
    let mut total_uncompressed: u64 = 0;

    for entry_res in entries_iter {
        let entry = entry_res.map_err(|e| map_tar_io_error(e, stream_exceeded.as_ref()))?;
        if entries.len() >= limits.max_entries {
            return Err(DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                format!(
                    "Archive contains too many entries (max {})",
                    limits.max_entries
                ),
            ));
        }
        let raw_bytes = entry.path_bytes();
        let raw_str = String::from_utf8_lossy(&raw_bytes);
        let display_path = sanitize_entry_display(&raw_str);
        let size = entry
            .header()
            .size()
            .map_err(|e| map_tar_io_error(e, stream_exceeded.as_ref()))?;
        let is_dir = entry.header().entry_type().is_dir();

        if size > limits.max_entry_size {
            return Err(DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                format!(
                    "Archive entry exceeds maximum size ({size} bytes, max {})",
                    limits.max_entry_size
                ),
            ));
        }
        total_uncompressed = total_uncompressed.checked_add(size).ok_or_else(|| {
            DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive total uncompressed size overflows safety limit",
            )
        })?;
        if total_uncompressed > limits.max_total_uncompressed {
            return Err(DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                format!(
                    "Archive uncompressed size exceeds limit (max {} bytes)",
                    limits.max_total_uncompressed
                ),
            ));
        }
        entries.push(ArchiveEntryInfo {
            has_traversal: entry_has_traversal(&display_path),
            path: display_path,
            size,
            compressed_size: None,
            is_dir,
            encrypted: false,
        });
    }

    if stream_exceeded.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(DocumentPreviewError::new(
            "ARCHIVE_LIMIT_EXCEEDED",
            "Archive decompressed stream exceeds safety limit",
        ));
    }

    Ok(ArchiveListing {
        format: format.as_str().to_string(),
        file_size,
        total_uncompressed_size: total_uncompressed,
        entry_count: entries.len(),
        entries,
    })
}

fn decode_preview_text(
    entry_path: String,
    bytes: Vec<u8>,
    max_preview_bytes: usize,
) -> Result<ArchiveEntryPreview, DocumentPreviewError> {
    if bytes.len() > max_preview_bytes {
        return Err(DocumentPreviewError::new(
            "ENTRY_TOO_LARGE",
            format!("Entry exceeds the {max_preview_bytes} byte preview limit"),
        ));
    }
    let sample_end = bytes.len().min(512);
    if bytes[..sample_end].iter().any(|&b| b <= 0x08) || bytes.contains(&0) {
        return Err(DocumentPreviewError::new(
            "BINARY_ENTRY",
            "Binary archive entry cannot be previewed as text",
        ));
    }
    let content = String::from_utf8(bytes).map_err(|_| {
        DocumentPreviewError::new("BINARY_ENTRY", "Archive entry is not valid UTF-8 text")
    })?;
    let size = content.len() as u64;
    let has_traversal = entry_has_traversal(&entry_path);
    Ok(ArchiveEntryPreview {
        path: entry_path,
        size,
        content,
        has_traversal,
    })
}

/// Read a single text entry from an archive into memory (never writes to disk).
pub fn read_archive_entry_sync(
    path: &Path,
    entry_path: &str,
) -> Result<ArchiveEntryPreview, DocumentPreviewError> {
    read_archive_entry_with_limits(path, entry_path, ArchiveLimits::default())
}

pub fn read_archive_entry_with_limits(
    path: &Path,
    entry_path: &str,
    limits: ArchiveLimits,
) -> Result<ArchiveEntryPreview, DocumentPreviewError> {
    let (format, mut file, _) = open_validated_archive(path, limits)?;
    match format {
        ArchiveFormat::Zip => read_zip_entry(file, entry_path, limits),
        ArchiveFormat::Tar => read_tar_entry(file, entry_path, limits, None),
        ArchiveFormat::TarGz => {
            ensure_gzip_magic(&mut file)?;
            let exceeded = Arc::new(AtomicBool::new(false));
            let decoder = GzDecoder::new(file);
            let bounded = LimitedStreamReader::new(
                decoder,
                limits.max_gz_stream_bytes,
                Arc::clone(&exceeded),
            );
            read_tar_entry(bounded, entry_path, limits, Some(exceeded))
        }
    }
}

fn read_zip_entry(
    mut file: File,
    entry_path: &str,
    limits: ArchiveLimits,
) -> Result<ArchiveEntryPreview, DocumentPreviewError> {
    preflight_zip(&mut file, limits)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| {
        DocumentPreviewError::new("INVALID_ARCHIVE", format!("Invalid zip archive: {e}"))
    })?;
    if archive.len() > limits.max_entries {
        return Err(DocumentPreviewError::new(
            "ARCHIVE_LIMIT_EXCEEDED",
            format!(
                "Archive contains too many entries ({}, max {})",
                archive.len(),
                limits.max_entries
            ),
        ));
    }

    let mut target_index: Option<usize> = None;
    let mut total_uncompressed: u64 = 0;
    for idx in 0..archive.len() {
        let raw = archive.by_index_raw(idx).map_err(|e| {
            DocumentPreviewError::new("INVALID_ARCHIVE", format!("Corrupt zip entry: {e}"))
        })?;
        let size = raw.size();
        if size > limits.max_entry_size {
            return Err(DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive entry exceeds maximum size",
            ));
        }
        total_uncompressed = total_uncompressed.checked_add(size).ok_or_else(|| {
            DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive total uncompressed size overflows safety limit",
            )
        })?;
        if total_uncompressed > limits.max_total_uncompressed {
            return Err(DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive uncompressed size exceeds limit",
            ));
        }
        let display_name = sanitize_entry_display(raw.name());
        if target_index.is_none() && display_name == entry_path {
            if raw.is_dir() {
                return Err(DocumentPreviewError::new(
                    "ENTRY_IS_DIRECTORY",
                    "Cannot preview a directory entry",
                ));
            }
            if raw.encrypted() {
                return Err(DocumentPreviewError::new(
                    "ENTRY_ENCRYPTED",
                    "Archive entry is encrypted and cannot be previewed",
                ));
            }
            if size > limits.max_preview_bytes as u64 {
                return Err(DocumentPreviewError::new(
                    "ENTRY_TOO_LARGE",
                    format!(
                        "Entry exceeds the {} byte preview limit",
                        limits.max_preview_bytes
                    ),
                ));
            }
            target_index = Some(idx);
        }
    }

    let idx = target_index
        .ok_or_else(|| DocumentPreviewError::new("ENTRY_NOT_FOUND", "Archive entry not found"))?;

    let entry = archive.by_index(idx).map_err(|e| match e {
        ZipError::UnsupportedArchive(msg) if msg.to_ascii_lowercase().contains("password") => {
            DocumentPreviewError::new(
                "ENTRY_ENCRYPTED",
                "Archive entry is encrypted and cannot be previewed",
            )
        }
        ZipError::UnsupportedArchive(msg) => DocumentPreviewError::new(
            "UNSUPPORTED_ARCHIVE_FORMAT",
            format!("Unsupported zip compression: {msg}"),
        ),
        other => DocumentPreviewError::new(
            "INVALID_ARCHIVE",
            format!("Failed to read zip entry: {other}"),
        ),
    })?;

    let mut bytes = Vec::new();
    entry
        .take(limits.max_preview_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            DocumentPreviewError::new("INVALID_ARCHIVE", format!("Corrupt zip stream: {e}"))
        })?;

    decode_preview_text(entry_path.to_string(), bytes, limits.max_preview_bytes)
}

/// Reads the entry count from the end of the file: the zip crate would first load
/// every entry. The count is all that is judged here, the crate checks the rest.
fn preflight_zip(file: &mut File, limits: ArchiveLimits) -> Result<(), DocumentPreviewError> {
    const END: usize = 22;
    const LOCATOR: usize = 20;
    let unreadable =
        |error: std::io::Error| DocumentPreviewError::new("READ_ERROR", error.to_string());
    let length = file.metadata().map_err(unreadable)?.len();
    // The end record, the longest comment and the ZIP64 locator before them.
    let window = length.min((END + usize::from(u16::MAX) + LOCATOR) as u64);
    file.seek(SeekFrom::Start(length - window))
        .map_err(unreadable)?;
    let mut tail = Vec::new();
    file.take(window)
        .read_to_end(&mut tail)
        .map_err(unreadable)?;

    let number = |bytes: &[u8]| {
        bytes
            .iter()
            .rev()
            .fold(0u64, |value, byte| value << 8 | u64::from(*byte))
    };
    let Some(end) = tail
        .windows(END)
        .rposition(|record| record.starts_with(b"PK\x05\x06"))
    else {
        return Err(DocumentPreviewError::new(
            "INVALID_ARCHIVE",
            "Invalid zip archive: the end record is missing",
        ));
    };
    let mut entries = number(&tail[end + 10..end + 12]);
    let offset = number(&tail[end + 16..end + 20]);
    let locator = end.checked_sub(LOCATOR).map(|start| &tail[start..end]);
    if let Some(locator) = locator.filter(|locator| {
        (entries == u64::from(u16::MAX) || offset == u64::from(u32::MAX))
            && locator.starts_with(b"PK\x06\x07")
    }) {
        let mut record = Vec::new();
        file.seek(SeekFrom::Start(number(&locator[8..16])))
            .and_then(|_| file.take(40).read_to_end(&mut record))
            .map_err(unreadable)?;
        if record.len() == 40 && record.starts_with(b"PK\x06\x06") {
            entries = number(&record[32..40]);
        }
    }
    if entries > limits.max_entries as u64 {
        return Err(DocumentPreviewError::new(
            "ARCHIVE_LIMIT_EXCEEDED",
            format!(
                "Archive has {entries} entries, more than {}",
                limits.max_entries
            ),
        ));
    }
    Ok(())
}

fn read_tar_entry<R: Read>(
    reader: R,
    entry_path: &str,
    limits: ArchiveLimits,
    stream_exceeded: Option<Arc<AtomicBool>>,
) -> Result<ArchiveEntryPreview, DocumentPreviewError> {
    let mut archive = tar::Archive::new(reader);
    let entries_iter = archive
        .entries()
        .map_err(|e| map_tar_io_error(e, stream_exceeded.as_ref()))?;

    let mut count = 0usize;
    let mut total_uncompressed: u64 = 0;

    for entry_res in entries_iter {
        let entry = entry_res.map_err(|e| map_tar_io_error(e, stream_exceeded.as_ref()))?;
        count += 1;
        if count > limits.max_entries {
            return Err(DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                format!(
                    "Archive contains too many entries (max {})",
                    limits.max_entries
                ),
            ));
        }
        let size = entry
            .header()
            .size()
            .map_err(|e| map_tar_io_error(e, stream_exceeded.as_ref()))?;
        if size > limits.max_entry_size {
            return Err(DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive entry exceeds maximum size",
            ));
        }
        total_uncompressed = total_uncompressed.checked_add(size).ok_or_else(|| {
            DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive total uncompressed size overflows safety limit",
            )
        })?;
        if total_uncompressed > limits.max_total_uncompressed {
            return Err(DocumentPreviewError::new(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive uncompressed size exceeds limit",
            ));
        }

        let raw_bytes = entry.path_bytes();
        let display_name = sanitize_entry_display(&String::from_utf8_lossy(&raw_bytes));
        if display_name == entry_path {
            if entry.header().entry_type().is_dir() {
                return Err(DocumentPreviewError::new(
                    "ENTRY_IS_DIRECTORY",
                    "Cannot preview a directory entry",
                ));
            }
            if size > limits.max_preview_bytes as u64 {
                return Err(DocumentPreviewError::new(
                    "ENTRY_TOO_LARGE",
                    format!(
                        "Entry exceeds the {} byte preview limit",
                        limits.max_preview_bytes
                    ),
                ));
            }
            let mut bytes = Vec::new();
            entry
                .take(limits.max_preview_bytes as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| map_tar_io_error(e, stream_exceeded.as_ref()))?;
            return decode_preview_text(display_name, bytes, limits.max_preview_bytes);
        }
    }

    if stream_exceeded.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(DocumentPreviewError::new(
            "ARCHIVE_LIMIT_EXCEEDED",
            "Archive decompressed stream exceeds safety limit",
        ));
    }

    Err(DocumentPreviewError::new(
        "ENTRY_NOT_FOUND",
        "Archive entry not found",
    ))
}

#[tauri::command]
pub async fn list_archive_entries(path: String) -> IpcResult<ArchiveListing> {
    let result =
        tauri::async_runtime::spawn_blocking(move || list_archive_entries_sync(Path::new(&path)))
            .await;
    match result {
        Ok(Ok(listing)) => IpcResult::success(listing),
        Ok(Err(err)) => {
            log::warn!(
                "[document_preview] list_archive_entries rejected code={}",
                err.code
            );
            IpcResult::error(err.error, err.code)
        }
        Err(e) => {
            log::warn!("[document_preview] list_archive_entries task failed: {e}");
            IpcResult::error(format!("Archive task failed: {e}"), "READ_ERROR")
        }
    }
}

#[tauri::command]
pub async fn read_archive_entry(
    path: String,
    entry_path: String,
) -> IpcResult<ArchiveEntryPreview> {
    let result = tauri::async_runtime::spawn_blocking(move || {
        read_archive_entry_sync(Path::new(&path), &entry_path)
    })
    .await;
    match result {
        Ok(Ok(preview)) => IpcResult::success(preview),
        Ok(Err(err)) => {
            log::warn!(
                "[document_preview] read_archive_entry rejected code={}",
                err.code
            );
            IpcResult::error(err.error, err.code)
        }
        Err(e) => {
            log::warn!("[document_preview] read_archive_entry task failed: {e}");
            IpcResult::error(format!("Archive task failed: {e}"), "READ_ERROR")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn make_zip(path: &Path, items: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, content) in items {
            if name.ends_with('/') {
                writer.add_directory(*name, options).unwrap();
            } else {
                writer.start_file(*name, options).unwrap();
                writer.write_all(content).unwrap();
            }
        }
        writer.finish().unwrap();
    }

    fn make_tar_bytes(items: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut buf);
            for (name, content) in items {
                let mut header = tar::Header::new_gnu();
                header.set_size(content.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                // Write raw path bytes into header so traversal paths like `../evil.txt` can be tested.
                let name_bytes = name.as_bytes();
                let target = &mut header.as_gnu_mut().unwrap().name;
                target.fill(0);
                target[..name_bytes.len()].copy_from_slice(name_bytes);
                header.set_cksum();
                builder.append(&header, *content).unwrap();
            }
            builder.finish().unwrap();
        }
        buf
    }

    #[test]
    fn pdf_preview_loads_valid_and_rejects_corrupt_traversal_sensitive_and_oversized() {
        let dir = tempfile::tempdir().unwrap();
        let valid = dir.path().join("doc.pdf");
        fs::write(&valid, b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n%%EOF").unwrap();
        let bytes = load_pdf_preview(&valid).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.7"));

        let corrupt = dir.path().join("corrupt.pdf");
        fs::write(&corrupt, b"definitely not a pdf").unwrap();
        assert_eq!(load_pdf_preview(&corrupt).unwrap_err().code, "INVALID_PDF");

        let traversal = dir.path().join("..").join("doc.pdf");
        assert_eq!(
            load_pdf_preview(&traversal).unwrap_err().code,
            "PATH_TRAVERSAL"
        );

        let ssh_dir = dir.path().join(".ssh");
        fs::create_dir_all(&ssh_dir).unwrap();
        let sensitive = ssh_dir.join("secret.pdf");
        fs::write(&sensitive, b"%PDF-1.4\nsecret").unwrap();
        assert_eq!(load_pdf_preview(&sensitive).unwrap_err().code, "FORBIDDEN");

        let too_big = load_pdf_preview_with_limit(&valid, 10).unwrap_err();
        assert_eq!(too_big.code, "FILE_TOO_LARGE");
    }

    #[test]
    fn zip_lists_entries_previews_text_and_treats_traversal_entries_as_plain_text() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("bundle.zip");
        make_zip(
            &zip_path,
            &[
                ("docs/", b""),
                ("docs/readme.md", b"# Hello Archive\n"),
                ("../escape.txt", b"never written to disk"),
                ("bin/data.bin", b"\x00\x01\x02binary"),
            ],
        );

        let listing = list_archive_entries_sync(&zip_path).unwrap();
        assert_eq!(listing.format, "zip");
        assert_eq!(listing.entry_count, 4);
        let escape_entry = listing
            .entries
            .iter()
            .find(|e| e.path == "../escape.txt")
            .unwrap();
        assert!(escape_entry.has_traversal);

        // Must never extract to disk!
        assert!(!dir.path().parent().unwrap().join("escape.txt").exists());
        assert!(!dir.path().join("escape.txt").exists());

        let preview = read_archive_entry_sync(&zip_path, "docs/readme.md").unwrap();
        assert_eq!(preview.content, "# Hello Archive\n");
        assert!(!preview.has_traversal);

        let traversal_preview = read_archive_entry_sync(&zip_path, "../escape.txt").unwrap();
        assert_eq!(traversal_preview.content, "never written to disk");
        assert!(traversal_preview.has_traversal);

        assert_eq!(
            read_archive_entry_sync(&zip_path, "bin/data.bin")
                .unwrap_err()
                .code,
            "BINARY_ENTRY"
        );
        assert_eq!(
            read_archive_entry_sync(&zip_path, "docs/")
                .unwrap_err()
                .code,
            "ENTRY_IS_DIRECTORY"
        );
        assert_eq!(
            read_archive_entry_sync(&zip_path, "missing.txt")
                .unwrap_err()
                .code,
            "ENTRY_NOT_FOUND"
        );
    }

    #[test]
    fn tar_and_tar_gz_list_and_preview_with_traversal_entries_safe() {
        let dir = tempfile::tempdir().unwrap();
        let tar_bytes = make_tar_bytes(&[
            ("src/main.rs", b"fn main() {}\n"),
            ("../outside.txt", b"safe in memory"),
        ]);

        let tar_path = dir.path().join("sample.tar");
        fs::write(&tar_path, &tar_bytes).unwrap();
        let tar_listing = list_archive_entries_sync(&tar_path).unwrap();
        assert_eq!(tar_listing.format, "tar");
        assert_eq!(tar_listing.entry_count, 2);
        assert!(tar_listing.entries[1].has_traversal);
        let tar_preview = read_archive_entry_sync(&tar_path, "src/main.rs").unwrap();
        assert_eq!(tar_preview.content, "fn main() {}\n");

        let tgz_path = dir.path().join("sample.tar.gz");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&tar_bytes).unwrap();
        let gz_bytes = encoder.finish().unwrap();
        fs::write(&tgz_path, gz_bytes).unwrap();

        let tgz_listing = list_archive_entries_sync(&tgz_path).unwrap();
        assert_eq!(tgz_listing.format, "tar.gz");
        assert_eq!(tgz_listing.entry_count, 2);
        let tgz_preview = read_archive_entry_sync(&tgz_path, "../outside.txt").unwrap();
        assert_eq!(tgz_preview.content, "safe in memory");
        assert!(tgz_preview.has_traversal);
        assert!(!dir.path().parent().unwrap().join("outside.txt").exists());
    }

    #[test]
    fn a_zip_with_too_many_entries_is_refused_before_they_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("many.zip");
        let code = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            list_archive_entries_sync(&path).unwrap_err().code
        };
        let end = |entries: u16, offset: u32| {
            let mut record = b"PK\x05\x06\0\0\0\0".to_vec();
            record.extend([entries.to_le_bytes(), entries.to_le_bytes()].concat());
            record.extend([0u32.to_le_bytes(), offset.to_le_bytes()].concat());
            record.extend([0, 0]);
            record
        };
        assert_eq!(code(&end(6_000, 0)), "ARCHIVE_LIMIT_EXCEEDED");
        assert_eq!(
            code(b"PK\x03\x04 and no end record at all"),
            "INVALID_ARCHIVE"
        );

        // ZIP64 keeps the real count in a record of its own.
        let mut zip64 = b"PK\x06\x06".to_vec();
        zip64.resize(24, 0);
        zip64.extend([9_000_000u64.to_le_bytes(), 9_000_000u64.to_le_bytes()].concat());
        zip64.resize(56, 0);
        zip64.extend(b"PK\x06\x07\0\0\0\0");
        zip64.extend(0u64.to_le_bytes());
        zip64.extend(1u32.to_le_bytes());
        zip64.extend(end(1, u32::MAX));
        assert_eq!(code(&zip64), "ARCHIVE_LIMIT_EXCEEDED");
    }

    #[test]
    fn rejects_corrupt_archives_and_bomb_limits() {
        let dir = tempfile::tempdir().unwrap();

        let bad_zip = dir.path().join("broken.zip");
        fs::write(&bad_zip, b"not a zip").unwrap();
        assert_eq!(
            list_archive_entries_sync(&bad_zip).unwrap_err().code,
            "INVALID_ARCHIVE"
        );

        let bad_tgz = dir.path().join("broken.tar.gz");
        fs::write(&bad_tgz, b"not a gzip").unwrap();
        assert_eq!(
            list_archive_entries_sync(&bad_tgz).unwrap_err().code,
            "INVALID_ARCHIVE"
        );

        let bad_tar = dir.path().join("broken.tar");
        fs::write(&bad_tar, vec![0x55u8; 512]).unwrap();
        assert_eq!(
            list_archive_entries_sync(&bad_tar).unwrap_err().code,
            "INVALID_ARCHIVE"
        );

        // Bomb limits on zip: entry count, single entry size, total uncompressed, preview size
        let zip_path = dir.path().join("many.zip");
        make_zip(
            &zip_path,
            &[
                ("a.txt", b"1234567890"),
                ("b.txt", b"1234567890"),
                ("c.txt", b"1234567890"),
            ],
        );
        let too_many = list_archive_entries_with_limits(
            &zip_path,
            ArchiveLimits {
                max_entries: 2,
                ..ArchiveLimits::default()
            },
        )
        .unwrap_err();
        assert_eq!(too_many.code, "ARCHIVE_LIMIT_EXCEEDED");

        let too_large_entry = list_archive_entries_with_limits(
            &zip_path,
            ArchiveLimits {
                max_entry_size: 5,
                ..ArchiveLimits::default()
            },
        )
        .unwrap_err();
        assert_eq!(too_large_entry.code, "ARCHIVE_LIMIT_EXCEEDED");

        let too_large_total = list_archive_entries_with_limits(
            &zip_path,
            ArchiveLimits {
                max_total_uncompressed: 25,
                ..ArchiveLimits::default()
            },
        )
        .unwrap_err();
        assert_eq!(too_large_total.code, "ARCHIVE_LIMIT_EXCEEDED");

        let preview_too_large = read_archive_entry_with_limits(
            &zip_path,
            "a.txt",
            ArchiveLimits {
                max_preview_bytes: 5,
                ..ArchiveLimits::default()
            },
        )
        .unwrap_err();
        assert_eq!(preview_too_large.code, "ENTRY_TOO_LARGE");

        // Gzip bomb defense: compressed zeroes inflate far past gz stream limit.
        let bomb_tar = make_tar_bytes(&[("zeros.txt", &vec![b'A'; 100_000])]);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&bomb_tar).unwrap();
        let bomb_tgz = dir.path().join("bomb.tar.gz");
        fs::write(&bomb_tgz, encoder.finish().unwrap()).unwrap();
        let bomb_err = list_archive_entries_with_limits(
            &bomb_tgz,
            ArchiveLimits {
                max_gz_stream_bytes: 8_192,
                ..ArchiveLimits::default()
            },
        )
        .unwrap_err();
        assert_eq!(bomb_err.code, "ARCHIVE_LIMIT_EXCEEDED");
    }
}
