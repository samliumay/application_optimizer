//! The user's own details (`core/setup.py`): the "About you" page, CV files, the setup check, the
//! user's instructions (wanted / unwanted companies) and their own job searches.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use regex::Regex;
use serde_json::{Map, Value};

use giga_core::childenv::ChildEnv;
use giga_core::config::{Companies, Profile, QaBank};
use giga_core::models::Job;
use giga_core::pyjson::{self, py_str, truthy};
use giga_core::text::{ascii_fold, casefold, char_len, py_strip, take_chars};
use giga_core::time::now_iso;
use giga_core::{Error, Result};

use giga_core::pyurl::{quote, quote_plus};

pub const TIERS: [&str; 3] = ["general", "global", "nato"];
pub const TRACKS: [&str; 5] = ["ai", "cyber", "devsecops", "software", "embedded"];
pub const MAX_CV_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_SEARCH_TITLES: usize = 8;
/// For companies the user always wants to apply to.
pub const WANTED_MIN_SCORE: i64 = 40;
pub const LISTS: [&str; 3] = ["experience_summary", "embedded_and_systems", "certifications"];
/// Rules rather than facts about the example person, so a new user keeps them.
pub const GENERIC_ANSWERS: [&str; 2] = ["eeo_policy", "salary_policy"];

/// `is_example(profile)`: still the example person (no email, or an @example.com one).
pub fn is_example(profile: &Profile) -> bool {
    let email = py_strip(&profile.identity_text("email")).to_lowercase();
    email.is_empty() || email.ends_with("@example.com")
}

/// `str(PurePosixPath(text))`: empty and `.` parts dropped, a leading `/` kept (and Python's special
/// leading `//`), `.` for nothing.
pub fn py_path_norm(text: &str) -> String {
    let root = if text.starts_with("//") && !text.starts_with("///") {
        "//"
    } else if text.starts_with('/') {
        "/"
    } else {
        ""
    };
    let parts: Vec<&str> = text.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    let joined = format!("{root}{}", parts.join("/"));
    if joined.is_empty() { ".".into() } else { joined }
}

/// `_full(path)`: `str(Path(str(path)).expanduser())`, or "" for a falsy value.
fn full(env: &ChildEnv, path: Option<&Value>) -> String {
    match path {
        Some(v) if truthy(v) => {
            let expanded = env.expand_user(&py_path_norm(&py_str(v)));
            py_path_norm(&expanded.to_string_lossy())
        }
        _ => String::new(),
    }
}

/// `configured_cvs(profile)`: every CV path the profile names, `~` expanded, without repeats.
pub fn configured_cvs(env: &ChildEnv, profile: &Profile) -> Vec<String> {
    let mut paths: Vec<&Value> = Vec::new();
    if let Some(master) = profile.get("master_cv") {
        paths.push(master);
    }
    for tracks in profile.cvs().into_iter().flat_map(|m| m.values()) {
        // Python fails on a tier that is not an object; such a tier names no CV here.
        if let Some(tracks) = tracks.as_object() {
            paths.extend(tracks.values());
        }
    }
    unique(paths.into_iter().filter(|p| truthy(p)).map(|p| full(env, Some(p))))
}

/// `list(dict.fromkeys(items))`.
fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|x| seen.insert(x.clone())).collect()
}

/// `setup_problem(profile)`: why applications cannot be sent yet, or "".
pub fn setup_problem(env: &ChildEnv, profile: &Profile) -> String {
    if is_example(profile) {
        return "Fill in About you first. Applications are sent with those details.".into();
    }
    if !configured_cvs(env, profile).iter().any(|p| Path::new(p).is_file()) {
        return "Add your CV under About you first.".into();
    }
    String::new()
}

