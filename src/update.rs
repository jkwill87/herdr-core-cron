//! Replaces hcc and the herdr-app mod with the latest GitHub release, downloaded with `curl`.

use crate::error::{Error, Result};
use crate::{paths, state};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The GitHub repo that publishes releases.
pub const REPO: &str = "jkwill87/herdr-core-cron";
/// The mod's folder name under `herdr-app/mods`.
pub const MOD_NAME: &str = "herdr-core-cron";

/// What [`run`] found and did.
#[derive(Debug, serde::Serialize)]
pub struct Outcome {
    /// The running version.
    pub current: String,
    /// The latest release's version.
    pub latest: String,
    /// Whether the latest release is newer than the running version.
    pub newer: bool,
    /// Whether the binary was replaced.
    pub updated: bool,
    /// Where the mod was installed, or why it was not.
    pub r#mod: Option<String>,
    /// Whether the daemon was restarted on the new binary.
    pub restarted: bool,
}

/// Checks for a newer release and installs it unless `check` is set.
pub fn run(check: bool, force: bool) -> Result<Outcome> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let tag = latest_tag()?;
    let latest = parse_tag(&tag)?;
    let newer = latest > parse_version(&current)?;
    let mut out = Outcome {
        current,
        latest: tag[1..].to_string(),
        newer,
        updated: false,
        r#mod: None,
        restarted: false,
    };
    if check || (!newer && !force) {
        return Ok(out);
    }

    let target = target(std::env::consts::OS, std::env::consts::ARCH)?;
    let asset = asset_name(target);
    let exe = std::env::current_exe()?.canonicalize()?;
    let dir = exe
        .parent()
        .ok_or_else(|| Error::new(format!("{} has no parent folder", exe.display())))?;
    let tmp = dir.join(format!(".hcc-update-{}", std::process::id()));
    fs::create_dir_all(&tmp)?;
    let result = install(&tag, &asset, &tmp, &exe);
    let _ = fs::remove_dir_all(&tmp);
    out.r#mod = result?;
    out.updated = true;
    out.restarted = restart_daemon(&exe)?;
    Ok(out)
}

fn install(tag: &str, asset: &str, tmp: &Path, exe: &Path) -> Result<Option<String>> {
    let sum = format!("{asset}.sha256");
    let base = format!("https://github.com/{REPO}/releases/download/{tag}");
    for name in [asset, &sum] {
        curl(&[
            "-o",
            &tmp.join(name).to_string_lossy(),
            &format!("{base}/{name}"),
        ])?;
    }
    verify(tmp, &sum)?;
    let status = Command::new("tar")
        .arg("xzf")
        .arg(tmp.join(asset))
        .arg("-C")
        .arg(tmp)
        .status()?;
    if !status.success() {
        return Err(Error::new(format!("tar could not extract {asset}")));
    }

    let root = tmp.join(asset.trim_end_matches(".tar.gz"));
    let new_exe = root.join("hcc");
    if !new_exe.is_file() {
        return Err(Error::new(format!("{asset} has no hcc binary")));
    }
    fs::set_permissions(&new_exe, fs::Permissions::from_mode(0o755))?;
    fs::rename(&new_exe, exe)?;
    install_mod(&root.join("mod"))
}

