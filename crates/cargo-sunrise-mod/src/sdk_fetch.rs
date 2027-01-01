//! Verified SDK fetching and caching in `.sunrise/sdk/` and `.sunrise/cache/<build>/`.
use crate::{
    bounded::{self, Symlinks},
    internals,
};
use mod_surface::{ReadError as SurfaceError, Surface};
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::sync::{Arc, atomic::AtomicUsize};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::LazyLock,
};
use sunrise_mod_package::{
    Manifest, build_data,
    index::native,
    manifest::{MANIFEST, revision},
    sdk::{self, Index},
};
use sunrise_native_build::prebuilt::{Package, Route};
use sunrise_release_sign::{self as sign, Channel, PublicKey};
use url::Url;

pub(crate) const DIR: &str = ".sunrise/sdk";
pub(crate) const CACHE: &str = ".sunrise/cache";
pub(crate) const BUILD_DATA: &str = "build-data";
const BASE: &str = sunrise_addresses::SDK_RELEASES;
const MAX_RELEASE_LIST_PAGES: usize = 20;
// Written last so an old commit-only stamp or incomplete fetch never looks verified.
const STAMP: &str = "build";
const LOCKS_DIR: &str = "locks";
pub(crate) const METADATA_DIR: &str = "metadata";

fn io_err(path: &Path, e: impl std::fmt::Display) -> String {
    format!("{}: {e}", path.display())
}

fn check_dirs(project: &Path, extra: &[&Path]) -> Result<(), String> {
    for d in [project.join(".sunrise"), project.join(CACHE)] {
        internals::check_output_dir(&d)?;
    }
    extra
        .iter()
        .try_for_each(|d| internals::check_output_dir(d))
}

fn read_bounded(reader: impl Read, limit: u64, label: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{label}: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{label} is larger than {limit} bytes"));
    }
    Ok(bytes)
}

pub(crate) struct CacheStamp(String);

impl CacheStamp {
    pub(crate) fn new(build: &str, keys: &[PublicKey]) -> Self {
        let mut keys = keys.to_vec();
        keys.sort_unstable();
        keys.dedup();
        Self(format!("{build}:{:x}", Sha256::digest(keys.as_flattened())))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn policy_key(&self) -> &str {
        &self.0.rsplit_once(':').expect("policy digest").1[..16]
    }

    // Refuse symlinks and reads past the exact stamp length because the cache may come from a checkout.
    fn matches(&self, dir: &Path) -> bool {
        bounded::read_bytes(&dir.join(STAMP), self.0.len() as u64, Symlinks::Refuse)
            .is_ok_and(|stamp| stamp == self.0.as_bytes())
    }

    pub(crate) fn write(&self, dir: &Path) -> Result<(), String> {
        let path = dir.join(STAMP);
        fs::write(&path, &self.0).map_err(|e| io_err(&path, e))
    }
}

pub(crate) fn cache_root(cache: &Path, build: &str, stamp: &CacheStamp) -> PathBuf {
    cache.join("sdk").join(build).join(stamp.policy_key())
}

pub(crate) fn cache_lock(dir: &Path, parts: &[&str]) -> Result<fs::File, String> {
    let locks = dir.join(LOCKS_DIR);
    fs::create_dir_all(&locks).map_err(|e| io_err(&locks, e))?;
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    let digest = format!("{:x}", hasher.finalize());
    let path = locks.join(format!("{}.lock", &digest[..32]));
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| io_err(&path, e))?;
    file.lock().map_err(|e| io_err(&path, e))?;
    Ok(file)
}
pub(crate) const SURFACE: &str = "surface.json";
const API_SOURCE: &str = "api-source.tar.xz";
pub(crate) const SMALL: u64 = 16 << 20;
const API_LIMIT: u64 = 512 << 20;
const SLICE_LIMIT: u64 = 8 << 30;
const BUILD_DATA_LIMIT: u64 = 4 * bounded::MAX_CATALOG;

#[derive(Debug)]
pub(crate) struct PinnedSdk {
    pub(crate) name: String,
    pub(crate) dir: PathBuf,
    pub(crate) index: Index,
    pub(crate) surface: VerifiedSurface,
}

impl PinnedSdk {
    pub(crate) fn build(&self) -> &str {
        &self.index.build.commit
    }

    pub(crate) fn surface_path(&self) -> PathBuf {
        self.dir.join(SURFACE)
    }
}