/// `sorted(root.rglob("*.pdf"))`: every entry under `root` whose name ends in `.pdf` (files and
/// folders, hidden ones too), without following links to folders, in the order of Python's path
/// comparison (part by part).
fn rglob_pdf(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().ends_with(".pdf") {
                out.push(path.clone());
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                walk(&path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out.sort_by(|a, b| {
        let parts = |p: &Path| p.to_string_lossy().split('/').map(String::from).collect::<Vec<_>>();
        parts(a).cmp(&parts(b))
    });
    out
}

/// `list_cvs(profile, cv_dir)`: every PDF the user can pick (configured ones that exist, then up to
/// 100 sorted `*.pdf` under the CV folder and under the upload folder).
pub fn list_cvs(env: &ChildEnv, profile: &Profile, cv_dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = configured_cvs(env, profile).into_iter().filter(|p| Path::new(p).is_file()).collect();
    let cv_root = full(env, profile.get("cv_root"));
    let first = if cv_root.is_empty() { cv_dir.to_path_buf() } else { PathBuf::from(cv_root) };
    for root in [first.as_path(), cv_dir] {
        if root.is_dir() {
            found.extend(rglob_pdf(root).into_iter().take(100).map(|p| p.display().to_string()));
        }
    }
    unique(found)
}

/// `base64.b64decode(data, validate=True)`: only the alphabet and canonical padding; trailing bits
/// that are not zero are accepted, as Python does.
const STRICT_BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
);

/// `PurePath(name).stem` (Python 3.14).
fn py_stem(name: &str) -> String {
    let last = name.split('/').rfind(|p| !p.is_empty() && *p != ".").unwrap_or("");
    match last.rfind('.') {
        Some(i) if !last[..i].trim_start_matches('.').is_empty() => last[..i].to_string(),
        _ => last.to_string(),
    }
}

static NAME_JUNK: LazyLock<Regex> = LazyLock::new(|| compile(r"[^\w.-]+"));

fn compile(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(re) => re,
        Err(err) => panic!("bad constant pattern {pattern:?}: {err}"),
    }
}

/// `store_cv(cv_dir, name, data)`: save an uploaded base64 PDF; `Error::Value` with Python's messages.
/// Employers see the file name, so it is cleaned; the same bytes uploaded again are not stored twice.
pub fn store_cv(cv_dir: &Path, name: &str, data: &str) -> Result<PathBuf> {
    let content =
        STRICT_BASE64.decode(data).map_err(|_| Error::value("The file did not arrive correctly. Try again."))?;
    if content.len() > MAX_CV_BYTES {
        return Err(Error::value("The CV must be smaller than 10 MB."));
    }
    if !content.starts_with(b"%PDF-") {
        return Err(Error::value("The CV must be a PDF file."));
    }
    let stem = py_stem(&name.replace('\\', "/"));
    let cleaned = NAME_JUNK.replace_all(&stem, "_");
    let mut stem = take_chars(cleaned.trim_matches(['.', '_']), 80).to_string();
    if stem.is_empty() {
        stem = "CV".into();
    }
    std::fs::create_dir_all(cv_dir)?;
    let mut target = cv_dir.join(format!("{stem}.pdf"));
    let mut n = 2;
    while target.exists() {
        if std::fs::read(&target).is_ok_and(|old| old == content) {
            return Ok(target);
        }
        target = cv_dir.join(format!("{stem}_{n}.pdf"));
        n += 1;
    }
    std::fs::write(&target, &content)?;
    Ok(target)
}

