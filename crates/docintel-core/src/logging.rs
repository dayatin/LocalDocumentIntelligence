//! Privacy-preserving redacted structured logging and `tracing` subscriber (`REQ-ARCH-005`, `REQ-SEC-004`).

use std::collections::VecDeque;
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

const MAX_LOG_MESSAGE_LEN: usize = 512;

/// Wrapper for document text that NEVER emits raw text in `Display` or `Debug`.
pub struct RedactedText<'a>(pub &'a str);

impl fmt::Display for RedactedText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<redacted-text:bytes={}>", self.0.len())
    }
}

impl fmt::Debug for RedactedText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Wrapper for filesystem paths that strips directory components and filenames,
/// emitting only `<redacted-path:ext=...>` so user identities never leak into logs.
pub struct RedactedPath<'a>(pub &'a Path);

impl fmt::Display for RedactedPath<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.extension().and_then(|ext| ext.to_str()) {
            Some(ext) if !ext.is_empty() => write!(f, "<redacted-path:ext=.{ext}>"),
            _ => f.write_str("<redacted-path:no-ext>"),
        }
    }
}

impl fmt::Debug for RedactedPath<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Scrubs OS filesystem paths across Windows/POSIX/Android/iOS/UNC/URI forms and truncates overly long strings.
pub fn sanitize_log_message(raw: &str) -> String {
    let mut sanitized = String::with_capacity(raw.len().min(MAX_LOG_MESSAGE_LEN));
    for token in raw.split_whitespace() {
        if !sanitized.is_empty() {
            sanitized.push(' ');
        }
        if contains_sensitive_path(token) {
            // Preserve non-path key prefix if formatted like `key=C:\Users\...`
            if let Some((k, v)) = token.split_once('=') {
                if looks_like_sensitive_path(v) && !k.is_empty() && k.len() <= 32 {
                    sanitized.push_str(k);
                    sanitized.push_str("=<redacted-path>");
                } else {
                    sanitized.push_str("<redacted-path>");
                }
            } else {
                sanitized.push_str("<redacted-path>");
            }
        } else {
            sanitized.push_str(token);
        }
        if sanitized.len() >= MAX_LOG_MESSAGE_LEN {
            sanitized.truncate(MAX_LOG_MESSAGE_LEN);
            break;
        }
    }
    sanitized
}

fn contains_sensitive_path(token: &str) -> bool {
    if looks_like_sensitive_path(token) {
        return true;
    }
    if let Some((_, rhs)) = token.split_once('=') {
        return looks_like_sensitive_path(rhs);
    }
    false
}

fn looks_like_sensitive_path(token: &str) -> bool {
    let trimmed = token.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';'
        )
    });
    let no_uri = if let Some(after) = trimmed.strip_prefix("file://") {
        // On Windows `file:///C:/...` has an extra leading slash before the drive letter;
        // on POSIX `file:///home/...` keeps the leading slash for `/home/...`.
        let after_bytes = after.as_bytes();
        if after_bytes.len() >= 3
            && after_bytes[0] == b'/'
            && after_bytes[1].is_ascii_alphabetic()
            && after_bytes[2] == b':'
        {
            &after[1..]
        } else {
            after
        }
    } else {
        trimmed.strip_prefix("\\\\?\\").unwrap_or(trimmed)
    };
    let lower = no_uri.to_ascii_lowercase();

    // Any Windows drive-letter path (`C:\...`, `D:/...`, etc.) or UNC share (`\\server\...`)
    let bytes = lower.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if trimmed.starts_with("\\\\") && trimmed.len() > 2 {
        return true;
    }

    // POSIX / Android / iOS absolute user or app-private paths
    lower.starts_with("/users/")
        || lower.starts_with("/home/")
        || lower.starts_with("/var/")
        || lower.starts_with("/private/var/")
        || lower.starts_with("/tmp/")
        || lower.starts_with("/storage/")
        || lower.starts_with("/sdcard/")
        || lower.starts_with("/data/")
        || lower.starts_with("/mnt/")
        || lower.starts_with("/volumes/")
}

/// Structured redacted log entry stored in [`RedactedLogBuffer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactedLogEntry {
    /// Log severity (`TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR`).
    pub level: String,
    /// Rust module/target emitting the event.
    pub target: String,
    /// Redacted message body.
    pub message: String,
    /// Additional redacted key/value fields.
    pub fields: Vec<(String, String)>,
}

/// Bounded in-memory ring buffer capturing structured redacted logs with zero network egress.
#[derive(Debug, Clone)]
pub struct RedactedLogBuffer {
    capacity: usize,
    entries: Arc<Mutex<VecDeque<RedactedLogEntry>>>,
}

impl RedactedLogBuffer {
    /// Creates a bounded log buffer holding at most `capacity.max(1)` entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: Arc::new(Mutex::new(VecDeque::with_capacity(capacity.clamp(1, 256)))),
        }
    }

    /// Appends a redacted entry, evicting the oldest entry if at capacity.
    pub fn push(&self, entry: RedactedLogEntry) {
        if let Ok(mut guard) = self.entries.lock() {
            if guard.len() >= self.capacity {
                guard.pop_front();
            }
            guard.push_back(entry);
        }
    }

    /// Returns a snapshot of all currently buffered redacted entries.
    pub fn snapshot(&self) -> Vec<RedactedLogEntry> {
        self.entries
            .lock()
            .map(|guard| guard.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Clears all buffered entries.
    pub fn clear(&self) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.clear();
        }
    }
}