type ParsedSurface = Result<Surface, SurfaceError>;
type ParseSurface = Box<dyn FnOnce() -> ParsedSurface + Send + Sync>;

#[derive(Debug)]
pub(crate) struct VerifiedSurface {
    parsed: LazyLock<ParsedSurface, ParseSurface>,
    #[cfg(test)]
    parses: Arc<AtomicUsize>,
}

impl VerifiedSurface {
    fn new(bytes: Vec<u8>) -> Self {
        #[cfg(test)]
        let parses = Arc::new(AtomicUsize::new(0));
        #[cfg(test)]
        let count = Arc::clone(&parses);
        Self {
            parsed: LazyLock::new(Box::new(move || {
                #[cfg(test)]
                count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Surface::read(&bytes)
            })),
            #[cfg(test)]
            parses,
        }
    }

    pub(crate) fn get(&self) -> Result<&Surface, &SurfaceError> {
        LazyLock::force(&self.parsed).as_ref()
    }

    #[cfg(test)]
    pub(crate) fn parse_count(&self) -> usize {
        self.parses.load(std::sync::atomic::Ordering::Relaxed)
    }
}

struct VerifiedSdk {
    index: Index,
    surface_bytes: Vec<u8>,
}

impl VerifiedSdk {
    fn into_parts(self) -> (Index, VerifiedSurface) {
        (self.index, VerifiedSurface::new(self.surface_bytes))
    }

    fn pinned(self, dir: PathBuf) -> PinnedSdk {
        let (index, surface) = self.into_parts();
        PinnedSdk {
            name: name(&index),
            dir,
            index,
            surface,
        }
    }
}

pub(crate) fn ensure_sdk(project: &Path) -> Result<PinnedSdk, String> {
    fetch_pinned(project, &pin(project)?)
}

pub(crate) fn fetch_pinned(project: &Path, build: &str) -> Result<PinnedSdk, String> {
    fetch_pinned_from(&Base::from_env(), &keys(), project, build)
}

fn fetch_pinned_from(
    base: &Base,
    keys: &[PublicKey],
    project: &Path,
    build: &str,
) -> Result<PinnedSdk, String> {
    fetch(base, keys, build, &project_sdk_dir(project)?, true)
}

fn project_sdk_dir(project: &Path) -> Result<PathBuf, String> {
    let dir = project.join(DIR);
    dir.ancestors()
        .take(2)
        .try_for_each(internals::check_output_dir)?;
    Ok(dir)
}

pub(crate) fn prepared_sdk(project: &Path) -> Result<PinnedSdk, String> {
    prepared_sdk_from(&keys(), project, &pin(project)?)
}

fn prepared_sdk_from(keys: &[PublicKey], project: &Path, build: &str) -> Result<PinnedSdk, String> {
    let dir = project_sdk_dir(project)?;
    let prepare = "run `cargo sunrise-mod check` to fetch and verify it";
    if !CacheStamp::new(build, keys).matches(&dir) {
        return Err(format!(
            "{} holds no SDK for build {build} under the trusted keys; {prepare}",
            dir.display()
        ));
    }
    kept(keys, build, &dir)
        .map(|sdk| sdk.pinned(dir.clone()))
        .map_err(|e| {
            format!(
                "{} does not verify against its signed sums ({e}); {prepare}",
                dir.display()
            )
        })
}

pub(crate) fn pin(project: &Path) -> Result<String, String> {
    let text = bounded::read(&project.join(MANIFEST), bounded::MAX_MANIFEST)?;
    Manifest::parse(&text)?
        .native
        .map(|native| native.sunrise)
        .ok_or_else(|| format!("{MANIFEST}: a content mod does not pin an SDK"))
}

pub(crate) fn check_requested_game(requested: &str, actual_game: &str) -> Result<(), String> {
    if let Some(expected) = sign::tag_game_line(requested) {
        sign::check_game_version(requested, expected, actual_game)?;
    }
    Ok(())
}

fn read_release_file(base: &Base, tag: &str, file: &str) -> Result<Vec<u8>, String> {
    base.read(tag, file, SMALL).map_err(|e| {
        format!("Release {tag} has no SDK ({e}). Choose a build that has one, using its full SHA.")
    })
}