/// `cv_text(path)`: the text of a PDF via `pdftotext -layout <path> -` (30 s), at most 20 000
/// characters; `Error::Value` with Python's messages when the tool is missing or the text is short.
pub fn cv_text(env: &ChildEnv, path: &Path) -> Result<String> {
    let Some(tool) = env.which("pdftotext") else {
        return Err(Error::value(
            "Reading a CV needs `pdftotext` (package poppler or poppler-utils). You can also type your details in.",
        ));
    };
    let mut cmd = Command::new(&tool);
    cmd.arg("-layout").arg(path).arg("-").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    env.apply(&mut cmd);
    let mut child = cmd.spawn()?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(out) = stdout.as_mut() {
            let _ = out.read_to_end(&mut buf);
        }
        buf
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(err) = stderr.as_mut() {
            let _ = err.read_to_end(&mut buf);
        }
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::runtime(format!(
                "Command '['{}', '-layout', '{}', '-']' timed out after 30 seconds",
                tool.display(),
                path.display()
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let bytes = reader.join().unwrap_or_default();
    let _ = err_reader.join();
    let text = String::from_utf8_lossy(&bytes);
    let text = py_strip(&text);
    if !status.success() || char_len(text) < 100 {
        return Err(Error::value(
            "No text could be read from this PDF. It may be a scan. Type your details in instead.",
        ));
    }
    Ok(take_chars(text, 20000).to_string())
}

/// `x.get(key) or default` as an owned value.
fn get_or(map: &Map<String, Value>, key: &str, default: Value) -> Value {
    match map.get(key) {
        Some(v) if truthy(v) => v.clone(),
        _ => default,
    }
}

fn empty_list() -> Value {
    Value::Array(Vec::new())
}

/// `about_you(profile, qa_bank, cv_dir)`: the "About you" page's data. The example person's facts are
/// never shown as the user's.
pub fn about_you(env: &ChildEnv, profile: &Profile, qa_bank: &QaBank, cv_dir: &Path) -> Map<String, Value> {
    let example = is_example(profile);
    let empty = Map::new();
    let identity: Map<String, Value> = profile
        .identity()
        .unwrap_or(&empty)
        .iter()
        .map(|(k, v)| (k.clone(), if example { Value::String(String::new()) } else { v.clone() }))
        .collect();
    let known: Vec<&Value> = identity.values().collect();
    let qa = qa_bank.as_map();
    let mut answers = Map::new();
    let quick: Vec<Value> = if example {
        Vec::new()
    } else {
        // Copies of the details above are kept in step by save_about_you, so they are not listed twice.
        qa_bank
            .quick_fields()
            .iter()
            .filter(|q| !known.contains(&q.get("value").unwrap_or(&Value::Null)))
            .cloned()
            .collect()
    };
    answers.insert("quick_fields".into(), Value::Array(quick));
    answers.insert(
        "standard_answers".into(),
        if example { empty_list() } else { get_or(qa, "standard_answers", empty_list()) },
    );
    let auto: Map<String, Value> = qa_bank
        .auto_answers()
        .unwrap_or(&empty)
        .iter()
        .filter(|(k, _)| !example || GENERIC_ANSWERS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    answers.insert("auto_answers".into(), Value::Object(auto));
    answers.insert(
        "learned_answers".into(),
        if example { empty_list() } else { get_or(qa, "learned_answers", empty_list()) },
    );

    // A file that cannot be found right now stays chosen: it may be on a drive that is not connected.
    let usable = |p: Option<&Value>| {
        let path = full(env, p);
        if example && !Path::new(&path).is_file() { String::new() } else { path }
    };
    let p = profile.as_map();
    let mut out = Map::new();
    out.insert("identity".into(), Value::Object(identity));
    out.insert("education".into(), if example { empty_list() } else { get_or(p, "education", empty_list()) });
    for key in LISTS {
        out.insert(key.into(), if example { empty_list() } else { get_or(p, key, empty_list()) });
    }
    out.insert("guidance".into(), get_or(p, "guidance", Value::Object(Map::new())));
    out.insert("answers".into(), Value::Object(answers));
    out.insert("master_cv".into(), Value::String(usable(p.get("master_cv"))));
    let cvs = profile.cvs();
    let mut tiers = Map::new();
    for tier in TIERS {
        let tracks = cvs.and_then(|c| c.get(tier)).and_then(Value::as_object);
        let mut row = Map::new();
        for track in TRACKS {
            row.insert(track.into(), Value::String(usable(tracks.and_then(|t| t.get(track)))));
        }
        tiers.insert(tier.into(), Value::Object(row));
    }
    out.insert("cvs".into(), Value::Object(tiers));
    let files = list_cvs(env, profile, cv_dir).into_iter().map(Value::String).collect();
    out.insert("cv_files".into(), Value::Array(files));
    out.insert("problem".into(), Value::String(setup_problem(env, profile)));
    out
}

/// `_text(value, limit)`: text from the page, stripped and cut; `None` is "".
fn text_of(value: Option<&Value>, limit: usize) -> Result<String> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(v @ (Value::String(_) | Value::Number(_) | Value::Bool(_))) => {
            Ok(take_chars(py_strip(&py_str(v)), limit).to_string())
        }
        Some(_) => Err(Error::value("Text was expected.")),
    }
}

/// `_texts(value, limit)`: a list of non-empty texts.
fn texts_of(value: &Value, limit: usize) -> Result<Vec<String>> {
    let Value::Array(items) = value else { return Err(Error::value("A list was expected.")) };
    let mut out = Vec::new();
    for v in items.iter().take(limit) {
        let t = text_of(Some(v), 4000)?;
        if !t.is_empty() {
            out.push(t);
        }
    }
    Ok(out)
}

/// `value or {}` where Python then calls `.items()` / `.get()`: an object, or an error for a value of
/// another type (Python's `AttributeError`, a 500).
fn object_or_empty(value: Option<&Value>) -> Result<Map<String, Value>> {
    match value {
        Some(v) if truthy(v) => match v {
            Value::Object(m) => Ok(m.clone()),
            other => Err(Error::Internal(format!("'{}' object has no attribute 'get'", pyjson::py_type_name(other)))),
        },
        _ => Ok(Map::new()),
    }
}

/// `value or []` where Python then iterates rows and calls `.get()` on them.
fn rows_or_empty(value: Option<&Value>) -> Result<Vec<Map<String, Value>>> {
    match value {
        Some(v) if truthy(v) => match v {
            Value::Array(items) => {
                items.iter().map(|r| object_or_empty(Some(r)).map(|m| if truthy(r) { m } else { Map::new() })).collect()
            }
            other => Err(Error::Internal(format!("'{}' object is not iterable", pyjson::py_type_name(other)))),
        },
        _ => Ok(Vec::new()),
    }
}

/// `pairs(rows, a, b)`: `[{a: text, b: text}]` for the rows that have both.
fn pairs(rows: Option<&Value>, a: &str, b: &str) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for r in rows_or_empty(rows)? {
        if !text_of(r.get(a), 4000)?.is_empty() && !text_of(r.get(b), 4000)?.is_empty() {
            let mut m = Map::new();
            m.insert(a.into(), Value::String(text_of(r.get(a), 1000)?));
            m.insert(b.into(), Value::String(text_of(r.get(b), 4000)?));
            out.push(Value::Object(m));
        }
    }
    Ok(out)
}

