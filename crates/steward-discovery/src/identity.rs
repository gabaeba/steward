//! Machine identity. The raw platform id is hashed immediately and never stored.

use sha2::{Digest, Sha256};

use crate::exec::HostExec;

/// `sha256("steward-machine-v1:" + raw)`, hex, first 32 characters.
pub fn hash_machine_id(raw: &str) -> String {
    let digest = Sha256::digest(format!("steward-machine-v1:{}", raw.trim()).as_bytes());
    digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()[..32]
        .to_string()
}

/// `IOPlatformUUID` from `ioreg -rd1 -c IOPlatformExpertDevice`.
pub fn parse_ioreg_uuid(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == "\"IOPlatformUUID\"")
            .then(|| v.trim().trim_matches('"').to_string())
            .filter(|v| !v.is_empty())
    })
}

/// The platform's stable machine id: Windows MachineGuid, macOS IOPlatformUUID, Linux
/// /etc/machine-id (then /var/lib/dbus/machine-id).
pub async fn raw_machine_id(exec: &HostExec) -> Result<String, String> {
    #[cfg(windows)]
    {
        let _ = exec;
        crate::windows::machine_guid()
    }
    #[cfg(target_os = "macos")]
    {
        use crate::exec::Exec;
        let o = exec
            .run("/usr/sbin/ioreg", &["-rd1", "-c", "IOPlatformExpertDevice"])
            .await
            .map_err(|e| format!("ioreg: {e}"))?;
        parse_ioreg_uuid(&o.stdout_text()).ok_or_else(|| "ioreg: no IOPlatformUUID".to_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = exec;
        ["/etc/machine-id", "/var/lib/dbus/machine-id"]
            .iter()
            .find_map(|p| {
                std::fs::read_to_string(p)
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .ok_or_else(|| "no readable machine-id".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_salted_and_truncated() {
        let a = hash_machine_id("1234");
        assert_eq!(a.len(), 32);
        assert_eq!(a, hash_machine_id(" 1234\n"));
        assert_ne!(a, hash_machine_id("1235"));
        assert!(!a.contains("1234"));
        assert!(a.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn parses_ioreg_platform_uuid() {
        let text = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/macos/ioreg-platform.txt"),
        )
        .unwrap();
        assert_eq!(
            parse_ioreg_uuid(&text).as_deref(),
            Some("00000000-1111-2222-3333-444455556666")
        );
        assert_eq!(parse_ioreg_uuid("nothing"), None);
    }
}