fn verify_signed_release_files(
    base: &Base,
    release_keys: &[PublicKey],
    tag: &str,
    channel: Option<(Channel, &str)>,
    files: &[(&str, &[u8])],
) -> Result<(), String> {
    let sums = read_release_file(base, tag, sign::SUMS)?;
    let sig_file = channel.map_or(sign::SIGNATURE, |_| sign::SIGNATURE_V2);
    let sig = read_release_file(base, tag, sig_file)?;
    let sig = String::from_utf8_lossy(&sig);
    for &(name, bytes) in files {
        let expected = match channel {
            Some((c, id)) => sign::build_digest(c, id, name, Some(&sums), Some(&sig), release_keys),
            None => sign::signed_digest(tag, name, Some(&sums), Some(&sig), release_keys),
        }
        .map_err(|e| format!("Release {tag}: {e}"))?;
        sign::check(name, &expected, &sign::sha256_hex(bytes))
            .map_err(|e| format!("Release {tag}: {e}"))?;
    }
    Ok(())
}

fn verify_versioned_nightly(
    base: &Base,
    keys: &[PublicKey],
    text: &str,
    mc: &str,
    date: Option<&str>,
    index: &[u8],
) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct ReleaseMeta {
        channel: String,
        build: String,
        commit: String,
        version_id: String,
    }
    let rf = sign::RELEASE_FILE;
    let p = format!("Release {text}'s {rf}");
    let fail = |msg: String| Err(format!("{p} {msg}"));
    let raw = read_release_file(base, text, rf)?;
    let meta: ReleaseMeta = serde_json::from_slice(&raw).map_err(|e| format!("{p}: {e}"))?;
    let parsed = sign::parse_build(Channel::Nightly, &meta.build)
        .ok_or_else(|| format!("{p} has invalid build {:?}", meta.build))?;
    let ch = Some((Channel::Nightly, meta.build.as_str()));
    verify_signed_release_files(base, keys, text, ch, &[(rf, &raw), (sdk::INDEX, index)])?;
    let (chan, bld, sha): (&str, &str, &str) = (&meta.channel, &meta.build, &meta.commit);
    if chan != sign::NIGHTLY {
        return fail(format!("is for channel {chan}, not {}", sign::NIGHTLY));
    }
    if parsed.game != Some(mc) {
        return fail(format!("names build {bld}, not a Minecraft {mc} Nightly"));
    }
    if let Some(d) = date
        && parsed.date != d
    {
        return fail(format!("is dated {}, not {d}", parsed.date));
    }
    if !revision(sha) {
        return fail("names no build".into());
    }
    if !sha.starts_with(parsed.commit) {
        return fail(format!("names build {sha}, not {}", parsed.commit));
    }
    sign::check_game_version(text, mc, &meta.version_id).map_err(|e| format!("{p}: {e}"))?;
    Ok(meta.commit)
}

pub(crate) fn resolve(
    base: &Base,
    release_keys: &[PublicKey],
    text: &str,
) -> Result<String, String> {
    if revision(text) {
        return Ok(text.to_owned());
    }
    let nightly_tag = sign::parse_nightly_tag(text);
    let stable = sunrise_mod_package::index::stable_tag(text).is_some();
    let dev_build = sign::parse_build(Channel::Dev, text);
    if nightly_tag.is_some() || stable || dev_build.is_some() {
        let bytes = read_release_file(base, text, sdk::INDEX)?;
        let nightly_commit = if let Some(n) = nightly_tag {
            // Legacy mirror pointers carry no SHA256SUMS; versioned Nightlies require signed metadata and sums.
            n.game
                .map(|mc| verify_versioned_nightly(base, release_keys, text, mc, n.date, &bytes))
                .transpose()?
        } else {
            let ch = dev_build.map(|d| (d.channel, text));
            verify_signed_release_files(base, release_keys, text, ch, &[(sdk::INDEX, &bytes)])?;
            None
        };
        #[derive(serde::Deserialize)]
        struct Named {
            build: Commit,
        }
        #[derive(serde::Deserialize)]
        struct Commit {
            commit: String,
            #[serde(default)]
            game: Option<String>,
        }
        let p = format!("Release {text}'s {}", sdk::INDEX);
        let named: Named = serde_json::from_slice(&bytes).map_err(|e| format!("{p}: {e}"))?;
        let commit = named.build.commit;
        if !revision(&commit) {
            return Err(format!("{p} names no build"));
        }
        if let Some(expected) = sign::tag_game_line(text) {
            let game = named.build.game.as_deref();
            let actual = game.ok_or_else(|| format!("{p} names no game version"))?;
            sign::check_game_version(text, expected, actual).map_err(|e| format!("{p}: {e}"))?;
        }
        if let Some(expected) = nightly_commit
            .as_deref()
            .or_else(|| dev_build.map(|d| d.commit))
            && !commit.starts_with(expected)
        {
            return Err(format!("{p} names build {commit}, not {expected}"));
        }
        return Ok(commit);
    }
    if (7..40).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return resolve_short_sha(base.releases()?, text);
    }
    Err(format!(
        "`{text}` is not a build: write `nightly`, `nightly-<mc>`, `nightly-[<mc>-]<YYYY-MM-DD>`, a Stable tag such as `26.3-0.1.0`, `dev-[<mc>-]<YYYY-MM-DD>-<short sha>`, or a commit sha (7 to 40 hex digits)"
    ))
}

