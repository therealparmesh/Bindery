//! Collect third-party notices from the dependency graph used for a native build.

use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) fn host_target() -> Result<String, String> {
    let out = Command::new("rustc")
        .arg("-vV")
        .output()
        .map_err(|e| format!("failed to run rustc -vV: {e}"))?;
    if !out.status.success() {
        return Err("rustc -vV failed".into());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find_map(|line| line.strip_prefix("host: ").map(str::trim))
        .map(str::to_owned)
        .ok_or_else(|| "could not determine rustc host target".into())
}

fn collect_license_files(dir: &Path, pkg: &Value) -> io::Result<BTreeSet<PathBuf>> {
    let mut files = BTreeSet::new();
    let markers = [
        "LICENSE",
        "LICENCE",
        "COPYING",
        "COPYRIGHT",
        "NOTICE",
        "UNLICENSE",
    ];
    let mut pending = vec![dir.to_owned()];
    while let Some(folder) = pending.pop() {
        let assets = folder != dir;
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name().to_string_lossy().to_ascii_uppercase();
            if kind.is_dir() && (assets || name == "ASSETS") {
                pending.push(entry.path());
            } else if markers.iter().any(|m| {
                if assets {
                    name.contains(m)
                } else {
                    name.starts_with(m)
                }
            }) && (kind.is_file()
                || (kind.is_symlink() && fs::metadata(entry.path()).is_ok_and(|m| m.is_file())))
            {
                files.insert(entry.path());
            }
        }
    }
    if let Some(license_file) = pkg["license_file"].as_str().filter(|s| !s.is_empty()) {
        files.insert(dir.join(license_file));
    }
    if pkg["source"]
        .as_str()
        .is_some_and(|s| s.starts_with("git+"))
    {
        for d in dir.ancestors() {
            if d.join(".git").try_exists()? {
                for name in ["LICENSE", "THIRD_PARTY_NOTICES.md"] {
                    let path = d.join(name);
                    if path.try_exists()? {
                        files.insert(path);
                    }
                }
                break;
            }
        }
    }
    Ok(files)
}

fn is_vendored_manifest(rust_dir: &Path, canon_rust: &Path, manifest: &Path) -> bool {
    manifest
        .strip_prefix(rust_dir)
        .or_else(|_| manifest.strip_prefix(canon_rust))
        .ok()
        .is_some_and(|rel| rel.components().any(|c| c.as_os_str() == "vendor"))
}

