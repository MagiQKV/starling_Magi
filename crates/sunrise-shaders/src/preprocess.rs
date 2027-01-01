//! The GLSL preprocessor a program's stage file goes through before translation (spec 1.4,
//! 1.5, 1.6): comments removed, `#include` expanded, conditionals evaluated, macros expanded.
//! The macros and the `#if` arithmetic are `sunrise-glsl`'s ([`sunrise_glsl::macros`],
//! [`sunrise_glsl::condition`]); the pack's files, its includes and how Iris treats a bad
//! directive are this module's.
//! Every output line remembers the pack file and line it came from, so errors found later point
//! at the pack's own code.
//!
//! `#include` is expanded where it stands in live code only: an include inside a false `#if`
//! is not read, so it can't fail (OQ-14). Ten levels deep at most, which also stops a file that
//! includes itself. `#version` and `#extension` are taken out of the code and kept apart: the
//! translation writes its own header.
//!
//! The macros of a stage file, its includes and all, spend at most
//! [`MAX_EXPANSION_WORK`](crate::macros::MAX_EXPANSION_WORK) (#4135): a line that would spend more
//! refuses the program, an `#if` that would reads as false, both noted at their file and line.
//! A stage's code stops at [`MAX_STAGE_BYTES`] as it is read: what includes multiply is bounded
//! before it is held.

use std::collections::HashMap;

use crate::Macros;
use crate::Pack;
use crate::condition::{self, Conditionals, split_directive};
use crate::pack::normalize;

pub(crate) const MAX_DEPTH: usize = 10;
/// The most bytes of code a stage may grow to, and what the translator lets naga read of it
/// (`sunrise_mod_pipeline::guard::refusal_within`).
pub(crate) const MAX_STAGE_BYTES: usize = 4 << 20;

/// Where a line came from: an index into [`Preprocessed::files`] and a line number from 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Origin {
    pub file: usize,
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    pub origin: Origin,
    pub message: String,
}

/// A stage's code with where each of its lines came from.
///
/// There is one [`Origin`] per line of code (`code.split('\n')`). Every line, comment,
/// diagnostic and warning points into [`Self::files`], whose first entry is the stage file
/// even if it could not be read. [`Self::new`] and [`Self::from_source`] build a stage by hand;
/// [`preprocess`] builds a pack's stage.
#[derive(Clone, Debug)]
pub struct Preprocessed {
    code: String,
    lines: Vec<Origin>,
    files: Vec<String>,
    /// The stage's `#version`, the first one read (an included file's too): the number and the
    /// profile word, if any.
    pub version: Option<(u32, Option<String>)>,
    /// `#extension` lines of live code, as written after `#extension`.
    pub extensions: Vec<String>,
    comments: Vec<(Origin, String)>,
    diagnostics: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
}

impl Preprocessed {
    /// A stage of `code` whose line `n` (from 0) came from `lines[n]`, a line of `files`' file.
    /// Refuses a `lines` that is not one origin per line of `code`, or an origin whose file is
    /// not in `files`.
    pub fn new(code: String, lines: Vec<Origin>, files: Vec<String>) -> Result<Self, String> {
        check_line_count(&code, lines.len())?;
        if let Some(origin) = lines.iter().find(|o| o.file >= files.len()) {
            return Err(format!(
                "a line of file {} when there are {} files",
                origin.file,
                files.len()
            ));
        }
        Ok(Self {
            code,
            lines,
            files,
            version: None,
            extensions: Vec::new(),
            comments: Vec::new(),
            diagnostics: Vec::new(),
            warnings: Vec::new(),
        })
    }

    /// A stage of `code` read whole from the one file `file`: line `n` of the code is line `n` of
    /// the file.
    pub fn from_source(file: &str, code: &str) -> Self {
        Self {
            code: code.to_owned(),
            lines: code
                .split('\n')
                .zip(1u32..)
                .map(|(_, line)| Origin { file: 0, line })
                .collect(),
            files: vec![file.to_owned()],
            version: None,
            extensions: Vec::new(),
            comments: Vec::new(),
            diagnostics: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// The code, one line per entry of [`Preprocessed::lines`].
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Where each line of the code came from.
    pub fn lines(&self) -> &[Origin] {
        &self.lines
    }

    /// The pack paths named by the source map, the stage file first.
    pub fn files(&self) -> &[String] {
        &self.files
    }

    /// The origin and text of each block comment in live code (`DRAWBUFFERS:`, buffer formats).
    pub fn comments(&self) -> &[(Origin, String)] {
        &self.comments
    }

    /// Located preprocessing errors that refuse this stage.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Located warnings (for example, a condition read as false). The stage can still run.
    pub fn warnings(&self) -> &[Diagnostic] {
        &self.warnings
    }

    /// This stage with `code` in place of its own, for a rewrite that keeps its lines where they
    /// are. Refuses a different line count at the stage file, naming `rewrite`, without changing
    /// the source map.
    pub(crate) fn with_code(&self, rewrite: &str, code: String) -> Result<Self, crate::Error> {
        check_line_count(&code, self.lines.len()).map_err(|message| {
            crate::Error::new(self.file(), 0, format!("{rewrite}: {message}"))
        })?;
        Ok(Self {
            code,
            lines: self.lines.clone(),
            files: self.files.clone(),
            version: self.version.clone(),
            extensions: self.extensions.clone(),
            comments: self.comments.clone(),
            diagnostics: self.diagnostics.clone(),
            warnings: self.warnings.clone(),
        })
    }

    /// Records a fatal error about the stage as a whole, without assigning it an authored line.
    pub(crate) fn refuse(&mut self, message: String) {
        self.diagnostics.push(Diagnostic {
            origin: Origin::default(),
            message,
        });
    }

    /// This stage with `declaration` on its own lines after its leading directives (`#version`,
    /// `#extension`...). If the last directive has no newline, the declaration follows it on a
    /// new line without adding a trailing newline. The inserted lines get [`Origin::default`];
    /// the pack's lines keep their original file and line.
    pub(crate) fn with_declaration(&self, declaration: &str) -> Self {
        let mut at = 0;
        let mut first = 0;
        for line in self.code.split_inclusive('\n') {
            let t = line.trim_start();
            if !(t.is_empty() || t.starts_with('#')) {
                break;
            }
            at += line.len();
            first += 1;
        }
        let (before, after) = self.code.split_at(at);
        let added = declaration.matches('\n').count() + 1;
        let mut out = self.clone();
        out.code = if !before.is_empty() && !before.ends_with('\n') {
            format!("{before}\n{declaration}")
        } else {
            format!("{before}{declaration}\n{after}")
        };
        out.lines
            .splice(first..first, std::iter::repeat_n(Origin::default(), added));
        out
    }

    /// `file:line` of an output line (from 0), for messages.
    pub fn locate(&self, line: usize) -> String {
        let none = (self.file_of(Origin::default()), 0);
        let (file, line) = self.origin_at(line).unwrap_or(none);
        format!("{file}:{line}")
    }

    /// The pack file named by an origin from this stage.
    pub(crate) fn file_of(&self, origin: Origin) -> &str {
        &self.files[origin.file]
    }

    /// The pack file and line output line `line` (from 0) came from; `None` past the last line.
    /// The one lookup from the code's lines to the pack that [`Preprocessed::locate`],
    /// [`Preprocessed::error_at_line`] and the compile step share.
    pub(crate) fn origin_at(&self, line: usize) -> Option<(&str, u32)> {
        self.lines.get(line).map(|o| (self.file_of(*o), o.line))
    }

    /// The stage's own file, even if it could not be read.
    pub(crate) fn file(&self) -> &str {
        &self.files[0]
    }

    /// An error at output line `line` (from 0), at the pack's file and line it came from. A line
    /// past the code's last has no origin: it names the stage file with no line, as
    /// [`Origin::default`] does for the lines Sunrise writes.
    pub(crate) fn error_at_line(&self, line: usize, message: impl Into<String>) -> crate::Error {
        match self.origin_at(line) {
            Some((file, line)) => crate::Error::new(file, line, message),
            None => crate::Error::new(self.file(), 0, message),
        }
    }
}

/// Refuses text that cannot be paired, line by line, with the given number of origins.
pub(crate) fn check_line_count(code: &str, origins: usize) -> Result<(), String> {
    let expected = code.split('\n').count();
    if origins != expected {
        let origin_word = if origins == 1 { "origin" } else { "origins" };
        let line_word = if expected == 1 { "line" } else { "lines" };
        return Err(format!(
            "{origins} line {origin_word} for {expected} {line_word} of code"
        ));
    }
    Ok(())
}

/// Runs the preprocessor on the stage file `path` of `pack` with `macros` defined.
/// If the stage cannot be read, its empty source and refusal both point at the stage file
/// with no line number.
pub fn preprocess(pack: &Pack, path: &str, macros: &Macros) -> Preprocessed {
    if pack.cancelled() {
        return Preprocessed::from_source(path, "");
    }
    let mut run = Run::new(pack, path, macros, None);
    run.file(path, 0, Origin::default());
    if pack.cancelled() {
        return Preprocessed::from_source(path, "");
    }
    // Empty source still has one line. An unreadable file has no authored line to point to.
    if run.lines.is_empty() {
        run.lines.push(Origin::default());
    }
    // Iris 1.11.7 draws a program whose `#if` stays open to its end: a warning, as there.
    if run.conditionals.open() {
        run.warnings.push(Diagnostic {
            origin: Origin::default(),
            message: "`#if` without `#endif`: read to the end of the file".into(),
        });
    }
    Preprocessed {
        code: run.code,
        lines: run.lines,
        files: run.files,
        version: run.version,
        extensions: run.extensions,
        comments: run.comments,
        diagnostics: run.diagnostics,
        warnings: run.warnings,
    }
}

/// Where the stage file `path` of `pack`, preprocessed with `macros`, first evaluates a
/// conditional directive that looks up one of `names` ([`condition::apply_noting`]), as `file`
/// and line: the file is read as [`preprocess`] reads it, its includes with them, and the read
/// stops there. Its code lines are joined and expanded as there too, so what a directive sees
/// after them is the same (`__LINE__`, the file's expansion work spent); no output is made.
/// `texts` keeps the files read, without their comments, for the next scans of the same pack
/// and options.
pub(crate) fn first_lookup(
    pack: &Pack,
    path: &str,
    macros: &Macros,
    names: &[&str],
    texts: &mut Texts,
) -> Option<(String, u32)> {
    if pack.cancelled() {
        return None;
    }
    let mut run = Run::new(pack, path, macros, Some(Scan { names, found: None }));
    run.texts = std::mem::take(texts);
    run.file(path, 0, Origin::default());
    *texts = std::mem::take(&mut run.texts);
    if pack.cancelled() {
        return None;
    }
    let (file, line) = run.scan?.found?;
    Some((run.files[file].clone(), line))
}

/// The files a run read, by path (`None`: not there); a scan's without their comments.
pub(crate) type Texts = HashMap<String, Option<std::rc::Rc<str>>>;

/// A run that only looks for a lookup ([`first_lookup`]).
struct Scan<'n> {
    names: &'n [&'n str],
    /// The first directive that looked one up: its file (an index into the run's files) and line.
    found: Option<(usize, u32)>,
}

