use std::io;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "macos")]
const MACOS_QUARANTINE_ATTRIBUTE: &str = "com.apple.quarantine";

#[cfg(any(test, target_os = "macos"))]
fn macos_quarantine_value(unix_seconds: u64) -> String {
    format!("0081;{unix_seconds:x};Stoke;")
}

#[cfg(target_os = "macos")]
fn is_quarantine_value(value: &[u8]) -> bool {
    let Ok(value) = std::str::from_utf8(value) else {
        return false;
    };
    let mut fields = value.split(';');
    let Some(flags) = fields.next() else {
        return false;
    };
    let Some(timestamp) = fields.next() else {
        return false;
    };
    let Some(agent) = fields.next() else {
        return false;
    };
    flags.len() == 4
        && flags.bytes().all(|byte| byte.is_ascii_hexdigit())
        && !timestamp.is_empty()
        && timestamp.bytes().all(|byte| byte.is_ascii_hexdigit())
        && !agent.is_empty()
}

/// Marks an attachment file as quarantined on macOS.
pub fn quarantine_attachment(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "attachment is not a regular file",
            ));
        }
        if xattr::get(path, MACOS_QUARANTINE_ATTRIBUTE)?
            .as_deref()
            .is_some_and(is_quarantine_value)
        {
            return Ok(());
        }
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs();
        xattr::set(
            path,
            MACOS_QUARANTINE_ATTRIBUTE,
            macos_quarantine_value(timestamp).as_bytes(),
        )?;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarantine_value_uses_the_download_format() {
        assert_eq!(macos_quarantine_value(0x6500_0000), "0081;65000000;Stoke;");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quarantine_attribute_is_written_to_an_inert_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, b"inert test fixture").unwrap();

        quarantine_attachment(&file).unwrap();

        let value = xattr::get(&file, MACOS_QUARANTINE_ATTRIBUTE)
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&value).starts_with("0081;"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn existing_quarantine_metadata_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, b"inert test fixture").unwrap();
        let original = b"0083;65000000;Safari;00000000-0000-0000-0000-000000000000";
        xattr::set(&file, MACOS_QUARANTINE_ATTRIBUTE, original).unwrap();

        quarantine_attachment(&file).unwrap();

        assert_eq!(
            xattr::get(&file, MACOS_QUARANTINE_ATTRIBUTE)
                .unwrap()
                .as_deref(),
            Some(original.as_slice())
        );
    }
}