#[derive(Debug, PartialEq, Eq)]
struct ReleaseList {
    tags: Vec<String>,
    truncated: bool,
}

fn resolve_short_sha(list: ReleaseList, text: &str) -> Result<String, String> {
    let found: Vec<String> = list
        .tags
        .into_iter()
        .filter_map(|tag| tag.strip_prefix("sdk-").map(str::to_owned))
        .filter(|build| build.starts_with(text) && revision(build))
        .collect();
    match &found[..] {
        [one] if !list.truncated => Ok(one.clone()),
        [one] => Err(format!(
            "short sha {text} matched {one} within the first {MAX_RELEASE_LIST_PAGES} pages, but more releases exist; write the build's full 40-character sha"
        )),
        [] if list.truncated => Err(format!(
            "no SDK release for a build starting {text} in the first {MAX_RELEASE_LIST_PAGES} pages; write the build's full 40-character sha"
        )),
        [] => Err(format!("no SDK release for a build starting {text}")),
        _ => Err(format!(
            "{text} names {} SDK builds; write more of the sha",
            found.len()
        )),
    }
}

pub(crate) fn named(text: &str, build: &str, error: String) -> String {
    if text == build {
        error
    } else {
        format!("{text} (build {build}): {error}")
    }
}

pub(crate) fn release_keys() -> Vec<PublicKey> {
    sign::trusted_keys_for(native::PREBUILT_REPO)
}

pub(crate) fn keys() -> Vec<PublicKey> {
    sign::sdk_keys_for(native::PREBUILT_REPO)
}

pub(crate) enum Base {
    Url(String),
    Folder(PathBuf),
}

fn next_page_link_from_headers<'a>(headers: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    headers.into_iter().find_map(next_page_link)
}

fn next_page_link(link_header: &str) -> Option<&str> {
    let mut rest = link_header;
    while !rest.is_empty() {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        let Some(after_open) = rest.strip_prefix('<') else {
            rest = skip_to_comma(rest);
            continue;
        };
        let (url, mut params) = after_open.split_once('>')?;
        let (url, mut rel_next, mut anchor) = (url.trim(), None, None);
        loop {
            params = params.trim_start_matches(|c: char| c.is_ascii_whitespace());
            if let Some(tail) = params.strip_prefix(',') {
                rest = tail;
                break;
            }
            let Some(s) = params.strip_prefix(';') else {
                rest = skip_to_comma(params);
                break;
            };
            let s = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
            let key_end = s.find(['=', ';', ',']).unwrap_or(s.len());
            let (key, after_key) = (s[..key_end].trim(), &s[key_end..]);
            let (value, tail) = after_key
                .strip_prefix('=')
                .map_or_else(|| (String::new(), after_key), parse_link_value);
            if rel_next.is_none() && key.eq_ignore_ascii_case("rel") {
                rel_next = Some(
                    value
                        .split_ascii_whitespace()
                        .any(|rel| rel.eq_ignore_ascii_case("next")),
                );
            } else if anchor.is_none() && key.eq_ignore_ascii_case("anchor") {
                anchor = Some(!value.trim().is_empty());
            }
            params = tail;
        }
        if rel_next == Some(true) && anchor != Some(true) && !url.is_empty() {
            return Some(url);
        }
    }
    None
}

fn parse_link_value(s: &str) -> (String, &str) {
    let s = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let Some(after_quote) = s.strip_prefix('"') else {
        let end = s.find([';', ',']).unwrap_or(s.len());
        return (s[..end].trim().to_owned(), &s[end..]);
    };
    let (mut out, mut esc) = (String::new(), false);
    for (idx, ch) in after_quote.char_indices() {
        match (esc, ch) {
            (true, _) => {
                out.push(ch);
                esc = false;
            }
            (false, '\\') => esc = true,
            (false, '"') => return (out, &after_quote[idx + 1..]),
            (false, _) => out.push(ch),
        }
    }
    (out, "")
}

