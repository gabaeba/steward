//! macOS app bundles. Tools and OS info come from the shared unix discovery.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleInfo {
    pub name: String,
    pub version: Option<String>,
    /// `CFBundleIdentifier`.
    pub id: Option<String>,
}

/// Reads an `Info.plist` (XML or binary).
#[cfg(any(target_os = "macos", test))]
pub fn parse_info_plist(bytes: &[u8]) -> Option<BundleInfo> {
    let value = plist::Value::from_reader(std::io::Cursor::new(bytes)).ok()?;
    let dict = value.as_dictionary()?;
    let s = |k: &str| {
        dict.get(k)
            .and_then(|v| v.as_string())
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    Some(BundleInfo {
        name: s("CFBundleDisplayName").or_else(|| s("CFBundleName"))?,
        version: s("CFBundleShortVersionString").or_else(|| s("CFBundleVersion")),
        id: s("CFBundleIdentifier"),
    })
}

#[cfg(target_os = "macos")]
pub(crate) use imp::*;

#[cfg(target_os = "macos")]
mod imp {
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use steward_core::version::Scheme;
    use steward_core::{Capability, CapabilityStatus, Component, ComponentKind, ecosystem};

    use super::parse_info_plist;

    pub const APPS_SOURCE: &str = "apps.bundles";

    /// `.app` bundles in /Applications (plus one subfolder level, e.g. Utilities) and
    /// ~/Applications. Only each bundle's Info.plist is read.
    pub fn scan_bundles() -> (Vec<Component>, Capability) {
        let t = Instant::now();
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(Path::new(&home).join("Applications"));
        }
        let mut bundles = Vec::new();
        for root in roots {
            let Ok(entries) = std::fs::read_dir(&root) else {
                continue;
            };
            for e in entries.filter_map(Result::ok) {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "app") {
                    bundles.push(p);
                } else if e.file_type().is_ok_and(|t| t.is_dir())
                    && let Ok(sub) = std::fs::read_dir(&p)
                {
                    bundles.extend(
                        sub.filter_map(Result::ok)
                            .map(|s| s.path())
                            .filter(|s| s.extension().is_some_and(|x| x == "app")),
                    );
                }
            }
        }
        let mut unreadable = 0;
        let mut out = Vec::new();
        for b in bundles {
            let info = std::fs::read(b.join("Contents/Info.plist"))
                .ok()
                .and_then(|bytes| parse_info_plist(&bytes));
            let Some(info) = info else {
                unreadable += 1;
                continue;
            };
            let path = b.to_string_lossy().into_owned();
            out.push(Component {
                key: format!("bundle:{path}"),
                kind: ComponentKind::App,
                name: info.name,
                version: info.version,
                source: APPS_SOURCE.to_string(),
                install_hint: None,
                location: Some(path),
                canonical: None,
                publisher: None,
                ecosystem: Some(ecosystem::MACOS_BUNDLE.to_string()),
                package_id: info.id,
                package_version: None,
                scheme: Some(Scheme::Dotted),
                candidate: None,
            });
        }
        let mut cap = Capability::new(APPS_SOURCE, CapabilityStatus::Available).items(out.len());
        if unreadable > 0 {
            cap = cap.detail(format!(
                "{unreadable} bundle(s) without a readable Info.plist"
            ));
        }
        (out, cap.took(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/macos")
                .join(name),
        )
        .unwrap()
    }

    #[test]
    fn parses_xml_and_binary_info_plists() {
        let xml = parse_info_plist(&fixture("Info-xml.plist")).unwrap();
        assert_eq!(
            xml,
            BundleInfo {
                name: "Example App".into(),
                version: Some("2.4.1".into()),
                id: Some("com.example.app".into()),
            }
        );
        let bin = parse_info_plist(&fixture("Info-binary.plist")).unwrap();
        assert_eq!(
            (bin.name.as_str(), bin.version.as_deref(), bin.id.as_deref()),
            ("Binary Tool", Some("7.0"), Some("org.example.binary"))
        );
        assert!(parse_info_plist(b"not a plist").is_none());
        assert!(parse_info_plist(b"<?xml version=\"1.0\"?><plist><array/></plist>").is_none());
    }
}
