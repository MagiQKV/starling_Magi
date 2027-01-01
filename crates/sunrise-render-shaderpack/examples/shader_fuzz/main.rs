//! The Rust side of tools/shader_fuzz.py: a seeded robustness fuzzer of the shader-pack
//! translator. Each case is a pack (the committed seed pack, or a pack of `--corpus`), whole, with
//! one or two of its programs mutated by a few named steps (`cases::generate`),
//! and loaded through `load_post` as the game loads a pack, with the game's own inputs
//! (`pack_atlas::game_inputs`).
//!
//!     shader_fuzz [--seed N] [--count N] [--budget SECONDS] [--corpus DIR] [--jobs N]
//!                 [--replay SEED|smoke:N] [--smoke] [--time-limit SECONDS] [--memory-limit MIB]
//!                 [--size-limit MIB] [--shrink-seconds N] [--work-dir DIR] [--seed-pack DIR]
//!
//! Every case keeps these invariants: no panic; done within `--time-limit`; within
//! Every case checks candidate-specific loader results: no panic; within `--time-limit` and
//! `--memory-limit`; active-folder stages within `--size-limit`; loaded modules validate in naga;
//! diagnostics have grounded subjects; typed refusals explain only their exact program or stage;
//! candidate program and compute-stage expectations follow active loader inputs and identities;
//! options, images and includes use the pack parsers. The same case loads identically twice.
//!
//! The run process only lists corpus names and paths. Case processes open and read packs, make
//! cases and shrink failures within `--memory-limit`; each candidate is evaluated in its own
//! bounded worker. Reports include replay arguments, skipped cases and worker outcomes. `--budget`
//! alone runs until it ends, `--count` alone runs that many, both stop at the first limit, and
//! neither defaults to 200. Exits 1 on a failure or when no case ran. `--seed-pack` replaces the
//! committed seed pack (`examples/shader_fuzz/seeds`).
mod cases;
mod check;
mod process;
mod shrink;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use cases::{Case, CaseId, Entry};
use check::{Failure, Outcome, Request};
use process::Process;
use shrink::{Budget, Evaluate, Files, Found, Info};
use sunrise_shaders::Macros;
/// The system allocator, counting: past `LIMIT` bytes in use an allocation fails, and the
/// process aborts with Rust's "memory allocation of N bytes failed".
struct Counting;

static USED: AtomicUsize = AtomicUsize::new(0);
static LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);

impl Counting {
    fn take(size: usize) -> bool {
        let before = USED.fetch_add(size, Ordering::Relaxed);
        if before.saturating_add(size) > LIMIT.load(Ordering::Relaxed) {
            USED.fetch_sub(size, Ordering::Relaxed);
            return false;
        }
        true
    }
}

// SAFETY: every call forwards to `System` with the caller's layout; the count only decides
// whether to forward, and a refused allocation returns null as `GlobalAlloc` allows.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !Self::take(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: the caller's layout, as `GlobalAlloc::alloc` requires.
        let p = unsafe { System.alloc(layout) };
        if p.is_null() {
            USED.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !Self::take(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: as `alloc`.
        let p = unsafe { System.alloc_zeroed(layout) };
        if p.is_null() {
            USED.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        USED.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: `ptr` came from this allocator with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let grow = new_size.saturating_sub(layout.size());
        if !Self::take(grow) {
            return std::ptr::null_mut();
        }
        // SAFETY: `ptr` came from this allocator with `layout`.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if p.is_null() {
            USED.fetch_sub(grow, Ordering::Relaxed);
        } else {
            USED.fetch_sub(layout.size().saturating_sub(new_size), Ordering::Relaxed);
        }
        p
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

struct Options {
    seed: u64,
    /// Cases to generate: none past this many. Unbounded when only `--budget` is given; 200
    /// when neither is.
    count: Option<u64>,
    /// Seconds to generate cases for: none starts past it.
    budget: Option<Duration>,
    corpus: Option<PathBuf>,
    jobs: usize,
    replay: Option<CaseId>,
    smoke: bool,
    time_limit: Duration,
    memory_mib: usize,
    size_limit: usize,
    shrink: Duration,
    work: PathBuf,
    /// The pack the smoke cases take, and the index's first.
    seeds: PathBuf,
    /// This binary, which runs the case and eval processes.
    exe: PathBuf,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        seed: 1,
        count: None,
        budget: None,
        corpus: None,
        jobs: 1,
        replay: None,
        smoke: false,
        time_limit: Duration::from_secs(20),
        memory_mib: 2048,
        size_limit: 16 << 20,
        shrink: Duration::from_secs(120),
        work: PathBuf::from(".local/shader-fuzz"),
        seeds: cases::seed_pack(),
        exe: std::env::current_exe().unwrap_or_default(),
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or(format!("{arg} needs a value")).cloned();
        let number = |v: String| v.parse::<u64>().map_err(|_| format!("{arg}: not a number"));
        match arg.as_str() {
            "--seed" => o.seed = number(value()?)?,
            "--count" => o.count = Some(number(value()?)?),
            "--budget" => o.budget = Some(Duration::from_secs(number(value()?)?)),
            "--corpus" => o.corpus = Some(PathBuf::from(value()?)),
            "--jobs" => o.jobs = number(value()?)?.max(1) as usize,
            "--replay" => {
                let id = value()?;
                let parsed = id
                    .parse()
                    .map_err(|()| format!("{arg}: not a seed or smoke:N"))?;
                o.replay = Some(parsed);
            }
            "--smoke" => o.smoke = true,
            "--time-limit" => o.time_limit = Duration::from_secs(number(value()?)?),
            "--memory-limit" => o.memory_mib = number(value()?)? as usize,
            "--size-limit" => o.size_limit = (number(value()?)? as usize) << 20,
            "--shrink-seconds" => o.shrink = Duration::from_secs(number(value()?)?),
            "--work-dir" => o.work = PathBuf::from(value()?),
            "--seed-pack" => o.seeds = PathBuf::from(value()?),
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    if o.count.is_none() && o.budget.is_none() {
        o.count = Some(200);
    }
    Ok(o)
}

/// The arguments that make case `id` of run `o` again, alone (`--replay`), with what decides
/// its failures: the seed pack when the run had its own (`--seed-pack`: the smoke cases are its
/// programs, and it is the first pack a generated case draws from), the corpus a generated case
/// draws its pack from (the smoke cases take the seed pack only), and the run's time, memory and
/// size limits.
fn replay_args(o: &Options, id: CaseId) -> Vec<String> {
    let mut out = vec!["--replay".to_owned(), id.to_string()];
    if o.seeds != cases::seed_pack() {
        out.push("--seed-pack".to_owned());
        out.push(o.seeds.to_string_lossy().into_owned());
    }
    if let (CaseId::Seed(_), Some(corpus)) = (id, &o.corpus) {
        out.push("--corpus".to_owned());
        out.push(corpus.to_string_lossy().into_owned());
    }
    for (flag, value) in [
        ("--time-limit", o.time_limit.as_secs()),
        ("--memory-limit", o.memory_mib as u64),
        ("--size-limit", (o.size_limit >> 20) as u64),
    ] {
        out.push(flag.to_owned());
        out.push(value.to_string());
    }
    out
}

/// `args` as one POSIX shell line: each argument as it is when it holds only characters the
/// shell takes literally, else in single quotes (a `'` in it written `'"'"'`).
fn shell_line(args: &[String]) -> String {
    let plain = |a: &str| {
        !a.is_empty()
            && a.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"@%+=:,./_-".contains(&b))
    };
    let quoted: Vec<String> = args
        .iter()
        .map(|a| {
            if plain(a) {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', "'\"'\"'"))
            }
        })
        .collect();
    quoted.join(" ")
}

// ---------------------------------------------------------------------------------------------
// Running cases

/// Explicit destinations may be new or empty. Claim an empty folder before any worker
/// runs, so two processes cannot both observe it empty and start deleting scratch files.
fn claim_folder(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    if std::fs::read_dir(dir)?.next().transpose()?.is_some() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "work directory is not empty",
        ));
    }
    std::fs::File::create_new(dir.join(".shader-fuzz-run"))?;
    Ok(())
}

fn default_folder(base: &Path) -> std::io::Result<PathBuf> {
    let runs = base.join("runs");
    std::fs::create_dir_all(&runs)?;
    for index in 0u64.. {
        let dir = runs.join(format!("{}-{index}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// Only ordinary path components can be created below the run's shader directory.
fn safe_component(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with(['.', ' '])
        || part.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
        || part.chars().any(char::is_control)
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    );
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    !device
        && !port.is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

/// A path of `files` that can't be written below the run's shader directory.
fn unstageable(files: &Files) -> Option<&String> {
    files.keys().find(|p| !p.split('/').all(safe_component))
}

/// Validate the whole pack before replacing any previous scratch data.
fn write_pack(dir: &Path, files: &Files) -> std::io::Result<()> {
    if let Some(path) = unstageable(files) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid pack path {path:?}"),
        ));
    }
    let root = dir.join("shaders");
    match std::fs::remove_dir_all(&root) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::create_dir_all(&root)?;
    for (path, bytes) in files {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::File::create_new(file)?.write_all(bytes)?;
    }
    Ok(())
}

/// An I/O error belongs to the driver; it must never be recorded as a translator finding.
fn output<T>(path: &Path, result: std::io::Result<T>) -> T {
    result.unwrap_or_else(|e| {
        eprintln!("shader_fuzz: staging {}: {e}", path.display());
        std::process::exit(2)
    })
}

/// Runs cases in this process (tests; the time and memory bounds don't apply).
#[cfg(test)]
struct InProcess {
    dir: PathBuf,
}

#[cfg(test)]
impl Evaluate for InProcess {
    fn eval(&mut self, files: &Files, request: &Request) -> Outcome {
        write_pack(&self.dir, files).expect("test pack is writable");
        check::check(&self.dir, request)
    }
}

fn request_value(r: &Request) -> serde_json::Value {
    serde_json::json!({
        "dim": r.dim,
        "flat": r.flat,
        "expect": r.expect,
        "expect_compute": r.expect_compute,
        "size_limit": r.size_limit,
    })
}

fn strings(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn parse_request(v: &serde_json::Value) -> Request {
    Request {
        dim: v["dim"].as_u64().unwrap_or(0) as usize,
        flat: v["flat"].as_bool().unwrap_or(true),
        expect: strings(&v["expect"]),
        expect_compute: strings(&v["expect_compute"]),
        size_limit: v["size_limit"].as_u64().unwrap_or(u64::MAX) as usize,
    }
}

fn outcome_json(o: &Outcome) -> String {
    let failures: Vec<_> = o
        .failures
        .iter()
        .map(|f| [&f.invariant, &f.detail])
        .collect();
    serde_json::json!({
        "failures": failures,
        "loaded": o.loaded,
        "compute_loaded": o.compute_loaded,
        "shadow_pass": o.shadow_pass
    })
    .to_string()
}

fn parse_outcome(line: &str) -> Option<Outcome> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let failures = v["failures"]
        .as_array()?
        .iter()
        .map(|f| match &strings(f)[..] {
            [invariant, detail] => Some(Failure::new(invariant, detail.clone())),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Outcome {
        failures,
        loaded: strings(&v["loaded"]),
        compute_loaded: strings(&v["compute_loaded"]),
        shadow_pass: v["shadow_pass"].as_bool()?,
    })
}

fn id_value(id: CaseId) -> serde_json::Value {
    match id {
        CaseId::Seed(seed) => serde_json::json!({"seed": seed}),
        CaseId::Smoke(n) => serde_json::json!({"smoke": n}),
    }
}

fn parse_id(v: &serde_json::Value) -> Option<CaseId> {
    match (v["seed"].as_u64(), v["smoke"].as_u64()) {
        (Some(seed), None) => Some(CaseId::Seed(seed)),
        (None, Some(n)) => Some(CaseId::Smoke(n as usize)),
        _ => None,
    }
}

fn info_value(i: &Info) -> serde_json::Value {
    serde_json::json!({
        "seed": i.seed, "pack": i.pack, "dim": i.dim, "flat": i.flat, "programs": i.programs,
        "bytes": i.bytes, "steps": i.steps,
    })
}

fn parse_info(v: &serde_json::Value) -> Option<Info> {
    Some(Info {
        seed: v["seed"].as_u64()?,
        pack: v["pack"].as_str()?.to_owned(),
        dim: v["dim"]
            .as_u64()
            .map(|d| d as usize)
            .filter(|&d| d < cases::DIMENSIONS.len()),
        flat: v["flat"].as_bool(),
        programs: strings(&v["programs"]),
        bytes: v["bytes"].as_u64()? as usize,
        steps: v["steps"].as_u64()? as usize,
    })
}

fn found_value(f: &Found) -> serde_json::Value {
    serde_json::json!({
        "id": id_value(f.id), "case": info_value(&f.case), "request": request_value(&f.request),
        "failure": [f.failure.invariant, f.failure.detail], "step": f.step,
    })
}

fn parse_found(v: &serde_json::Value) -> Option<Found> {
    let failure = match &strings(&v["failure"])[..] {
        [invariant, detail] => Failure::new(invariant, detail.clone()),
        _ => return None,
    };
    Some(Found {
        id: parse_id(&v["id"])?,
        case: parse_info(&v["case"])?,
        request: parse_request(&v["request"]),
        failure,
        step: v["step"].as_str()?.to_owned(),
    })
}

/// The eval worker: a case's pack folder and request in, its outcome out, a line each.
fn worker(memory_mib: usize) {
    std::panic::set_hook(Box::new(|info| {
        let at = info
            .location()
            .map_or(String::new(), |l| format!("{}:{}", l.file(), l.line()));
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let text = format!("{at}: {}", check::shape(&message));
        check::PANIC_AT.with(|p| *p.borrow_mut() = Some(text));
    }));
    LIMIT.store(memory_mib << 20, Ordering::Relaxed);
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let v: serde_json::Value = serde_json::from_str(&line).expect("a request");
        let dir = PathBuf::from(v["dir"].as_str().unwrap_or("."));
        let outcome = check::check(&dir, &parse_request(&v["request"]));
        let _ = writeln!(out, "{}", outcome_json(&outcome));
        let _ = out.flush();
    }
}

/// The eval worker of a case process: each candidate pack written to `dir` and checked there.
struct Worker {
    dir: PathBuf,
    memory_mib: usize,
    time_limit: Duration,
    process: Process,
}

impl Worker {
    fn new(exe: &Path, dir: PathBuf, memory_mib: usize, time_limit: Duration) -> Self {
        let args = ["worker".to_owned(), memory_mib.to_string()];
        Self {
            dir,
            memory_mib,
            time_limit,
            process: Process::new(exe, &args, None),
        }
    }
}

/// A pack a case process could not write to its folder (a file name the run can't write, a
/// file where the pack also has a folder of that name, a write that failed): the case's, not a
/// translator finding. Raised as a panic payload through the case's run, caught by `staged`.
struct Staging(String);

/// `files` written as the pack in `dir`, or `Staging` raised.
fn stage(dir: &Path, files: &Files) {
    if let Err(e) = write_pack(dir, files) {
        std::panic::panic_any(Staging(format!("{}: {e}", dir.display())));
    }
}

/// `run`'s result, or why a pack it wrote could not be staged.
fn staged<T>(run: impl FnOnce() -> T) -> Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(value) => Ok(value),
        Err(payload) => match payload.downcast::<Staging>() {
            Ok(staging) => Err(staging.0),
            Err(payload) => std::panic::resume_unwind(payload),
        },
    }
}

