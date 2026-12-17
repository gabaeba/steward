//! Discovery shared by the Linux host, WSL distros and macOS tool probing. Everything runs
//! through [`Exec`], so the same code serves a local host and `wsl.exe`.

use std::collections::BTreeMap;
use std::time::Instant;

use steward_core::version::Scheme;
use steward_core::{
    Capability, CapabilityStatus, Component, ComponentKind, DiskInfo, OsInfo, PathEntry, ecosystem,
};

use crate::exec::{Exec, sh};
use crate::langpkg;
use crate::tools::{self, Candidate};

/// Lists search-path directories and candidate executables. Reads directory entries only.
///
/// `$1` is `1` to skip Windows drive mounts (`/mnt/<letter>`), decided by the caller;
/// the remaining positional arguments are executable names. Output lines (tab separated):
/// `P <exists> <dir>` per PATH entry, `K 1 <dir>` per extra known dir, `S <count>` skipped
/// host dirs, `C <name> <path> <resolved>` per executable, then `END`.
pub const LOCATE_SCRIPT: &str = r#"# steward-locate
skip="$1"; shift
skipped=0
nl='
'
seen=''
found=''
add() {
  [ -n "$2" ] || return 0
  case "$nl$seen" in *"$nl$2$nl"*) return 0 ;; esac
  seen="$seen$2$nl"
  if [ "$skip" = 1 ]; then
    case "$2" in /mnt/[A-Za-z]|/mnt/[A-Za-z]/*) skipped=$((skipped + 1)); return 0 ;; esac
  fi
  if [ -d "$2" ]; then
    found="$found$2$nl"
    printf '%s\t1\t%s\n' "$1" "$2"
  elif [ "$1" = P ]; then
    printf 'P\t0\t%s\n' "$2"
  fi
}
set -f
IFS=:
for d in ${PATH-}; do add P "$d"; done
unset IFS
set +f
if [ -n "${HOME-}" ]; then
  for d in "$HOME/.cargo/bin" "$HOME/.local/bin" "$HOME/go/bin" "$HOME/.bun/bin" \
    "$HOME/.deno/bin" "$HOME/.volta/bin" "$HOME"/.nvm/versions/node/*/bin \
    "$HOME"/.local/share/fnm/node-versions/*/installation/bin \
    "$HOME"/.fnm/node-versions/*/installation/bin \
    "$HOME/Library/Application Support/fnm/node-versions"/*/installation/bin \
    "$HOME/.asdf/shims" "$HOME/.local/share/mise/shims" "$HOME/.pyenv/shims"; do
    add K "$d"
  done
fi
for d in /usr/local/go/bin /opt/homebrew/bin /usr/local/bin /home/linuxbrew/.linuxbrew/bin; do
  add K "$d"
done
printf 'S\t%s\n' "$skipped"
set -f
IFS=$nl
for d in $found; do
  for t in "$@"; do
    f="$d/$t"
    if [ -f "$f" ] && [ -x "$f" ]; then
      r=$(readlink -f -- "$f" 2>/dev/null) || r=''
      [ -n "$r" ] || r="$f"
      printf 'C\t%s\t%s\t%s\n' "$t" "$f" "$r"
    fi
  done
done
echo END
"#;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Located {
    /// PATH entries in order, including missing ones.
    pub path_entries: Vec<PathEntry>,
    /// Extra known dirs that exist (version-manager and package-manager bins).
    pub known_dirs: Vec<String>,
    pub skipped_host_dirs: usize,
    pub candidates: Vec<Candidate>,
}

pub fn parse_locate(text: &str) -> Result<Located, String> {
    let mut out = Located::default();
    let mut complete = false;
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            ["P", e, dir] => out.path_entries.push(PathEntry {
                dir: dir.to_string(),
                exists: *e == "1",
            }),
            ["K", _, dir] => out.known_dirs.push(dir.to_string()),
            ["S", n] => {
                out.skipped_host_dirs = n.parse().map_err(|_| format!("bad skip count {n:?}"))?
            }
            ["C", name, path, resolved] => out.candidates.push(Candidate {
                name: name.to_string(),
                path: path.to_string(),
                canonical: resolved.to_string(),
            }),
            ["END"] => complete = true,
            _ => {} // A path with an embedded newline produces a fragment; ignore it.
        }
    }
    if complete {
        Ok(out)
    } else {
        Err("locate output incomplete or unrecognized".into())
    }
}

/// `/etc/os-release` key/value pairs, with shell-style quotes removed.
pub fn parse_os_release(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.starts_with('#') {
                return None;
            }
            let (k, v) = l.split_once('=')?;
            if k.is_empty()
                || !k
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            {
                return None;
            }
            let v = v.trim();
            let v = if v.len() >= 2
                && (v.starts_with('"') && v.ends_with('"')
                    || v.starts_with('\'') && v.ends_with('\''))
            {
                v[1..v.len() - 1]
                    .replace("\\\"", "\"")
                    .replace("\\$", "$")
                    .replace("\\`", "`")
                    .replace("\\\\", "\\")
            } else {
                v.to_string()
            };
            Some((k.to_string(), v))
        })
        .collect()
}

/// `uname -srm` → (kernel, arch).
pub fn parse_uname(text: &str) -> Option<(String, String)> {
    let toks: Vec<&str> = text.split_whitespace().collect();
    if toks.len() < 3 {
        return None;
    }
    let (arch, kernel) = toks.split_last()?;
    Some((kernel.join(" "), arch.to_string()))
}

/// `sw_vers` → OsInfo for macOS.
pub fn parse_sw_vers(text: &str) -> Option<OsInfo> {
    let mut info = OsInfo {
        family: "macos".into(),
        ..Default::default()
    };
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim().to_string();
        match k.trim() {
            "ProductName" => info.name = v,
            "ProductVersion" => info.version = Some(v),
            "BuildVersion" => info.build = Some(v),
            _ => {}
        }
    }
    (!info.name.is_empty()).then_some(info)
}

/// `df -kP /` → the root filesystem. `fs` holds df's Filesystem column (the source device).
pub fn parse_df(text: &str) -> Option<DiskInfo> {
    let line = text.lines().skip(1).find(|l| !l.trim().is_empty())?;
    let t: Vec<&str> = line.split_whitespace().collect();
    if t.len() < 6 {
        return None;
    }
    let kib = |s: &str| s.parse::<u64>().ok().map(|v| v.saturating_mul(1024));
    Some(DiskInfo {
        mount: t[5..].join(" "),
        fs: t[0].to_string(),
        total_bytes: kib(t[1])?,
        available_bytes: kib(t[3])?,
        removable: false,
    })
}

/// A package whose ecosystem id is its name. Pacman, flatpak and snap versions have no
/// comparison scheme yet (`scheme` is `None`).
fn package(
    source: &str,
    ecosystem: &str,
    scheme: Option<Scheme>,
    key: String,
    name: &str,
    version: &str,
) -> Component {
    Component {
        key,
        kind: ComponentKind::Package,
        name: name.to_string(),
        version: (!version.is_empty()).then(|| version.to_string()),
        source: source.to_string(),
        install_hint: None,
        location: None,
        canonical: None,
        publisher: None,
        ecosystem: Some(ecosystem.to_string()),
        package_id: Some(name.to_string()),
        package_version: None,
        scheme,
    }
}

/// Parses line-oriented package output. Fails only when the output has content and not a
/// single line was recognized (wrong tool or garbage), so one odd line never hides the rest.
fn parse_lines(
    text: &str,
    mut row: impl FnMut(&str) -> Option<Option<Component>>,
) -> Result<Vec<Component>, String> {
    let mut out = Vec::new();
    let (mut seen, mut ok) = (0, 0);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        seen += 1;
        if let Some(c) = row(line) {
            ok += 1;
            out.extend(c);
        }
    }
    if seen > 0 && ok == 0 {
        Err(format!("unrecognized output ({seen} lines)"))
    } else {
        Ok(out)
    }
}

/// The source package and its version follow the binary fields: Debian and Ubuntu
/// advisories name source packages and source versions.
pub const DPKG_ARGS: &[&str] = &[
    "-W",
    "-f",
    "${Package}\t${Version}\t${Architecture}\t${db:Status-Abbrev}\t${source:Package}\t${source:Version}\n",
];

/// Installed (`ii`) packages from dpkg-query.
pub fn parse_dpkg(text: &str) -> Result<Vec<Component>, String> {
    parse_lines(text, |l| {
        match l.split('\t').collect::<Vec<_>>().as_slice() {
            [name, version, arch, status, src, src_version] if !name.is_empty() => {
                Some((status.trim() == "ii").then(|| {
                    let mut c = package(
                        "packages.dpkg",
                        ecosystem::DEB,
                        Some(Scheme::Debian),
                        format!("dpkg:{name}:{arch}"),
                        name,
                        version,
                    );
                    // dpkg too old for `source:Package` prints it empty: unknown, not the
                    // binary name, which would match the wrong advisories.
                    c.package_id = (!src.is_empty()).then(|| src.to_string());
                    if !src_version.is_empty() && src_version != version {
                        c.package_version = Some(src_version.to_string());
                    }
                    c
                }))
            }
            _ => None,
        }
    })
}

/// The epoch is printed only when the package has one (`%|EPOCH?{...}|`).
pub const RPM_ARGS: &[&str] = &[
    "-qa",
    "--queryformat",
    "%{NAME}\t%|EPOCH?{%{EPOCH}:}|%{VERSION}-%{RELEASE}\t%{ARCH}\n",
];

pub fn parse_rpm(text: &str) -> Result<Vec<Component>, String> {
    parse_lines(text, |l| {
        match l.split('\t').collect::<Vec<_>>().as_slice() {
            [name, version, arch] if !name.is_empty() => Some(Some(package(
                "packages.rpm",
                ecosystem::RPM,
                Some(Scheme::Rpm),
                format!("rpm:{name}:{arch}"),
                name,
                version,
            ))),
            _ => None,
        }
    })
}

pub fn parse_pacman(text: &str) -> Result<Vec<Component>, String> {
    parse_lines(text, |l| {
        match l.split_whitespace().collect::<Vec<_>>().as_slice() {
            [name, version] if version.contains('-') => Some(Some(package(
                "packages.pacman",
                ecosystem::PACMAN,
                None,
                format!("pacman:{name}"),
                name,
                version,
            ))),
            _ => None,
        }
    })
}

pub const FLATPAK_ARGS: &[&str] = &[
    "list",
    "--app",
    "--columns=application,version,branch,origin",
];

pub fn parse_flatpak(text: &str) -> Result<Vec<Component>, String> {
    parse_lines(text, |l| {
        match l.split('\t').collect::<Vec<_>>().as_slice() {
            [app, version, branch, origin] if app.contains('.') => Some(Some(Component {
                publisher: (!origin.is_empty()).then(|| format!("remote {origin}")),
                ..package(
                    "packages.flatpak",
                    ecosystem::FLATPAK,
                    None,
                    format!("flatpak:{app}//{branch}"),
                    app,
                    version,
                )
            })),
            _ => None,
        }
    })
}

pub fn parse_snap(text: &str) -> Result<Vec<Component>, String> {
    if text.trim_start().starts_with("No snaps") {
        return Ok(vec![]);
    }
    parse_lines(text, |l| {
        let t: Vec<&str> = l.split_whitespace().collect();
        match t.as_slice() {
            ["Name", "Version", ..] => Some(None),
            [name, version, rev, _tracking, publisher, ..]
                if rev.bytes().all(|b| b.is_ascii_digit()) =>
            {
                Some(Some(Component {
                    publisher: Some(publisher.trim_end_matches(['*', '✓', '✪']).to_string())
                        .filter(|p| p != "-"),
                    ..package(
                        "packages.snap",
                        ecosystem::SNAP,
                        None,
                        format!("snap:{name}"),
                        name,
                        version,
                    )
                }))
            }
            _ => None,
        }
    })
}

type Parser = fn(&str) -> Result<Vec<Component>, String>;

/// (capability id, helper executable, args, parser).
const PACKAGE_SOURCES: &[(&str, &str, &[&str], Parser)] = &[
    ("packages.dpkg", "dpkg-query", DPKG_ARGS, parse_dpkg),
    ("packages.rpm", "rpm", RPM_ARGS, parse_rpm),
    ("packages.pacman", "pacman", &["-Q"], parse_pacman),
    ("packages.flatpak", "flatpak", FLATPAK_ARGS, parse_flatpak),
    ("packages.snap", "snap", &["list"], parse_snap),
];

const OS_RELEASE_SCRIPT: &str = "cat /etc/os-release 2>/dev/null || cat /usr/lib/os-release";
const UNAME_SCRIPT: &str = "uname -srm";
const DF_SCRIPT: &str = "df -kP /";

/// A Linux host skips `/mnt/<drive>` only when it is really a WSL distro: a Microsoft kernel
/// or `WSL_DISTRO_NAME` set. A native Linux machine may legitimately keep tools under /mnt.
pub fn linux_host_skips_mounts(kernel_osrelease: &str, wsl_distro_name: Option<&str>) -> bool {
    kernel_osrelease.to_ascii_lowercase().contains("microsoft")
        || wsl_distro_name.is_some_and(|n| !n.is_empty())
}

#[derive(Debug, Clone, Copy)]
pub struct UnixOptions {
    /// Skip `/mnt/<drive>` dirs (Windows drives seen from WSL).
    pub skip_host_mounts: bool,
    pub macos: bool,
    /// Read the root filesystem with `df` (WSL; hosts use sysinfo instead).
    pub root_disk: bool,
}

#[derive(Debug, Default)]
pub struct UnixScan {
    pub os: Option<OsInfo>,
    pub capabilities: Vec<Capability>,
    pub components: Vec<Component>,
    pub path_entries: Vec<PathEntry>,
    pub root_disk: Option<DiskInfo>,
}

pub async fn discover<E: Exec>(exec: &E, opts: UnixOptions) -> UnixScan {
    let mut out = UnixScan::default();

    let t = Instant::now();
    let (os, cap) = os_info(exec, opts.macos).await;
    out.os = os;
    out.capabilities.push(cap.took(t));

    if opts.root_disk {
        let t = Instant::now();
        let disk = match sh(exec, DF_SCRIPT, &[]).await {
            Ok(o) if o.success() => {
                parse_df(&o.stdout_text()).ok_or_else(|| "unrecognized df output".to_string())
            }
            Ok(o) => Err(o.failure()),
            Err(e) => Err(e.to_string()),
        };
        let cap = match disk {
            Ok(d) => {
                out.root_disk = Some(d);
                Capability::new("resources", CapabilityStatus::Available)
                    .detail("root filesystem via df")
            }
            Err(e) => {
                Capability::new("resources", CapabilityStatus::Failed).detail(format!("df: {e}"))
            }
        };
        out.capabilities.push(cap.took(t));
    }

    let t = Instant::now();
    let mut flag_and_names = vec![if opts.skip_host_mounts { "1" } else { "0" }];
    flag_and_names.extend(tools::all_names());
    let located = match sh(exec, LOCATE_SCRIPT, &flag_and_names).await {
        Ok(o) if o.success() => parse_locate(&o.stdout_text()),
        Ok(o) => Err(o.failure()),
        Err(e) => Err(e.to_string()),
    };
    let located = match located {
        Ok(l) => l,
        Err(e) => {
            out.capabilities.push(
                Capability::new(tools::SOURCE, CapabilityStatus::Failed)
                    .detail(format!("locate step: {e}"))
                    .took(t),
            );
            let os_packages = if opts.macos {
                &PACKAGE_SOURCES[..0]
            } else {
                PACKAGE_SOURCES
            };
            for id in os_packages
                .iter()
                .map(|(id, ..)| *id)
                .chain(langpkg::CAPABILITIES)
            {
                out.capabilities.push(
                    Capability::new(id, CapabilityStatus::Skipped).detail("locate step failed"),
                );
            }
            return out;
        }
    };
    let probed = tools::probe(exec, tools::dedupe(located.candidates.clone()), true).await;
    let mut detail = vec!["search order: non-login PATH, then known dirs".to_string()];
    if located.skipped_host_dirs > 0 {
        detail.push(format!(
            "skipped {} Windows host dirs under /mnt",
            located.skipped_host_dirs
        ));
    }
    if !probed.failures.is_empty() {
        detail.push(format!(
            "not counted (probe failed): {}",
            probed.failures.join("; ")
        ));
    }
    out.capabilities.push(
        Capability::new(tools::SOURCE, CapabilityStatus::Available)
            .detail(detail.join("; "))
            .items(probed.components.len())
            .took(t),
    );
    // After the tools capability took its time, so its duration covers only the probes.
    let (lang_caps, lang_comps) = langpkg::discover(exec, &probed.components, true).await;
    out.components = probed.components;
    out.path_entries = located.path_entries;

    if !opts.macos {
        for (id, helper, args, parse) in PACKAGE_SOURCES {
            let t = Instant::now();
            let Some(c) = located.candidates.iter().find(|c| c.name == *helper) else {
                out.capabilities.push(
                    Capability::new(*id, CapabilityStatus::Unavailable)
                        .detail(format!("{helper} not found")),
                );
                continue;
            };
            let result = match exec.run(&c.path, args).await {
                Ok(o) if o.success() => parse(&o.stdout_text()),
                Ok(o) => Err(o.failure()),
                Err(e) => Err(e.to_string()),
            };
            let cap = match result {
                Ok(pkgs) => {
                    let cap = Capability::new(*id, CapabilityStatus::Available).items(pkgs.len());
                    out.components.extend(pkgs);
                    cap
                }
                Err(e) => Capability::new(*id, CapabilityStatus::Failed)
                    .detail(format!("{}: {e}", c.path)),
            };
            out.capabilities.push(cap.took(t));
        }
    }
    out.capabilities.extend(lang_caps);
    out.components.extend(lang_comps);
    out
}

async fn os_info<E: Exec>(exec: &E, macos: bool) -> (Option<OsInfo>, Capability) {
    let uname = match sh(exec, UNAME_SCRIPT, &[]).await {
        Ok(o) if o.success() => parse_uname(&o.stdout_text()),
        _ => None,
    };
    let base = if macos {
        match exec.run("/usr/bin/sw_vers", &[]).await {
            Ok(o) if o.success() => {
                parse_sw_vers(&o.stdout_text()).ok_or_else(|| "unrecognized sw_vers output".into())
            }
            Ok(o) => Err(o.failure()),
            Err(e) => Err(e.to_string()),
        }
    } else {
        match sh(exec, OS_RELEASE_SCRIPT, &[]).await {
            Ok(o) if o.success() => {
                let kv = parse_os_release(&o.stdout_text());
                match kv.get("PRETTY_NAME").or_else(|| kv.get("NAME")) {
                    Some(name) => Ok(OsInfo {
                        family: "linux".into(),
                        name: name.clone(),
                        version: kv.get("VERSION_ID").cloned(),
                        build: kv.get("BUILD_ID").cloned(),
                        ..Default::default()
                    }),
                    None => Err("os-release has no NAME".into()),
                }
            }
            Ok(o) => Err(o.failure()),
            Err(e) => Err(e.to_string()),
        }
    };
    match base {
        Ok(mut os) => {
            if let Some((kernel, arch)) = uname {
                os.kernel = Some(kernel);
                os.arch = Some(arch);
            }
            (Some(os), Capability::new("os", CapabilityStatus::Available))
        }
        Err(e) => (
            None,
            Capability::new("os", CapabilityStatus::Failed).detail(e),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(path: &str) -> String {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(path);
        String::from_utf8(std::fs::read(&p).unwrap()).unwrap()
    }

    #[test]
    fn parses_recorded_wsl_locate_output() {
        let l = parse_locate(&fixture("unix/locate-wsl-ubuntu.txt")).unwrap();
        assert!(
            l.skipped_host_dirs > 0,
            "Windows dirs must be skipped under WSL"
        );
        assert!(l.path_entries.iter().all(|e| !e.dir.starts_with("/mnt/")));
        assert!(l.candidates.iter().all(|c| !c.path.starts_with("/mnt/")));
        assert!(l.candidates.iter().any(|c| c.name == "dpkg-query"));
    }

    #[test]
    fn only_wsl_linux_hosts_skip_drive_mounts() {
        assert!(linux_host_skips_mounts(
            "6.18.58.1-microsoft-standard-WSL2\n",
            None
        ));
        assert!(linux_host_skips_mounts("6.6.0", Some("Ubuntu")));
        assert!(!linux_host_skips_mounts("6.12.4-arch1-1\n", None));
        assert!(!linux_host_skips_mounts("6.12.4-arch1-1\n", Some("")));
    }

    /// Runs the real locate script with a controlled PATH: `/mnt/<drive>` entries are skipped
    /// only when the caller passes `1`.
    #[cfg(unix)]
    #[test]
    fn locate_script_skips_drive_mounts_only_when_asked() {
        let home = std::env::temp_dir().join(format!("steward-locate-{}", std::process::id()));
        let bin = home.join("my bin");
        std::fs::create_dir_all(&bin).unwrap();
        let git = bin.join("git");
        std::fs::write(&git, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A drive-letter mount that does not exist even inside WSL, where /mnt/c does.
        let drive = "/mnt/q/steward-no-such-dir";
        let path = format!("{drive}:{}:/mnt/data/tools:/nonexistent", bin.display());
        let run = |flag: &str| {
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", LOCATE_SCRIPT, "sh", flag, "git", "node"])
                .env("PATH", &path)
                .env("HOME", &home)
                .output()
                .unwrap();
            assert!(out.status.success());
            parse_locate(&String::from_utf8_lossy(&out.stdout)).unwrap()
        };
        let wsl = run("1");
        assert_eq!(wsl.skipped_host_dirs, 1);
        let dirs: Vec<&str> = wsl.path_entries.iter().map(|e| e.dir.as_str()).collect();
        assert_eq!(
            dirs,
            [bin.to_str().unwrap(), "/mnt/data/tools", "/nonexistent"]
        );
        // Known system dirs (/usr/local/bin, /opt/homebrew/bin) may add real tools; check ours.
        let ours: Vec<&str> = wsl
            .candidates
            .iter()
            .map(|c| c.path.as_str())
            .filter(|p| p.starts_with(home.to_str().unwrap()))
            .collect();
        assert_eq!(ours, [git.to_str().unwrap()]);
        assert!(wsl.candidates.iter().all(|c| !c.path.starts_with("/mnt/")));

        let native = run("0");
        assert_eq!(native.skipped_host_dirs, 0);
        assert_eq!(native.path_entries[0].dir, drive);
        assert!(!native.path_entries[0].exists);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn locate_parser_requires_end_marker_and_ignores_fragments() {
        assert!(parse_locate("P\t1\t/usr/bin\n").is_err());
        assert!(parse_locate("garbage\n\u{0}\u{1}").is_err());
        let l = parse_locate("P\t1\t/usr/bin\nP\t0\t/nope\nfragment\nS\t0\nC\tgit\t/usr/bin/git\t/usr/bin/git\nEND\n").unwrap();
        assert_eq!(l.path_entries.len(), 2);
        assert!(!l.path_entries[1].exists);
        assert_eq!(l.candidates.len(), 1);
    }

    #[test]
    fn parses_os_release_and_uname() {
        let kv = parse_os_release(&fixture("unix/os-release-ubuntu-26.04.txt"));
        assert_eq!(kv.get("NAME").map(String::as_str), Some("Ubuntu"));
        assert_eq!(kv.get("VERSION_ID").map(String::as_str), Some("26.04"));
        let kv = parse_os_release(
            "# comment\nNAME='Fedora Linux'\nVERSION_ID=41\nPRETTY_NAME=\"Fedora \\\"X\\\"\"\nbad line\n",
        );
        assert_eq!(kv["NAME"], "Fedora Linux");
        assert_eq!(kv["PRETTY_NAME"], "Fedora \"X\"");
        let (kernel, arch) = parse_uname(&fixture("unix/uname-wsl.txt")).unwrap();
        assert!(kernel.starts_with("Linux ") && kernel.contains("microsoft"));
        assert_eq!(arch, "x86_64");
        assert_eq!(parse_uname("Darwin"), None);
    }

    #[test]
    fn parses_sw_vers() {
        let os = parse_sw_vers(&fixture("macos/sw_vers.txt")).unwrap();
        assert_eq!(
            (os.name.as_str(), os.version.as_deref(), os.build.as_deref()),
            ("macOS", Some("15.7.2"), Some("24G325"))
        );
        assert!(parse_sw_vers("garbage").is_none());
    }

    #[test]
    fn parses_df() {
        let d = parse_df(&fixture("unix/df-root-wsl.txt")).unwrap();
        assert_eq!(d.mount, "/");
        assert!(d.total_bytes > d.available_bytes && d.available_bytes > 0);
        assert!(parse_df("Filesystem 1024-blocks\nx y\n").is_none());
    }

    #[test]
    fn parses_dpkg_keeping_installed_only() {
        let pkgs = parse_dpkg(&fixture("unix/dpkg-query.txt")).unwrap();
        assert!(!pkgs.is_empty());
        assert!(
            pkgs.iter()
                .all(|p| p.key.starts_with("dpkg:") && p.version.is_some())
        );
        let src = pkgs.iter().find(|p| p.name == "bsdutils").unwrap();
        assert_eq!(
            (
                src.version.as_deref(),
                src.package_id.as_deref(),
                src.package_version.as_deref()
            ),
            (
                Some("1:2.41.3-3ubuntu2.4"),
                Some("util-linux"),
                Some("2.41.3-3ubuntu2.4")
            )
        );
        let same = pkgs.iter().find(|p| p.name == "bash").unwrap();
        assert_eq!(same.package_id.as_deref(), Some("bash"));
        assert_eq!(same.package_version, None, "same as the binary version");
        assert!(pkgs.iter().all(|p| p.scheme == Some(Scheme::Debian)));
        let mixed = "a\t1.0\tamd64\tii \ta\t1.0\nb\t2.0\tamd64\trc \tb\t2.0\n";
        let pkgs = parse_dpkg(mixed).unwrap();
        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].key, "dpkg:a:amd64");
        let old_dpkg = parse_dpkg("a\t1.0\tamd64\tii \t\t\n").unwrap();
        assert_eq!(
            (
                old_dpkg[0].package_id.as_deref(),
                old_dpkg[0].package_version.as_deref()
            ),
            (None, None)
        );
        // The Phase 1 four-field format is no longer recognized.
        assert!(parse_dpkg("a\t1.0\tamd64\tii \n").is_err());
        assert!(parse_dpkg("<html>not dpkg</html>\n").is_err());
        assert_eq!(parse_dpkg("").unwrap(), vec![]);
    }

    #[test]
    fn parses_rpm_pacman_flatpak_snap() {
        let rpm = parse_rpm(&fixture("unix/rpm-qa.txt")).unwrap();
        assert_eq!(rpm[0].key, "rpm:bash:x86_64");
        assert_eq!(rpm[0].version.as_deref(), Some("5.2.32-1.fc41"));
        let epoch = rpm.iter().find(|p| p.name == "openssl-libs").unwrap();
        assert_eq!(epoch.version.as_deref(), Some("1:3.2.2-9.fc41"));
        assert!(rpm.iter().all(|p| p.scheme == Some(Scheme::Rpm)));

        let pac = parse_pacman(&fixture("unix/pacman-Q.txt")).unwrap();
        assert_eq!(pac[0].key, "pacman:bash");
        assert_eq!(pac[0].version.as_deref(), Some("5.2.037-1"));

        let fp = parse_flatpak(&fixture("unix/flatpak-list.txt")).unwrap();
        assert_eq!(fp[0].key, "flatpak:org.mozilla.firefox//stable");
        assert_eq!(fp[0].publisher.as_deref(), Some("remote flathub"));

        let snap = parse_snap(&fixture("unix/snap-list.txt")).unwrap();
        assert!(
            snap.iter()
                .any(|s| s.key == "snap:firefox" && s.publisher.as_deref() == Some("mozilla"))
        );
        assert_eq!(
            parse_snap("No snaps are installed yet. Try 'snap install hello-world'.\n").unwrap(),
            vec![]
        );
        assert!(parse_snap("error: cannot communicate with server\n").is_err());
        assert!(parse_pacman("error: something\nwent wrong here\n").is_err());
    }
}