static EMAIL: LazyLock<Regex> = LazyLock::new(|| compile(r"\A[^@\s\x1c-\x1f]+@[^@\s\x1c-\x1f]+\.[^@\s\x1c-\x1f]+\z"));
static NON_DIGIT: LazyLock<Regex> = LazyLock::new(|| compile(r"\D"));

/// `str.rpartition(" ")`.
fn rpartition_space(s: &str) -> (&str, &str) {
    match s.rfind(' ') {
        Some(i) => (&s[..i], &s[i + 1..]),
        None => ("", s),
    }
}

/// `save_about_you(profile, qa_bank, sent, cv_dir)`: new copies of the profile and Q&A bank, with the
/// page merged in. `Error::Value` with Python's messages for bad input. Settings the page does not
/// show stay as they are.
pub fn save_about_you(
    env: &ChildEnv,
    profile: &Profile,
    qa_bank: &QaBank,
    sent: &Map<String, Value>,
    cv_dir: &Path,
) -> Result<(Profile, QaBank)> {
    let example = is_example(profile);
    let old: Map<String, Value> = if example { Map::new() } else { profile.identity().cloned().unwrap_or_default() };
    let mut identity = old.clone();
    for (k, v) in object_or_empty(sent.get("identity"))? {
        identity.insert(k, Value::String(text_of(Some(&v), 300)?));
    }
    if !identity.get("full_name").is_some_and(truthy) {
        return Err(Error::value("Enter your full name."));
    }
    let email = identity.get("email").and_then(Value::as_str).unwrap_or("");
    let mut check = Map::new();
    check.insert("identity".into(), Value::Object(identity.clone()));
    if !EMAIL.is_match(email) || is_example(&Profile(check)) {
        return Err(Error::value("Enter your email address."));
    }
    if identity.get("full_name") != old.get("full_name") {
        let name = identity.get("full_name").map(py_str).unwrap_or_default();
        let plain = ascii_fold(&name);
        let (first, last) = rpartition_space(&plain);
        let (first_name, last_name) = if first.is_empty() { (last, "") } else { (first, last) };
        identity.insert("ascii_name".into(), Value::String(plain.clone()));
        identity.insert("first_name".into(), Value::String(first_name.into()));
        identity.insert("last_name".into(), Value::String(last_name.into()));
    }
    if identity.get("phone") != old.get("phone") {
        let phone = identity.get("phone").map(py_str).unwrap_or_default();
        identity.insert("phone_digits".into(), Value::String(NON_DIGIT.replace_all(&phone, "").into_owned()));
    }
    if identity.get("location") != old.get("location") {
        let location = identity.get("location").map(py_str).unwrap_or_default();
        let parts: Vec<&str> = location.split(',').map(py_strip).filter(|p| !p.is_empty()).collect();
        if parts.len() == 1 {
            return Err(Error::value("Enter your city and country, for example: Ankara, Turkey."));
        }
        let city = parts.first().copied().unwrap_or("");
        let country = parts.last().copied().unwrap_or("");
        identity.insert("city".into(), Value::String(city.into()));
        identity.insert("country".into(), Value::String(country.into()));
    }

    let mut new = profile.as_map().clone();
    new.insert("identity".into(), Value::Object(identity.clone()));
    let education = match sent.get("education") {
        Some(v) if truthy(v) => v.clone(),
        _ => empty_list(),
    };
    let Value::Array(education) = education else { return Err(Error::value("Education has the wrong format.")) };
    if !education.iter().all(Value::is_object) {
        return Err(Error::value("Education has the wrong format."));
    }
    let mut rows = Vec::new();
    for e in education.iter().take(20).filter_map(Value::as_object) {
        let mut row = Map::new();
        for (k, v) in e {
            row.insert(k.clone(), Value::String(text_of(Some(v), 4000)?));
        }
        rows.push(row);
    }
    let education: Vec<Value> = rows
        .into_iter()
        .filter(|e| e.values().any(truthy))
        .map(|e| Value::Object(e.into_iter().filter(|(_, v)| truthy(v)).collect()))
        .collect();
    new.insert("education".into(), Value::Array(education));
    for key in LISTS {
        let list = texts_of(&get_or(sent, key, empty_list()), 60)?;
        new.insert(key.into(), Value::Array(list.into_iter().map(Value::String).collect()));
    }

    let guidance = object_or_empty(sent.get("guidance"))?;
    let mut new_guidance = Map::new();
    new_guidance.insert("text".into(), Value::String(text_of(guidance.get("text"), 4000)?));
    for key in ["want_companies", "avoid_companies", "avoid_words", "search_titles"] {
        let list = texts_of(&get_or(&guidance, key, empty_list()), 60)?;
        new_guidance.insert(key.into(), Value::Array(list.into_iter().map(Value::String).collect()));
    }
    new.insert("guidance".into(), Value::Object(new_guidance));

    let mut allowed: HashSet<String> = list_cvs(env, profile, cv_dir).into_iter().collect();
    if !example {
        allowed.extend(configured_cvs(env, profile));
    }
    let pick = |path: Option<&Value>| -> Result<String> {
        let path = text_of(path, 4000)?;
        if !path.is_empty() && !allowed.contains(&path) {
            return Err(Error::value("Choose a CV from the list."));
        }
        Ok(path)
    };
    new.insert("master_cv".into(), Value::String(pick(sent.get("master_cv"))?));
    let chosen = object_or_empty(sent.get("cvs"))?;
    let mut cvs = Map::new();
    for tier in TIERS {
        let tracks = object_or_empty(chosen.get(tier))?;
        let mut row = Map::new();
        for track in TRACKS {
            row.insert(track.into(), Value::String(pick(tracks.get(track))?));
        }
        cvs.insert(tier.into(), Value::Object(row));
    }
    new.insert("cvs".into(), Value::Object(cvs));
    let cv_root = profile.get("cv_root");
    if !cv_root.is_some_and(truthy) || (example && !Path::new(&full(env, cv_root)).is_dir()) {
        new.insert("cv_root".into(), Value::String(cv_dir.display().to_string()));
    }

    let answers = object_or_empty(sent.get("answers"))?;
    let mut mirrored: Vec<Map<String, Value>> = Vec::new();
    if example {
        for (label, key) in [
            ("Full Name", "full_name"),
            ("Full Name (ASCII)", "ascii_name"),
            ("Email", "email"),
            ("Phone", "phone"),
            ("Location", "location"),
            ("LinkedIn", "linkedin"),
            ("GitHub", "github"),
        ] {
            let mut q = Map::new();
            q.insert("label".into(), Value::String(label.into()));
            q.insert("value".into(), identity.get(key).cloned().unwrap_or_else(|| Value::String(String::new())));
            mirrored.push(q);
        }
    } else {
        for q in rows_or_empty(qa_bank.as_map().get("quick_fields"))? {
            let value = q.get("value").cloned().unwrap_or(Value::Null);
            // full_name comes before ascii_name.
            let same: Vec<&String> = old.iter().filter(|(_, v)| truthy(v) && **v == value).map(|(k, _)| k).collect();
            if let Some(first) = same.first() {
                let label = casefold(&q.get("label").map(py_str).unwrap_or_default());
                let field = if same.iter().any(|k| *k == "ascii_name") && label.contains("ascii") {
                    "ascii_name"
                } else {
                    first.as_str()
                };
                let mut row = q.clone();
                row.insert(
                    "value".into(),
                    identity.get(field).cloned().unwrap_or_else(|| Value::String(String::new())),
                );
                mirrored.push(row);
            }
        }
    }
    let mut learned = pairs(answers.get("learned_answers"), "question", "answer")?;
    // Answers given to a paused application after the page was opened are not on the page, so they
    // are kept.
    let mut on_page: Vec<Value> = learned.iter().filter_map(|x| x.get("question").cloned()).collect();
    on_page.extend(texts_of(&get_or(&answers, "learned_loaded", empty_list()), 10000)?.into_iter().map(Value::String));
    let old_learned = rows_or_empty(qa_bank.as_map().get("learned_answers"))?;
    if answers.contains_key("learned_loaded") && !example {
        for x in &old_learned {
            let question = x.get("question").cloned().unwrap_or(Value::Null);
            if !on_page.contains(&question) {
                let mut m = Map::new();
                m.insert("question".into(), question);
                m.insert("answer".into(), x.get("answer").cloned().unwrap_or(Value::Null));
                learned.push(Value::Object(m));
            }
        }
    }
    let now = now_iso();
    let mut new_qa = qa_bank.as_map().clone();
    let mut quick: Vec<Value> =
        mirrored.into_iter().filter(|q| q.get("value").is_some_and(truthy)).map(Value::Object).collect();
    quick.extend(pairs(answers.get("quick_fields"), "label", "value")?);
    new_qa.insert("quick_fields".into(), Value::Array(quick));
    new_qa.insert("standard_answers".into(), Value::Array(pairs(answers.get("standard_answers"), "label", "value")?));
    let mut auto = Map::new();
    for (k, v) in object_or_empty(answers.get("auto_answers"))? {
        let t = text_of(Some(&v), 4000)?;
        if !t.is_empty() {
            auto.insert(k, Value::String(t));
        }
    }
    new_qa.insert("auto_answers".into(), Value::Object(auto));
    let learned: Vec<Value> = learned
        .into_iter()
        .map(|x| {
            let mut row = Map::new();
            row.insert("portal".into(), Value::String("generic".into()));
            row.insert("added_at".into(), Value::String(now.clone()));
            let question = x.get("question").cloned().unwrap_or(Value::Null);
            // `before.get(question)`: the last old answer to the same question.
            if let Some(before) =
                old_learned.iter().rev().find(|b| b.get("question").unwrap_or(&Value::Null) == &question)
            {
                for (k, v) in before {
                    row.insert(k.clone(), v.clone());
                }
            }
            for (k, v) in x.as_object().into_iter().flatten() {
                row.insert(k.clone(), v.clone());
            }
            Value::Object(row)
        })
        .collect();
    new_qa.insert("learned_answers".into(), Value::Array(learned));
    Ok((Profile(new), QaBank(new_qa)))
}