impl Evaluate for Worker {
    fn eval(&mut self, files: &Files, request: &Request) -> Outcome {
        stage(&self.dir, files);
        let line = serde_json::json!({"dir": self.dir, "request": request_value(request)});
        let reply = self.process.ask(&line.to_string(), self.time_limit);
        if let Ok(line) = &reply
            && let Some(outcome) = parse_outcome(line)
        {
            return outcome;
        }
        let failure = self.process.fail(&reply, self.time_limit, self.memory_mib);
        Outcome {
            failures: vec![failure],
            ..Default::default()
        }
    }
}

fn reaches(
    files: &Files,
    folder: &str,
    program: &str,
    target: &str,
    previous_sources: &BTreeMap<String, String>,
    candidate_sources: &BTreeMap<String, String>,
) -> bool {
    let mut pending: Vec<String> = files
        .keys()
        .filter(|path| cases::owns_in(folder, program, path))
        .cloned()
        .collect();
    let mut seen = BTreeSet::new();
    while let Some(path) = pending.pop() {
        if path == target {
            return true;
        }
        if !seen.insert(path.clone()) {
            continue;
        }
        if let Some(source) = candidate_sources
            .get(&path)
            .or_else(|| previous_sources.get(&path))
        {
            pending.extend(cases::includes(&path, source));
        }
    }
    false
}

fn program_enabled(
    sources: &BTreeMap<String, String>,
    properties_text: &str,
    folder: &str,
    program: &str,
) -> bool {
    let mut macros = Macros::standard();
    macros.define_renderer(4);
    sunrise_shaders::program_enabled_from_sources(
        properties_text,
        folder,
        program,
        sources,
        &macros,
    )
}

fn source_texts(files: &Files) -> BTreeMap<String, String> {
    cases::source_texts(files)
}

#[cfg(test)]
fn effective_properties(files: &Files) -> sunrise_shaders::Properties {
    let sources = source_texts(files);
    let properties_text = cases::properties_text(files);
    effective_properties_from_sources(&sources, &properties_text)
}

fn effective_properties_from_sources(
    sources: &BTreeMap<String, String>,
    properties_text: &str,
) -> sunrise_shaders::Properties {
    let mut macros = Macros::standard();
    macros.define_renderer(4);
    sunrise_shaders::properties_from_admitted(properties_text, sources, &macros)
}

fn effective_option_macros_from_sources(sources: &BTreeMap<String, String>) -> Macros {
    let mut macros = Macros::standard();
    macros.define_renderer(4);
    sunrise_shaders::options_from_admitted(sources, &macros)
}

fn image_settings(properties: &sunrise_shaders::Properties) -> Vec<(String, String)> {
    properties
        .entries
        .iter()
        .filter(|entry| entry.key.starts_with("image."))
        .map(|entry| (entry.key.clone(), entry.value.clone()))
        .collect()
}

/// Expected refusals follow this candidate's active folder, stage files, and effective enable state.
struct CandidateInputs {
    folder: String,
    sources: BTreeMap<String, String>,
    properties_text: String,
    option_inputs: (BTreeSet<String>, BTreeMap<String, String>),
    properties: sunrise_shaders::Properties,
    option_macros: Macros,
    shadow_pass: bool,
    programs: Vec<String>,
    compute_stages: Vec<String>,
    enabled: RefCell<HashMap<String, bool>>,
}

impl CandidateInputs {
    fn new(dim: usize, files: &Files) -> Self {
        let sources = source_texts(files);
        let properties_text = cases::properties_text(files);
        let option_inputs = sunrise_shaders::admitted_options_and_switches(&sources);
        Self::build(dim, files, sources, properties_text, option_inputs)
    }

    fn for_candidate(dim: usize, files: &Files, previous_files: &Files, previous: &Self) -> Self {
        let sources = source_texts(files);
        let properties_text = cases::properties_text(files);
        let option_inputs = sunrise_shaders::admitted_options_and_switches(&sources);
        if previous.eligibility_unchanged(dim, files, previous_files, &sources, &option_inputs) {
            let properties = effective_properties_from_sources(&sources, &properties_text);
            return Self {
                folder: previous.folder.clone(),
                sources,
                properties_text,
                option_inputs,
                properties,
                option_macros: previous.option_macros.clone(),
                shadow_pass: previous.shadow_pass,
                programs: previous.programs.clone(),
                compute_stages: previous.compute_stages.clone(),
                enabled: RefCell::new(previous.enabled.borrow().clone()),
            };
        }
        Self::build(dim, files, sources, properties_text, option_inputs)
    }

    fn build(
        dim: usize,
        files: &Files,
        sources: BTreeMap<String, String>,
        properties_text: String,
        option_inputs: (BTreeSet<String>, BTreeMap<String, String>),
    ) -> Self {
        let folder = cases::active_folder(dim, files);
        let properties = effective_properties_from_sources(&sources, &properties_text);
        let option_macros = effective_option_macros_from_sources(&sources);
        let mut inputs = Self {
            folder,
            sources,
            properties_text,
            option_inputs,
            properties,
            option_macros,
            shadow_pass: false,
            programs: Vec::new(),
            compute_stages: Vec::new(),
            enabled: RefCell::new(HashMap::new()),
        };
        inputs.shadow_pass = inputs.shadow_pass_from(files);
        inputs.programs =
            cases::programs_in_sources(&inputs.folder, files, &inputs.sources, inputs.shadow_pass);
        inputs.compute_stages = cases::compute_stages_in_sources(
            &inputs.folder,
            files,
            &inputs.sources,
            inputs.shadow_pass,
        );
        inputs
    }

    fn eligibility_unchanged(
        &self,
        dim: usize,
        files: &Files,
        previous_files: &Files,
        sources: &BTreeMap<String, String>,
        option_inputs: &(BTreeSet<String>, BTreeMap<String, String>),
    ) -> bool {
        if cases::active_folder(dim, files) != self.folder
            || files.keys().ne(previous_files.keys())
            || files.get("shaders.properties") != previous_files.get("shaders.properties")
            || self.sources.keys().ne(sources.keys())
            || *option_inputs != self.option_inputs
        {
            return false;
        }

        let shadow_override = matches!(
            self.properties.get("shadow.enabled").map(str::trim),
            Some("true" | "false")
        );
        for (path, source) in sources {
            let Some(previous) = self.sources.get(path) else {
                return false;
            };
            if previous == source {
                continue;
            }
            if cases::includes(path, previous) != cases::includes(path, source)
                || (!shadow_override
                    && (may_read_shadow_sampler(previous) || may_read_shadow_sampler(source)))
            {
                return false;
            }
        }
        true
    }

    fn program_enabled(&self, name: &str) -> bool {
        if let Some(enabled) = self.enabled.borrow().get(name) {
            return *enabled;
        }
        let enabled = program_enabled(&self.sources, &self.properties_text, &self.folder, name);
        self.enabled.borrow_mut().insert(name.to_owned(), enabled);
        enabled
    }

    /// The loader decides this from compiled sampler interfaces. Predict it from reachable
    /// non-shadow shader inputs, while honoring the loader's explicit override.
    fn shadow_pass_from(&self, files: &Files) -> bool {
        match self.properties.get("shadow.enabled").map(str::trim) {
            Some("true") => return true,
            Some("false") => return false,
            _ => {}
        }

        let mut programs = cases::programs_in_sources(&self.folder, files, &self.sources, false);
        programs.extend(
            cases::compute_stages_in_sources(&self.folder, files, &self.sources, false)
                .into_iter()
                .map(|stage| cases::compute_stage_owner(&stage).to_owned()),
        );
        programs.sort();
        programs.dedup();

        let features = self
            .properties
            .get("iris.features.required")
            .into_iter()
            .chain(self.properties.get("iris.features.optional"));
        programs.iter().any(|program| {
            let mut pending: Vec<String> = files
                .keys()
                .filter(|path| cases::owns_in(&self.folder, program, path))
                .cloned()
                .collect();
            let mut seen = BTreeSet::new();
            while let Some(path) = pending.pop() {
                if !seen.insert(path.clone()) {
                    continue;
                }
                let Some(source) = self.sources.get(&path) else {
                    continue;
                };
                if source_reads_shadow_sampler(source, features.clone()) {
                    return true;
                }
                pending.extend(cases::includes(&path, source));
            }
            false
        })
    }
}

fn may_read_shadow_sampler(source: &str) -> bool {
    ["shadow", "watershadow", "shadowtex", "shadowcolor"]
        .iter()
        .any(|name| source.contains(name))
}

fn source_reads_shadow_sampler<'a>(source: &str, features: impl Iterator<Item = &'a str>) -> bool {
    let higher_shadowcolor = features
        .flat_map(str::split_whitespace)
        .any(|feature| feature.eq_ignore_ascii_case("HIGHER_SHADOWCOLOR"));
    let mut code = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '/' && chars.peek() == Some(&'/') {
            chars.next();
            for ch in chars.by_ref() {
                if ch == '\n' {
                    code.push('\n');
                    break;
                }
            }
        } else if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(ch) = chars.next() {
                if ch == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
                if ch == '\n' {
                    code.push('\n');
                }
            }
        } else {
            code.push(ch);
        }
    }
    code.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .any(|name| {
            matches!(
                name,
                "shadow"
                    | "watershadow"
                    | "shadowtex0"
                    | "shadowtex1"
                    | "shadowtex0HW"
                    | "shadowtex1HW"
                    | "shadowcolor"
                    | "shadowcolor0"
                    | "shadowcolor1"
            ) || (higher_shadowcolor
                && name.strip_prefix("shadowcolor").is_some_and(|suffix| {
                    suffix
                        .parse::<u8>()
                        .is_ok_and(|number| (2..=7).contains(&number))
                }))
        })
}