const MAX_INCLUDE_DIRECTIVE_BYTES: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
enum IncludeLineState {
    LeadingWhitespace,
    DirectivePrefix,
    IncludeSpace,
    IncludeOperand,
    Skip,
}

#[doc = "Stream comment-stripped borrowed fragments from `text`, calling `emit(fragment, end_of_line, has_next)` for each fragment without allocating per physical line; optionally captures block-comment bodies into `comments`."]
fn visit_stripped_lines<'a>(
    text: &'a str,
    mut comments: Option<&mut Vec<(usize, String)>>,
    mut emit: impl FnMut(&'a str, bool, bool),
) {
    let mut rest = text;
    let mut line = 0usize;
    let mut in_block = false;
    let mut in_line = false;
    let mut block_start = 0usize;
    let mut block_body = String::new();
    let mut finished = false;
    while !finished {
        let (raw_with_cr, next_rest) = match rest.find('\n') {
            Some(at) => (&rest[..at], Some(&rest[at + 1..])),
            None => (rest, None),
        };
        let has_next = match next_rest {
            Some(next) => {
                rest = next;
                true
            }
            None => {
                rest = "";
                finished = true;
                false
            }
        };
        let current_line = line;
        line += 1;

        if in_line {
            in_line = raw_with_cr.trim_end_matches('\r').ends_with('\\');
            emit("", true, has_next);
            continue;
        }
        if !in_block && !raw_with_cr.as_bytes().contains(&b'/') {
            emit(raw_with_cr.trim_end_matches('\r'), true, has_next);
            continue;
        }
        let mut cursor = raw_with_cr;
        while !cursor.is_empty() {
            if in_block {
                if let Some(end) = cursor.find("*/") {
                    if let Some(comments) = comments.as_deref_mut() {
                        block_body.push_str(&cursor[..end]);
                        comments.push((block_start, std::mem::take(&mut block_body)));
                    }
                    in_block = false;
                    cursor = &cursor[end + 2..];
                } else {
                    if comments.is_some() {
                        block_body.push_str(cursor);
                        if has_next {
                            block_body.push('\n');
                        }
                    }
                    break;
                }
            } else if let Some(at) = cursor.find('/') {
                let (before, from) = cursor.split_at(at);
                if let Some(body) = from.strip_prefix("//") {
                    let trimmed = before.trim_end_matches('\r');
                    if !trimmed.is_empty() {
                        emit(trimmed, false, has_next);
                    }
                    in_line = body.trim_end_matches('\r').ends_with('\\');
                    break;
                } else if let Some(after) = from.strip_prefix("/*") {
                    if !before.is_empty() {
                        emit(before, false, has_next);
                    }
                    emit(" ", false, has_next);
                    if let Some(end) = after.find("*/") {
                        if let Some(comments) = comments.as_deref_mut() {
                            comments.push((current_line, after[..end].to_owned()));
                        }
                        cursor = &after[end + 2..];
                    } else {
                        in_block = true;
                        block_start = current_line;
                        if comments.is_some() {
                            block_body.clear();
                            block_body.push_str(after);
                            if has_next {
                                block_body.push('\n');
                            }
                        }
                        break;
                    }
                } else {
                    if !before.is_empty() {
                        emit(before, false, has_next);
                    }
                    emit("/", false, has_next);
                    cursor = &from[1..];
                }
            } else {
                let trimmed = cursor.trim_end_matches('\r');
                if !trimmed.is_empty() {
                    emit(trimmed, false, has_next);
                }
                break;
            }
        }
        if !has_next && in_block {
            if let Some(comments) = comments.as_deref_mut() {
                comments.push((block_start, std::mem::take(&mut block_body)));
            }
            in_block = false;
        }
        emit("", true, has_next);
    }
}