fn skip_to_comma(s: &str) -> &str {
    let (mut quoted, mut esc) = (false, false);
    for (idx, ch) in s.char_indices() {
        match (quoted, esc, ch) {
            (true, true, _) => esc = false,
            (true, false, '\\') => esc = true,
            (true, false, '"') => quoted = false,
            (false, _, '"') => quoted = true,
            (false, _, ',') => return &s[idx + 1..],
            _ => {}
        }
    }
    ""
}

fn check_same_origin(base: &Url, candidate: &Url, label: &str) -> Result<(), String> {
    if !matches!(candidate.scheme(), "http" | "https")
        || candidate.scheme() != base.scheme()
        || candidate.origin() != base.origin()
    {
        return Err(format!("refused cross-origin {label}"));
    }
    Ok(())
}

fn list_releases_paginated(
    first_url: &str,
    max_pages: usize,
    mut fetch_page: impl FnMut(&str) -> Result<(Vec<String>, Vec<String>), String>,
) -> Result<ReleaseList, String> {
    let first = Url::parse(first_url).map_err(|e| format!("{first_url}: {e}"))?;
    let (mut current, mut tags, mut seen, mut truncated) =
        (first.clone(), Vec::new(), HashSet::new(), false);
    for page in 0..max_pages {
        let (page_tags, link_headers) = fetch_page(current.as_str())?;
        tags.extend(page_tags.into_iter().filter(|t| seen.insert(t.clone())));
        let Some(next) = next_page_link_from_headers(link_headers.iter().map(String::as_str))
        else {
            break;
        };
        let next_url = current
            .join(next)
            .map_err(|e| format!("invalid next-page Link URL: {e}"))?;
        check_same_origin(&first, &next_url, "next-page Link URL")?;
        if page + 1 == max_pages {
            truncated = true;
            break;
        }
        current = next_url;
    }
    Ok(ReleaseList { tags, truncated })
}

impl Base {
    /// `SUNRISE_SDK_BASE`, a URL (`http://` or `https://`) or a folder, else GitHub's releases.
    pub(crate) fn from_env() -> Self {
        match std::env::var("SUNRISE_SDK_BASE") {
            Ok(base) if base.starts_with("https://") || base.starts_with("http://") => {
                Self::Url(base.trim_end_matches('/').to_owned())
            }
            Ok(base) if !base.is_empty() => Self::Folder(base.into()),
            _ => Self::Url(BASE.to_owned()),
        }
    }

    pub(crate) fn open(&self, release: &str, file: &str) -> Result<Box<dyn Read>, String> {
        match self {
            Self::Url(base) => {
                let url = format!("{base}/{release}/{file}");
                let response = sunrise_proxy::get(&url, &[], None)
                    .map_err(|e| format!("{release}/{file}: {e}"))?;
                Ok(Box::new(response.into_reader()))
            }
            Self::Folder(base) => {
                let path = base.join(release).join(file);
                Ok(Box::new(
                    fs::File::open(&path).map_err(|e| io_err(&path, e))?,
                ))
            }
        }
    }

    pub(crate) fn read(&self, release: &str, file: &str, limit: u64) -> Result<Vec<u8>, String> {
        read_bounded(
            self.open(release, file)?,
            limit,
            &format!("{release}/{file}"),
        )
    }

    fn releases(&self) -> Result<ReleaseList, String> {
        match self {
            Self::Folder(base) => Ok(ReleaseList {
                tags: fs::read_dir(base)
                    .map_err(|e| io_err(base, e))?
                    .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                    .collect(),
                truncated: false,
            }),
            Self::Url(base) if base == BASE => {
                let list_url = sunrise_addresses::SDK_RELEASE_LIST;
                let first = Url::parse(list_url).map_err(|e| format!("{list_url}: {e}"))?;
                let check = |u: &Url| check_same_origin(&first, u, "release-list redirect URL");
                let headers = [
                    ("Accept", "application/vnd.github+json"),
                    ("User-Agent", "cargo-sunrise-mod"),
                ];
                list_releases_paginated(list_url, MAX_RELEASE_LIST_PAGES, |url| {
                    let response = sunrise_proxy::get(url, &headers, Some(&check))
                        .map_err(|e| format!("{url}: {e}"))?;
                    let links = response
                        .all("Link")
                        .into_iter()
                        .map(str::to_owned)
                        .collect();
                    let bytes = read_bounded(response.into_reader(), SMALL, url)?;
                    let releases: Vec<serde_json::Value> =
                        serde_json::from_slice(&bytes).map_err(|e| format!("{url}: {e}"))?;
                    let tags = releases
                        .iter()
                        .filter_map(|r| r["tag_name"].as_str().map(str::to_owned))
                        .collect();
                    Ok((tags, links))
                })
            }
            Self::Url(base) => Err(format!(
                "{base} lists no releases: write the build's full sha"
            )),
        }
    }
}