pub(crate) fn write_notices(
    rust_dir: &Path,
    destination: &Path,
    target: Option<&str>,
    offline: bool,
) -> Result<(), String> {
    let target = match target {
        Some(t) => t.to_owned(),
        None => host_target()?,
    };
    let manifest = rust_dir.join("desktop/Cargo.toml");
    let mut cmd = Command::new("cargo");
    cmd.args(["metadata", "--locked"]);
    if offline {
        cmd.arg("--offline");
    }
    let raw = cmd
        .args([
            "--format-version",
            "1",
            "--filter-platform",
            &target,
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
        .map_err(|e| format!("failed to run cargo metadata: {e}"))?;
    if !raw.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&raw.stderr)
        ));
    }
    let graph: Value = serde_json::from_slice(&raw.stdout).map_err(|e| e.to_string())?;
    let mut nodes: HashMap<&str, &Value> = HashMap::new();
    if let Some(arr) = graph["resolve"]["nodes"].as_array() {
        for n in arr {
            if let Some(id) = n["id"].as_str() {
                nodes.insert(id, n);
            }
        }
    }
    let root = graph["resolve"]["root"]
        .as_str()
        .ok_or("cargo metadata missing resolve.root")?;
    let mut active = VecDeque::from([root]);
    let mut used = HashSet::new();
    while let Some(key) = active.pop_front() {
        if !used.insert(key) {
            continue;
        }
        if let Some(node) = nodes.get(key)
            && let Some(deps) = node["deps"].as_array()
        {
            for dep in deps {
                let non_dev = dep["dep_kinds"]
                    .as_array()
                    .is_some_and(|ks| ks.iter().any(|k| k["kind"].as_str() != Some("dev")));
                if non_dev && let Some(pkg) = dep["pkg"].as_str() {
                    active.push_back(pkg);
                }
            }
        }
    }

    let canon_rust = fs::canonicalize(rust_dir).unwrap_or_else(|_| rust_dir.to_path_buf());
    let mut packages: Vec<&Value> = graph["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| {
            p["id"].as_str().is_some_and(|id| used.contains(id))
                && (!p["source"].is_null()
                    || p["manifest_path"].as_str().is_some_and(|mp| {
                        is_vendored_manifest(rust_dir, &canon_rust, Path::new(mp))
                    }))
        })
        .collect();
    packages.sort_by(|a, b| {
        (
            a["name"].as_str().unwrap_or(""),
            a["version"].as_str().unwrap_or(""),
            a["id"].as_str().unwrap_or(""),
        )
            .cmp(&(
                b["name"].as_str().unwrap_or(""),
                b["version"].as_str().unwrap_or(""),
                b["id"].as_str().unwrap_or(""),
            ))
    });

    let mut out = fs::File::create(destination).map_err(|e| e.to_string())?;
    let copyright = rust_dir.join("../COPYRIGHT");
    let credits = fs::read_to_string(&copyright)
        .map_err(|e| format!("failed to read {}: {e}", copyright.display()))?;
    writeln!(out, "{credits}\nBindery dependency notices\n").map_err(|e| e.to_string())?;
    writeln!(
        out,
        "Ebook Metadata Repair — Parmesh, https://github.com/therealparmesh/calibre-plugins"
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "XTEINK — XTEINK Calibre plugin contributors, https://github.com/therealparmesh/calibre-plugins"
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "Kindle hi-res covers 0.5.1 — Leonardo Brondani Schenkel, GPL-3.0, https://github.com/lbschenkel/calibre-amazon-hires-covers"
    )
    .map_err(|e| e.to_string())?;

    let mut copied = HashSet::new();
    for pkg in packages {
        writeln!(
            out,
            "{} {} {} {}",
            pkg["name"].as_str().unwrap_or(""),
            pkg["version"].as_str().unwrap_or(""),
            pkg["license"].as_str().unwrap_or(""),
            pkg["repository"].as_str().unwrap_or(""),
        )
        .map_err(|e| e.to_string())?;
        if let Some(manifest_path) = pkg["manifest_path"].as_str()
            && let Some(dir) = Path::new(manifest_path).parent()
        {
            let files = collect_license_files(dir, pkg)
                .map_err(|e| format!("failed to collect notices in {}: {e}", dir.display()))?;
            for file in files {
                let bytes = fs::read(&file)
                    .map_err(|e| format!("failed to read {}: {e}", file.display()))?;
                if !copied.contains(&bytes) {
                    let data = String::from_utf8_lossy(&bytes);
                    let fname = file
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("LICENSE");
                    writeln!(out, "{fname}\n{data}").map_err(|e| e.to_string())?;
                    copied.insert(bytes);
                }
            }
        }
        writeln!(out).map_err(|e| e.to_string())?;
    }

    let extra = rust_dir.join("formats/assets/Inter-LICENSE.txt");
    let data = fs::read_to_string(&extra)
        .map_err(|e| format!("failed to read {}: {e}", extra.display()))?;
    writeln!(out, "{data}").map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_include_variant_spellings_and_nested_assets() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::create_dir_all(dir.join("assets/fonts")).unwrap();
        let expected = [
            "LICENCE.md",
            "COPYRIGHT",
            "license-MIT",
            "assets/fonts/Inter-License.txt",
            "terms.txt",
        ]
        .map(|name| dir.join(name));
        for file in &expected {
            fs::write(file, "Terms").unwrap();
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir, dir.join("assets/parent")).unwrap();
            std::os::unix::fs::symlink(dir.join("missing-target"), dir.join("LICENSE-broken"))
                .unwrap();
        }
        let pkg = serde_json::json!({"license_file": "terms.txt"});
        assert_eq!(
            collect_license_files(dir, &pkg).unwrap(),
            BTreeSet::from(expected.clone())
        );
        // Empty license_file does not insert the directory itself.
        let empty_pkg = serde_json::json!({"license_file": ""});
        let without_terms: BTreeSet<_> = expected
            .into_iter()
            .filter(|p| p != &dir.join("terms.txt"))
            .collect();
        assert_eq!(
            collect_license_files(dir, &empty_pkg).unwrap(),
            without_terms
        );
        assert!(collect_license_files(&dir.join("missing"), &pkg).is_err());
    }

    #[test]
    fn write_notices_includes_vendored_mtp_rs() {
        let rust_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("packager must live under rust/");
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("Third-party notices.txt");
        write_notices(rust_dir, &dest, None, true).unwrap();
        let notices = fs::read_to_string(&dest).unwrap();
        assert!(
            notices.contains("mtp-rs "),
            "expected vendored mtp-rs crate in generated third-party notices"
        );
    }

    #[test]
    fn is_vendored_manifest_ignores_parent_vendor_directory() {
        let dir = tempfile::tempdir().unwrap();
        let checkout_rust = dir.path().join("vendor").join("bindery").join("rust");
        fs::create_dir_all(checkout_rust.join("desktop")).unwrap();
        fs::create_dir_all(checkout_rust.join("devices/vendor/mtp-rs")).unwrap();
        let canon_rust = fs::canonicalize(&checkout_rust).unwrap_or_else(|_| checkout_rust.clone());

        // First-party crate under a parent folder named `vendor` is NOT third-party.
        assert!(!is_vendored_manifest(
            &checkout_rust,
            &canon_rust,
            &checkout_rust.join("desktop/Cargo.toml"),
        ));
        assert!(!is_vendored_manifest(
            &checkout_rust,
            &canon_rust,
            &canon_rust.join("desktop/Cargo.toml"),
        ));

        // Vendored third-party crate inside `rust/` IS detected via raw or canonical path.
        assert!(is_vendored_manifest(
            &checkout_rust,
            &canon_rust,
            &checkout_rust.join("devices/vendor/mtp-rs/Cargo.toml"),
        ));
        assert!(is_vendored_manifest(
            &checkout_rust,
            &canon_rust,
            &canon_rust.join("devices/vendor/mtp-rs/Cargo.toml"),
        ));
    }
}