#[doc = "The pack-relative targets of `#include` directives in `text`, resolved via the same comment-stripping, logical-line continuation, and directive-token rules as [`preprocess`] in bounded memory."]
pub fn include_targets(from_file: &str, text: &str) -> Vec<String> {
    if !text.contains("include") && !text.contains('\\') {
        return Vec::new();
    }
    let mut targets = Vec::new();
    let mut state = IncludeLineState::LeadingWhitespace;
    let mut scratch = String::new();
    let mut pending_ws = String::new();
    let mut pending_ws_overflow = false;
    let mut pending_bs: usize = 0;
    visit_stripped_lines(text, None, |seg, end_of_line, has_next| {
        if end_of_line
            && state == IncludeLineState::LeadingWhitespace
            && pending_bs == 0
            && !seg.ends_with('\\')
        {
            if seg.as_bytes().contains(&b'#')
                && let Some(target) = parse_include_directive(from_file, seg)
            {
                targets.push(target);
            }
            return;
        }
        if !seg.is_empty() {
            let seg_bs = seg.bytes().rev().take_while(|&b| b == b'\\').count();
            if seg_bs == seg.len() {
                pending_bs += seg_bs;
            } else {
                flush_backslashes(
                    &mut pending_bs,
                    &mut state,
                    &mut scratch,
                    &mut pending_ws,
                    &mut pending_ws_overflow,
                );
                push_include_chunk(
                    &seg[..seg.len() - seg_bs],
                    &mut state,
                    &mut scratch,
                    &mut pending_ws,
                    &mut pending_ws_overflow,
                );
                pending_bs = seg_bs;
            }
        }
        if !end_of_line {
            return;
        }
        if pending_bs > 0 && has_next {
            pending_bs -= 1;
            return;
        }
        flush_backslashes(
            &mut pending_bs,
            &mut state,
            &mut scratch,
            &mut pending_ws,
            &mut pending_ws_overflow,
        );
        if state == IncludeLineState::IncludeOperand
            && let Some(target) = parse_include_directive(from_file, &scratch)
        {
            targets.push(target);
        }
        state = IncludeLineState::LeadingWhitespace;
        scratch.clear();
        pending_ws.clear();
        pending_ws_overflow = false;
    });
    targets
}

fn parse_include_directive(from_file: &str, line: &str) -> Option<String> {
    let after = line.trim_start().strip_prefix('#')?;
    let (word, rest) = split_directive(after)?;
    if word != "include" || rest.len() > MAX_INCLUDE_DIRECTIVE_BYTES {
        return None;
    }
    let target = rest.trim_matches(|c| c == '"' || c == '<' || c == '>');
    resolve(from_file, target)
}

fn flush_backslashes(
    pending_bs: &mut usize,
    state: &mut IncludeLineState,
    scratch: &mut String,
    pending_ws: &mut String,
    pending_ws_overflow: &mut bool,
) {
    if *pending_bs == 0 {
        return;
    }
    let count = std::mem::take(pending_bs);
    if *state == IncludeLineState::Skip {
        return;
    }
    if *state == IncludeLineState::LeadingWhitespace {
        *state = IncludeLineState::Skip;
        return;
    }
    for _ in 0..count {
        push_include_chunk("\\", state, scratch, pending_ws, pending_ws_overflow);
        if *state == IncludeLineState::Skip {
            break;
        }
    }
}

fn push_include_chunk(
    chunk: &str,
    state: &mut IncludeLineState,
    scratch: &mut String,
    pending_ws: &mut String,
    pending_ws_overflow: &mut bool,
) {
    if chunk.is_empty() || *state == IncludeLineState::Skip {
        return;
    }
    let mut rest = chunk;
    if *state == IncludeLineState::LeadingWhitespace {
        let trimmed = rest.trim_start();
        if trimmed.is_empty() {
            return;
        }
        if !trimmed.starts_with('#') {
            *state = IncludeLineState::Skip;
            return;
        }
        *state = IncludeLineState::DirectivePrefix;
        scratch.push('#');
        rest = &trimmed[1..];
        if rest.is_empty() {
            return;
        }
    }
    if *state == IncludeLineState::DirectivePrefix {
        // Match `split_directive`: skip leading whitespace, read ASCII keyword, require separator space.
        if scratch.len() == 1 {
            rest = rest.trim_start();
            if rest.is_empty() {
                return;
            }
        }
        let word_end = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let word_part = &rest[..word_end];
        let after_word = &rest[word_end..];
        if scratch.len() - 1 + word_part.len() > "include".len() {
            *state = IncludeLineState::Skip;
            scratch.clear();
            return;
        }
        scratch.push_str(word_part);
        let word = &scratch[1..];
        if word_end < rest.len() {
            if word == "include" && after_word.starts_with(char::is_whitespace) {
                scratch.push(' ');
                *state = IncludeLineState::IncludeSpace;
                rest = after_word;
            } else {
                *state = IncludeLineState::Skip;
                scratch.clear();
                return;
            }
        } else if !"include".starts_with(word) {
            *state = IncludeLineState::Skip;
            scratch.clear();
            return;
        } else {
            return;
        }
    }
    if *state == IncludeLineState::IncludeSpace {
        rest = rest.trim_start();
        if rest.is_empty() {
            return;
        }
        *state = IncludeLineState::IncludeOperand;
    }
    if *state == IncludeLineState::IncludeOperand {
        const PREFIX_LEN: usize = "#include ".len();
        let trimmed_end = rest.trim_end();
        let trailing_ws = &rest[trimmed_end.len()..];
        if !trimmed_end.is_empty() {
            if *pending_ws_overflow
                || (scratch.len() - PREFIX_LEN) + pending_ws.len() + trimmed_end.len()
                    > MAX_INCLUDE_DIRECTIVE_BYTES
            {
                *state = IncludeLineState::Skip;
                scratch.clear();
                pending_ws.clear();
                *pending_ws_overflow = false;
                return;
            }
            if !pending_ws.is_empty() {
                scratch.push_str(pending_ws);
                pending_ws.clear();
            }
            scratch.push_str(trimmed_end);
        }
        if !trailing_ws.is_empty() && !*pending_ws_overflow {
            if pending_ws.len() + trailing_ws.len() > MAX_INCLUDE_DIRECTIVE_BYTES {
                pending_ws.clear();
                *pending_ws_overflow = true;
            } else {
                pending_ws.push_str(trailing_ws);
            }
        }
    }
}

/// Join one preprocessor logical line, returning the next physical line after it.
fn logical_line(lines: &[&str], start: usize) -> (String, usize) {
    let mut n = start;
    let mut line = lines[n].to_owned();
    while line.ends_with('\\') && n + 1 < lines.len() {
        line.pop();
        n += 1;
        line.push_str(lines[n]);
    }
    (line, n + 1)
}

struct Run<'p> {
    pack: &'p Pack,
    macros: Macros,
    conditionals: Conditionals,
    code: String,
    lines: Vec<Origin>,
    files: Vec<String>,
    version: Option<(u32, Option<String>)>,
    extensions: Vec<String>,
    comments: Vec<(Origin, String)>,
    diagnostics: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
    /// Files already read: a guarded header is included many times.
    texts: Texts,
    /// No output is made, and the read stops once a directive looks up a name the scan looks for.
    scan: Option<Scan<'p>>,
    /// The code passed [`MAX_STAGE_BYTES`]: the read stops.
    full: bool,
}

impl<'p> Run<'p> {
    fn new(pack: &'p Pack, path: &str, macros: &Macros, scan: Option<Scan<'p>>) -> Self {
        Self {
            pack,
            macros: macros.for_file(),
            conditionals: Conditionals::default(),
            code: String::new(),
            lines: Vec::new(),
            files: vec![path.to_owned()],
            version: None,
            extensions: Vec::new(),
            comments: Vec::new(),
            diagnostics: Vec::new(),
            warnings: Vec::new(),
            texts: HashMap::new(),
            scan,
            full: false,
        }
    }

    /// A scan found what it looks for, the stage is full, or the pack was cancelled.
    fn done(&self) -> bool {
        self.full || self.pack.cancelled() || self.scan.as_ref().is_some_and(|s| s.found.is_some())
    }

