//! The release steps as release.yml runs them: `sums`, tools/ci/sign_release.sh (OpenSSL), `verify`.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use sunrise_release_sign::{SIGNATURE, SIGNATURE_V2, SUMS, SigningKey, trusted_keys};

const TAG: &str = "v2026.10.19";

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sunrise-release-sign-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("sunrise-linux-x86_64.tar.gz"), b"linux build").unwrap();
    std::fs::write(dir.join("sunrise-windows-x64.zip"), b"windows build").unwrap();
    let sums = sunrise_release_sign::sums_file(&[
        (
            "sunrise-linux-x86_64.tar.gz".into(),
            sunrise_release_sign::sha256_hex(b"linux build"),
        ),
        (
            "sunrise-windows-x64.zip".into(),
            sunrise_release_sign::sha256_hex(b"windows build"),
        ),
    ]);
    std::fs::write(dir.join(SUMS), sums).unwrap();
    dir
}

fn tool(args: &[&str], paths: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sunrise-release-sign"))
        .args(args)
        .args(paths)
        .output()
        .unwrap()
}

fn verify(dir: &Path, extra: &[&str]) -> Output {
    let mut args = vec!["verify", "--tag", TAG];
    args.extend(extra);
    tool(&args, &[dir])
}

/// An OpenSSL 3+ (CI uses OpenSSL 3; local Linux may ship OpenSSL 4), or None without one.
fn openssl() -> Option<String> {
    [
        "openssl",
        "/opt/homebrew/opt/openssl@3/bin/openssl",
        "/usr/local/opt/openssl@3/bin/openssl",
    ]
    .into_iter()
    .find(|o| {
        Command::new(o)
            .arg("version")
            .output()
            .is_ok_and(|v| v.stdout.starts_with(b"OpenSSL 3") || v.stdout.starts_with(b"OpenSSL 4"))
    })
    .map(String::from)
}

fn sign_script(dir: &Path, env: &[(&str, &str)]) -> Output {
    sign_script_for(TAG, dir, env)
}