fn expectations(case: &Case, base: &Outcome, files: &Files) -> (Vec<String>, Vec<String>) {
    let previous = CandidateInputs::new(case.dim, &case.files);
    expectations_with_previous(case, base, files, &previous)
}

fn expectations_with_previous(
    case: &Case,
    base: &Outcome,
    files: &Files,
    previous: &CandidateInputs,
) -> (Vec<String>, Vec<String>) {
    let candidate = CandidateInputs::for_candidate(case.dim, files, &case.files, previous);
    (
        expect_with_inputs(case, base, files, previous, &candidate),
        expect_compute_with_inputs(case, base, files, previous, &candidate),
    )
}

#[cfg(test)]
fn expect(case: &Case, base: &Outcome, files: &Files) -> Vec<String> {
    expectations(case, base, files).0
}

fn expect_with_inputs(
    case: &Case,
    base: &Outcome,
    files: &Files,
    previous: &CandidateInputs,
    candidate: &CandidateInputs,
) -> Vec<String> {
    let previous_dispatch = &previous.programs;
    let active = &candidate.programs;
    let mut paths: BTreeSet<String> = case.files.keys().chain(files.keys()).cloned().collect();
    paths.retain(|path| case.files.get(path) != files.get(path));
    let options_changed = previous.option_macros != candidate.option_macros;
    let image_settings_changed =
        image_settings(&previous.properties) != image_settings(&candidate.properties);
    active
        .iter()
        .filter(|name| {
            !cases::setup_program(name)
                && files.contains_key(&cases::in_folder(&candidate.folder, &format!("{name}.vsh")))
                && files.contains_key(&cases::in_folder(&candidate.folder, &format!("{name}.fsh")))
        })
        .filter(|name| {
            let enabled_before = previous.program_enabled(name);
            let enabled_after = candidate.program_enabled(name);
            let enabled_transition = !enabled_before && enabled_after;
            let newly_active = candidate.folder != previous.folder
                || !previous_dispatch.contains(name)
                || enabled_transition;
            if !newly_active && !base.loaded.contains(name) {
                return false;
            }
            if !enabled_after {
                return false;
            }
            candidate.folder != previous.folder
                || enabled_transition
                || options_changed
                || image_settings_changed
                || paths.iter().any(|path| {
                    reaches(
                        files,
                        &candidate.folder,
                        name,
                        path,
                        &previous.sources,
                        &candidate.sources,
                    )
                })
        })
        .cloned()
        .collect()
}

/// Candidate compute stages selected by source files, loader enable expressions and the same
/// option macros as the real loader. Stage names remain distinct even when one owner has siblings.
#[cfg(test)]
fn expect_compute(case: &Case, base: &Outcome, files: &Files) -> Vec<String> {
    expectations(case, base, files).1
}

fn expect_compute_with_inputs(
    case: &Case,
    base: &Outcome,
    files: &Files,
    previous: &CandidateInputs,
    candidate: &CandidateInputs,
) -> Vec<String> {
    let previous_stages = &previous.compute_stages;
    let active = &candidate.compute_stages;
    let mut paths: BTreeSet<String> = case.files.keys().chain(files.keys()).cloned().collect();
    paths.retain(|path| case.files.get(path) != files.get(path));
    let options_changed = previous.option_macros != candidate.option_macros;
    let image_settings_changed =
        image_settings(&previous.properties) != image_settings(&candidate.properties);
    active
        .iter()
        .filter(|stage| {
            let owner = cases::compute_stage_owner(stage);
            let enabled_before = previous.program_enabled(stage);
            let enabled_after = candidate.program_enabled(stage);
            let enabled_transition = !enabled_before && enabled_after;
            let newly_active = candidate.folder != previous.folder
                || !previous_stages.contains(stage)
                || enabled_transition;
            if !newly_active && !base.compute_loaded.contains(stage) {
                return false;
            }
            candidate.folder != previous.folder
                || newly_active
                || options_changed
                || image_settings_changed
                || previous.properties.get(&format!("indirect.{stage}"))
                    != candidate.properties.get(&format!("indirect.{stage}"))
                || paths.iter().any(|path| {
                    reaches(
                        files,
                        &candidate.folder,
                        owner,
                        path,
                        &previous.sources,
                        &candidate.sources,
                    )
                })
        })
        .cloned()
        .collect()
}

/// A case's pack, dimension and terrain: its unmutated load (the pack is whole whatever programs
/// the steps edit).
type BaseKey = (String, usize, bool);
type BaseInputKey = (String, usize);
const BASE_INPUT_CACHE_LIMIT: usize = 8;

/// Runs made cases through `ev`, keeping each unmutated case's outcome.
struct Runner<E> {
    ev: E,
    bases: HashMap<BaseKey, Outcome>,
    base_inputs: HashMap<BaseInputKey, CandidateInputs>,
    base_input_order: VecDeque<BaseInputKey>,
    size_limit: usize,
}

impl<E: Evaluate> Runner<E> {
    fn new(ev: E, size_limit: usize) -> Self {
        Self {
            ev,
            bases: HashMap::new(),
            base_inputs: HashMap::new(),
            base_input_order: VecDeque::new(),
            size_limit,
        }
    }

    fn request(&self, case: &Case, expect: Vec<String>, expect_compute: Vec<String>) -> Request {
        Request {
            dim: case.dim,
            flat: case.flat,
            expect,
            expect_compute,
            size_limit: self.size_limit,
        }
    }

    /// Case `id` (`case`)'s failures, each with its first failing step.
    fn run(&mut self, id: CaseId, case: &Case) -> Vec<Found> {
        let key = (case.pack.clone(), case.dim, case.flat);
        let base = match self.bases.get(&key) {
            Some(base) => base.clone(),
            None => {
                let baseline_request = self.request(case, Vec::new(), Vec::new());
                let base = self.ev.eval(&case.files, &baseline_request);
                self.bases.insert(key, base.clone());
                base
            }
        };
        let input_key = (case.pack.clone(), case.dim);
        if !self.base_inputs.contains_key(&input_key) {
            if self.base_inputs.len() == BASE_INPUT_CACHE_LIMIT
                && let Some(evicted) = self.base_input_order.pop_front()
            {
                self.base_inputs.remove(&evicted);
            }
            self.base_inputs.insert(
                input_key.clone(),
                CandidateInputs::new(case.dim, &case.files),
            );
        }
        self.base_input_order.retain(|key| key != &input_key);
        self.base_input_order.push_back(input_key.clone());
        let previous_inputs = self
            .base_inputs
            .get(&input_key)
            .expect("base candidate inputs are cached");
        let files = case.materialize();
        let (expected_programs, expected_compute) =
            expectations_with_previous(case, &base, &files, previous_inputs);
        let request = self.request(case, expected_programs, expected_compute);
        let outcome = self.ev.eval(&files, &request);
        let info = Info::of(case, &files);
        let size_limit = self.size_limit;
        outcome
            .failures
            .into_iter()
            .map(|failure| {
                let signature = failure.signature();
                let step = shrink::first_step_with(
                    &mut self.ev,
                    case,
                    &signature,
                    |candidate, candidate_files| {
                        let (expect, expect_compute) = expectations_with_previous(
                            candidate,
                            &base,
                            candidate_files,
                            previous_inputs,
                        );
                        Request {
                            dim: candidate.dim,
                            flat: candidate.flat,
                            expect,
                            expect_compute,
                            size_limit,
                        }
                    },
                );
                Found {
                    id,
                    case: info.clone(),
                    step,
                    request: request.clone(),
                    failure,
                }
            })
            .collect()
    }
}

/// What a group's shrunk case holds: its steps, its files and their lines.
#[derive(Debug, PartialEq)]
struct Summary {
    steps: Vec<String>,
    files: Vec<String>,
    lines: usize,
}

impl Summary {
    fn of(shrunk: &shrink::Shrunk) -> Self {
        Self {
            steps: shrunk
                .steps
                .iter()
                .map(|s| format!("{} {}", s.kind.name(), s.file))
                .collect(),
            files: shrunk.files.keys().cloned().collect(),
            lines: shrunk
                .files
                .values()
                .map(|b| b.split(|&c| c == b'\n').filter(|l| !l.is_empty()).count())
                .sum(),
        }
    }
}

/// What running a case gave.
#[derive(Debug, PartialEq)]
enum Ran {
    /// Its failures.
    Found(Vec<Found>),
    /// It makes no case (`cases::NoCase`), or its pack could not be staged: why.
    Skipped(String),
    /// A smoke case past the last (or past a seed pack that doesn't open), why: the smoke cases
    /// end there; a replay of it is skipped, with why.
    Past(String),
}

impl From<cases::NoCase> for Ran {
    fn from(no: cases::NoCase) -> Self {
        match no {
            cases::NoCase::Past(why) => Ran::Past(why),
            no => Ran::Skipped(no.to_string()),
        }
    }
}

/// Where a run's cases are made and run: case processes in a run, this process in tests.
trait Cases {
    fn run(&mut self, id: CaseId) -> Ran;

    /// `found`'s case shrunk within `seconds` while it fails the same way, written as a pack in
    /// `dir`; `None` when it can't be made again.
    fn shrink(&mut self, found: &Found, seconds: Duration, dir: &Path) -> Option<Summary>;
}

/// Cases made, read and run in this process: what a case process does, and the tests.
struct Local<'a, E> {
    index: &'a [Entry],
    runner: Runner<E>,
}

impl<E: Evaluate> Cases for Local<'_, E> {
    fn run(&mut self, id: CaseId) -> Ran {
        match cases::sample(self.index, id) {
            Ok(case) => Ran::Found(self.runner.run(id, &case)),
            Err(no) => no.into(),
        }
    }

    fn shrink(&mut self, found: &Found, seconds: Duration, dir: &Path) -> Option<Summary> {
        let case = cases::sample(self.index, found.id).ok()?;
        let budget = Budget {
            evals: 4000,
            until: Instant::now() + seconds,
        };
        let signature = found.failure.signature();
        let baseline_request = Request {
            expect: Vec::new(),
            expect_compute: Vec::new(),
            ..found.request.clone()
        };
        let base = self.runner.ev.eval(&case.files, &baseline_request);
        let size_limit = self.runner.size_limit;
        let shrunk = shrink::shrink_with(
            &mut self.runner.ev,
            &case,
            &signature,
            budget,
            |candidate, files| {
                let (expect, expect_compute) = expectations(candidate, &base, files);
                Request {
                    dim: candidate.dim,
                    flat: candidate.flat,
                    expect,
                    expect_compute,
                    size_limit,
                }
            },
        );
        stage(dir, &shrunk.files);
        Some(Summary::of(&shrunk))
    }
}