    fn file(&mut self, path: &str, depth: usize, from: Origin) {
        if self.pack.cancelled() {
            return;
        }
        // A scan keeps no comment: its files are kept without them.
        let scanning = self.scan.is_some();
        let cached = self.texts.entry(path.to_owned()).or_insert_with(|| {
            let text = self.pack.read_text(path)?;
            Some(if scanning {
                strip_comments(&text).0.into()
            } else {
                text.into()
            })
        });
        if self.pack.cancelled() {
            return;
        }
        let Some(text) = cached.clone() else {
            return self.diagnose(from, &format!("can't find `{path}`"));
        };
        let file = match self.files.iter().position(|f| f == path) {
            Some(i) => i,
            None => {
                self.files.push(path.to_owned());
                self.files.len() - 1
            }
        };
        let stripped;
        let (text, comments): (&str, _) = if scanning {
            (&text, Vec::new())
        } else {
            let (code, comments) = strip_comments(&text);
            stripped = code;
            (&stripped, comments)
        };
        let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
        let mut comments = comments.into_iter().peekable();
        let mut n = 0;
        while n < lines.len() && !self.done() {
            let first = n;
            let (mut line, next) = logical_line(&lines, n);
            n = next;
            // A macro call's arguments may span lines: they join the line the call starts on.
            // Telling whether a call goes on expands the line so far, from the file's work too,
            // so a joined line spends its work up to twice.
            if !line.trim_start().starts_with('#') && self.conditionals.active() {
                n += self.macros.join_call(&mut line, &lines[n..], n - first - 1);
            }
            let origin = Origin {
                file,
                line: first as u32 + 1,
            };
            self.line(&line, origin, path, depth);
            if self.scan.is_some() {
                continue;
            }
            for k in first + 1..n {
                self.emit(
                    "",
                    Origin {
                        file,
                        line: k as u32 + 1,
                    },
                );
            }
            while let Some((_, comment)) = comments.next_if(|(at, _)| *at < n) {
                if self.conditionals.active() {
                    self.comments.push((origin, comment));
                }
            }
        }
    }

    fn line(&mut self, line: &str, origin: Origin, path: &str, depth: usize) {
        let Some(after) = line.trim_start().strip_prefix('#') else {
            let code = if self.conditionals.active() {
                self.macros.define("__LINE__", origin.line.to_string());
                // A call nested past `MAX_ARGUMENT_DEPTH`, or an expansion past the file's
                // `MAX_EXPANSION_WORK`, refuses the program, at its line.
                self.macros.try_expand(line).unwrap_or_else(|why| {
                    self.diagnose(origin, &why);
                    String::new()
                })
            } else {
                String::new()
            };
            return self.emit(&code, origin);
        };
        self.emit("", origin);
        let Some((word, rest)) = split_directive(after) else {
            return self.diagnose(origin, &format!("unknown directive `#{}`", after.trim()));
        };
        let applied = match &mut self.scan {
            None => condition::apply(&mut self.conditionals, word, rest, &self.macros),
            Some(scan) => {
                let mut seen = false;
                let applied = condition::apply_noting(
                    &mut self.conditionals,
                    word,
                    rest,
                    &self.macros,
                    &mut |name| seen |= scan.names.contains(&name),
                );
                if seen {
                    scan.found = Some((origin.file, origin.line));
                    return;
                }
                applied
            }
        };
        match applied {
            // As Iris loads such a pack: the branch is skipped, the program kept.
            Err(e) if e.ends_with("read as false") => {
                return self.warnings.push(Diagnostic { origin, message: e });
            }
            // Iris 1.11.7 logs a stray `#endif` and draws the program: it is ignored.
            Err(e) if word == "endif" => {
                let message = format!("{e}: ignored");
                return self.warnings.push(Diagnostic { origin, message });
            }
            Err(e) => return self.diagnose(origin, &e),
            Ok(true) => return,
            Ok(false) if !self.conditionals.active() => return,
            Ok(false) => {}
        }
        match word {
            "define" => self.define(rest, origin),
            "undef" => self.macros.undef(rest),
            "include" => {
                if rest.len() > MAX_INCLUDE_DIRECTIVE_BYTES {
                    return self.diagnose(
                        origin,
                        &format!("include directive exceeds {MAX_INCLUDE_DIRECTIVE_BYTES} bytes"),
                    );
                }
                let target = rest.trim_matches(|c| c == '"' || c == '<' || c == '>');
                match resolve(path, target) {
                    _ if depth + 1 >= MAX_DEPTH => self.diagnose(
                        origin,
                        &format!("`{target}`: includes nest more than {MAX_DEPTH} deep"),
                    ),
                    Some(file) => {
                        // The include line's own (empty) output line stays; the file follows.
                        self.file(&file, depth + 1, origin);
                    }
                    None => self.diagnose(origin, &format!("`{target}` is outside the pack")),
                }
            }
            // The first `#version`, also from an included file (a pack's common header).
            "version" if self.version.is_none() => {
                let mut words = rest.split_whitespace();
                let number = words.next().and_then(|v| v.parse().ok()).unwrap_or(110);
                self.version = Some((number, words.next().map(str::to_owned)));
                self.macros.define("__VERSION__", number.to_string());
            }
            "extension" => self.extensions.push(rest.to_owned()),
            "error" => self.diagnose(origin, &format!("#error {rest}")),
            "version" | "pragma" | "line" | "" => {}
            _ => self.diagnose(origin, &format!("unknown directive `#{word}`")),
        }
    }

    fn define(&mut self, rest: &str, origin: Origin) {
        if let Err(e) = self.macros.define_line(rest) {
            self.diagnose(origin, &e);
        }
    }

    /// Appends expanded text; any newlines in a supplied macro body share the call's origin. Text
    /// that would take the stage past [`MAX_STAGE_BYTES`] is diagnosed instead, once, and the run
    /// reads no further.
    fn emit(&mut self, code: &str, origin: Origin) {
        if self.scan.is_some() || self.full {
            return;
        }
        if self.code.len() + code.len() + 1 > MAX_STAGE_BYTES {
            self.full = true;
            let message = format!("the stage grows past {MAX_STAGE_BYTES} bytes here");
            return self.diagnose(origin, &message);
        }
        if !self.lines.is_empty() {
            self.code.push('\n');
        }
        self.code.push_str(code);
        self.lines
            .extend(std::iter::repeat_n(origin, code.split('\n').count()));
    }

    fn diagnose(&mut self, origin: Origin, message: &str) {
        self.diagnostics.push(Diagnostic {
            origin,
            message: message.to_owned(),
        });
    }
}

/// An `#include` path: from the `shaders` folder with a leading `/`, else from the including
/// file's folder (spec 1.4). `None` when it climbs out of the pack.
fn resolve(from_file: &str, target: &str) -> Option<String> {
    match target.strip_prefix('/') {
        Some(absolute) => normalize(absolute),
        None => {
            let dir = from_file.rsplit_once('/').map_or("", |(dir, _)| dir);
            normalize(&format!("{dir}/{target}"))
        }
    }
}