fn sign_script_for(tag: &str, dir: &Path, env: &[(&str, &str)]) -> Output {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/ci/sign_release.sh");
    let mut cmd = Command::new("bash");
    cmd.arg(script)
        .arg(tag)
        .arg(dir.join("sunrise-linux-x86_64.tar.gz"))
        .arg(dir.join("sunrise-windows-x64.zip"))
        .env_remove("RELEASE_SIGNING_KEY")
        .env_remove("RELEASE_SIGNING_KEY_NEXT");
    cmd.env("OPENSSL", openssl().unwrap());
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

#[test]
#[ignore = "daily"]
fn a_signature_made_like_openssls_checks_and_tampering_fails() {
    let dir = folder("lib");
    let (key, _) = SigningKey::generate().unwrap();
    let sums = std::fs::read(dir.join(SUMS)).unwrap();
    std::fs::write(dir.join(SIGNATURE), key.sign(TAG, &sums) + "\n").unwrap();
    assert!(
        verify(&dir, &["--key", &key.public_base64()])
            .status
            .success()
    );
    std::fs::write(dir.join("sunrise-windows-x64.zip"), b"tampered").unwrap();
    let out = verify(&dir, &["--key", &key.public_base64()]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("doesn't match its signed checksum"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn unsigned_releases_go_out_only_until_a_key_is_listed() {
    let dir = folder("unsigned");
    assert_eq!(
        verify(&dir, &["--publishing"]).status.success(),
        trusted_keys().is_empty()
    );
    assert!(!verify(&dir, &[]).status.success());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn the_openssl_script_signs_what_the_launcher_checks() {
    // The script runs on Linux runners only (the `sign` jobs of launcher.yml and nightly-build.yml).
    // On Windows, Command finds System32's bash (WSL's) before the one on PATH.
    if cfg!(windows) || openssl().is_none() {
        eprintln!("skipped: tools/ci/sign_release.sh is tested on Linux (bash, OpenSSL 3)");
        return;
    }
    // A dry run: a throwaway key, its public key for the check.
    let dir = folder("ephemeral");
    std::fs::remove_file(dir.join(SUMS)).unwrap(); // the script writes its own
    let out = sign_script(&dir, &[("EPHEMERAL", "yes")]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let key = std::fs::read_to_string(dir.join("ephemeral.pub")).unwrap();
    assert!(verify(&dir, &["--key", key.trim()]).status.success());
    std::fs::remove_dir_all(dir).unwrap();

    // A release: both secrets (rotating), as keygen makes them; each signature line checks alone.
    let dir = folder("secret");
    let (old, old_secret) = SigningKey::generate().unwrap();
    let (new, new_secret) = SigningKey::generate().unwrap();
    let out = sign_script(
        &dir,
        &[
            ("RELEASE_SIGNING_KEY", &old_secret),
            ("RELEASE_SIGNING_KEY_NEXT", &new_secret),
        ],
    );
    let printed = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{printed}");
    assert!(!printed.contains(&old_secret) && !printed.contains(&new_secret));
    assert_eq!(
        std::fs::read_to_string(dir.join(SIGNATURE))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert!(
        verify(&dir, &["--key", &old.public_base64()])
            .status
            .success()
    );
    assert!(
        verify(&dir, &["--key", &new.public_base64()])
            .status
            .success()
    );
    let (other, _) = SigningKey::generate().unwrap();
    assert!(
        !verify(&dir, &["--key", &other.public_base64()])
            .status
            .success()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn keygen_writes_the_secret_to_a_pipe_and_the_public_key_to_a_file() {
    let dir = folder("keygen");
    let public = dir.join("key.pub");
    let out = tool(&["keygen", "--public-out"], &[&public]);
    assert!(out.status.success());
    let key = SigningKey::from_base64(&String::from_utf8(out.stdout).unwrap()).unwrap();
    assert_eq!(
        std::fs::read_to_string(&public).unwrap().trim(),
        key.public_base64()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn a_nightly_is_signed_for_its_channel_and_for_its_version() {
    if cfg!(windows) || openssl().is_none() {
        eprintln!("skipped: tools/ci/sign_release.sh is tested on Linux (bash, OpenSSL 3)");
        return;
    }
    const VERSION: &str = "nightly-2026-10-28-0c02067";
    let dir = folder("nightly");
    std::fs::remove_file(dir.join(SUMS)).unwrap();
    let (key, secret) = SigningKey::generate().unwrap();
    let out = sign_script_for(
        "nightly",
        &dir,
        &[("RELEASE_SIGNING_KEY", &secret), ("ALSO_FOR", VERSION)],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let public = key.public_base64();
    let check = |tag: &str, signature: &str| {
        tool(
            &[
                "verify",
                "--tag",
                tag,
                "--key",
                &public,
                "--signature",
                signature,
            ],
            &[&dir],
        )
        .status
        .success()
    };
    // Launchers from before v2 check the channel's; current ones, the version's.
    assert!(check("nightly", SIGNATURE));
    assert!(check(VERSION, SIGNATURE_V2));
    assert!(!check(VERSION, SIGNATURE));
    assert!(!check("nightly", SIGNATURE_V2));
    assert!(!check("nightly-2026-10-27-0c02067", SIGNATURE_V2));
    // What a current launcher does with it.
    let sums = std::fs::read(dir.join(SUMS)).unwrap();
    let v2 = std::fs::read_to_string(dir.join(SIGNATURE_V2)).unwrap();
    let digest = sunrise_release_sign::build_digest(
        sunrise_release_sign::Channel::Nightly,
        VERSION,
        "sunrise-windows-x64.zip",
        Some(&sums),
        Some(&v2),
        &[key.public()],
    );
    assert_eq!(
        digest,
        Ok(sunrise_release_sign::sha256_hex(b"windows build"))
    );
    // A bad ALSO_FOR is refused before anything is signed.
    let out = sign_script_for(
        "nightly",
        &dir,
        &[("RELEASE_SIGNING_KEY", &secret), ("ALSO_FOR", "v0.2.81")],
    );
    assert!(!out.status.success());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn publishing_never_bypasses_signatures_for_fork_or_unknown_repositories() {
    let dir = folder("repository-fail-closed");
    for repo in [
        "horizon-rust/horizon",
        "arismoko/horizon",
        "unknown/sunrise",
    ] {
        let output = verify(&dir, &["--repository", repo, "--publishing"]);
        assert!(
            !output.status.success(),
            "unsigned {repo} archive was accepted"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The test-key build of `sunrise-verify`, with the key in the environment (or none).
fn verifier(args: &[&str], paths: &[&Path], key: Option<&str>) -> Output {
    let mut cmd = Command::new(crate::common::test_key_verifier());
    cmd.args(args)
        .args(paths)
        .env_remove("SUNRISE_VERIFY_TEST_KEY");
    if let Some(key) = key {
        cmd.env("SUNRISE_VERIFY_TEST_KEY", key);
    }
    cmd.output().unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A folder signed with a throwaway key (its public half returned), the signature also saved as `alt.sig`.
fn signed_folder(name: &str) -> (PathBuf, String) {
    let dir = folder(name);
    let (key, _) = SigningKey::generate().unwrap();
    let sums = std::fs::read(dir.join(SUMS)).unwrap();
    let signature = key.sign(TAG, &sums) + "\n";
    std::fs::write(dir.join(SIGNATURE), &signature).unwrap();
    std::fs::write(dir.join("alt.sig"), signature).unwrap();
    (dir, key.public_base64())
}

#[test]
#[ignore = "daily"]
fn the_verifier_takes_no_option_that_changes_who_is_trusted() {
    let (dir, public) = signed_folder("verifier-options");
    let ok = ["verify", "--tag", TAG];
    let good = verifier(&ok, &[&dir], Some(&public));
    assert!(good.status.success(), "{}", stderr(&good));
    // Both builds (the feature one and cargo's own binary) refuse alike, before any key is looked at.
    let binaries = [
        crate::common::test_key_verifier().to_owned(),
        PathBuf::from(env!("CARGO_BIN_EXE_sunrise-verify")),
    ];
    for binary in &binaries {
        let run = |extra: &[&str], paths: &[&Path]| {
            Command::new(binary)
                .args(ok)
                .args(extra)
                .args(paths)
                .env("SUNRISE_VERIFY_TEST_KEY", &public)
                .output()
                .unwrap()
        };
        for (extra, named) in [
            (vec!["--key", public.as_str()], "--key"),
            (vec!["--repository", "someone/else"], "--repository"),
            (vec!["--publishing"], "--publishing"),
            (vec!["--bogus"], "--bogus"),
            (vec!["-x"], "-x"),
            (vec!["--only"], "--only needs a value"),
            (vec!["--only", "--bogus"], "--only needs a value"),
            (vec!["--signature", "-x"], "--signature needs a value"),
            (vec!["--tag", TAG], "--tag is given twice"),
        ] {
            // The option goes after the folder, so a missing value is the end of the arguments.
            let out = run(&extra, &[]);
            let folder_last = Command::new(binary)
                .args(ok)
                .arg(&dir)
                .args(&extra)
                .env("SUNRISE_VERIFY_TEST_KEY", &public)
                .output()
                .unwrap();
            for out in [out, folder_last] {
                assert!(!out.status.success(), "{extra:?}");
                assert!(
                    stderr(&out).contains(named)
                        || stderr(&out).contains("needs the release's folder"),
                    "{extra:?}: {}",
                    stderr(&out)
                );
            }
        }
        let out = run(&[], &[&dir, &dir]);
        assert!(!out.status.success() && stderr(&out).contains("one folder"));
        let out = Command::new(binary)
            .args(["verify", "--only", "x"])
            .arg(&dir)
            .output()
            .unwrap();
        assert!(!out.status.success() && stderr(&out).contains("--tag"));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn the_verifier_checks_the_selected_file_and_signature_with_exactly_one_test_key() {
    let (dir, public) = signed_folder("verifier-select");
    let (other, _) = SigningKey::generate().unwrap();
    let base = ["verify", "--tag", TAG];
    let run = |extra: &[&str], key: Option<&str>| {
        let mut args = base.to_vec();
        args.extend(extra);
        verifier(&args, &[&dir], key)
    };
    // The selected file, from the alternate signature file: the default one is not a signature at all here.
    std::fs::write(dir.join(SIGNATURE), "garbage\n").unwrap();
    assert!(
        run(
            &[
                "--only",
                "sunrise-linux-x86_64.tar.gz",
                "--signature",
                "alt.sig"
            ],
            Some(&public)
        )
        .status
        .success()
    );
    std::fs::copy(dir.join("alt.sig"), dir.join(SIGNATURE)).unwrap();
    let out = run(&["--only", "missing.zip"], Some(&public));
    assert!(stderr(&out).contains("missing.zip is not in"));
    for name in ["../alt.sig", "C:alt.sig", "sub\\alt.sig"] {
        let out = run(&["--signature", name], Some(&public));
        assert!(!out.status.success());
        assert!(
            stderr(&out).contains("names a file of the folder"),
            "{name}"
        );
    }
    // Not the signed bytes: refused naming the file, for the selected one only.
    std::fs::write(dir.join("sunrise-windows-x64.zip"), b"tampered").unwrap();
    assert!(
        run(&["--only", "sunrise-linux-x86_64.tar.gz"], Some(&public))
            .status
            .success()
    );
    assert!(!run(&[], Some(&public)).status.success());
    // The key: another one, none of the built-in ones, and not exactly one.
    let other = other.public_base64();
    assert!(stderr(&run(&[], Some(&other))).contains("signature doesn't match"));
    let out = run(&[], None);
    assert!(!out.status.success() && stderr(&out).contains("SUNRISE_VERIFY_TEST_KEY"));
    let two = format!("{public}\n{other}");
    assert!(stderr(&run(&[], Some(&two))).contains("exactly one key"));
    assert!(stderr(&run(&[], Some("not a key"))).contains("not base64"));
    // No signature file at all.
    std::fs::remove_file(dir.join(SIGNATURE)).unwrap();
    let out = run(&[], Some(&public));
    assert!(stderr(&out).contains("has no SHA256SUMS.sig"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn the_verifier_has_no_keygen_and_writes_no_key() {
    let dir = folder("verifier-keygen");
    let public = dir.join("k");
    let out = verifier(&["keygen", "--public-out"], &[&public], None);
    assert!(!out.status.success() && stderr(&out).contains("usage: sunrise-verify"));
    assert!(out.stdout.is_empty() && !public.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
#[cfg(not(feature = "test-key"))]
fn a_release_verifier_ignores_the_test_key() {
    // The binary cargo builds for release has no `test-key` feature: the variable is never read, so the key that
    // signed the fixture is not trusted.
    let (dir, public) = signed_folder("verifier-release-build");
    let out = Command::new(env!("CARGO_BIN_EXE_sunrise-verify"))
        .args(["verify", "--tag", TAG])
        .arg(&dir)
        .env("SUNRISE_VERIFY_TEST_KEY", &public)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("signature doesn't match"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn versioned_nightly_dev_and_stable_sign_and_reject_mismatches() {
    if cfg!(windows) || openssl().is_none() {
        eprintln!("skipped: tools/ci/sign_release.sh is tested on Linux (bash, OpenSSL 3+)");
        return;
    }
    let dir = folder("versioned-channels");
    let (key, secret) = SigningKey::generate().unwrap();
    let public = key.public_base64();
    let check = |tag: &str, signature: &str| {
        tool(
            &[
                "verify",
                "--tag",
                tag,
                "--key",
                &public,
                "--signature",
                signature,
            ],
            &[&dir],
        )
        .status
        .success()
    };

    for (channel, mc, short) in [
        (sunrise_release_sign::Channel::Nightly, "26.3", "0c02067"),
        (sunrise_release_sign::Channel::Nightly, "26.4", "1a2b3c4"),
        (sunrise_release_sign::Channel::Nightly, "26.4.1", "2b3c4d5"),
        (sunrise_release_sign::Channel::Dev, "26.3", "0c02067"),
        (sunrise_release_sign::Channel::Dev, "26.4", "1a2b3c4"),
        (sunrise_release_sign::Channel::Dev, "26.4.1", "2b3c4d5"),
    ] {
        let tag = sunrise_release_sign::channel_tag_for(channel, Some(mc));
        let build = format!("{tag}-2026-12-20-{short}");
        let out = sign_script_for(
            &tag,
            &dir,
            &[("RELEASE_SIGNING_KEY", &secret), ("ALSO_FOR", &build)],
        );
        assert!(out.status.success(), "{tag}: {}", stderr(&out));
        assert!(check(&tag, SIGNATURE), "{tag}");
        assert!(check(&build, SIGNATURE_V2), "{build}");
        assert!(!check(&build, SIGNATURE), "{build} took channel sig");
        assert!(!check(&tag, SIGNATURE_V2), "{tag} took v2 sig");
        let sums = std::fs::read(dir.join(SUMS)).unwrap();
        let v2 = std::fs::read_to_string(dir.join(SIGNATURE_V2)).unwrap();
        assert_eq!(
            sunrise_release_sign::build_digest(
                channel,
                &build,
                "sunrise-windows-x64.zip",
                Some(&sums),
                Some(&v2),
                &[key.public()],
            ),
            Ok(sunrise_release_sign::sha256_hex(b"windows build")),
            "{build}"
        );
    }

    for tag in ["26.4-0.1.0", "26.4.1-0.1.0"] {
        let out = sign_script_for(
            tag,
            &dir,
            &[("RELEASE_SIGNING_KEY", &secret), ("ALSO_FOR", tag)],
        );
        assert!(out.status.success(), "{tag}: {}", stderr(&out));
        assert!(check(tag, SIGNATURE), "{tag}");
        assert!(check(tag, SIGNATURE_V2), "{tag}");
    }

    for (tag, also_for) in [
        ("nightly-26.4", "nightly-26.3-2026-12-20-1a2b3c4"),
        ("nightly-26.4", "nightly-2026-12-20-1a2b3c4"),
        ("dev-26.4", "nightly-26.4-2026-12-20-1a2b3c4"),
        ("nightly-26.4", "nightly-26x4-2026-12-20-1a2b3c4"),
    ] {
        let out = sign_script_for(
            tag,
            &dir,
            &[("RELEASE_SIGNING_KEY", &secret), ("ALSO_FOR", also_for)],
        );
        assert!(
            !out.status.success(),
            "unexpectedly accepted tag={tag} ALSO_FOR={also_for}"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
struct TempDirGuard(PathBuf);

#[cfg(unix)]
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn write_executable(path: &Path, content: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, content).unwrap();
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).unwrap();
}

#[cfg(unix)]
fn install_fixture_release_json(
    channel: &str,
    build: &str,
    commit: &str,
    version_id: &str,
    protocol: u32,
    branch: &str,
) -> String {
    format!(
        "{{\n  \"contract\": 1,\n  \"launcher_min\": \"1.0.0\",\n  \"channel\": \"{channel}\",\n  \"build\": \"{build}\",\n  \"commit\": \"{commit}\",\n  \"version_id\": \"{version_id}\",\n  \"vanilla\": \"{version_id}\",\n  \"protocol\": {protocol},\n  \"java_major\": 25,\n  \"rust\": \"1.99.1\",\n  \"branch\": \"{branch}\"\n}}\n"
    )
}

#[cfg(unix)]
fn pin_install_sh(template: &str, verifier_version: &str, verifier_sha: &str) -> String {
    let mut version_count = 0usize;
    let mut hash_count = 0usize;
    let mut out = String::with_capacity(template.len());
    for line in template.lines() {
        if line.starts_with("VERIFIER_VERSION=") {
            out.push_str(&format!("VERIFIER_VERSION={verifier_version}\n"));
            version_count += 1;
        } else if let Some((name, _)) = line.split_once('=')
            && name.starts_with("VERIFIER_SHA256_")
        {
            out.push_str(&format!("{name}={verifier_sha}\n"));
            hash_count += 1;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    assert_eq!(version_count, 1, "expected one VERIFIER_VERSION line");
    assert_eq!(hash_count, 6, "expected six VERIFIER_SHA256_* lines");
    out
}

#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn install_sh_verifies_versioned_nightly_stable_and_release_json() {
    if openssl().is_none() {
        eprintln!("skipped: packaging/server/install.sh is tested on Linux (bash, OpenSSL 3+)");
        return;
    }
    let root = std::env::temp_dir().join(format!(
        "sunrise-install-sh-contract-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let _guard = TempDirGuard(root.clone());

    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sign_script = repo.join("tools/ci/sign_release.sh");
    let verifier_bin = crate::common::test_key_verifier();
    let verifier_sha = sunrise_release_sign::sha256_hex(&std::fs::read(verifier_bin).unwrap());
    let install_template =
        std::fs::read_to_string(repo.join("packaging/server/install.sh")).unwrap();
    let pinned_script = root.join("install.sh");
    std::fs::write(
        &pinned_script,
        pin_install_sh(&install_template, "test", &verifier_sha),
    )
    .unwrap();

    let fake = root.join("fake");
    let sys = root.join("sys");
    let home = root.join("home");
    std::fs::create_dir_all(&fake).unwrap();
    std::fs::create_dir_all(&sys).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    write_executable(
        &fake.join("curl"),
        r#"#!/bin/sh
out=; url=
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out=$2; shift 2 ;;
    -H) shift 2 ;;
    -*) shift ;;
    *) url=$1; shift ;;
  esac
done
echo "$url" >> "$REL/urls"
case "$url" in
  https://api.github.com/*)
    only="https://api.github.com/repos/sunrise-org/sunrise/releases/tags/$(cat "$REL/only-tag" 2>/dev/null)"
    if [ -f "$REL/only-tag" ] && [ "$url" != "$only" ]; then exit 22; fi
    src="$REL/release.json" ;;
  */sunrise-verify-*)
    [ "${url%/*}" = "https://github.com/sunrise-org/sunrise/releases/download/verifier%40$WANT_VERIFIER" ] || exit 22
    src="$REL/files/$(basename "$url")" ;;
  *) src="$REL/files/$(basename "$url")" ;;
esac
[ -f "$src" ] || exit 22
if [ -n "$out" ]; then cp "$src" "$out"; else cat "$src"; fi
"#,
    );
    write_executable(
        &fake.join("uname"),
        "#!/bin/sh\ncase \"$1\" in -m) echo x86_64 ;; *) echo Linux ;; esac\n",
    );
    for bin_dir in ["/usr/bin", "/bin"] {
        let Ok(entries) = std::fs::read_dir(bin_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if matches!(name.to_str(), Some("openssl" | "uname" | "curl")) {
                continue;
            }
            let link = sys.join(&name);
            if !link.exists() {
                let _ = std::os::unix::fs::symlink(entry.path(), &link);
            }
        }
    }
    assert!(!sys.join("openssl").exists());
    let path_env = format!("{}:{}", fake.display(), sys.display());

    let archive_name = "sunrise-server-linux-x86_64.tar.gz";
    let make_case = |case_name: &str,
                     api_tag: &str,
                     sign_tag: &str,
                     also: Option<&str>,
                     title: &str,
                     release_json: Option<&str>,
                     only_tag: Option<&str>| {
        let dir = root.join(case_name);
        let src_dir = dir.join("src/sunrise-server-x");
        let files_dir = dir.join("files");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&files_dir).unwrap();
        write_executable(&src_dir.join("sunrise-server"), "#!/bin/sh\necho fake\n");
        let archive_path = files_dir.join(archive_name);
        let tar_out = Command::new("tar")
            .args(["-czf"])
            .arg(&archive_path)
            .args(["-C"])
            .arg(dir.join("src"))
            .arg("sunrise-server-x")
            .output()
            .unwrap();
        assert!(tar_out.status.success(), "{}", stderr(&tar_out));
        std::fs::copy(verifier_bin, files_dir.join("sunrise-verify-linux-x86_64")).unwrap();

        let mut sign_cmd = Command::new("bash");
        sign_cmd
            .arg(&sign_script)
            .arg(sign_tag)
            .arg(&archive_path)
            .env("EPHEMERAL", "yes")
            .env("OPENSSL", openssl().unwrap())
            .env_remove("RELEASE_SIGNING_KEY")
            .env_remove("RELEASE_SIGNING_KEY_NEXT");
        if let Some(body) = release_json {
            let meta_path = files_dir.join(sunrise_release_sign::RELEASE_FILE);
            std::fs::write(&meta_path, body).unwrap();
            sign_cmd.arg(&meta_path);
        }
        if let Some(also_for) = also {
            sign_cmd.env("ALSO_FOR", also_for);
        } else {
            sign_cmd.env_remove("ALSO_FOR");
        }
        let sign_out = sign_cmd.output().unwrap();
        assert!(
            sign_out.status.success(),
            "{case_name}: {}",
            stderr(&sign_out)
        );

        let archive_sha = sunrise_release_sign::sha256_hex(&std::fs::read(&archive_path).unwrap());
        let mut assets = vec![format!(
            "    {{\n      \"name\": \"{archive_name}\",\n      \"digest\": \"sha256:{archive_sha}\",\n      \"browser_download_url\": \"https://dl.test/{archive_name}\"\n    }}"
        )];
        for name in [
            SUMS,
            SIGNATURE,
            SIGNATURE_V2,
            sunrise_release_sign::RELEASE_FILE,
        ] {
            if files_dir.join(name).exists() {
                assets.push(format!(
                    "    {{\n      \"name\": \"{name}\",\n      \"browser_download_url\": \"https://dl.test/{name}\"\n    }}"
                ));
            }
        }
        let api_json = format!(
            "{{\n  \"tag_name\": \"{api_tag}\",\n  \"name\": \"{title}\",\n  \"assets\": [\n{}\n  ]\n}}\n",
            assets.join(",\n")
        );
        std::fs::write(dir.join("release.json"), api_json).unwrap();
        if let Some(tag) = only_tag {
            std::fs::write(dir.join("only-tag"), tag).unwrap();
        }
        dir
    };

    let run_install = |dir: &Path, args: &[&str]| {
        let key = std::fs::read_to_string(dir.join("files/ephemeral.pub")).unwrap();
        Command::new("sh")
            .arg(&pinned_script)
            .args(["--dir"])
            .arg(dir.join("inst"))
            .args(["--bin"])
            .arg(dir.join("bin"))
            .args(args)
            .env("REL", dir)
            .env("WANT_VERIFIER", "test")
            .env("PATH", &path_env)
            .env("HOME", &home)
            .env("SUNRISE_VERIFY_TEST_KEY", key.trim())
            .output()
            .unwrap()
    };

    // 1. Versioned rolling Nightly with signed sunrise-release.json installs under its build ID.
    let meta_n264 = install_fixture_release_json(
        "nightly",
        "nightly-26.4-2026-12-20-1a2b3c4",
        "1a2b3c4000000000000000000000000000000002",
        "26.4",
        778,
        "nightly/26.4",
    );
    let d = make_case(
        "nightly-26.4",
        "nightly-26.4",
        "nightly-26.4",
        Some("nightly-26.4-2026-12-20-1a2b3c4"),
        "Nightly 26.4 2026-12-20 · 1a2b3c4",
        Some(&meta_n264),
        Some("nightly-26.4"),
    );
    let out = run_install(&d, &["--version", "nightly-26.4"]);
    assert!(out.status.success(), "nightly-26.4: {}", stderr(&out));
    assert_eq!(
        std::fs::read_link(d.join("inst/current")).unwrap(),
        d.join("inst/releases/nightly-26.4-2026-12-20-1a2b3c4")
    );
    assert!(d.join("inst/current/sunrise-server").exists());

    // 2. Versioned dated 3-part Nightly with signed sunrise-release.json passes.
    let meta_n2641 = install_fixture_release_json(
        "nightly",
        "nightly-26.4.1-2026-12-20-2b3c4d5",
        "2b3c4d5000000000000000000000000000000003",
        "26.4.1",
        779,
        "nightly/26.4.1",
    );
    let d = make_case(
        "nightly-26.4.1-dated",
        "nightly-26.4.1-2026-12-20",
        "nightly-26.4.1",
        Some("nightly-26.4.1-2026-12-20-2b3c4d5"),
        "Nightly 26.4.1 2026-12-20 · 2b3c4d5",
        Some(&meta_n2641),
        Some("nightly-26.4.1-2026-12-20"),
    );
    let out = run_install(&d, &["--version", "nightly-26.4.1-2026-12-20"]);
    assert!(out.status.success(), "nightly-26.4.1: {}", stderr(&out));
    assert_eq!(
        std::fs::read_link(d.join("inst/current")).unwrap(),
        d.join("inst/releases/nightly-26.4.1-2026-12-20-2b3c4d5")
    );

    // 3. New Stable releases (26.4 and 26.4.1) with signed sunrise-release.json pass.
    for (tag, mc, commit, protocol, branch) in [
        (
            "26.4-0.1.0",
            "26.4",
            "1a2b3c4000000000000000000000000000000002",
            778,
            "release/26.4",
        ),
        (
            "26.4.1-0.1.0",
            "26.4.1",
            "2b3c4d5000000000000000000000000000000003",
            779,
            "release/26.4.1",
        ),
    ] {
        let meta = install_fixture_release_json("stable", tag, commit, mc, protocol, branch);
        let d = make_case(
            &format!("stable-{tag}"),
            tag,
            tag,
            Some(tag),
            tag,
            Some(&meta),
            Some(tag),
        );
        let out = run_install(&d, &["--version", tag]);
        assert!(out.status.success(), "{tag}: {}", stderr(&out));
        assert_eq!(
            std::fs::read_link(d.join("inst/current")).unwrap(),
            d.join(format!("inst/releases/{tag}"))
        );
    }

    // 4. Refusal (F38): 26.4-0.1.0 without sunrise-release.json in SHA256SUMS.
    let d = make_case(
        "stable-26.4-no-meta",
        "26.4-0.1.0",
        "26.4-0.1.0",
        Some("26.4-0.1.0"),
        "26.4-0.1.0",
        None,
        Some("26.4-0.1.0"),
    );
    let out = run_install(&d, &["--version", "26.4-0.1.0"]);
    assert!(!out.status.success(), "26.4-0.1.0 without metadata passed");
    assert!(!d.join("inst/current").exists());
    assert!(
        stderr(&out).contains(sunrise_release_sign::RELEASE_FILE),
        "{}",
        stderr(&out)
    );

    // 5. Refusal: nightly-26.4 with sunrise-release.json naming version_id 26.3.
    let wrong_meta = install_fixture_release_json(
        "nightly",
        "nightly-26.4-2026-12-20-1a2b3c4",
        "1a2b3c4000000000000000000000000000000002",
        "26.3",
        777,
        "nightly/26.4",
    );
    let d = make_case(
        "nightly-26.4-wrong-mc",
        "nightly-26.4",
        "nightly-26.4",
        Some("nightly-26.4-2026-12-20-1a2b3c4"),
        "Nightly 26.4 2026-12-20 · 1a2b3c4",
        Some(&wrong_meta),
        Some("nightly-26.4"),
    );
    let out = run_install(&d, &["--version", "nightly-26.4"]);
    assert!(!out.status.success(), "nightly-26.4 with 26.3 meta passed");
    assert!(!d.join("inst/current").exists());
    assert!(
        stderr(&out).contains("26.3") && stderr(&out).contains("26.4"),
        "{}",
        stderr(&out)
    );

    // 6. Refusal (F36): --version nightly-26.4 where API returns tag_name nightly-26.3.
    let meta_n263 = install_fixture_release_json(
        "nightly",
        "nightly-26.3-2026-12-20-0c02067",
        "0c02067000000000000000000000000000000001",
        "26.3",
        777,
        "nightly/26.3",
    );
    let d = make_case(
        "nightly-26.4-api-mismatch",
        "nightly-26.3",
        "nightly-26.3",
        Some("nightly-26.3-2026-12-20-0c02067"),
        "Nightly 26.3 2026-12-20 · 0c02067",
        Some(&meta_n263),
        Some("nightly-26.4"),
    );
    let out = run_install(&d, &["--version", "nightly-26.4"]);
    assert!(!out.status.success(), "API tag mismatch passed");
    assert!(!d.join("inst/current").exists());
    assert!(
        stderr(&out).contains("nightly-26.3") && stderr(&out).contains("nightly-26.4"),
        "{}",
        stderr(&out)
    );

    // 7. Refusal (F37): malformed Stable tag 026.4-0.1.0.
    let meta_malformed = install_fixture_release_json(
        "stable",
        "026.4-0.1.0",
        "1a2b3c4000000000000000000000000000000002",
        "26.4",
        778,
        "release/26.4",
    );
    let d = make_case(
        "stable-malformed-leading-zero",
        "026.4-0.1.0",
        "26.4-0.1.0",
        None,
        "026.4-0.1.0",
        Some(&meta_malformed),
        Some("026.4-0.1.0"),
    );
    let out = run_install(&d, &["--version", "026.4-0.1.0"]);
    assert!(!out.status.success(), "026.4-0.1.0 passed");
    assert!(!d.join("inst/current").exists());
    assert!(
        stderr(&out).contains("026.4-0.1.0")
            && stderr(&out).contains("not a Sunrise game release tag"),
        "{}",
        stderr(&out)
    );
}