/// Checks the download against its `.sha256` file with whichever tool the host has.
fn verify(dir: &Path, sum: &str) -> Result<()> {
    for (prog, args) in [
        ("sha256sum", &["-c"][..]),
        ("shasum", &["-a", "256", "-c"][..]),
    ] {
        match Command::new(prog)
            .args(args)
            .arg(sum)
            .current_dir(dir)
            .output()
        {
            Ok(o) if o.status.success() => return Ok(()),
            Ok(o) => {
                return Err(Error::new(format!(
                    "checksum mismatch: {}",
                    String::from_utf8_lossy(&o.stdout).trim()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::new("neither sha256sum nor shasum is installed"))
}

/// Where herdr-app keeps mods, if herdr-app is set up on this machine.
pub fn mods_dir() -> Option<PathBuf> {
    let app = paths::config_home().join("herdr-app");
    app.is_dir().then(|| app.join("mods"))
}

/// Copies the release's mod over the installed one. A symlinked (dev) mod is left alone.
fn install_mod(src: &Path) -> Result<Option<String>> {
    let Some(mods) = mods_dir() else {
        return Ok(None);
    };
    if !src.is_dir() {
        return Err(Error::new("the release has no mod folder"));
    }
    let dest = mods.join(MOD_NAME);
    if dest.is_symlink() {
        return Ok(Some(format!(
            "{} is a symlink to a checkout; left as is",
            paths::tilde(&dest)
        )));
    }
    fs::create_dir_all(&mods)?;
    let staged = mods.join(format!(".{MOD_NAME}.new"));
    let old = mods.join(format!(".{MOD_NAME}.old"));
    let _ = fs::remove_dir_all(&staged);
    let _ = fs::remove_dir_all(&old);
    copy_dir(src, &staged)?;
    if dest.exists() {
        fs::rename(&dest, &old)?;
    }
    fs::rename(&staged, &dest)?;
    let _ = fs::remove_dir_all(&old);
    Ok(Some(paths::tilde(&dest)))
}

fn copy_dir(src: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let to = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

/// Restarts a running daemon on the new binary. `current_exe` can't be used to relaunch,
/// because on Linux it names the replaced file.
fn restart_daemon(exe: &Path) -> Result<bool> {
    if !state::daemon_running() {
        return Ok(false);
    }
    let status = Command::new(exe)
        .args(["daemon", "restart"])
        .stdout(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(Error::new(
            "updated, but the daemon did not restart; run `hcc daemon restart`",
        ));
    }
    Ok(true)
}

/// Reads the latest tag from where `releases/latest` redirects, avoiding the rate-limited API.
fn latest_tag() -> Result<String> {
    let url = format!("https://github.com/{REPO}/releases/latest");
    let end = curl(&["-I", "-o", "/dev/null", "-w", "%{url_effective}", &url])?;
    tag_from_url(end.trim()).ok_or_else(|| Error::new(format!("{REPO} has no releases yet")))
}

/// The tag in a `.../releases/tag/<tag>` URL.
pub fn tag_from_url(url: &str) -> Option<String> {
    let (_, tag) = url.rsplit_once("/releases/tag/")?;
    (!tag.is_empty()).then(|| tag.to_string())
}

fn curl(args: &[&str]) -> Result<String> {
    let output = Command::new("curl")
        .args(["-fsSL", "--proto", "=https"])
        .args(args)
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::new("curl is not installed")
            } else {
                e.into()
            }
        })?;
    if !output.status.success() {
        return Err(Error::new(format!(
            "download failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Parses a release tag such as `v1.2.3`.
pub fn parse_tag(tag: &str) -> Result<(u64, u64, u64)> {
    tag.strip_prefix('v')
        .and_then(|v| parse_version(v).ok())
        .ok_or_else(|| Error::new(format!("unexpected release tag: {tag:?}")))
}

/// Parses a `MAJOR.MINOR.PATCH` version made only of digits and dots.
pub fn parse_version(version: &str) -> Result<(u64, u64, u64)> {
    let invalid = || Error::new(format!("unexpected version: {version:?}"));
    let parts: Vec<&str> = version.split('.').collect();
    let [major, minor, patch] = parts.as_slice() else {
        return Err(invalid());
    };
    let num = |s: &str| {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        s.parse::<u64>().map_err(|_| invalid())
    };
    Ok((num(major)?, num(minor)?, num(patch)?))
}

/// The release target for a platform, matching `.github/workflows/release.yml`.
pub fn target(os: &str, arch: &str) -> Result<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-musl"),
        _ => Err(Error::new(format!(
            "no release build for {os}/{arch}; run `./install.sh --dev` from a checkout"
        ))),
    }
}

/// The release tarball for a target.
pub fn asset_name(target: &str) -> String {
    format!("hcc-{target}.tar.gz")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_parse_and_order() {
        assert_eq!(parse_tag("v0.2.0").unwrap(), (0, 2, 0));
        assert!(parse_version("0.10.0").unwrap() > parse_version("0.9.9").unwrap());
        assert!(parse_version(env!("CARGO_PKG_VERSION")).is_ok());
    }

    #[test]
    fn malformed_tags_are_rejected() {
        for tag in [
            "0.2.0",
            "v1.2",
            "v1.2.3.4",
            "v1.2.x",
            "v1.2.3; rm",
            "--foo",
            "v",
            "v1..3",
        ] {
            assert!(parse_tag(tag).is_err(), "{tag} should be rejected");
        }
    }

    #[test]
    fn targets_match_the_release_workflow() {
        assert_eq!(target("macos", "aarch64").unwrap(), "aarch64-apple-darwin");
        assert_eq!(
            target("linux", "x86_64").unwrap(),
            "x86_64-unknown-linux-musl"
        );
        assert!(target("macos", "x86_64").is_err());
        assert_eq!(
            asset_name("aarch64-apple-darwin"),
            "hcc-aarch64-apple-darwin.tar.gz"
        );
    }

    #[test]
    fn latest_tag_comes_from_the_redirect() {
        let url = "https://github.com/o/r/releases/tag/v0.1.0";
        assert_eq!(tag_from_url(url).as_deref(), Some("v0.1.0"));
        assert_eq!(tag_from_url("https://github.com/o/r/releases"), None);
        assert_eq!(tag_from_url("https://github.com/o/r/releases/tag/"), None);
    }

    #[test]
    fn mod_copy_replaces_the_old_folder() {
        let base = std::env::temp_dir().join(format!("hcc-mod-test-{}", std::process::id()));
        let src = base.join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("main.js"), "new").unwrap();
        fs::write(src.join("sub/a.svg"), "svg").unwrap();
        let dest = base.join("dest");
        copy_dir(&src, &dest).unwrap();
        assert_eq!(fs::read_to_string(dest.join("main.js")).unwrap(), "new");
        assert_eq!(fs::read_to_string(dest.join("sub/a.svg")).unwrap(), "svg");
        fs::remove_dir_all(&base).unwrap();
    }
}