#[doc = "`text` with comments replaced by spaces (new lines kept, so line numbers hold), and the body of each block comment with the index of the line it starts on."]
fn strip_comments(text: &str) -> (String, Vec<(usize, String)>) {
    let mut out = String::with_capacity(text.len());
    let mut comments = Vec::new();
    visit_stripped_lines(text, Some(&mut comments), |frag, end_of_line, has_next| {
        out.push_str(frag);
        if end_of_line && has_next {
            out.push('\n');
        }
    });
    (out, comments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::tests::zip;

    fn run(files: &[(&str, &str)]) -> Preprocessed {
        let files: Vec<(String, &str)> = files
            .iter()
            .map(|(p, t)| (format!("shaders/{p}"), *t))
            .collect();
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        let pack = Pack::from_zip_bytes("P.zip", zip(&files)).unwrap();
        preprocess(&pack, "program/final.fsh", &Macros::standard())
    }

    fn code_lines(p: &Preprocessed) -> Vec<(&str, String)> {
        p.code
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty())
            .map(|(i, l)| (l.trim(), p.locate(i)))
            .collect()
    }

    #[test]
    fn includes_resolve_and_lines_map_back() {
        let p = run(&[
            (
                "program/final.fsh",
                "#version 330 compatibility\n#include \"/lib/a.glsl\"\nvoid main() {}\n",
            ),
            (
                "lib/a.glsl",
                "#ifndef A\n#define A\n#include \"b.glsl\"\nfloat a;\n#endif\n",
            ),
            ("lib/b.glsl", "// b\nfloat b;\n#include \"a.glsl\"\n"),
        ]);
        assert_eq!(p.version, Some((330, Some("compatibility".into()))));
        assert_eq!(
            code_lines(&p),
            [
                ("float b;", "lib/b.glsl:2".into()),
                ("float a;", "lib/a.glsl:4".into()),
                ("void main() {}", "program/final.fsh:3".into()),
            ]
        );
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    }

    #[test]
    fn include_targets_ignore_trailing_line_comments() {
        assert_eq!(
            include_targets(
                "world0/program/main.fsh",
                "#include \"../lib/common.glsl\" // shared helpers\n#include </root.glsl> /* root */\n#include \\\n  \"../lib/continued.glsl\"\n#define KEEP 1\n"
            ),
            [
                "world0/lib/common.glsl",
                "root.glsl",
                "world0/lib/continued.glsl"
            ]
        );
    }

    #[test]
    fn continued_include_targets_match_preprocessor_dispatch() {
        let p = run(&[
            (
                "program/final.fsh",
                "#version 330\n#include \\\n  \"shared/continued.glsl\"\nvoid main() {}\n",
            ),
            ("program/shared/continued.glsl", "float continued;\n"),
        ]);
        assert_eq!(
            p.files,
            ["program/final.fsh", "program/shared/continued.glsl"]
        );
        assert!(p.code().contains("float continued;"));
        assert_eq!(
            include_targets(
                "program/final.fsh",
                "#include \\\n  \"shared/continued.glsl\"\n"
            ),
            ["program/shared/continued.glsl"]
        );
    }

    #[test]
    fn missing_and_runaway_includes_are_diagnosed_where_they_stand() {
        let p = run(&[(
            "program/final.fsh",
            "#ifdef NOPE\n#include \"gone.glsl\"\n#endif\n#include \"gone.glsl\"\n#include \"final.fsh\"\n",
        )]);
        let messages: Vec<String> = p
            .diagnostics
            .iter()
            .map(|d| format!("{}: {}", d.origin.line, d.message))
            .collect();
        assert_eq!(messages[0], "4: can't find `program/gone.glsl`");
        assert!(
            messages
                .last()
                .unwrap()
                .ends_with("includes nest more than 10 deep")
        );
        assert!(
            run(&[("program/final.fsh", "#include \"../../x\"")]).diagnostics[0]
                .message
                .contains("outside")
        );
    }

    #[test]
    fn macros_expand_like_the_glsl_preprocessor() {
        let p = run(&[(
            "program/final.fsh",
            "#define SQ(x) ((x) * (x))\n#define CAT(a, b) a ## b\n#define N 4\n#define \\\n  LONG 1\n\
             float v = SQ(N + 1) + CAT(N, 2) + LONG;\nint l = __LINE__;\n#if MC_VERSION > 12100 && defined MC_RENDER_STAGE_SKY\nint ok;\n#else\nint bad;\n#endif\n",
        )]);
        let lines: Vec<&str> = code_lines(&p).into_iter().map(|(l, _)| l).collect();
        assert_eq!(
            lines,
            [
                "float v = ((4 + 1) * (4 + 1)) + N2 + 1;",
                "int l = 7;",
                "int ok;"
            ]
        );
        assert_eq!(p.lines.len(), p.code.split('\n').count());
    }

    #[test]
    fn a_paste_with_a_parenthesis_leaves_a_name_that_calls_a_macro() {
        // Alpha Piscium: `colors2_colorspaces_ ## a ## _to_ ## b ##(x)` makes the name of a
        // function-like macro and its `(`, which is then rescanned as a call.
        let p = run(&[(
            "program/final.fsh",
            "#define conv_6_to_8(x) aces_to_mc(x)\n\
             #define _convert(a, b, x) conv_ ## a ## _to_ ## b ##(x)\n\
             #define convert(a, b, x) _convert(a, b, x)\n\
             vec3 v = convert(6, 8, c);\n",
        )]);
        let lines: Vec<&str> = code_lines(&p).into_iter().map(|(l, _)| l).collect();
        assert_eq!(lines, ["vec3 v = aces_to_mc(c);"]);
    }

    #[test]
    fn macro_arguments_span_lines() {
        let p = run(&[(
            "program/final.fsh",
            "#define CLAMP01(x) clamp(x, 0.0, 1.0)\nfloat v = CLAMP01(\n    a * (b\n    + c)\n);\nfloat w;\n",
        )]);
        assert_eq!(
            code_lines(&p),
            [
                (
                    "float v = clamp(a * (b     + c), 0.0, 1.0);",
                    "program/final.fsh:2".into()
                ),
                ("float w;", "program/final.fsh:6".into())
            ]
        );
        assert_eq!(p.lines.len(), p.code.split('\n').count());
    }

    #[test]
    fn comments_extensions_and_errors() {
        let p = run(&[(
            "program/final.fsh",
            "#version 120\n#extension GL_ARB_shader_texture_lod : enable\n/* DRAWBUFFERS:04 */\n#if 0\n/* RENDERTARGETS: 1 */\n#error dead\n#endif\n\
             /* multi\nline */ float x; // gone\n#error live\n#bogus\n",
        )]);
        assert_eq!(p.extensions, ["GL_ARB_shader_texture_lod : enable"]);
        let comments: Vec<&str> = p.comments.iter().map(|(_, c)| c.trim()).collect();
        assert_eq!(comments, ["DRAWBUFFERS:04", "multi\nline"]);
        assert_eq!(code_lines(&p), [("float x;", "program/final.fsh:9".into())]);
        let messages: Vec<&str> = p.diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(messages, ["#error live", "unknown directive `#bogus`"]);
    }

    /// A line comment ending in a backslash runs on to the next line, as in Iris: the line it
    /// takes is not code and not a directive, and later lines keep their numbers.
    #[test]
    fn a_line_comment_runs_on_after_a_backslash() {
        let p = run(&[(
            "program/final.fsh",
            "#version 330\n#if 1\nfloat a; // ends in a backslash \\\n#endif\n\
             // alone \\\r\n#define HIDDEN\n#ifdef HIDDEN\nfloat b;\n#endif\nfloat c;\n#endif\n",
        )]);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        assert_eq!(
            code_lines(&p),
            [
                ("float a;", "program/final.fsh:3".into()),
                ("float c;", "program/final.fsh:10".into()),
            ]
        );
    }

    /// A stray `#endif` and an `#if` left open are warnings, as in Iris 1.11.7 (which draws such
    /// a program): the `#endif` is ignored, the open `#if` reads on to the end of the file.
    #[test]
    fn unbalanced_conditionals_warn_and_the_code_goes_on() {
        let p = run(&[(
            "program/final.fsh",
            "#version 330\n#ifdef NEVER\nfloat a;\n#else\nfloat b;\n#endif\n#endif\n\
             #if 1\nfloat c;\n",
        )]);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        let warnings: Vec<&str> = p.warnings.iter().map(|w| w.message.as_str()).collect();
        assert_eq!(
            warnings,
            [
                "`#endif` without `#if`: ignored",
                "`#if` without `#endif`: read to the end of the file"
            ]
        );
        let code: Vec<&str> = code_lines(&p).iter().map(|(c, _)| *c).collect();
        assert_eq!(code, ["float b;", "float c;"]);
    }

    /// A condition that can't be evaluated is a warning and reads as false; the code goes on.
    #[test]
    fn bad_conditions_warn_and_read_false() {
        let p = run(&[(
            "program/final.fsh",
            "#if (in(biome, BIOME_SOUL_SAND_VALLEY)\nfloat a;\n#else\nfloat b;\n#endif\nfloat c;\n",
        )]);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        assert_eq!(p.warnings.len(), 1);
        let code: Vec<&str> = code_lines(&p).iter().map(|(c, _)| *c).collect();
        assert_eq!(code, ["float b;", "float c;"]);
    }

    /// `#if` and `#elif` nested to `MAX_CONDITION_DEPTH` in an include nine deep (the most a
    /// pack's includes nest) run on a thread of half the 2 MiB Rust gives a spawned thread, such
    /// as the one a pack loads on, in this (debug) build; one level more is a warning naming
    /// the depth at its file and line, and reads as false, as every condition that can't be
    /// evaluated does.
    #[test]
    fn a_condition_nested_past_the_bound_is_read_as_false() {
        use sunrise_glsl::condition::{MAX_CONDITION_DEPTH, too_deep};
        let parens = |depth: usize, value: &str| {
            format!("{}{value}{}", "(".repeat(depth), ")".repeat(depth))
        };
        let (at, past) = (
            parens(MAX_CONDITION_DEPTH, "1"),
            parens(MAX_CONDITION_DEPTH + 1, "1"),
        );
        let deepest = format!(
            "#if {at}\nfloat deepest;\n#endif\n#if {past}\nfloat past;\n#else\nfloat other;\n#endif\n\
             #if 0\n#elif {at}\nfloat elif_deepest;\n#endif\n#if 0\n#elif {past}\nfloat elif_past;\n#endif\n"
        );
        let p = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                let mut files = vec![(
                    "program/final.fsh".to_owned(),
                    "#version 330\n#include \"/lib/i1.glsl\"\n".to_owned(),
                )];
                for n in 1..9 {
                    files.push((
                        format!("lib/i{n}.glsl"),
                        format!("#include \"i{}.glsl\"\n", n + 1),
                    ));
                }
                files.push(("lib/i9.glsl".into(), deepest));
                let files: Vec<(&str, &str)> = files
                    .iter()
                    .map(|(p, t)| (p.as_str(), t.as_str()))
                    .collect();
                run(&files)
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        let code: Vec<&str> = code_lines(&p).iter().map(|(c, _)| *c).collect();
        assert_eq!(
            code,
            ["float deepest;", "float other;", "float elif_deepest;"]
        );
        let deepest = p.files.iter().position(|f| f == "lib/i9.glsl").unwrap();
        let warning = |line: u32| Diagnostic {
            origin: Origin {
                file: deepest,
                line,
            },
            message: format!("`#if {past}`: {}; read as false", too_deep()),
        };
        assert_eq!(p.warnings, [warning(4), warning(14)]);
    }

    /// Macro calls nested to `MAX_ARGUMENT_DEPTH` in an include nine deep expand on a thread of
    /// half the 2 MiB Rust gives a spawned thread, in this (debug) build. 400 levels, which
    /// overflowed it, stop at the bound: in an `#if` or `#elif` it is a warning at its file and
    /// line and reads as false; in code, a diagnostic at its line, which refuses the program.
    /// Each expansion past the bound stops alone: the lines after it expand.
    #[test]
    fn macro_calls_nested_past_the_depth_are_refused_where_they_are() {
        use sunrise_glsl::macros::MAX_ARGUMENT_DEPTH;
        let nested = |depth: usize, value: &str| {
            format!("{}{value}{}", "F(".repeat(depth), ")".repeat(depth))
        };
        let (at, past) = (nested(MAX_ARGUMENT_DEPTH, "1"), nested(400, "1"));
        let deepest = format!(
            "#define F(x) x\n#if {at}\nfloat deepest;\n#endif\n#if {past}\nfloat past;\n#else\n\
             float other;\n#endif\n#if 0\n#elif {past}\nfloat elif_past;\n#endif\n\
             float code = {};\nfloat code_past = {};\nfloat after = F(3.0);\n",
            nested(MAX_ARGUMENT_DEPTH, "2.0"),
            nested(400, "2.0"),
        );
        let p = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                let mut files = vec![(
                    "program/final.fsh".to_owned(),
                    "#version 330\n#include \"/lib/i1.glsl\"\n".to_owned(),
                )];
                for n in 1..9 {
                    files.push((
                        format!("lib/i{n}.glsl"),
                        format!("#include \"i{}.glsl\"\n", n + 1),
                    ));
                }
                files.push(("lib/i9.glsl".into(), deepest));
                let files: Vec<(&str, &str)> = files
                    .iter()
                    .map(|(p, t)| (p.as_str(), t.as_str()))
                    .collect();
                run(&files)
            })
            .unwrap()
            .join()
            .unwrap();
        let code: Vec<&str> = code_lines(&p).iter().map(|(c, _)| *c).collect();
        assert_eq!(
            code,
            [
                "float deepest;",
                "float other;",
                "float code = 2.0;",
                "float after = 3.0;"
            ]
        );
        let why = sunrise_glsl::macros::calls_too_deep();
        let file = p.files.iter().position(|f| f == "lib/i9.glsl").unwrap();
        let at = |line: u32| Origin { file, line };
        let warning = |line: u32| Diagnostic {
            origin: at(line),
            message: format!("`#if {past}`: {why}; read as false"),
        };
        assert_eq!(p.warnings, [warning(5), warning(11)]);
        let refused = Diagnostic {
            origin: at(15),
            message: why.clone(),
        };
        assert_eq!(p.diagnostics, [refused]);
    }

    /// The issue's doubling macros (#4135): `FZ_D23(+1.0)` would make 2^20 copies of
    /// `FZ_D3(+1.0)`, past the memory of a pack's load.
    fn doubling(top: usize) -> String {
        (4..=top)
            .map(|n| format!("#define FZ_D{n}(x) FZ_D{m}(x) FZ_D{m}(x)\n", m = n - 1))
            .collect()
    }

    /// The issue's object-like macros, each the sum of two of the one before, tested by an `#if`.
    fn doubling_objects(top: usize) -> String {
        let mut text = "#define FZ_E0 1\n".to_owned();
        for n in 1..=top {
            text += &format!("#define FZ_E{n} (FZ_E{m} + FZ_E{m})\n", m = n - 1);
        }
        text
    }

    /// The stage files that a doubling macro reaches stop at the file's `MAX_EXPANSION_WORK`, at
    /// the file and line of the expansion: in code (an included file's line) it refuses the
    /// program; in an `#if`, it is a warning and reads as false, as every condition that can't be
    /// evaluated does. Another stage read with the same macros has its whole work again.
    #[test]
    fn a_doubling_macro_stops_at_the_files_work() {
        let code = format!(
            "{}float before = 1.0;\nfloat fz_bomb = 0.0 FZ_D23(+1.0);\n",
            doubling(23)
        );
        let condition = format!(
            "#version 330\n{}#if FZ_E39 > 0\nfloat taken;\n#else\nfloat other;\n#endif\n",
            doubling_objects(39)
        );
        let pack = Pack::from_zip_bytes(
            "P.zip",
            zip(&[
                (
                    "shaders/final.fsh",
                    "#version 330\n#include \"/lib/bomb.glsl\"\nvoid main() {}\n",
                ),
                ("shaders/lib/bomb.glsl", code.as_str()),
                ("shaders/final.vsh", condition.as_str()),
                (
                    "shaders/composite.fsh",
                    "#define F(x) x\nfloat c = F(2.0);\n",
                ),
            ]),
        )
        .unwrap();
        let macros = Macros::standard();
        let why = sunrise_glsl::macros::work_ran_out(crate::macros::MAX_EXPANSION_WORK);
        let p = preprocess(&pack, "final.fsh", &macros);
        let file = p.files.iter().position(|f| f == "lib/bomb.glsl").unwrap();
        let refused = Diagnostic {
            origin: Origin { file, line: 22 },
            message: why.clone(),
        };
        assert_eq!(p.diagnostics, std::slice::from_ref(&refused));
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        let at = p.lines.iter().position(|o| *o == refused.origin).unwrap();
        assert_eq!(p.locate(at), "lib/bomb.glsl:22");
        let code: Vec<&str> = code_lines(&p).iter().map(|(c, _)| *c).collect();
        assert_eq!(code, ["float before = 1.0;", "void main() {}"]);

        let p = preprocess(&pack, "final.vsh", &macros);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        let warning = Diagnostic {
            origin: Origin { file: 0, line: 42 },
            message: format!("`#if FZ_E39 > 0`: {why}; read as false"),
        };
        assert_eq!(p.warnings, [warning]);
        let code: Vec<&str> = code_lines(&p).iter().map(|(c, _)| *c).collect();
        assert_eq!(code, ["float other;"]);

        let p = preprocess(&pack, "composite.fsh", &macros);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        let code: Vec<&str> = code_lines(&p).iter().map(|(c, _)| *c).collect();
        assert_eq!(code, ["float c = 2.0;"]);
    }

    /// A call over lines joins its lines as before the bound: telling whether it goes on expands
    /// the line so far, from the file's work. A doubling call whose `(` closes on the next line
    /// is refused at its first line, the lines after it kept: neither the expansions that tell
    /// whether it goes on nor the line's own get past the work.
    #[test]
    fn a_call_over_lines_past_the_work_is_refused() {
        let text = format!(
            "{}float x = 0.0 FZ_D23(\n+1.0);\nfloat after;\n",
            doubling(23)
        );
        let p = run(&[("program/final.fsh", &text)]);
        let why = sunrise_glsl::macros::work_ran_out(crate::macros::MAX_EXPANSION_WORK);
        let refused = Diagnostic {
            origin: Origin { file: 0, line: 21 },
            message: why,
        };
        assert_eq!(p.diagnostics, std::slice::from_ref(&refused));
        assert_eq!(
            code_lines(&p),
            [("float after;", "program/final.fsh:23".into())]
        );
    }

    /// Which lines a call joins is what it was before the bound. A function-like name followed by
    /// a macro that expands to nothing, with `(` on the next line, joins that line and is not
    /// called; a name pasted with `__LINE__` on a file's first line of code is pasted with the
    /// name `__LINE__` while the joining is told (`__LINE__` is defined for the line after), so
    /// it doesn't join the next line, and is `F4` in the line's code.
    #[test]
    fn calls_over_lines_join_as_before() {
        let p = run(&[(
            "program/final.fsh",
            "#define F(x) x x\n#define EMPTY\nint a = F EMPTY\n(1);\nint b;\n",
        )]);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        assert_eq!(
            code_lines(&p),
            [
                ("int a = F  (1);", "program/final.fsh:3".into()),
                ("int b;", "program/final.fsh:5".into())
            ]
        );
        let p = run(&[(
            "program/final.fsh",
            "#define CAT(a, b) a ## b\n#define XCAT(a, b) CAT(a, b)\n#define F4(x) x + x\n\
             int a = XCAT(F, __LINE__)\n(7);\n",
        )]);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        assert_eq!(
            code_lines(&p),
            [
                ("int a = F4", "program/final.fsh:4".into()),
                ("(7);", "program/final.fsh:5".into())
            ]
        );
    }

    /// Each name a token hides is work (16 bytes held as long as it): a chain of 1000 macros that
    /// ends in a replacement of 400,000 tokens, or in a call that copies an argument of 101
    /// tokens 10,000 times, would hold GBs of names in fewer tokens than the file's work. Both
    /// stop at the work, at their lines, before the names are made.
    #[test]
    fn the_names_a_token_hides_are_work() {
        let chain = |top: &str| {
            let mut text = format!("#define C0 {top}\n");
            for n in 1..1000 {
                text += &format!("#define C{n} C{}\n", n - 1);
            }
            text
        };
        let text = format!("{}float a = C999;\n", chain(&"a,".repeat(200_000)));
        let p = run(&[("program/final.fsh", &text)]);
        let why = sunrise_glsl::macros::work_ran_out(crate::macros::MAX_EXPANSION_WORK);
        let refused = |line: u32| Diagnostic {
            origin: Origin { file: 0, line },
            message: why.clone(),
        };
        assert_eq!(p.diagnostics, [refused(1001)]);
        let text = format!(
            "#define F(x) {}\n{}float b = C999;\n",
            "x,".repeat(10_000),
            chain(&format!("F({})", "b+".repeat(50) + "b"))
        );
        let p = run(&[("program/final.fsh", &text)]);
        assert_eq!(p.diagnostics, [refused(1002)]);
    }

    #[test]
    fn an_unreadable_stage_names_its_file() {
        let p = run(&[("lib/unrelated.glsl", "")]);
        assert_eq!(p.code(), "");
        assert_eq!(p.lines().len(), 1);
        assert_eq!(p.locate(0), "program/final.fsh:0");
        let [diagnostic] = p.diagnostics() else {
            panic!("expected one refusal, got {:?}", p.diagnostics());
        };
        assert_eq!(p.file_of(diagnostic.origin), "program/final.fsh");
        assert_eq!(diagnostic.origin.line, 0);
        assert_eq!(diagnostic.message, "can't find `program/final.fsh`");
    }

    #[test]
    fn a_multiline_supplied_macro_keeps_the_call_and_following_line_origins() {
        let pack = Pack::from_zip_bytes(
            "P.zip",
            zip(&[("shaders/final.fsh", "DECLARATIONS\nfloat after;")]),
        )
        .unwrap();
        let mut macros = Macros::standard();
        macros.define("DECLARATIONS", "float first;\nfloat second;");
        let p = preprocess(&pack, "final.fsh", &macros);
        assert_eq!(
            code_lines(&p),
            [
                ("float first;", "final.fsh:1".into()),
                ("float second;", "final.fsh:1".into()),
                ("float after;", "final.fsh:2".into()),
            ]
        );
    }

    #[test]
    fn a_line_preserving_rewrite_refuses_added_or_removed_lines() {
        let stage = Preprocessed::from_source("stage.fsh", "one\ntwo");
        for code in ["one", "one\ntwo\n"] {
            let err = stage
                .with_code("test rewrite", code.to_owned())
                .unwrap_err();
            assert_eq!((err.file.as_str(), err.line), ("stage.fsh", 0));
        }
    }

    #[test]
    fn a_declaration_starts_on_its_own_line_after_an_unterminated_directive() {
        let stage = Preprocessed::from_source("gbuffers_water.fsh", "#version 330");
        let out = stage.with_declaration("uniform sampler2D sunriseWaterMask;");
        assert_eq!(
            out.code(),
            "#version 330\nuniform sampler2D sunriseWaterMask;"
        );
        assert_eq!(
            out.lines(),
            [Origin { file: 0, line: 1 }, Origin { file: 0, line: 0 }]
        );
        assert_eq!(out.files(), ["gbuffers_water.fsh"]);
    }

    #[test]
    fn a_stage_is_built_only_with_one_origin_per_line_inside_its_files() {
        let at = |file, line| Origin { file, line };
        let files = || vec!["a.fsh".to_owned()];
        let built = Preprocessed::new("x\ny".into(), vec![at(0, 1), at(0, 2)], files()).unwrap();
        assert_eq!((built.code(), built.lines().len()), ("x\ny", 2));
        assert!(Preprocessed::new("x\ny".into(), vec![at(0, 1)], files()).is_err());
        assert!(Preprocessed::new("x".into(), vec![at(0, 1), at(0, 2)], files()).is_err());
        assert!(Preprocessed::new("x".into(), vec![at(1, 1)], files()).is_err());
        let read = Preprocessed::from_source("b.fsh", "x\ny\n");
        assert_eq!(read.lines(), [at(0, 1), at(0, 2), at(0, 3)]);
        assert_eq!(read.files(), ["b.fsh"]);
    }

    /// Includes that fan out (64 of a file that includes 64 of another, three deep: 30 MB) stop
    /// at the stage's byte budget as they are read, with one diagnostic, not after.
    #[test]
    fn a_stage_is_bounded_as_its_includes_are_read() {
        let fan = |next: &str| format!("#include \"{next}\"\n").repeat(64);
        let code = format!("float d = 1.0;{}\n", " ".repeat(100));
        let p = run(&[
            ("program/final.fsh", &fan("a.glsl")),
            ("program/a.glsl", &fan("b.glsl")),
            ("program/b.glsl", &fan("c.glsl")),
            ("program/c.glsl", &code),
        ]);
        assert_eq!(p.diagnostics.len(), 1, "{:?}", p.diagnostics);
        assert!(p.code.len() <= MAX_STAGE_BYTES, "{}", p.code.len());
        assert_eq!(p.code.split('\n').count(), p.lines.len());
    }

    /// Macros that each use the next twice double the text at every level: the line is
    /// diagnosed once its expansion passes the file's work, before the text is held.
    #[test]
    fn macros_that_multiply_are_diagnosed_on_their_line() {
        let defines: String = (0..24)
            .map(|k| format!("#define M{k} M{} M{}\n", k + 1, k + 1))
            .collect();
        let p = run(&[("program/final.fsh", &format!("{defines}float x = M0;\n"))]);
        let at: Vec<u32> = p.diagnostics.iter().map(|d| d.origin.line).collect();
        assert_eq!(at, [25]);
    }

    /// A call in a call's argument is expanded by recursion, a level a call: a line nesting them
    /// past the bound is diagnosed, on a 2 MiB thread, never a stack overflow.
    #[test]
    fn calls_nested_in_arguments_are_diagnosed_on_their_line() {
        let p = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(|| {
                let deep = format!("{}1{}", "F(".repeat(2_000), ")".repeat(2_000));
                let fsh = format!("#define F(x) x\nfloat x = {deep};\n");
                run(&[("program/final.fsh", &fsh)])
            })
            .unwrap()
            .join()
            .unwrap();
        let at: Vec<u32> = p.diagnostics.iter().map(|d| d.origin.line).collect();
        assert_eq!(at, [2]);
    }

    /// A condition nested deeper than the evaluator goes is a warning and reads as false, as
    /// another bad condition does, on a 2 MiB thread: never a stack overflow.
    #[test]
    fn a_condition_nested_too_deep_reads_as_false() {
        let p = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(|| {
                let deep = format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000));
                run(&[(
                    "program/final.fsh",
                    &format!(
                        "#if {deep}\nfloat a;\n#endif\n#if {}1\nfloat b;\n#endif\n",
                        "!".repeat(100_000)
                    ),
                )])
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        let at: Vec<u32> = p.warnings.iter().map(|d| d.origin.line).collect();
        assert_eq!(at, [1, 4]);
        assert!(code_lines(&p).is_empty());
    }

    #[test]
    fn streaming_include_targets_matches_comment_and_continuation_rules() {
        let reference = |from_file: &str, text: &str| -> Vec<String> {
            let (stripped, _) = strip_comments(text);
            let lines: Vec<&str> = stripped
                .split('\n')
                .map(|line| line.trim_end_matches('\r'))
                .collect();
            let mut out = Vec::new();
            let mut n = 0;
            while n < lines.len() {
                let (line, next) = logical_line(&lines, n);
                n = next;
                if let Some(target) = parse_include_directive(from_file, &line) {
                    out.push(target);
                }
            }
            out
        };
        let huge_define = format!(
            "#define HUGE \\\n{}1\n#include \"after_huge_define.cfg\"\n",
            "  + 1 \\\n".repeat(4_000)
        );
        let wide_trivia = format!(
            "#include{}\"wide_trivia.cfg\"{}// comment\n",
            " ".repeat(6_000),
            " ".repeat(6_000),
        );
        let cases = [
            "\
            #version 150\n\
            #include \"plain.glsl\"\n\
            #include \\\n  \"sub/continued.cfg\" // trailing comment\n\
            /* block comment\n\
            #include \"inside_block.glsl\"\n\
            */ #include \"after_block.glsl\"\n\
            // line comment \\\n\
            #include \"after_continued_comment.glsl\"\n\
            int x = 1; \\\n\
            #include \"after_continued_code.glsl\"\n\
            #define FOO 1 \\\n\
            #include \"after_continued_define.glsl\"\n\
            #include \"with_inline.glsl\" /* ok */ // trailing\n",
            "   \\\n#include \"leading_splice.cfg\"\n",
            "   /* comment */ \\\n#include \"comment_leading_splice.cfg\"\n",
            "#\\\ninclude \\\n\"split_keyword.cfg\"\n",
            "\\\n\n#include \"after_blank_splice.cfg\"\n",
            "#include \"before_comment_splice.cfg\" \\ // comment\n#include \"next_line.cfg\"\n",
            "#include \"eof_backslash.cfg\"\\",
            "#inc\\\r// discarded\nlude \"lib/settings.cfg\"\n",
            "#inc\\\\\n\nlude \"lib/settings.cfg\"\n",
            "#define X \\\\\n\n#include \"lib/decoy.cfg\"\n",
            "#include \"lib/my \\\nsettings.cfg\"\n",
            "#include\"lib/decoy.cfg\"\\\n\n",
            wide_trivia.as_str(),
            huge_define.as_str(),
        ];
        for source in cases {
            assert_eq!(
                include_targets("world0/final.fsh", source),
                reference("world0/final.fsh", source),
                "streaming include_targets diverged on:\n{source:.120}"
            );
        }
        assert_eq!(
            include_targets("world0/final.fsh", "#include \"lib/my \\\nsettings.cfg\"\n"),
            vec!["world0/lib/my settings.cfg"]
        );
        assert!(include_targets("world0/final.fsh", "#include\"lib/decoy.cfg\"\\\n\n").is_empty());
        assert_eq!(
            include_targets(
                "world0/final.fsh",
                "#inc\\\r// discarded\nlude \"lib/settings.cfg\"\n"
            ),
            vec!["world0/lib/settings.cfg"]
        );
        assert_eq!(
            include_targets(
                "world0/final.fsh",
                "#inc\\\\\n\nlude \"lib/settings.cfg\"\n"
            ),
            vec!["world0/lib/settings.cfg"]
        );
        assert!(
            include_targets(
                "world0/final.fsh",
                "#define X \\\\\n\n#include \"lib/decoy.cfg\"\n"
            )
            .is_empty()
        );
        assert_eq!(
            include_targets("world0/final.fsh", &wide_trivia),
            vec!["world0/wide_trivia.cfg"]
        );
        assert_eq!(
            include_targets(
                "world0/final.fsh",
                "   \\\n#include \"leading_splice.cfg\"\n"
            ),
            vec!["world0/leading_splice.cfg"]
        );
        assert_eq!(
            include_targets("world0/final.fsh", &huge_define),
            vec!["world0/after_huge_define.cfg"]
        );
    }
}