fn fetch(
    base: &Base,
    keys: &[PublicKey],
    build: &str,
    dir: &Path,
    api: bool,
) -> Result<PinnedSdk, String> {
    fetch_verified(base, keys, build, dir, api).map(|sdk| sdk.pinned(dir.to_owned()))
}

pub(crate) fn fetch_metadata(
    base: &Base,
    keys: &[PublicKey],
    build: &str,
    dir: &Path,
) -> Result<(Index, VerifiedSurface), String> {
    fetch_verified(base, keys, build, dir, false).map(VerifiedSdk::into_parts)
}

fn remove_dir_if_exists(dir: &Path) -> Result<(), String> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io_err(dir, e)),
        _ => Ok(()),
    }
}

fn fetch_verified(
    base: &Base,
    keys: &[PublicKey],
    build: &str,
    dir: &Path,
    api: bool,
) -> Result<VerifiedSdk, String> {
    let tag = format!("sdk-{build}");
    let stamp = CacheStamp::new(build, keys);
    if stamp.matches(dir) {
        match kept(keys, build, dir) {
            Ok(sdk) => return Ok(sdk),
            Err(e) => println!(
                "{} does not verify against its signed sums ({e}); fetching it again",
                dir.display()
            ),
        }
    }
    remove_dir_if_exists(dir)?;
    fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
    let sums = base
        .read(&tag, sign::SUMS, SMALL)
        .map_err(|e| format!("game build {build} has no signed SDK (release {tag}): {e}"))?;
    let signature = base.read(&tag, sign::SIGNATURE, SMALL)?;
    let bytes = base.read(&tag, sdk::INDEX, SMALL)?;
    let surface = base.read(&tag, SURFACE, SMALL)?;
    let sdk = verified(&tag, keys, build, &sums, &signature, &bytes, surface)?;
    let write = |name: &str, data: &[u8]| {
        let path = dir.join(name);
        fs::write(&path, data).map_err(|e| io_err(&path, e))
    };
    write(SURFACE, &sdk.surface_bytes)?;
    if api {
        unpack(base, &sdk.index, API_SOURCE, dir, "api", API_LIMIT)?;
    }
    write(sign::SUMS, &sums)?;
    write(sign::SIGNATURE, &signature)?;
    write(sdk::INDEX, &bytes)?;
    stamp.write(dir)?;
    Ok(sdk)
}

fn kept(keys: &[PublicKey], build: &str, dir: &Path) -> Result<VerifiedSdk, String> {
    let read = |name: &str| {
        bounded::read_bytes(&dir.join(name), SMALL, Symlinks::Refuse).map_err(|e| e.to_string())
    };
    verified(
        &format!("sdk-{build}"),
        keys,
        build,
        &read(sign::SUMS)?,
        &read(sign::SIGNATURE)?,
        &read(sdk::INDEX)?,
        read(SURFACE)?,
    )
}

fn verified(
    tag: &str,
    keys: &[PublicKey],
    build: &str,
    sums: &[u8],
    sig: &[u8],
    bytes: &[u8],
    surface_bytes: Vec<u8>,
) -> Result<VerifiedSdk, String> {
    let index = verified_index(tag, keys, build, sums, sig, bytes)?;
    index
        .verify(SURFACE, surface_bytes.as_slice())
        .map_err(|e| format!("{tag}: {e}"))?;
    Ok(VerifiedSdk {
        index,
        surface_bytes,
    })
}

fn verified_index(
    tag: &str,
    keys: &[PublicKey],
    build: &str,
    sums: &[u8],
    signature: &[u8],
    bytes: &[u8],
) -> Result<Index, String> {
    let listed = sign::verify(tag, sums, &String::from_utf8_lossy(signature), keys)?;
    let digest = format!("{:x}", Sha256::digest(bytes));
    if !listed.iter().any(|(n, s)| n == sdk::INDEX && *s == digest) {
        return Err(format!(
            "{tag}: its {} is not the one its signed {} list",
            sdk::INDEX,
            sign::SUMS
        ));
    }
    Index::read(bytes, build).map_err(|e| format!("{tag}: {e}"))
}