/// A case process: the run's index and limits first, then cases to make and run, or a group's
/// case to shrink. Each case's pack is opened and read here, within `--memory-limit`, so a pack
/// that exhausts it ends this process and is that case's failure, not the run's.
fn case_process() {
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let Some(Ok(config)) = lines.next() else {
        return;
    };
    let config: serde_json::Value = serde_json::from_str(&config).expect("a configuration");
    let index: Vec<Entry> = config["index"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some(Entry {
                name: e[0].as_str()?.to_owned(),
                path: PathBuf::from(e[1].as_str()?),
            })
        })
        .collect();
    let memory_mib = config["memory_mib"].as_u64().unwrap_or(2048) as usize;
    let time_limit = Duration::from_secs(config["time_limit"].as_u64().unwrap_or(20));
    let size_limit = config["size_limit"].as_u64().unwrap_or(u64::MAX) as usize;
    let dir = PathBuf::from(config["dir"].as_str().expect("a worker directory"));
    LIMIT.store(memory_mib << 20, Ordering::Relaxed);
    // A pack that can't be staged is answered (`staged`), not a crash to report.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if info.payload().downcast_ref::<Staging>().is_none() {
            report(info);
        }
    }));
    let exe = std::env::current_exe().expect("this binary");
    let ev = Worker::new(&exe, dir, memory_mib, time_limit);
    let mut local = Local {
        index: &index,
        runner: Runner::new(ev, size_limit),
    };
    let mut out = std::io::stdout();
    let mut reply = |v: serde_json::Value| {
        let _ = writeln!(out, "{v}");
        let _ = out.flush();
    };
    for line in lines {
        let Ok(line) = line else { break };
        let v: serde_json::Value = serde_json::from_str(&line).expect("a request");
        if let Some(found) = parse_found(&v["shrink"]) {
            let seconds = Duration::from_secs(v["seconds"].as_u64().unwrap_or(0));
            let dir = PathBuf::from(v["dir"].as_str().expect("a group directory"));
            let summary = match staged(|| local.shrink(&found, seconds, &dir)) {
                Ok(summary) => summary.map(
                    |s| serde_json::json!({"steps": s.steps, "files": s.files, "lines": s.lines}),
                ),
                Err(why) => {
                    reply(serde_json::json!({"shrunk": null, "staging": why}));
                    continue;
                }
            };
            reply(serde_json::json!({ "shrunk": summary }));
            continue;
        }
        let id = parse_id(&v["run"]).expect("a case");
        let case = match cases::sample(&index, id) {
            Ok(case) => case,
            Err(cases::NoCase::Past(why)) => {
                reply(serde_json::json!({ "past": why }));
                continue;
            }
            Err(no) => {
                reply(serde_json::json!({ "skipped": no.to_string() }));
                continue;
            }
        };
        reply(serde_json::json!({"sampled": info_value(&Info::sampled(&case))}));
        // A pack the run can't write makes no case: the driver's limit, not the translator's.
        match staged(|| local.runner.run(id, &case)) {
            Ok(found) => reply(
                serde_json::json!({"found": found.iter().map(found_value).collect::<Vec<_>>()}),
            ),
            Err(why) => reply(
                serde_json::json!({ "skipped": format!("{}: can't stage the pack: {why}", case.pack) }),
            ),
        }
    }
    // The run's requests ended: the eval worker's end too, waited for, and how it ended.
    let worker = local.runner.ev.process.close().map(|c| c.status);
    reply(serde_json::json!({ "closed": worker }));
}

/// A case process of the run, from the coordinator's side.
struct Remote<'a> {
    index: &'a [Entry],
    o: &'a Options,
    process: Process,
}

impl<'a> Remote<'a> {
    fn new(index: &'a [Entry], o: &'a Options, n: usize) -> Self {
        let config = serde_json::json!({
            "index": index.iter().map(|e| (&e.name, &e.path)).collect::<Vec<_>>(),
            "memory_mib": o.memory_mib,
            "time_limit": o.time_limit.as_secs(),
            "size_limit": o.size_limit,
            "dir": o.work.join(format!("worker{n}")),
        });
        Self {
            index,
            o,
            process: Process::new(&o.exe, &["case".to_owned()], Some(config.to_string())),
        }
    }

    /// Case `id`, whose process ended (`reply`) at `step`: the case's failure.
    fn died(
        &mut self,
        id: CaseId,
        case: Option<Info>,
        reply: &Result<String, RecvTimeoutError>,
        limit: Duration,
        step: &str,
    ) -> Found {
        let failure = self.process.fail(reply, limit, self.o.memory_mib);
        let case = case.unwrap_or_else(|| Info {
            seed: id.seed(),
            pack: self.index[id.pack(self.index.len())].name.clone(),
            dim: None,
            flat: None,
            programs: Vec::new(),
            bytes: 0,
            steps: 0,
        });
        Found {
            id,
            request: Request {
                dim: case.dim.unwrap_or(0),
                flat: case.flat.unwrap_or(true),
                expect: Vec::new(),
                expect_compute: Vec::new(),
                size_limit: self.o.size_limit,
            },
            case,
            failure,
            step: step.to_owned(),
        }
    }
}

impl Remote<'_> {
    /// The case process closed at the end of its cases: how it and its eval worker ended, as
    /// the report lists them (`None` when it never started).
    fn finish(mut self) -> Option<serde_json::Value> {
        let closed = self.process.close()?;
        let worker = closed
            .lines
            .iter()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .find_map(|v| v.get("closed").cloned());
        Some(serde_json::json!({"exit": closed.status, "worker": worker}))
    }
}

impl Cases for Remote<'_> {
    fn run(&mut self, id: CaseId) -> Ran {
        let limit = self.o.time_limit;
        let request = serde_json::json!({"run": id_value(id)}).to_string();
        let reply = self.process.ask(&request, limit);
        let sampled = reply
            .as_ref()
            .ok()
            .and_then(|l| serde_json::from_str::<serde_json::Value>(l).ok());
        let info = match &sampled {
            Some(v) if v["past"].is_string() => {
                return Ran::Past(v["past"].as_str().unwrap_or("").to_owned());
            }
            Some(v) if v["skipped"].is_string() => {
                return Ran::Skipped(v["skipped"].as_str().unwrap_or("").to_owned());
            }
            Some(v) => parse_info(&v["sampled"]),
            None => None,
        };
        let Some(info) = info else {
            return Ran::Found(vec![self.died(id, None, &reply, limit, "sample")]);
        };
        // The base and the case, then the steps one by one: each eval is bounded by the
        // worker's limit, so this bounds only a case process that stopped answering.
        let limit = limit * (info.steps as u32 + 3) + Duration::from_secs(30);
        let reply = self.process.next(limit);
        let answer = reply
            .as_ref()
            .ok()
            .and_then(|l| serde_json::from_str::<serde_json::Value>(l).ok());
        if let Some(why) = answer.as_ref().and_then(|v| v["skipped"].as_str()) {
            return Ran::Skipped(why.to_owned());
        }
        let found = answer.and_then(|v| {
            v["found"]
                .as_array()
                .map(|f| f.iter().map(parse_found).collect::<Option<Vec<Found>>>())
        });
        match found {
            Some(Some(found)) => Ran::Found(found),
            _ => Ran::Found(vec![self.died(id, Some(info), &reply, limit, "run")]),
        }
    }

    fn shrink(&mut self, found: &Found, seconds: Duration, dir: &Path) -> Option<Summary> {
        let request = serde_json::json!({
            "shrink": found_value(found), "seconds": seconds.as_secs(), "dir": dir,
        });
        let limit = seconds + self.o.time_limit * 3 + Duration::from_secs(30);
        let reply = self.process.ask(&request.to_string(), limit);
        let shrunk = reply
            .as_ref()
            .ok()
            .and_then(|l| serde_json::from_str::<serde_json::Value>(l).ok());
        let Some(v) = shrunk else {
            let _ = self.process.fail(&reply, limit, self.o.memory_mib);
            return None;
        };
        if let Some(why) = v["staging"].as_str() {
            eprintln!(
                "shader_fuzz: {}: can't stage the shrunk case: {why}",
                found.case.pack
            );
        }
        let s = &v["shrunk"];
        Some(Summary {
            steps: strings(&s["steps"]),
            files: strings(&s["files"]),
            lines: s["lines"].as_u64()? as usize,
        })
    }
}

/// What every thread of a run shares.
struct Run<'a> {
    o: &'a Options,
    next: AtomicU64,
    started: Instant,
    found: Mutex<Vec<Found>>,
    done: AtomicU64,
    skipped: AtomicU64,
}

impl<'a> Run<'a> {
    fn new(o: &'a Options) -> Self {
        Self {
            o,
            next: AtomicU64::new(0),
            started: Instant::now(),
            found: Mutex::new(Vec::new()),
            done: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
        }
    }

    /// The run's cases through `cases`, until none are left: the smoke cases, the case
    /// `--replay` names, or generated ones until `--count` of them or `--budget` ends,
    /// whichever comes first.
    fn cases(&self, cases: &mut dyn Cases) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            let id = if self.o.smoke {
                CaseId::Smoke(i as usize)
            } else if let Some(id) = self.o.replay {
                if i > 0 {
                    break;
                }
                id
            } else {
                let over = self.o.budget.is_some_and(|b| self.started.elapsed() >= b);
                if self.o.count.is_some_and(|count| i >= count) || over {
                    break;
                }
                CaseId::Seed(cases::case_seed(self.o.seed, i))
            };
            let found = match cases.run(id) {
                Ran::Found(found) => found,
                // Past the last of `--smoke`'s cases, they end; the one case a replay names is
                // skipped, with why, as any other.
                Ran::Past(_) if self.o.replay.is_none() => break,
                Ran::Skipped(why) | Ran::Past(why) => {
                    eprintln!("shader_fuzz: case {id}: {why}; skipped");
                    self.skipped.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
            };
            self.found.lock().unwrap().extend(found);
            let done = self.done.fetch_add(1, Ordering::Relaxed) + 1;
            if done.is_multiple_of(100) {
                println!(
                    "{done} cases, {} failures, {:.0} s",
                    self.found.lock().unwrap().len(),
                    self.started.elapsed().as_secs_f64()
                );
            }
        }
    }
}

/// A group's report entry; its shrunk case (`shrunk`, written in `dir` by the shrinker) and
/// `case.txt` in `dir`.
fn write_group(
    o: &Options,
    dir: &Path,
    name: &str,
    members: &[Found],
    shrunk: Option<&Summary>,
) -> serde_json::Value {
    let first = &members[0];
    let replay = replay_args(o, first.id);
    output(dir, std::fs::create_dir_all(dir));
    let (steps, files, lines) = match shrunk {
        Some(s) => (s.steps.clone(), s.files.clone(), s.lines),
        None => (Vec::new(), Vec::new(), 0),
    };
    let dimension = first.case.dim.map(|d| cases::DIMENSIONS[d].0);
    let terrain = first.case.flat.map(|f| if f { "flat" } else { "grid" });
    let summary = format!(
        "group: {name}\nreplay: {}\npack: {}\nprograms: {}\ndimension: {}\nterrain: {}\nsteps: {}\n",
        shell_line(&replay),
        first.case.pack,
        first.case.programs.join(" "),
        dimension.unwrap_or("?"),
        terrain.unwrap_or("?"),
        if shrunk.is_some() {
            steps.join(", ")
        } else {
            "? (the case could not be made again to shrink)".to_owned()
        },
    );
    let summary_path = dir.join("case.txt");
    output(&summary_path, std::fs::write(&summary_path, summary));
    serde_json::json!({
        "group": name,
        "invariant": first.failure.invariant,
        "step": first.step,
        "detail": first.failure.detail,
        "count": members.len(),
        "cases": members.iter().take(20).map(|m| m.id.to_string()).collect::<Vec<_>>(),
        "replay": first.id.to_string(),
        "replay_args": replay,
        "pack": first.case.pack,
        "programs": first.case.programs,
        "dimension": dimension,
        "flat": first.case.flat,
        "steps": steps,
        "files": files,
        "lines": lines,
        "dir": dir,
    })
}