/// `tracing::Subscriber` writing redacted events into a [`RedactedLogBuffer`].
#[derive(Debug)]
pub struct RedactedTracingSubscriber {
    min_level: Level,
    buffer: RedactedLogBuffer,
    next_span_id: AtomicU64,
}

impl RedactedTracingSubscriber {
    /// Creates a subscriber filtering below `min_level` and recording into `buffer`.
    pub fn new(min_level: Level, buffer: RedactedLogBuffer) -> Self {
        Self {
            min_level,
            buffer,
            next_span_id: AtomicU64::new(1),
        }
    }

    /// Returns a clone of the backing log buffer.
    pub fn buffer(&self) -> RedactedLogBuffer {
        self.buffer.clone()
    }
}

struct RedactedFieldVisitor {
    message: String,
    fields: Vec<(String, String)>,
}

impl RedactedFieldVisitor {
    fn new() -> Self {
        Self {
            message: String::new(),
            fields: Vec::new(),
        }
    }
}

impl Visit for RedactedFieldVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let rendered = format!("{value:?}");
        let trimmed = rendered.trim_matches('"');
        let clean = sanitize_log_message(trimmed);
        if field.name() == "message" {
            self.message = clean;
        } else {
            self.fields.push((field.name().to_string(), clean));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        let clean = sanitize_log_message(value);
        if field.name() == "message" {
            self.message = clean;
        } else {
            self.fields.push((field.name().to_string(), clean));
        }
    }
}

impl Subscriber for RedactedTracingSubscriber {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() <= self.min_level
    }

    fn new_span(&self, _span: &Attributes<'_>) -> Id {
        let id = self.next_span_id.fetch_add(1, Ordering::Relaxed);
        Id::from_u64(id)
    }

    fn record(&self, _span: &Id, _values: &Record<'_>) {}

    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

    fn event(&self, event: &Event<'_>) {
        if !self.enabled(event.metadata()) {
            return;
        }
        let mut visitor = RedactedFieldVisitor::new();
        event.record(&mut visitor);
        self.buffer.push(RedactedLogEntry {
            level: event.metadata().level().as_str().to_string(),
            target: event.metadata().target().to_string(),
            message: visitor.message,
            fields: visitor.fields,
        });
    }

    fn enter(&self, _span: &Id) {}

    fn exit(&self, _span: &Id) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacted_wrappers_and_tracing_subscriber_strip_sensitive_content() {
        let secret_text = "Confidential medical diagnosis for John Doe";
        let secret_path = Path::new(r"C:\Users\alice\Documents\passport_scan.pdf");

        assert_eq!(
            format!("{}", RedactedText(secret_text)),
            "<redacted-text:bytes=43>"
        );
        assert_eq!(
            format!("{:?}", RedactedText(secret_text)),
            "<redacted-text:bytes=43>"
        );
        assert_eq!(
            format!("{}", RedactedPath(secret_path)),
            "<redacted-path:ext=.pdf>"
        );
        assert_eq!(
            format!("{:?}", RedactedPath(Path::new("/home/alice/noext"))),
            "<redacted-path:no-ext>"
        );

        let buffer = RedactedLogBuffer::new(2);
        let subscriber = RedactedTracingSubscriber::new(Level::INFO, buffer.clone());

        tracing::subscriber::with_default(subscriber, || {
            tracing::debug!("debug ignored at INFO level");
            tracing::info!(
                doc_id = "doc-1",
                file = %RedactedPath(secret_path),
                "opening file C:\\Users\\alice\\secret.pdf for job"
            );
            tracing::warn!(
                excerpt = %RedactedText(secret_text),
                "ocr uncertainty detected"
            );
            tracing::error!("error on /home/bob/tax_return.pdf");
        });

        let entries = buffer.snapshot();
        // Capacity = 2 evicted the first INFO entry, retaining WARN and ERROR
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].level, "WARN");
        assert_eq!(entries[1].level, "ERROR");
        assert!(!entries[1].message.contains("bob"));
        assert!(!entries[1].message.contains("tax_return"));
        assert!(entries[1].message.contains("<redacted-path>"));

        let joined = format!("{entries:?}");
        assert!(!joined.contains("Confidential"));
        assert!(!joined.contains("alice"));
        assert!(!joined.contains("passport_scan"));

        buffer.clear();
        assert!(buffer.snapshot().is_empty());
    }

    #[test]
    fn sanitize_log_message_redacts_windows_extended_unc_key_value_and_mobile_paths() {
        let samples = [
            r#"failed opening \\?\D:\Confidential\ClientTax2026.pdf for scan"#,
            r#"path="E:\CanarySecret\contract.docx", status=err"#,
            r"uri=file:///storage/emulated/0/Download/passport.png",
            r"cache=\\fileserver\private_docs\nda.pdf",
            r"temp=/private/var/mobile/Containers/secret_scan.jpg",
        ];
        for s in samples {
            let out = sanitize_log_message(s);
            assert!(out.contains("<redacted-path>"), "not redacted: {out}");
            for needle in [
                "Confidential",
                "ClientTax2026",
                "CanarySecret",
                "contract.docx",
                "passport.png",
                "private_docs",
                "secret_scan",
            ] {
                assert!(
                    !out.contains(needle),
                    "canary '{needle}' leaked in log: {out}"
                );
            }
        }
    }
}