pub(crate) fn fetch_slices(
    base: &Base,
    index: &Index,
    target: &str,
    side: sdk::Side,
    route: Route,
    dir: &Path,
    stamp: &CacheStamp,
) -> Result<Package, String> {
    let build = &index.build.commit;
    let host = sdk::Asset::host_name(target, side);
    let names = index
        .route_assets(route.inputs(), target, side)
        .map_err(|e| format!("sdk-{build} has no slices for this computer ({target}): {e}"))?;
    let (route_dir, into) = if route == Route::Api {
        ("api-slices", dir.join("api-slices").join(&host))
    } else {
        ("engine-slices", dir.join(&host))
    };
    let side_name = if side == sdk::Side::Client {
        "client"
    } else {
        "server"
    };
    let _lock = cache_lock(
        dir,
        &["slices", stamp.as_str(), target, side_name, route_dir],
    )?;
    let package = Package::at(&into);
    if stamp.matches(&into) {
        return Ok(package);
    }
    remove_dir_if_exists(&into)?;
    fs::create_dir_all(&into).map_err(|e| io_err(&into, e))?;
    for name in names {
        let asset = index
            .asset(&name)
            .map_err(|e| format!("sdk-{build}: {e}"))?;
        let (kind, ..) = sdk::Asset::parts_of(&name)
            .ok_or_else(|| format!("sdk-{build}: {name} is no slice"))?;
        println!(
            "Downloading {name} ({} MB), once for every project",
            asset.size.div_ceil(1_000_000)
        );
        unpack(base, index, &name, &into, kind.name(), SLICE_LIMIT)?;
    }
    stamp.write(&into)?;
    Ok(package)
}

/// Unpacks the verified tool asset into a fresh temp directory so no stale copy runs.
pub(crate) fn fetch_tool(
    base: &Base,
    index: &Index,
    target: &str,
    dir: &Path,
) -> Result<(tempfile::TempDir, PathBuf), String> {
    let name = sdk::Asset::name(sdk::Kind::Tool, target, sdk::Side::Client);
    let tmp = tempfile::tempdir_in(dir).map_err(|e| io_err(dir, e))?;
    unpack(base, index, &name, tmp.path(), "tool", SLICE_LIMIT)?;
    let exe = format!("cargo-sunrise-mod{}", std::env::consts::EXE_SUFFIX);
    let program = tmp.path().join("tool").join(exe);
    Ok((tmp, program))
}

fn unpack(
    base: &Base,
    index: &Index,
    name: &str,
    dir: &Path,
    into: &str,
    limit: u64,
) -> Result<(), String> {
    let tag = format!("sdk-{}", index.build.commit);
    let archive = dir.join(name);
    let size = index.asset(name).map_err(|e| format!("{tag}: {e}"))?.size;
    let mut body = base.open(&tag, name)?.take(size.saturating_add(1));
    let mut file = fs::File::create(&archive).map_err(|e| io_err(&archive, e))?;
    std::io::copy(&mut body, &mut file).map_err(|e| format!("{tag}/{name}: {e}"))?;
    drop(file);
    sdk::unpack(index, name, &archive, &dir.join(into), limit)
        .map_err(|e| format!("{tag}: {e}"))?;
    fs::remove_file(&archive).map_err(|e| io_err(&archive, e))
}

pub(crate) fn name(index: &Index) -> String {
    let short = &index.build.commit[..7];
    match &index.build.nightly {
        Some(nightly) => format!("{nightly} ({short})"),
        None => short.to_owned(),
    }
}

/// Fetches only `build`'s signed `sdk.json` into `.sunrise/cache/<build>/`.
pub(crate) fn fetch_index_only(project: &Path, build: &str) -> Result<Index, String> {
    fetch_index_only_from(&Base::from_env(), &keys(), project, build)
}