/// The run `o` asks for, its report written: the exit code, 1 when any case fails.
fn fuzz(o: &Options) -> i32 {
    let mut index = cases::index(&o.seeds, o.corpus.as_deref());
    // A case process is told its packs' paths as text.
    index.retain(|e| {
        let text = e.path.to_str().is_some();
        if !text {
            eprintln!(
                "shader_fuzz: corpus: {}: not a UTF-8 path, left out",
                e.path.display()
            );
        }
        text
    });
    let names: Vec<&str> = index.iter().map(|s| s.name.as_str()).collect();
    println!("corpus: {}", names.join(", "));
    let run = Run::new(o);
    // How each case process ended once its cases did: closed, and waited for.
    let processes = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for n in 0..o.jobs {
            let (run, processes, mut cases) = (&run, &processes, Remote::new(&index, o, n));
            scope.spawn(move || {
                run.cases(&mut cases);
                processes.lock().unwrap().extend(cases.finish());
            });
        }
    });
    let elapsed = run.started.elapsed();
    let found = run.found.into_inner().unwrap();
    let failing = found.len();
    let groups: Vec<(String, Vec<Found>)> = shrink::group(found).into_iter().collect();
    // Each group's smallest case, shrunk; the groups share the case processes.
    let next = AtomicUsize::new(0);
    let entries: Mutex<BTreeMap<usize, serde_json::Value>> = Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for n in 0..o.jobs.min(groups.len()) {
            let (groups, next, entries, processes) = (&groups, &next, &entries, &processes);
            let mut cases = Remote::new(&index, o, n);
            scope.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((name, members)) = groups.get(i) else {
                        break;
                    };
                    let group = format!("{:02}-{}", i + 1, members[0].failure.invariant);
                    let base = o.work.join("groups");
                    if !safe_component(&group) || group.contains('/') {
                        output(
                            &base,
                            Err::<(), _>(std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "invalid group directory name",
                            )),
                        );
                    }
                    let dir = base.join(group);
                    let shrunk = cases.shrink(&members[0], o.shrink, &dir);
                    let entry = write_group(o, &dir, name, members, shrunk.as_ref());
                    entries.lock().unwrap().insert(i, entry);
                }
                processes.lock().unwrap().extend(cases.finish());
            });
        }
    });
    let entries: Vec<serde_json::Value> = entries.into_inner().unwrap().into_values().collect();
    let (done, skipped) = (
        run.done.load(Ordering::Relaxed),
        run.skipped.load(Ordering::Relaxed),
    );
    let report = serde_json::json!({
        "seed": o.seed,
        "cases": done,
        "skipped": skipped,
        "processes": processes.into_inner().unwrap(),
        "failing": failing,
        "seconds": elapsed.as_secs(),
        "corpus": names,
        "corpus_dir": o.corpus,
        "groups": entries,
    });
    let path = o.work.join("report.json");
    output(
        &path,
        std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap() + "\n"),
    );
    println!(
        "{done} cases ({skipped} skipped) in {:.0} s: {failing} failures in {} groups",
        elapsed.as_secs_f64(),
        entries.len()
    );
    for g in &entries {
        println!(
            "  {:4}  {}  (replay: {}, {} lines in {})",
            g["count"],
            g["group"].as_str().unwrap_or(""),
            shell_line(&strings(&g["replay_args"])),
            g["lines"],
            g["dir"].as_str().unwrap_or("")
        );
    }
    println!("report: {}", path.display());
    // A run that ran no case checked nothing: not a pass.
    if done == 0 {
        println!("no case ran");
    }
    i32::from(!entries.is_empty() || done == 0)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("worker") => {
            let mib = args.get(1).and_then(|m| m.parse().ok()).unwrap_or(2048);
            return worker(mib);
        }
        Some("case") => return case_process(),
        _ => {}
    }
    let mut o = match options(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("shader_fuzz: {e}");
            std::process::exit(2);
        }
    };
    // The replay commands name the corpus and a given seed pack as paths from anywhere.
    let full = |path: PathBuf| match std::fs::canonicalize(&path) {
        Ok(full) if full.to_str().is_some() => full,
        _ => path,
    };
    o.corpus = o.corpus.map(full);
    if args.iter().any(|arg| arg == "--seed-pack") {
        o.seeds = full(o.seeds);
    }
    if !args.iter().any(|arg| arg == "--work-dir") {
        o.work = output(&o.work, default_folder(&o.work));
    }
    output(&o.work, claim_folder(&o.work));
    std::process::exit(fuzz(&o));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    fn temp() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "shader-fuzz-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn storage_preserves_existing_results_and_claims_a_directory_once() {
        let dir = temp();
        let previous = dir.join("groups");
        std::fs::create_dir_all(&previous).unwrap();
        std::fs::write(previous.join("keep"), b"previous").unwrap();
        assert!(claim_folder(&dir).is_err());
        let first = default_folder(&dir).unwrap();
        let second = default_folder(&dir).unwrap();
        assert_ne!(first, second);
        std::thread::scope(|scope| {
            let a = scope.spawn(|| claim_folder(&first).is_ok());
            let b = scope.spawn(|| claim_folder(&first).is_ok());
            assert_ne!(a.join().unwrap(), b.join().unwrap());
        });
        assert_eq!(std::fs::read(previous.join("keep")).unwrap(), b"previous");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn storage_rejects_nonportable_paths_before_writing() {
        let dir = temp();
        let files = Files::from([("ok.glsl".into(), b"previous".to_vec())]);
        write_pack(&dir, &files).unwrap();
        for name in [
            "../x",
            "C:/x",
            "a\\b",
            "/x",
            "./x",
            "NUL.txt",
            "sub/abc.",
            "COM1",
            "LPT².txt",
            "file:stream",
        ] {
            let files = Files::from([(name.into(), Vec::new())]);
            assert!(write_pack(&dir, &files).is_err(), "{name}");
        }
        assert_eq!(
            std::fs::read(dir.join("shaders/ok.glsl")).unwrap(),
            b"previous"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn opts(work: PathBuf) -> Options {
        let mut o = options(&[]).unwrap();
        o.work = work;
        o
    }

    fn local<'a, E: Evaluate>(index: &'a [Entry], ev: E) -> Local<'a, E> {
        Local {
            index,
            runner: Runner::new(ev, 16 << 20),
        }
    }

    /// A folder pack at `dir` with `files` in its `shaders` folder.
    fn write_folder_pack(dir: &Path, files: &[(&str, &[u8])]) {
        for (path, bytes) in files {
            let file = dir.join("shaders").join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, bytes).unwrap();
        }
    }

    #[test]
    fn the_seed_pack_holds_every_invariant() {
        let index = cases::index(&cases::seed_pack(), None);
        let dir = temp();
        let mut ev = InProcess { dir: dir.clone() };
        let all = cases::smoke(&index).unwrap();
        let together = all.iter().find(|c| c.programs.len() == 7).unwrap();
        let outcome = ev.eval(
            &together.files,
            &Request {
                dim: 0,
                flat: true,
                expect: together.programs.clone(),
                expect_compute: Vec::new(),
                size_limit: 16 << 20,
            },
        );
        assert_eq!(outcome.failures, []);
        // The passes in their order (`composite1` of compute shaders only), then the geometry
        // slots: terrain, water, the shadow pass
        // (on: `deferred` reads `shadowtex0`).
        assert_eq!(
            outcome.loaded,
            [
                "deferred",
                "composite",
                "composite1",
                "final",
                "gbuffers_terrain",
                "gbuffers_water",
                // Starling: the breaking cracks through their fallback to terrain (as Iris).
                "gbuffers_damagedblock",
                "shadow",
            ]
            .map(str::to_owned)
        );
        assert!(outcome.shadow_pass);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    /// The cases a run of `list` generates through cases that pass at once, until the run
    /// stops or `fake_end` were made (then the fake ends it, as past the last smoke case does).
    fn generated(list: &[&str], fake_end: usize) -> Vec<CaseId> {
        struct Fake(Vec<CaseId>, usize);
        impl Cases for Fake {
            fn run(&mut self, id: CaseId) -> Ran {
                if self.0.len() == self.1 {
                    return Ran::Past(String::new());
                }
                self.0.push(id);
                Ran::Found(Vec::new())
            }

            fn shrink(&mut self, _: &Found, _: Duration, _: &Path) -> Option<Summary> {
                None
            }
        }
        let o = options(&args(list)).unwrap();
        let run = Run::new(&o);
        let mut fake = Fake(Vec::new(), fake_end);
        run.cases(&mut fake);
        assert_eq!(run.done.load(Ordering::Relaxed), fake.0.len() as u64);
        fake.0
    }

    /// `--budget` alone is not capped by a count: the run goes on until the budget ends (here
    /// an hour, so the fake ends it at 500). 200 cases only when neither control is given.
    #[test]
    fn budget_alone_runs_until_the_budget_ends() {
        let seeds = |n: u64| {
            (0..n)
                .map(|i| CaseId::Seed(cases::case_seed(1, i)))
                .collect()
        };
        let ids: Vec<CaseId> = seeds(500);
        assert_eq!(generated(&["--budget", "3600"], 500), ids);
        assert_eq!(generated(&[], 500), seeds(200));
        assert_eq!(generated(&["--count", "7"], 500), seeds(7));
        assert_eq!(
            generated(&["--count", "7", "--budget", "3600"], 500),
            seeds(7)
        );
        assert_eq!(generated(&["--budget", "0"], 500), []);
        // A budget already spent stops a run whatever its count.
        let o = options(&args(&["--count", "9", "--budget", "5"])).unwrap();
        let mut run = Run::new(&o);
        run.started = Instant::now().checked_sub(Duration::from_secs(6)).unwrap();
        struct Never;
        impl Cases for Never {
            fn run(&mut self, id: CaseId) -> Ran {
                panic!("{id} made past the budget")
            }

            fn shrink(&mut self, _: &Found, _: Duration, _: &Path) -> Option<Summary> {
                None
            }
        }
        run.cases(&mut Never);
        assert_eq!(run.done.load(Ordering::Relaxed), 0);
    }

    /// `--replay` takes what a report gives: a generated case's seed, or a smoke case by its
    /// place; anything else is refused.
    #[test]
    fn replay_names_a_generated_or_a_smoke_case() {
        let replay = |id: &str| options(&args(&["--replay", id])).map(|o| o.replay);
        assert_eq!(replay("0"), Ok(Some(CaseId::Seed(0))));
        assert_eq!(
            replay("18446744073709551615"),
            Ok(Some(CaseId::Seed(u64::MAX)))
        );
        assert_eq!(replay("smoke:3"), Ok(Some(CaseId::Smoke(3))));
        for bad in [
            "",
            "smoke:",
            "smoke:x",
            "smoke:3:4",
            "smoke:-1",
            "-1",
            "+1",
            "0x1",
            " 1",
            "1 ",
            "18446744073709551616",
            "Smoke:1",
            "seed:1",
        ] {
            assert!(replay(bad).is_err(), "{bad:?}");
        }
        assert_eq!(CaseId::Seed(1234).to_string(), "1234");
        assert_eq!(CaseId::Smoke(5).to_string(), "smoke:5");
        // The smoke case replayed is the smoke run's own, not the case seed 0 generates.
        let index = cases::index(&cases::seed_pack(), None);
        let smoke = cases::smoke(&index).unwrap();
        assert!(smoke.len() > 3);
        for (n, case) in smoke.iter().enumerate() {
            assert_eq!(
                cases::sample(&index, CaseId::Smoke(n)).as_ref().ok(),
                Some(case)
            );
        }
        let seed0 = cases::sample(&index, CaseId::Seed(0)).unwrap();
        assert!(!seed0.steps.is_empty());
        assert!(smoke.iter().all(|c| c.steps.is_empty()));
    }

    /// A group's replay arguments keep what decides its case and its failures: the corpus a
    /// generated case is drawn from (not a smoke case's: the seed pack only), the run's own seed
    /// pack (both kinds: the smoke cases' programs, a generated case's first pack), and the run's
    /// time, memory and size limits, defaults or not. The line quotes what the shell would split.
    #[test]
    fn replay_arguments_keep_the_corpus_and_the_limits() {
        let o = options(&args(&[
            "--corpus",
            "/packs/my packs",
            "--time-limit",
            "31",
            "--memory-limit",
            "777",
            "--size-limit",
            "5",
            "--seed",
            "9",
            "--jobs",
            "3",
        ]))
        .unwrap();
        let seed = replay_args(&o, CaseId::Seed(42));
        assert_eq!(
            seed,
            args(&[
                "--replay",
                "42",
                "--corpus",
                "/packs/my packs",
                "--time-limit",
                "31",
                "--memory-limit",
                "777",
                "--size-limit",
                "5"
            ])
        );
        assert_eq!(
            shell_line(&seed),
            "--replay 42 --corpus '/packs/my packs' --time-limit 31 --memory-limit 777 \
             --size-limit 5"
        );
        assert_eq!(
            replay_args(&o, CaseId::Smoke(2)),
            args(&[
                "--replay",
                "smoke:2",
                "--time-limit",
                "31",
                "--memory-limit",
                "777",
                "--size-limit",
                "5"
            ])
        );
        // Replayed, the arguments are the run's case and limits again.
        let again = options(&seed).unwrap();
        assert_eq!(again.replay, Some(CaseId::Seed(42)));
        assert_eq!(again.corpus, o.corpus);
        assert_eq!(
            (again.time_limit, again.memory_mib, again.size_limit),
            (o.time_limit, o.memory_mib, o.size_limit)
        );
        assert_eq!(
            shell_line(&args(&[
                "it's",
                "$HOME",
                "a\"b",
                "",
                "plain-1.0/x=y,z:@%+_"
            ])),
            r#"'it'"'"'s' '$HOME' 'a"b' '' plain-1.0/x=y,z:@%+_"#
        );
        // A run's own seed pack is in every case's arguments, and replays as that seed pack.
        let own = options(&args(&[
            "--seed-pack",
            "/packs/my seeds",
            "--corpus",
            "/packs/c",
        ]))
        .unwrap();
        let seed = replay_args(&own, CaseId::Seed(7));
        assert_eq!(
            seed,
            args(&[
                "--replay",
                "7",
                "--seed-pack",
                "/packs/my seeds",
                "--corpus",
                "/packs/c",
                "--time-limit",
                "20",
                "--memory-limit",
                "2048",
                "--size-limit",
                "16"
            ])
        );
        assert_eq!(
            replay_args(&own, CaseId::Smoke(0)),
            args(&[
                "--replay",
                "smoke:0",
                "--seed-pack",
                "/packs/my seeds",
                "--time-limit",
                "20",
                "--memory-limit",
                "2048",
                "--size-limit",
                "16"
            ])
        );
        assert_eq!(
            options(&seed).unwrap().seeds,
            PathBuf::from("/packs/my seeds")
        );
    }

    /// A smoke case that is skipped (its pack could not be staged) doesn't end the smoke cases:
    /// only the first past the last does.
    #[test]
    fn a_skipped_smoke_case_does_not_end_the_run() {
        struct Fake(Vec<CaseId>);
        impl Cases for Fake {
            fn run(&mut self, id: CaseId) -> Ran {
                self.0.push(id);
                match id {
                    CaseId::Smoke(0) => Ran::Skipped("seeds: can't stage the pack".into()),
                    CaseId::Smoke(n) if n < 3 => Ran::Found(Vec::new()),
                    _ => Ran::Past(String::new()),
                }
            }

            fn shrink(&mut self, _: &Found, _: Duration, _: &Path) -> Option<Summary> {
                None
            }
        }
        let mut o = opts(temp());
        o.smoke = true;
        let run = Run::new(&o);
        let mut fake = Fake(Vec::new());
        run.cases(&mut fake);
        assert_eq!(fake.0, (0..4).map(CaseId::Smoke).collect::<Vec<_>>());
        assert_eq!(run.done.load(Ordering::Relaxed), 2);
        assert_eq!(run.skipped.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn fixed_seeds_hold_every_invariant() {
        let index = cases::index(&cases::seed_pack(), None);
        let dir = temp();
        let mut o = opts(dir.clone());
        // Run seed 2: cases of every kind of step that hold, quick enough to run in-process
        // (without the worker's time and memory bounds).
        o.seed = 2;
        o.count = Some(4);
        let run = Run::new(&o);
        run.cases(&mut local(&index, InProcess { dir: dir.join("w") }));
        assert_eq!(run.done.load(Ordering::Relaxed), 4);
        let found = run.found.into_inner().unwrap();
        assert!(
            found.is_empty(),
            "{:?}",
            found.iter().map(Found::group).collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The render-driving outputs captured by the fuzzer's current loader path.
    fn outputs(seen: &check::Observed) -> Vec<String> {
        let mut out: Vec<String> = seen
            .pieces
            .iter()
            .map(|(label, hash)| format!("{label} {hash}"))
            .collect();
        out.extend([
            format!("{:?}", seen.loaded),
            format!("{:?}", seen.compute_loaded),
            format!("{:?}", seen.notes),
            format!("{:?}", seen.custom.uniforms().collect::<Vec<_>>()),
            format!("{:?}", seen.custom.notes),
            format!("{:?}", seen.shadow_pass),
        ]);
        out
    }

    fn observe_post(post: &sunrise_shaders::Post) -> check::Observed {
        let mut notes = post.notes.clone();
        notes.extend(post.config.notes.iter().cloned());
        notes.extend(post.custom.notes.iter().cloned());
        let refusals = post
            .notes
            .iter()
            .filter(|note| note.ends_with("skipped"))
            .cloned()
            .collect();
        check::observe(post, notes, refusals, Vec::new(), Default::default())
    }

    /// The pack at `full` loaded as a case on `programs` (dimension 0, flat terrain, no step)
    /// loads it, and as the pack itself loads: both, with their render-driving outputs equal.
    fn unmutated(full: &Path, programs: &[&str]) -> (check::Observed, sunrise_shaders::Post) {
        let source = cases::Source::open(full).unwrap();
        let programs = programs.iter().map(|p| (*p).to_owned()).collect();
        let case = Case::unmutated(&source, 0, 0, true, programs);
        let sample = full.with_extension("case");
        write_pack(&sample, &case.materialize()).unwrap();
        let request = Request {
            dim: 0,
            flat: true,
            expect: Vec::new(),
            expect_compute: Vec::new(),
            size_limit: 16 << 20,
        };
        let (whole_observed, _whole) = check::load_with_post(full, &request);
        let (sample_observed, sample) = check::load_with_post(&sample, &request);
        assert_eq!(outputs(&sample_observed), outputs(&whole_observed));
        assert_eq!(sample_observed.stage_sizes, whole_observed.stage_sizes);
        (sample_observed, sample)
    }

    /// The loader reads, for `composite`: an include with a comment after it, a raw custom
    /// texture and its `.mcmeta`, a buffer object's file, and an option that a stage file of
    /// another (incomplete) program declares, which `shaders.properties` tests. A case on
    /// `composite` keeps them all, and loads exactly as the whole pack does.
    #[test]
    fn an_unmutated_sample_loads_as_the_full_pack() {
        let dir = temp();
        let full = dir.join("full");
        let properties: &[u8] = b"\
customTexture.fzNoise = tex/fz.dat TEXTURE_2D RGBA8 2 2 RGBA UNSIGNED_BYTE
bufferObject.1 = 16 data/fz.bin
#ifdef FZ_HALF
size.buffer.colortex2 = 0.5 0.5
#endif
";
        let composite = b"#version 120

#include \"/lib/a.glsl\" // the shared part

uniform sampler2D colortex0;
varying vec2 texcoord;

void main() {
#ifdef FZ_HALF
    gl_FragData[0] = texture2D(colortex0, texcoord) * fz_a();
#endif
}
";
        let vertex: &[u8] = b"#version 120

varying vec2 texcoord;

void main() {
    gl_Position = ftransform();
    texcoord = gl_MultiTexCoord0.xy;
}
";
        let water_fragment = b"#version 120

#define FZ_HALF

uniform sampler2D colortex0;
varying vec2 texcoord;

void main() {
    gl_FragData[0] = texture2D(colortex0, texcoord);
}
";
        write_folder_pack(
            &full,
            &[
                ("shaders.properties", properties),
                ("composite.vsh", vertex),
                ("composite.fsh", composite),
                ("lib/a.glsl", b"float fz_a() { return 0.5; }\n"),
                ("gbuffers_water.fsh", water_fragment),
                ("tex/fz.dat", &[7u8; 16]),
                ("tex/fz.dat.mcmeta", br#"{"texture": {"blur": true}}"#),
                ("data/fz.bin", &[1u8; 16]),
            ],
        );
        let (_observed, part) = unmutated(&full, &["composite"]);
        // What each input gave: `composite` loaded with its include, the texture blurred, the
        // buffer filled, colortex2 at half size.
        assert_eq!(observe_post(&part).loaded, ["composite"]);
        assert_eq!(part.textures.len(), 1);
        assert_eq!(part.textures[0].name, "fzNoise");
        let sunrise_shaders::TextureSource::Image(texture) = &part.textures[0].source else {
            panic!("a texture from the pack's file");
        };
        assert!(texture.blur);
        assert_eq!(
            part.buffer_objects.get(&1),
            Some(&sunrise_shaders::BufferObject::File {
                bytes: 16,
                path: "data/fz.bin".into(),
                data: vec![1; 16],
            })
        );
        assert_eq!(
            part.sizes[2],
            Some(sunrise_shaders::BufferSize::Relative([0.5, 0.5]))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What other programs decide for a case's program stays: `composite` sampling
    /// `shadowtex0` turns the shadow pass on (no `shadow.enabled`), so a case on `shadow` loads
    /// it; `gbuffers_terrain_solid` splits terrain, so a case on `gbuffers_terrain` draws the
    /// cutout part with it.
    #[test]
    fn a_sample_keeps_what_the_other_programs_decide() {
        let dir = temp();
        let vertex: &[u8] =
            b"#version 120\nvarying vec2 texcoord;\nvoid main() {\n    gl_Position = ftransform();\n    texcoord = gl_MultiTexCoord0.xy;\n}\n";
        let reads = |sampler: &str| {
            format!(
                "#version 120\nuniform sampler2D {sampler};\nvarying vec2 texcoord;\nvoid main() {{\n    gl_FragData[0] = texture2D({sampler}, texcoord);\n}}\n"
            )
            .into_bytes()
        };
        let shadows = dir.join("shadows");
        let (shadowtex, colortex) = (reads("shadowtex0"), reads("colortex0"));
        write_folder_pack(
            &shadows,
            &[
                ("composite.vsh", vertex),
                ("composite.fsh", &shadowtex),
                ("shadow.vsh", vertex),
                ("shadow.fsh", &colortex),
            ],
        );
        let (_observed, part) = unmutated(&shadows, &["shadow"]);
        assert!(part.shadow_pass);
        assert_eq!(
            part.shadow.as_ref().map(|p| p.name.as_str()),
            Some("shadow")
        );
        let terrain = dir.join("terrain");
        let texture = reads("gtexture");
        write_folder_pack(
            &terrain,
            &[
                ("gbuffers_terrain.vsh", vertex),
                ("gbuffers_terrain.fsh", &texture),
                ("gbuffers_terrain_solid.vsh", vertex),
                ("gbuffers_terrain_solid.fsh", &texture),
            ],
        );
        let (_observed, part) = unmutated(&terrain, &["gbuffers_terrain"]);
        let name = |p: &Option<sunrise_shaders::PostProgram>| p.as_ref().map(|p| p.name.clone());
        assert_eq!(
            name(&part.terrain).as_deref(),
            Some("gbuffers_terrain_solid")
        );
        assert_eq!(
            name(&part.terrain_cutout).as_deref(),
            Some("gbuffers_terrain")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `separateAo = true` gives terrain the game's inputs with each vertex's own ambient
    /// occlusion in its colour's alpha (`PackAtlas::terrain_inputs_sized`'s `separate_ao`).
    #[test]
    fn separate_ao_comes_from_the_pack() {
        let dir = temp();
        let seeds = cases::index(&cases::seed_pack(), None)
            .remove(0)
            .path
            .join("shaders");
        let read = |name: &str| std::fs::read(seeds.join(name)).unwrap();
        let (vertex, fragment) = (read("gbuffers_terrain.vsh"), read("gbuffers_terrain.fsh"));
        write_folder_pack(
            &dir,
            &[
                ("shaders.properties", b"separateAo = true\n"),
                ("gbuffers_terrain.vsh", &vertex),
                ("gbuffers_terrain.fsh", &fragment),
            ],
        );
        let request = Request {
            dim: 0,
            flat: false,
            expect: Vec::new(),
            expect_compute: Vec::new(),
            size_limit: 16 << 20,
        };
        let terrain = |seen: &check::Observed| {
            seen.pieces
                .iter()
                .find(|(label, _)| label.ends_with("gbuffers_terrain vertex"))
                .map(|(_, hash)| *hash)
                .expect("terrain vertex is observed")
        };
        let pack = sunrise_shaders::Pack::open(&dir).unwrap();
        let with = |separate_ao: bool| {
            let mut macros = sunrise_shaders::Macros::standard();
            macros.define_renderer(4);
            let (properties, _) = sunrise_shaders::read_properties(&pack, &mut macros);
            let atlas = sunrise_render_shaderpack::pack_atlas::PackAtlas::terrain_inputs_sized(
                [1024, 1024],
                64,
                16,
                separate_ao,
                sunrise_render_shaderpack::pack_atlas::TerrainDraws::Attributes,
            );
            let inputs =
                sunrise_render_shaderpack::pack_atlas::game_inputs(Some(atlas), false, &[3, 4]);
            observe_post(&sunrise_shaders::load_post(
                &pack,
                "",
                &properties,
                &macros,
                &inputs,
            ))
        };
        let loaded = check::load(&dir, &request);
        assert_eq!(terrain(&loaded), terrain(&with(true)));
        assert_ne!(terrain(&loaded), terrain(&with(false)));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A fake translator that panics on the anonymous struct the `declaration` step writes, fails
    /// validation on its buffer block, and drops `composite` without a note when one of its
    /// stage files names anything a step wrote (`fz_`).
    fn planted(files: &Files, request: &Request) -> Outcome {
        let text: String = files.values().map(|b| String::from_utf8_lossy(b)).collect();
        let mut failures = Vec::new();
        if text.contains("struct { float x; vec2 y[3]; } fz_anon, fz_anon2;") {
            failures.push(Failure::new("panic", "planted.rs:1: anonymous"));
        }
        if text.contains("buffer FzBuf { uint fz_count; vec4 fz_data[]; } fz_buf;") {
            failures.push(Failure::new("naga", "composite: planted"));
        }
        let stages = [files.get("composite.vsh"), files.get("composite.fsh")];
        let loads = stages
            .iter()
            .all(|f| f.is_some_and(|b| !String::from_utf8_lossy(b).contains("fz_")));
        let loaded: Vec<String> = loads.then(|| "composite".to_owned()).into_iter().collect();
        if request.expect.iter().any(|p| p == "composite") && !loads {
            failures.push(Failure::new("refusal", "composite: not loaded, no note"));
        }
        Outcome {
            failures,
            loaded,
            ..Default::default()
        }
    }

    fn shrunk(ev: &mut dyn Evaluate, index: &[Entry], first: &Found) -> shrink::Shrunk {
        let budget = Budget {
            evals: 10_000,
            until: Instant::now() + Duration::from_secs(60),
        };
        let case = cases::sample(index, first.id).unwrap();
        let signature = first.failure.signature();
        let baseline_request = Request {
            expect: Vec::new(),
            expect_compute: Vec::new(),
            ..first.request.clone()
        };
        let base = ev.eval(&case.files, &baseline_request);
        let template = first.request.clone();
        shrink::shrink_with(ev, &case, &signature, budget, |candidate, files| {
            let (expect, expect_compute) = expectations(candidate, &base, files);
            Request {
                dim: candidate.dim,
                flat: candidate.flat,
                expect,
                expect_compute,
                ..template.clone()
            }
        })
    }

    #[test]
    fn a_planted_failure_is_shrunk_and_grouped() {
        let index = cases::index(&cases::seed_pack(), None);
        let mut o = opts(temp());
        o.count = Some(1000);
        let run = Run::new(&o);
        let mut ev = planted;
        run.cases(&mut local(&index, ev));
        let groups = shrink::group(run.found.into_inner().unwrap());
        let (refusals, others): (Vec<_>, Vec<_>) = groups
            .iter()
            .partition(|(name, _)| name.starts_with("refusal|"));
        assert_eq!(
            others.iter().map(|g| g.0).collect::<Vec<_>>(),
            [
                "naga|declaration|composite: planted",
                "panic|declaration|planted.rs:1: anonymous"
            ]
        );
        for (name, members) in others {
            assert!(members.len() > 1, "{name}");
            let first = &members[0];
            let shrunk = shrunk(&mut ev, &index, first);
            // One step, one file, one line: the planted declaration.
            assert_eq!(shrunk.steps.len(), 1, "{name}");
            assert_eq!(shrunk.steps[0].kind, cases::Kind::Declaration);
            assert_eq!(shrunk.files.len(), 1, "{name}");
            let text = String::from_utf8(shrunk.files.values().next().unwrap().clone()).unwrap();
            let line = if name.starts_with("panic") {
                "struct { float x; vec2 y[3]; } fz_anon, fz_anon2;"
            } else {
                "layout(std430, binding = 3) buffer FzBuf { uint fz_count; vec4 fz_data[]; } fz_buf;"
            };
            assert_eq!(text, line);
            // The replay seed makes the same case, which fails the same way.
            let again = cases::generate(&index, first.case.seed, true).unwrap();
            assert_eq!(Ok(&again), cases::sample(&index, first.id).as_ref());
            assert!(
                planted(&again.materialize(), &first.request)
                    .failures
                    .contains(&first.failure)
            );
        }
        // Refusals of `composite`, grouped by the step that first wrote into it.
        assert!(!refusals.is_empty());
        for (name, members) in refusals {
            assert!(name.ends_with("|composite: not loaded, no note"), "{name}");
            let shrunk = shrunk(&mut ev, &index, &members[0]);
            // Both stage files stay, neither empty, one with the line a step wrote: without
            // them `composite` would be missing, not refused.
            assert_eq!(
                shrunk.files.keys().collect::<Vec<_>>(),
                ["composite.fsh", "composite.vsh"],
                "{name}"
            );
            let texts: Vec<String> = shrunk
                .files
                .values()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .collect();
            assert!(texts.iter().all(|t| !t.trim().is_empty()), "{name}");
            assert!(texts.iter().any(|t| t.contains("fz_")), "{name}");
            assert!(
                texts.iter().all(|t| t.lines().count() == 1),
                "{name}: {texts:?}"
            );
        }
    }

    #[test]
    fn a_step_on_another_programs_file_expects_nothing() {
        let index = cases::index(&cases::seed_pack(), None);
        let base = Outcome {
            loaded: vec!["composite".into(), "final".into()],
            ..Default::default()
        };
        let case = cases::smoke(&index)
            .unwrap()
            .into_iter()
            .find(|c| c.programs.len() == 7)
            .unwrap();
        let mut files = case.files.clone();
        files.insert("final.fsh".into(), b"x".to_vec());
        assert_eq!(expect(&case, &base, &files), ["final"]);
        files.insert("lib/common.glsl".into(), b"x".to_vec());
        assert_eq!(expect(&case, &base, &files), ["composite", "final"]);

        files.insert(
            "shaders.properties".into(),
            b"program.final.enabled=false".to_vec(),
        );
        files.insert("final.fsh".into(), b"changed again".to_vec());
        assert_eq!(expect(&case, &base, &files), ["composite"]);
    }

    #[test]
    fn comments_and_unrelated_properties_do_not_hide_changed_programs() {
        let corpus = cases::index(&cases::seed_pack(), None);
        let mut case = cases::smoke(&corpus)
            .unwrap()
            .into_iter()
            .find(|c| c.programs.len() == 7)
            .unwrap();
        case.files.insert(
            "shaders.properties".into(),
            b"# baseline comment\n".to_vec(),
        );
        let base = Outcome {
            loaded: vec!["composite".into(), "final".into()],
            ..Default::default()
        };
        let mut files = case.files.clone();
        files.insert(
            "shaders.properties".into(),
            b"# program.final.enabled=false is only a comment\nclouds=off\n".to_vec(),
        );
        files.insert("final.fsh".into(), b"changed".to_vec());
        assert_eq!(expect(&case, &base, &files), ["final"]);

        files.insert("extra.vsh".into(), b"vertex".to_vec());
        files.insert("extra.fsh".into(), b"fragment".to_vec());
        assert_eq!(expect(&case, &base, &files), ["final"]);
    }

    #[test]
    fn property_only_changes_expect_programs_the_loader_rechecks() {
        let corpus = cases::index(&cases::seed_pack(), None);
        let mut case = cases::smoke(&corpus)
            .unwrap()
            .into_iter()
            .find(|case| case.programs.iter().any(|name| name == "final"))
            .unwrap();
        case.files.insert("shaders.properties".into(), Vec::new());
        let base = Outcome {
            loaded: vec!["final".into()],
            ..Default::default()
        };
        let mut files = case.files.clone();
        files.insert(
            "shaders.properties".into(),
            b"image.fz_test = none RGBA RGBA8 BYTE false false 8 8\n".to_vec(),
        );
        assert_eq!(expect(&case, &base, &files), ["final"]);
    }

    #[test]
    fn option_and_renderer_macros_recheck_effective_image_settings() {
        let corpus = cases::index(&cases::seed_pack(), None);
        let case = cases::smoke(&corpus)
            .unwrap()
            .into_iter()
            .find(|case| case.programs.iter().any(|name| name == "final"))
            .unwrap();
        let base = Outcome {
            loaded: vec!["final".into()],
            ..Default::default()
        };
        let mut files = case.files.clone();
        files.insert(
            "pack-settings.glsl".into(),
            b"#define USE_CUSTOM_IMAGE // [true false]\n#ifdef USE_CUSTOM_IMAGE\n#endif\n".to_vec(),
        );
        files.insert(
            "shaders.properties".into(),
            b"#if MC_MIPMAP_LEVEL == 4 && defined(USE_CUSTOM_IMAGE)\nimage.fz_test = none RGBA RGBA8 BYTE false false 8 8\n#endif\n"
                .to_vec(),
        );
        assert_eq!(image_settings(&effective_properties(&files)).len(), 1);
        assert_eq!(expect(&case, &base, &files), ["final"]);
    }

    #[test]
    fn option_disabling_the_sampled_program_expects_the_loader_fallback() {
        let case = Case {
            seed: 0,
            pack: "terrain-fallback".into(),
            dim: 0,
            flat: true,
            programs: vec!["gbuffers_terrain".into()],
            folder: String::new(),
            files: [
                ("gbuffers_terrain.vsh".into(), b"void main() {}".to_vec()),
                ("gbuffers_terrain.fsh".into(), b"void main() {}".to_vec()),
                ("gbuffers_basic.vsh".into(), b"void main() {}".to_vec()),
                ("gbuffers_basic.fsh".into(), b"void main() {}".to_vec()),
                (
                    "options.glsl".into(),
                    b"//#define DISABLE_TERRAIN\n#ifdef DISABLE_TERRAIN\n#endif\n".to_vec(),
                ),
                (
                    "shaders.properties".into(),
                    b"program.gbuffers_terrain.enabled = !DISABLE_TERRAIN\n".to_vec(),
                ),
            ]
            .into(),
            reach: ["gbuffers_terrain.fsh".to_owned()].into_iter().collect(),
            steps: Vec::new(),
        };
        let base = Outcome {
            // `gbuffers_basic` is already reached by several other fallback chains. The option
            // change still needs to recheck it when terrain switches to its fallback.
            loaded: vec!["gbuffers_terrain".into(), "gbuffers_basic".into()],
            ..Default::default()
        };
        let mut files = case.files.clone();
        files.insert(
            "options.glsl".into(),
            b"#define DISABLE_TERRAIN\n#ifdef DISABLE_TERRAIN\n#endif\n".to_vec(),
        );

        assert_eq!(expect(&case, &base, &files), ["gbuffers_basic"]);
    }

    #[test]
    fn image_setting_changes_recheck_loaded_compute_stages() {
        let case = Case {
            seed: 0,
            pack: "compute".into(),
            dim: 0,
            flat: true,
            programs: Vec::new(),
            folder: String::new(),
            files: [
                ("composite.csh".into(), b"void main() {}".to_vec()),
                ("shaders.properties".into(), Vec::new()),
            ]
            .into(),
            reach: ["composite.csh".to_owned()].into_iter().collect(),
            steps: Vec::new(),
        };
        let base = Outcome {
            compute_loaded: vec!["composite".into()],
            ..Default::default()
        };
        let mut files = case.files.clone();
        files.insert(
            "shaders.properties".into(),
            b"image.fz_test = none RGBA RGBA8 BYTE false false 8 8\n".to_vec(),
        );

        assert_eq!(expect_compute(&case, &base, &files), ["composite"]);
    }

    #[test]
    fn enabling_a_compute_stage_by_property_expects_its_refusal() {
        let case = Case {
            seed: 0,
            pack: "compute-enable".into(),
            dim: 0,
            flat: true,
            programs: vec!["setup".into()],
            folder: String::new(),
            files: [
                ("setup_a.csh".into(), b"void main() {}".to_vec()),
                (
                    "shaders.properties".into(),
                    b"program.setup_a.enabled = false\n".to_vec(),
                ),
            ]
            .into(),
            reach: ["setup_a.csh".to_owned()].into_iter().collect(),
            steps: Vec::new(),
        };
        let base = Outcome::default();
        let mut files = case.files.clone();
        files.insert(
            "shaders.properties".into(),
            b"program.setup_a.enabled = true\n".to_vec(),
        );

        assert_eq!(expect_compute(&case, &base, &files), ["setup_a"]);
    }

    #[test]
    fn indirect_compute_setting_changes_recheck_the_stage() {
        let case = Case {
            seed: 0,
            pack: "compute-indirect".into(),
            dim: 0,
            flat: true,
            programs: vec!["composite".into()],
            folder: String::new(),
            files: [
                ("composite.csh".into(), b"void main() {}".to_vec()),
                ("shaders.properties".into(), Vec::new()),
            ]
            .into(),
            reach: ["composite.csh".to_owned()].into_iter().collect(),
            steps: Vec::new(),
        };
        let base = Outcome {
            compute_loaded: vec!["composite".into()],
            ..Default::default()
        };
        let mut files = case.files.clone();
        files.insert(
            "shaders.properties".into(),
            b"bufferObject.0 = 64\nindirect.composite = 0 4\n".to_vec(),
        );

        assert_eq!(expect_compute(&case, &base, &files), ["composite"]);
    }

    #[test]
    fn shadow_compute_stages_are_not_expected_when_candidate_disables_shadows() {
        let case = Case {
            seed: 0,
            pack: "shadow-compute".into(),
            dim: 0,
            flat: true,
            programs: vec!["shadowcomp1".into()],
            folder: String::new(),
            files: [
                ("shadowcomp1.vsh".into(), b"void main() {}".to_vec()),
                ("shadowcomp1.fsh".into(), b"void main() {}".to_vec()),
                ("shadowcomp1_a.csh".into(), b"void main() {}".to_vec()),
                (
                    "shaders.properties".into(),
                    b"shadow.enabled = true\n".to_vec(),
                ),
            ]
            .into(),
            reach: ["shadowcomp1_a.csh".to_owned()].into_iter().collect(),
            steps: Vec::new(),
        };
        let base = Outcome {
            loaded: vec!["shadowcomp1".into()],
            compute_loaded: vec!["shadowcomp1_a".into()],
            shadow_pass: true,
            ..Default::default()
        };
        let mut files = case.files.clone();
        files.insert(
            "shadowcomp1_a.csh".into(),
            b"void main() { uint fz_changed = 1u; }".to_vec(),
        );
        files.insert(
            "shaders.properties".into(),
            b"shadow.enabled = false\n".to_vec(),
        );

        let expected = expect(&case, &base, &files);
        let expected_compute = expect_compute(&case, &base, &files);
        assert!(expected.is_empty());
        assert!(expected_compute.is_empty());
        let request = check::Request {
            dim: 0,
            flat: true,
            expect: expected,
            expect_compute: expected_compute,
            size_limit: 1 << 24,
        };
        let observed = check::Observed {
            shadow_pass: false,
            ..Default::default()
        };
        assert!(
            check::judge(Ok(observed.clone()), Ok(observed), &request)
                .failures
                .is_empty()
        );
    }

    #[test]
    fn candidate_shader_changes_keep_implicit_shadow_dispatch_checkable() {
        let case = Case {
            seed: 0,
            pack: "implicit-shadow".into(),
            dim: 0,
            flat: true,
            programs: vec!["composite".into()],
            folder: String::new(),
            files: [
                ("composite.vsh".into(), b"void main() {}".to_vec()),
                (
                    "composite.fsh".into(),
                    b"void main() { gl_FragColor = vec4(1.0); }".to_vec(),
                ),
                ("shadowcomp_a.csh".into(), b"void main() {}".to_vec()),
                ("shaders.properties".into(), Vec::new()),
            ]
            .into(),
            reach: ["composite.fsh".to_owned()].into_iter().collect(),
            steps: Vec::new(),
        };
        let base = Outcome {
            loaded: vec!["composite".into()],
            shadow_pass: false,
            ..Default::default()
        };
        let mut files = case.files.clone();
        files.insert(
            "composite.fsh".into(),
            b"uniform sampler2D shadowtex0;\nvoid main() { gl_FragColor = texture2D(shadowtex0, vec2(0.0)); }"
                .to_vec(),
        );

        assert_eq!(expect_compute(&case, &base, &files), ["shadowcomp_a"]);
    }

    #[test]
    fn candidate_option_macros_control_expected_programs() {
        let corpus = cases::index(&cases::seed_pack(), None);
        let case = cases::smoke(&corpus)
            .unwrap()
            .into_iter()
            .find(|case| case.programs.iter().any(|name| name == "final"))
            .unwrap();
        let base = Outcome {
            loaded: vec!["final".into()],
            ..Default::default()
        };
        let mut files = case.files.clone();
        files.insert(
            "options.glsl".into(),
            b"#define DISABLE_FINAL // [true false]\n#ifdef DISABLE_FINAL\n#endif\n".to_vec(),
        );
        files.insert(
            "shaders.properties".into(),
            b"program.final.enabled = !DISABLE_FINAL\n".to_vec(),
        );
        files.insert("final.fsh".into(), b"changed".to_vec());
        assert_eq!(expect(&case, &base, &files), Vec::<String>::new());

        files.insert(
            "options.glsl".into(),
            b"//#define DISABLE_FINAL // [true false]\n#ifdef DISABLE_FINAL\n#endif\n".to_vec(),
        );
        assert_eq!(expect(&case, &base, &files), ["final"]);
    }

    #[test]
    fn enabling_a_baseline_disabled_program_expects_its_refusal() {
        let corpus = cases::index(&cases::seed_pack(), None);
        let mut case = cases::smoke(&corpus)
            .unwrap()
            .into_iter()
            .find(|case| case.programs.iter().any(|name| name == "final"))
            .unwrap();
        case.files.insert(
            "options.glsl".into(),
            b"#define DISABLE_FINAL // [true false]\n#ifdef DISABLE_FINAL\n#endif\n".to_vec(),
        );
        case.files.insert(
            "shaders.properties".into(),
            b"program.final.enabled = !DISABLE_FINAL\n".to_vec(),
        );
        let base = Outcome::default();
        let mut files = case.files.clone();
        files.insert(
            "options.glsl".into(),
            b"//#define DISABLE_FINAL // [true false]\n#ifdef DISABLE_FINAL\n#endif\n".to_vec(),
        );
        assert_eq!(expect(&case, &base, &files), ["final"]);
    }

    #[test]
    fn shrinking_away_a_dimension_folder_drops_its_expectation() {
        let case = Case {
            seed: 0,
            pack: "dimension".into(),
            dim: 0,
            flat: true,
            programs: vec!["final".into()],
            folder: "world0".into(),
            files: [
                ("world0/final.vsh".into(), b"vertex".to_vec()),
                ("world0/final.fsh".into(), b"fragment".to_vec()),
                ("shaders.properties".into(), Vec::new()),
            ]
            .into(),
            reach: ["world0/final.vsh".to_owned(), "world0/final.fsh".to_owned()]
                .into_iter()
                .collect(),
            steps: Vec::new(),
        };
        let base = Outcome {
            loaded: vec!["final".into()],
            ..Default::default()
        };
        let files = [("shaders.properties".into(), Vec::new())].into();
        assert_eq!(cases::active_folder(case.dim, &files), "");
        assert_eq!(expect(&case, &base, &files), Vec::<String>::new());
    }

    #[test]
    fn process_lines_round_trip() {
        let outcome = Outcome {
            failures: vec![Failure::new("naga", "composite: x")],
            loaded: vec!["composite".into()],
            compute_loaded: Vec::new(),
            shadow_pass: true,
        };
        assert_eq!(parse_outcome(&outcome_json(&outcome)), Some(outcome));
        for (id, case) in [
            (
                CaseId::Seed(u64::MAX),
                Info {
                    seed: u64::MAX,
                    pack: "P \"1\".zip".into(),
                    dim: Some(2),
                    flat: Some(false),
                    programs: vec!["composite1".into(), "final".into()],
                    bytes: 1234,
                    steps: 6,
                },
            ),
            (
                CaseId::Smoke(3),
                Info {
                    seed: 0,
                    pack: "seeds".into(),
                    dim: None,
                    flat: None,
                    programs: Vec::new(),
                    bytes: 0,
                    steps: 0,
                },
            ),
        ] {
            let found = Found {
                id,
                case,
                request: Request {
                    dim: 2,
                    flat: false,
                    expect: vec!["final".into()],
                    expect_compute: Vec::new(),
                    size_limit: 16 << 20,
                },
                failure: Failure::new("memory", "over 64 MiB"),
                step: "sample".into(),
            };
            let line = found_value(&found).to_string();
            assert_eq!(
                parse_found(&serde_json::from_str(&line).unwrap()),
                Some(found)
            );
        }
    }

    #[test]
    fn candidate_gates_match_real_loader_for_include_guards_and_optional_features() {
        let vsh = "#version 150\nvoid main() { gl_Position = vec4(0.0); }\n";
        let guard_fsh = "#version 150\n#include \"guard.glsl\"\nout vec4 col;\n\
                         void main() { col = vec4(1.0); }\n";
        let guard_files = BTreeMap::from([
            (
                "guard.glsl".to_owned(),
                b"#ifndef HEADER_GUARD\n#define HEADER_GUARD\n#endif\n".to_vec(),
            ),
            ("final.vsh".to_owned(), vsh.as_bytes().to_vec()),
            ("final.fsh".to_owned(), guard_fsh.as_bytes().to_vec()),
            (
                "shaders.properties".to_owned(),
                b"program.final.enabled = !HEADER_GUARD\n".to_vec(),
            ),
        ]);
        let guard_inputs = CandidateInputs::new(0, &guard_files);
        assert!(guard_inputs.program_enabled("final"));
        let guard_observed = load_files_for_test("guard", &guard_files);
        assert!(
            guard_observed.loaded.iter().any(|name| name == "final"),
            "real loader should load final when HEADER_GUARD is an include guard: {:?}",
            guard_observed.loaded
        );

        let feature_files = BTreeMap::from([
            ("final.vsh".to_owned(), vsh.as_bytes().to_vec()),
            (
                "final.fsh".to_owned(),
                b"#version 150\nout vec4 col;\nvoid main() { col = vec4(1.0); }\n".to_vec(),
            ),
            (
                "shaders.properties".to_owned(),
                b"iris.features.optional = SSBO\n#ifdef IRIS_FEATURE_SSBO\nprogram.final.enabled = false\n#endif\n"
                    .to_vec(),
            ),
        ]);
        let feature_inputs = CandidateInputs::new(0, &feature_files);
        assert!(!feature_inputs.program_enabled("final"));
        let feature_observed = load_files_for_test("feature", &feature_files);
        assert!(
            !feature_observed.loaded.iter().any(|name| name == "final"),
            "real loader should disable final when IRIS_FEATURE_SSBO disables it: {:?}",
            feature_observed.loaded
        );
    }

    #[test]
    fn candidate_cache_invalidates_on_spaced_directives_and_block_comments() {
        let vsh = "#version 150\nvoid main() { gl_Position = vec4(0.0); }\n";
        let base_files = BTreeMap::from([
            ("final.vsh".to_owned(), vsh.as_bytes().to_vec()),
            (
                "final.fsh".to_owned(),
                b"#version 150\n# define FLAG\nout vec4 col;\nvoid main() {\n#ifdef FLAG\ncol = vec4(1.0);\n#else\ncol = vec4(0.0);\n#endif\n}\n"
                    .to_vec(),
            ),
            (
                "shaders.properties".to_owned(),
                b"program.final.enabled = FLAG\n".to_vec(),
            ),
        ]);
        let base_inputs = CandidateInputs::new(0, &base_files);
        assert!(base_inputs.program_enabled("final"));

        // Toggling a spaced directive off must invalidate cached program_enabled.
        let mut spaced_off = base_files.clone();
        spaced_off.insert(
            "final.fsh".to_owned(),
            b"#version 150\n// # define FLAG\nout vec4 col;\nvoid main() {\n#ifdef FLAG\ncol = vec4(1.0);\n#else\ncol = vec4(0.0);\n#endif\n}\n"
                .to_vec(),
        );
        let spaced_inputs =
            CandidateInputs::for_candidate(0, &spaced_off, &base_files, &base_inputs);
        assert!(!spaced_inputs.program_enabled("final"));

        // Wrapping the directive in a block comment must also invalidate the cache.
        let mut block_commented = base_files.clone();
        block_commented.insert(
            "final.fsh".to_owned(),
            b"#version 150\n/*\n# define FLAG\n*/\nout vec4 col;\nvoid main() {\n#ifdef FLAG\ncol = vec4(1.0);\n#else\ncol = vec4(0.0);\n#endif\n}\n"
                .to_vec(),
        );
        let commented_inputs =
            CandidateInputs::for_candidate(0, &block_commented, &base_files, &base_inputs);
        assert!(!commented_inputs.program_enabled("final"));
    }

    fn load_files_for_test(tag: &str, files: &Files) -> check::Observed {
        let dir =
            std::env::temp_dir().join(format!("sunrise-shader-fuzz-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_pack(&dir, files).unwrap();
        let req = Request {
            dim: 0,
            flat: false,
            expect: Vec::new(),
            expect_compute: Vec::new(),
            size_limit: 16 << 20,
        };
        let observed = check::load(&dir, &req);
        std::fs::remove_dir_all(&dir).unwrap();
        observed
    }
}