/// `_mentions(text, terms)`: one of the terms appears in the text as a whole word (Python's
/// `(?<!\w)term(?!\w)` on `_ascii(...).casefold()` of both, tried at every position).
fn mentions(text: &str, terms: &[Value]) -> bool {
    let hay = casefold(&ascii_fold(text));
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let found_at = |needle: &str, i: usize| {
        hay[i..].starts_with(needle)
            && !hay[..i].chars().next_back().is_some_and(is_word)
            && !hay[i + needle.len()..].chars().next().is_some_and(is_word)
    };
    terms.iter().map(py_str).filter(|t| !py_strip(t).is_empty()).any(|t| {
        let needle = casefold(&ascii_fold(&t));
        hay.char_indices().map(|(i, _)| i).chain([hay.len()]).any(|i| found_at(&needle, i))
    })
}

/// `unwanted(job, profile)`: the user asked never to apply to this company or kind of title
/// (shortlisting overrides it).
pub fn unwanted(job: &Job, profile: &Profile) -> bool {
    if job.status == "shortlisted" {
        return false;
    }
    mentions(&job.company, profile.guidance_list("avoid_companies"))
        || mentions(&job.title, profile.guidance_list("avoid_words"))
}

/// `wanted(job, profile)`: the user always wants to apply to this company.
pub fn wanted(job: &Job, profile: &Profile) -> bool {
    mentions(&job.company, profile.guidance_list("want_companies"))
}