fn fetch_index_only_from(
    base: &Base,
    keys: &[PublicKey],
    project: &Path,
    build: &str,
) -> Result<Index, String> {
    if !revision(build) {
        return Err(format!("{build} is not a build's full commit"));
    }
    let dir = project.join(CACHE).join(build);
    check_dirs(project, &[&dir])?;
    let tag = format!("sdk-{build}");
    let names = [sign::SUMS, sign::SIGNATURE, sdk::INDEX];
    if let [Some(s), Some(sig), Some(b)] =
        names.map(|n| bounded::read_bytes(&dir.join(n), SMALL, Symlinks::Refuse).ok())
        && let Ok(index) = verified_index(&tag, keys, build, &s, &sig, &b)
    {
        return Ok(index);
    }
    let fetched: Vec<_> = names
        .into_iter()
        .map(|name| base.read(&tag, name, SMALL))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("game build {build} has no signed SDK (release {tag}): {e}"))?;
    let index = verified_index(&tag, keys, build, &fetched[0], &fetched[1], &fetched[2])?;
    fs::create_dir_all(&dir).map_err(|e| io_err(&dir, e))?;
    for (name, bytes) in names.iter().zip(&fetched) {
        internals::atomic_write(&dir.join(name), bytes)?;
    }
    Ok(index)
}

pub(crate) fn fetch_build(project: &Path, text: &str) -> Result<PinnedSdk, String> {
    fetch_build_from(&Base::from_env(), &keys(), &release_keys(), project, text)
}

fn fetch_build_from(
    base: &Base,
    keys: &[PublicKey],
    release_keys: &[PublicKey],
    project: &Path,
    text: &str,
) -> Result<PinnedSdk, String> {
    fetch_build_verified(base, keys, release_keys, project, text).map(|(sdk, dir)| sdk.pinned(dir))
}

pub(crate) fn fetch_made_for_surface(project: &Path, build: &str) -> Result<Vec<u8>, String> {
    fetch_build_verified(&Base::from_env(), &keys(), &release_keys(), project, build)
        .map(|(sdk, _)| sdk.surface_bytes)
}

fn fetch_build_verified(
    base: &Base,
    keys: &[PublicKey],
    release_keys: &[PublicKey],
    project: &Path,
    text: &str,
) -> Result<(VerifiedSdk, PathBuf), String> {
    check_dirs(project, &[])?;
    let build = resolve(base, release_keys, text)?;
    let dir = project.join(CACHE).join(&build);
    internals::check_output_dir(&dir)?;
    let sdk =
        fetch_verified(base, keys, &build, &dir, false).map_err(|e| named(text, &build, e))?;
    check_requested_game(text, &sdk.index.build.game).map_err(|e| named(text, &build, e))?;
    Ok((sdk, dir))
}

pub(crate) fn build_data(project: &Path, build: &str) -> Result<PathBuf, String> {
    build_data_from(&Base::from_env(), &keys(), project, build)
}

fn unpack_build_data(base: &Base, index: &Index, dir: &Path) -> Result<(), String> {
    unpack(
        base,
        index,
        build_data::ARCHIVE,
        dir,
        BUILD_DATA,
        BUILD_DATA_LIMIT,
    )
}

fn build_data_from(
    base: &Base,
    keys: &[PublicKey],
    project: &Path,
    build: &str,
) -> Result<PathBuf, String> {
    let dir = project.join(CACHE).join(build);
    let into = dir.join(BUILD_DATA);
    check_dirs(project, &[&dir, &into])?;
    if CacheStamp::new(build, keys).matches(&dir) && into.is_dir() {
        return Ok(into);
    }
    let index = fetch_verified(base, keys, build, &dir, false)?.index;
    unpack_build_data(base, &index, &dir)?;
    Ok(into)
}

/// Fetch release metadata into a private staging directory, not a reusable SDK cache.
pub(crate) fn release_data(
    base: &Base,
    keys: &[PublicKey],
    build: &str,
    staging: &Path,
    with_build_data: bool,
) -> Result<Index, String> {
    let dir = staging.join(build);
    let index = fetch_verified(base, keys, build, &dir, false)?.index;
    if with_build_data {
        unpack_build_data(base, &index, &dir)?;
        let lock = dir.join(format!("{BUILD_DATA}{}", sdk::LOCK_SUFFIX));
        fs::remove_file(&lock).map_err(|e| io_err(&lock, e))?;
    }
    // Strip cache markers so a staged folder is never mistaken for a verified local SDK cache.
    for name in [STAMP, sign::SUMS, sign::SIGNATURE] {
        fs::remove_file(dir.join(name)).map_err(|e| io_err(&dir, e))?;
    }
    Ok(index)
}

#[cfg(test)]
pub(crate) mod tests;