/// `with_own_searches(companies, profile)`: the job titles from "About you" added to the searches.
pub fn with_own_searches(companies: &Companies, profile: &Profile) -> Companies {
    let titles: Vec<&Value> = profile.guidance_list("search_titles").iter().take(MAX_SEARCH_TITLES).collect();
    if titles.is_empty() {
        return companies.clone();
    }
    let country = profile
        .identity()
        .and_then(|i| i.get("country"))
        .filter(|v| truthy(v))
        .cloned()
        .unwrap_or_else(|| Value::String("Turkey".into()));
    let country_text = py_str(&country);
    let turkey = matches!(casefold(&ascii_fold(&country_text)).as_str(), "turkey" | "turkiye");
    let (region, tier) = if turkey { ("TR", "general") } else { ("Global", "global") };
    let existing = |key: &str| -> Vec<Value> { companies.sources(key).to_vec() };
    let mut out = companies.as_map().clone();
    let mut own: Vec<Value> = titles
        .iter()
        .map(|t| {
            let mut m = Map::new();
            m.insert("name".into(), Value::String(format!("LinkedIn · {}", py_str(t))));
            m.insert("keywords".into(), (*t).clone());
            m.insert("location".into(), country.clone());
            m.insert("own".into(), Value::Bool(true));
            m.insert("region".into(), Value::String(region.into()));
            m.insert("tier".into(), Value::String(tier.into()));
            Value::Object(m)
        })
        .collect();
    own.extend(existing("linkedin_queries"));
    out.insert("linkedin_queries".into(), Value::Array(own));
    let mut easy: Vec<Value> = titles
        .iter()
        .map(|t| {
            let mut m = Map::new();
            m.insert("name".into(), Value::String(format!("LinkedIn Easy Apply · {}", py_str(t))));
            m.insert(
                "url".into(),
                Value::String(format!(
                    "https://www.linkedin.com/jobs/search/?keywords={}&location={}&f_AL=true&f_TPR=r1209600&sortBy=DD",
                    quote(&py_str(t)),
                    quote(&country_text)
                )),
            );
            Value::Object(m)
        })
        .collect();
    easy.extend(existing("linkedin_easy_apply_queries"));
    out.insert("linkedin_easy_apply_queries".into(), Value::Array(easy));
    if turkey {
        let mut kariyer = existing("kariyer_queries");
        kariyer.extend(titles.iter().map(|t| {
            let mut m = Map::new();
            m.insert("name".into(), Value::String(format!("Kariyer.net · {}", py_str(t))));
            m.insert(
                "url".into(),
                Value::String(format!("https://www.kariyer.net/is-ilanlari?kw={}", quote_plus(&py_str(t)))),
            );
            m.insert("region".into(), Value::String(region.into()));
            m.insert("tier".into(), Value::String(tier.into()));
            Value::Object(m)
        }));
        out.insert("kariyer_queries".into(), Value::Array(kariyer));
    }
    Companies(out)
}

/// The searches to run on the sign-in portals ([`crate::portals::SIGN_IN_PORTALS`]), as
/// `(portal, query)`: for each portal the user's own `<portal>_queries` from companies.json, its
/// fixed searches, then one per own job title (`search_titles`).
pub fn browser_searches(companies: &Companies, profile: &Profile) -> Vec<(&'static str, Value)> {
    let titles: Vec<&Value> = profile.guidance_list("search_titles").iter().take(MAX_SEARCH_TITLES).collect();
    let country_text = profile
        .identity()
        .and_then(|i| i.get("country"))
        .filter(|v| truthy(v))
        .map(py_str)
        .unwrap_or_else(|| "Turkey".into());
    let turkey = matches!(casefold(&ascii_fold(&country_text)).as_str(), "turkey" | "turkiye");
    let mut out = Vec::new();
    for site in &crate::portals::SIGN_IN_PORTALS {
        let p = site.portal;
        out.extend(companies.sources(&format!("{p}_queries")).iter().map(|q| (p, q.clone())));
        for (name, url) in crate::portals::fixed_searches(p) {
            let mut m = Map::new();
            m.insert("name".into(), Value::String((*name).into()));
            m.insert("url".into(), Value::String((*url).into()));
            out.push((p, Value::Object(m)));
        }
        for t in &titles {
            let title = py_str(t);
            let Some(url) = crate::portals::search_url(p, &title, turkey, &country_text) else { continue };
            let mut m = Map::new();
            m.insert("name".into(), Value::String(format!("{} · {title}", site.label)));
            m.insert("url".into(), Value::String(url));
            out.push((p, Value::Object(m)));
        }
    }
    out
}
