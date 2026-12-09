//! Checks an instance's mods without starting the game: required mods that are
//! missing, mods made for another loader, the same mod installed twice, mods
//! made for another Minecraft version, and mods that say they break another
//! installed mod.
//!
//! Only what the jars declare is checked, and only when it can be read for
//! sure: a version or range that doesn't parse never raises a problem.
//! Version ranges of dependencies aren't checked (a test launch finds those),
//! and mods bundled inside other jars count as installed.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;
use std::io::{Cursor, Read, Seek};

use anyhow::Result;
use serde::Serialize;

use crate::loaders::Loader;
use crate::{instances, Launcher};

/// Dependencies the loader or the game itself provides.
const BUILT_IN: &[&str] = &[
    "minecraft", "java", "fabricloader", "fabric-loader", "quilt_loader", "quilt_base", "neoforge", "forge", "javafml", "lowcodefml", "mixinextras",
];
const MAX_NESTED: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    MissingDependency,
    WrongLoader,
    Duplicate,
    WrongMinecraft,
    Incompatible,
}

#[derive(Debug, Clone, Serialize)]
pub struct Problem {
    pub kind: Kind,
    /// The jar with the problem.
    pub file: String,
    pub name: String,
    /// The missing mod id, the jar's loader, or the other copy.
    pub detail: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub checked: usize,
    pub problems: Vec<Problem>,
}

/// A version requirement as a jar writes it.
#[derive(Debug, Clone, PartialEq)]
enum Req {
    /// Fabric and Quilt: any of these predicates ("~1.21", ">=1.20 <1.21", "1.21.x", "*").
    Any(Vec<String>),
    /// Forge and NeoForge: a Maven range ("[1.20.1,1.20.2)").
    Maven(String),
}

/// What one jar declares.
#[derive(Debug, Default, Clone)]
struct Jar {
    name: Option<String>,
    /// Top-level mod ids (a NeoForge jar can hold several).
    ids: Vec<String>,
    /// Ids this jar makes available: its own, `provides` aliases and bundled jars.
    provides: BTreeSet<String>,
    requires: BTreeSet<String>,
    /// Loaders the jar has a manifest for.
    loaders: BTreeSet<&'static str>,
    /// Versions of the mods in it (bundled ones too), by id.
    versions: BTreeMap<String, String>,
    /// The Minecraft versions the jar's own mod accepts, per loader manifest
    /// (a jar for several loaders says it in each).
    minecraft: Vec<(&'static str, Req)>,
    /// Mods it says it doesn't work with, per loader manifest.
    breaks: Vec<(&'static str, String, Req)>,
}

fn read<R: Read + Seek>(z: &mut zip::ZipArchive<R>, name: &str) -> Option<String> {
    let mut f = z.by_name(name).ok()?;
    let mut s = String::new();
    f.read_to_string(&mut s).ok()?;
    Some(s)
}

fn strs(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from).or_else(|| x["id"].as_str().map(String::from))).collect())
        .unwrap_or_default()
}

/// Read a jar's manifests, and those of the jars bundled in it.
fn scan<R: Read + Seek>(z: &mut zip::ZipArchive<R>, out: &mut Jar, top: bool, depth: u32) {
    let mut nested: Vec<String> = vec![];
    if let Some(j) = read(z, "fabric.mod.json").and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()) {
        if let Some(id) = j["id"].as_str() {
            out.provides.insert(id.into());
            if let Some(v) = j["version"].as_str() {
                out.versions.entry(id.into()).or_insert_with(|| v.into());
            }
            if top {
                out.ids.push(id.into());
                out.name = out.name.take().or_else(|| j["name"].as_str().map(String::from));
                out.loaders.insert("fabric");
                if let Some(d) = j["depends"].as_object() {
                    out.requires.extend(d.keys().cloned());
                    if let Some(r) = d.get("minecraft").and_then(fabric_req) {
                        out.minecraft.push(("fabric", r));
                    }
                }
                for (other, r) in j["breaks"].as_object().into_iter().flatten() {
                    if let Some(r) = fabric_req(r) {
                        out.breaks.push(("fabric", other.clone(), r));
                    }
                }
            }
        }
        out.provides.extend(strs(&j["provides"]));
        nested.extend(j["jars"].as_array().into_iter().flatten().filter_map(|x| x["file"].as_str().map(String::from)));
    }
    if let Some(j) = read(z, "quilt.mod.json").and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()) {
        let q = &j["quilt_loader"];
        if let Some(id) = q["id"].as_str() {
            out.provides.insert(id.into());
            if let Some(v) = q["version"].as_str() {
                out.versions.entry(id.into()).or_insert_with(|| v.into());
            }
            if top {
                out.ids.push(id.into());
                out.name = out.name.take().or_else(|| q["metadata"]["name"].as_str().map(String::from));
                out.loaders.insert("quilt");
                for d in q["depends"].as_array().into_iter().flatten() {
                    let optional = d["optional"].as_bool().unwrap_or(false);
                    if let Some(id) = d.as_str().or_else(|| d["id"].as_str()).filter(|_| !optional) {
                        // Quilt ids may carry a maven group: "org.quiltmc:qsl".
                        let id = id.rsplit(':').next().unwrap_or(id);
                        out.requires.insert(id.into());
                        if id == "minecraft" {
                            if let Some(r) = quilt_req(&d["versions"]) {
                                out.minecraft.push(("quilt", r));
                            }
                        }
                    }
                }
                for b in q["breaks"].as_array().into_iter().flatten() {
                    let Some(id) = b.as_str().or_else(|| b["id"].as_str()) else { continue };
                    let r = if b.is_string() { Some(Req::Any(vec!["*".into()])) } else { quilt_req(&b["versions"]) };
                    if let Some(r) = r {
                        out.breaks.push(("quilt", id.rsplit(':').next().unwrap_or(id).into(), r));
                    }
                }
            }
        }
        out.provides.extend(strs(&q["provides"]));
        nested.extend(strs(&q["jars"]));
    }
    for (file, loader) in [("META-INF/neoforge.mods.toml", "neoforge"), ("META-INF/mods.toml", "forge")] {
        let Some(t) = read(z, file).and_then(|s| toml::from_str::<toml::Value>(&s).ok()) else { continue };
        let mods: Vec<String> = t.get("mods").and_then(|m| m.as_array()).into_iter().flatten().filter_map(|m| m.get("modId")?.as_str().map(String::from)).collect();
        out.provides.extend(mods.iter().cloned());
        for m in t.get("mods").and_then(|m| m.as_array()).into_iter().flatten() {
            // "${file.jarVersion}" is filled in from the jar's manifest; we don't read that.
            if let (Some(id), Some(v)) = (m.get("modId").and_then(|x| x.as_str()), m.get("version").and_then(|x| x.as_str()).filter(|v| !v.contains('$'))) {
                out.versions.entry(id.into()).or_insert_with(|| v.into());
            }
        }
        if top {
            out.loaders.insert(loader);
            out.name = out.name.take().or_else(|| t.get("mods")?.as_array()?.first()?.get("displayName")?.as_str().map(String::from));
            for id in &mods {
                if !out.ids.contains(id) {
                    out.ids.push(id.clone());
                }
            }
            if let Some(deps) = t.get("dependencies").and_then(|d| d.as_table()) {
                for list in deps.values().filter_map(|v| v.as_array()) {
                    for d in list {
                        let kind = d.get("type").and_then(|x| x.as_str());
                        let dep_id = d.get("modId").and_then(|x| x.as_str());
                        let range = d.get("versionRange").and_then(|x| x.as_str()).filter(|r| !r.contains('$'));
                        if dep_id == Some("minecraft") {
                            if let Some(r) = range {
                                out.minecraft.push((loader, Req::Maven(r.trim().into())));
                            }
                        }
                        if kind.is_some_and(|k| k.eq_ignore_ascii_case("incompatible")) {
                            if let Some(id) = dep_id {
                                out.breaks.push((loader, id.into(), range.map(|r| Req::Maven(r.trim().into())).unwrap_or(Req::Any(vec!["*".into()]))));
                            }
                            continue;
                        }
                        let required = match kind {
                            Some(t) => t.eq_ignore_ascii_case("required"),
                            None => d.get("mandatory").and_then(|x| x.as_bool()).unwrap_or(false),
                        };
                        let side_ok = d.get("side").and_then(|x| x.as_str()).is_none_or(|s| !s.eq_ignore_ascii_case("SERVER"));
                        if let (true, true, Some(id)) = (required, side_ok, d.get("modId").and_then(|x| x.as_str())) {
                            out.requires.insert(id.into());
                        }
                    }
                }
            }
        }
    }
    // NeoForge / Forge bundle jars here.
    nested.extend((0..z.len()).filter_map(|i| z.by_index(i).ok().map(|f| f.name().to_string())).filter(|n| n.starts_with("META-INF/jarjar/") && n.ends_with(".jar")));
    if depth >= 3 {
        return;
    }
    for name in nested {
        let Ok(mut f) = z.by_name(&name) else { continue };
        if f.size() > MAX_NESTED {
            continue;
        }
        let mut buf = Vec::with_capacity(f.size() as usize);
        if f.read_to_end(&mut buf).is_err() {
            continue;
        }
        drop(f);
        if let Ok(mut inner) = zip::ZipArchive::new(Cursor::new(buf)) {
            scan(&mut inner, out, false, depth + 1);
        }
    }
}

fn read_jar_uncached(path: &Path) -> Option<Jar> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let mut j = Jar::default();
    scan(&mut z, &mut j, true, 0);
    Some(j)
}

type JarCache = HashMap<PathBuf, (u64, Option<SystemTime>, Option<Jar>)>;

/// Jars already read, by path, size and modified time, so checking again
/// (when Play is pressed after the Mods tab) doesn't open every jar again.
fn cache() -> &'static Mutex<JarCache> {
    static C: OnceLock<Mutex<JarCache>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn read_jar(path: &Path) -> Option<Jar> {
    let meta = std::fs::metadata(path).ok()?;
    let (len, modified) = (meta.len(), meta.modified().ok());
    if let Some((l, m, j)) = cache().lock().unwrap().get(path) {
        if *l == len && *m == modified && modified.is_some() {
            return j.clone();
        }
    }
    let j = read_jar_uncached(path);
    let mut c = cache().lock().unwrap();
    // Plenty for every instance's mods; dropped whole when it gets too big.
    if c.len() > 20_000 {
        c.clear();
    }
    c.insert(path.to_path_buf(), (len, modified, j.clone()));
    j
}

/// The manifests a loader reads, the one it prefers first.
fn accepts(instance: Loader) -> &'static [&'static str] {
    match instance {
        Loader::Fabric | Loader::LegacyFabric => &["fabric"],
        Loader::Quilt => &["quilt", "fabric"],
        // NeoForge for 1.20.1 still reads Forge's mods.toml.
        Loader::Neoforge => &["neoforge", "forge"],
        Loader::Forge => &["forge"],
        Loader::Vanilla => &[],
    }
}

/// Can this loader run a jar made for these loaders? Unknown jars (no manifest) pass.
fn loader_ok(instance: Loader, jar: &BTreeSet<&'static str>) -> bool {
    if jar.is_empty() || instance == Loader::Vanilla {
        return true;
    }
    jar.iter().any(|l| accepts(instance).contains(l))
}

pub async fn check(l: &Launcher, instance_id: &str) -> Result<Report> {
    let inst = instances::get(l, instance_id).await?;
    let dir = l.paths.mods_dir(&inst.id);
    let mut files = vec![];
    if let Ok(mut rd) = tokio::fs::read_dir(&dir).await {
        while let Ok(Some(e)) = rd.next_entry().await {
            let f = e.file_name().to_string_lossy().to_string();
            if f.ends_with(".jar") {
                files.push(f);
            }
        }
    }
    files.sort();
    let (loader, mc) = (inst.loader, inst.mc_version.clone());
    tokio::task::spawn_blocking(move || {
        let jars: Vec<(String, Jar)> = files.into_iter().filter_map(|f| read_jar(&dir.join(&f)).map(|j| (f, j))).collect();
        Ok(report(loader, &mc, &jars))
    })
    .await?
}

fn report(loader: Loader, mc: &str, jars: &[(String, Jar)]) -> Report {
    let mut problems = vec![];
    let installed: HashSet<&str> = jars.iter().flat_map(|(_, j)| j.provides.iter().map(String::as_str)).collect();
    // Which jar has each mod id, and its version if known (for "breaks").
    let mut owner: HashMap<&str, (&str, &Jar)> = HashMap::new();
    for (f, j) in jars {
        for id in &j.provides {
            owner.entry(id.as_str()).or_insert((f.as_str(), j));
        }
    }
    let mut incompatible_seen: HashSet<(String, String)> = HashSet::new();
    // Snapshots and pre-releases are named differently by each loader: not checked.
    let release = parse_ver(mc).is_some_and(|v| v.pre.is_none());
    let label = |f: &str, j: &Jar| j.name.clone().unwrap_or_else(|| f.to_string());
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    for (f, j) in jars {
        let name = label(f, j);
        if !loader_ok(loader, &j.loaders) {
            let made_for = j.loaders.iter().copied().collect::<Vec<_>>().join(" and ");
            problems.push(Problem {
                kind: Kind::WrongLoader,
                file: f.clone(),
                name: name.clone(),
                detail: made_for.clone(),
                message: format!("{name} is a {made_for} mod, so this {} instance won't load it", crate::claude_code::loader_label(loader)),
            });
            continue;
        }
        for id in &j.ids {
            if let Some(other) = seen.insert(id, f) {
                problems.push(Problem {
                    kind: Kind::Duplicate,
                    file: f.clone(),
                    name: name.clone(),
                    detail: other.to_string(),
                    message: format!("{name} is installed twice ({other} and {f}); keep one"),
                });
            }
        }
        // What the loader will read: its preferred manifest the jar has.
        let used = accepts(loader).iter().copied().find(|l| j.loaders.contains(l));
        if let Some((_, req)) = j.minecraft.iter().find(|(l, _)| Some(*l) == used).filter(|_| release) {
            if matches_version(req, mc) == Some(false) {
                let want = describe(req);
                problems.push(Problem {
                    kind: Kind::WrongMinecraft,
                    file: f.clone(),
                    name: name.clone(),
                    detail: want.clone(),
                    message: format!("{name} is made for Minecraft {want}, not {mc}"),
                });
                continue;
            }
        }
        for (_, id, req) in j.breaks.iter().filter(|(l, _, _)| Some(*l) == used) {
            let Some(&(other_file, other)) = owner.get(id.as_str()) else { continue };
            if other_file == f {
                continue;
            }
            let hit = match other.versions.get(id) {
                Some(v) => matches_version(req, v) == Some(true),
                None => is_any(req),
            };
            if !hit || !incompatible_seen.insert((f.clone(), other_file.to_string())) || incompatible_seen.contains(&(other_file.to_string(), f.clone())) {
                continue;
            }
            let other_name = label(other_file, other);
            problems.push(Problem {
                kind: Kind::Incompatible,
                file: f.clone(),
                name: name.clone(),
                detail: other_file.to_string(),
                message: format!("{name} doesn't work with {other_name} (it says so itself); turn one of them off"),
            });
        }
        for dep in &j.requires {
            if BUILT_IN.contains(&dep.as_str()) || installed.contains(dep.as_str()) {
                continue;
            }
            problems.push(Problem {
                kind: Kind::MissingDependency,
                file: f.clone(),
                name: name.clone(),
                detail: dep.clone(),
                message: format!("{name} needs the mod \"{dep}\", which isn't installed (or is turned off)"),
            });
        }
    }
    Report { checked: jars.len(), problems }
}

// ---------- versions ----------

fn fabric_req(v: &serde_json::Value) -> Option<Req> {
    match v {
        serde_json::Value::String(s) => Some(Req::Any(vec![s.clone()])),
        serde_json::Value::Array(a) => {
            let list: Vec<String> = a.iter().filter_map(|x| x.as_str().map(String::from)).collect();
            (!list.is_empty() && list.len() == a.len()).then_some(Req::Any(list))
        }
        _ => None,
    }
}

/// Quilt's `versions`: a string, a list (any of), or `{"any": [...]}`.
fn quilt_req(v: &serde_json::Value) -> Option<Req> {
    match v {
        serde_json::Value::Null => Some(Req::Any(vec!["*".into()])),
        serde_json::Value::Object(o) if o.len() == 1 && o.contains_key("any") => fabric_req(&o["any"]),
        serde_json::Value::Object(_) => None,
        v => fabric_req(v),
    }
}

fn is_any(r: &Req) -> bool {
    match r {
        Req::Any(l) => l.iter().any(|p| p.trim() == "*"),
        Req::Maven(m) => m.is_empty(),
    }
}

/// A requirement as people read it: "1.21 to 1.21.1", "1.20.1 or newer", "~1.21".
fn describe(r: &Req) -> String {
    match r {
        Req::Any(l) => l.iter().map(|p| pretty_pred(p)).collect::<Vec<_>>().join(" or "),
        Req::Maven(m) => {
            let m = m.trim();
            let inner = m.get(1..m.len().saturating_sub(1)).unwrap_or("");
            match (m.chars().next(), m.chars().last(), inner.split_once(',').map(|(a, b)| (a.trim(), b.trim()))) {
                (Some('['), Some(']'), None) => inner.to_string(),
                (Some('['), Some(')'), Some((lo, ""))) => format!("{lo} or newer"),
                (Some('['), Some(')'), Some((lo, hi))) => format!("{lo} up to (not including) {hi}"),
                (Some('['), Some(']'), Some((lo, hi))) => format!("{lo} to {hi}"),
                (Some('('), Some(']'), Some(("", hi))) => format!("{hi} or older"),
                _ => m.to_string(),
            }
        }
    }
}

/// One Fabric/Quilt predicate in words where it's a common form.
fn pretty_pred(p: &str) -> String {
    let clean = |v: &str| v.trim_end_matches('-').to_string();
    let terms: Vec<&str> = p.split_whitespace().collect();
    match terms.as_slice() {
        [t] if t.starts_with('~') => format!("{}.x", clean(&t[1..]).split('.').take(2).collect::<Vec<_>>().join(".")),
        [t] if t.starts_with(">=") => format!("{} or newer", clean(&t[2..])),
        [t] if t.starts_with("<=") => format!("{} or older", clean(&t[2..])),
        [t] if t.starts_with('=') => clean(&t[1..]),
        [lo, hi] if lo.starts_with(">=") && hi.starts_with('<') && !hi.starts_with("<=") => {
            format!("{} up to (not including) {}", clean(&lo[2..]), clean(&hi[1..]))
        }
        _ => p.to_string(),
    }
}

/// A version as numbers plus an optional pre-release tag (`1.21.2-alpha.1`).
/// Build metadata (`+mc1.21`) is ignored. None if it isn't numbers and dots.
#[derive(Debug, Clone, PartialEq)]
struct Ver {
    nums: Vec<u64>,
    pre: Option<String>,
}

fn parse_ver(s: &str) -> Option<Ver> {
    let s = s.trim();
    let s = s.split('+').next()?;
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (s, None),
    };
    let nums: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
    let nums = nums.filter(|n| !n.is_empty())?;
    Some(Ver { nums, pre })
}

fn cmp_ver(a: &Ver, b: &Ver) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    let n = a.nums.len().max(b.nums.len());
    for i in 0..n {
        let (x, y) = (a.nums.get(i).copied().unwrap_or(0), b.nums.get(i).copied().unwrap_or(0));
        if x != y {
            return x.cmp(&y);
        }
    }
    match (&a.pre, &b.pre) {
        (None, None) => Equal,
        (None, Some(_)) => Greater,
        (Some(_), None) => Less,
        (Some(x), Some(y)) => x.cmp(y),
    }
}

/// Does `version` meet `req`? None when either can't be read for sure.
fn matches_version(req: &Req, version: &str) -> Option<bool> {
    if is_any(req) {
        return Some(true);
    }
    let v = parse_ver(version)?;
    match req {
        Req::Any(list) => {
            let mut any_unknown = false;
            for p in list {
                match fabric_pred(p, &v) {
                    Some(true) => return Some(true),
                    Some(false) => {}
                    None => any_unknown = true,
                }
            }
            if any_unknown { None } else { Some(false) }
        }
        Req::Maven(m) => maven_range(m, &v),
    }
}

/// One Fabric/Quilt predicate: space-separated terms that all must hold.
fn fabric_pred(p: &str, v: &Ver) -> Option<bool> {
    let terms: Vec<&str> = p.split_whitespace().collect();
    if terms.is_empty() {
        return None;
    }
    for t in terms {
        if !fabric_term(t, v)? {
            return Some(false);
        }
    }
    Some(true)
}

fn fabric_term(t: &str, v: &Ver) -> Option<bool> {
    use std::cmp::Ordering::*;
    if t == "*" {
        return Some(true);
    }
    let (op, rest) = [">=", "<=", ">", "<", "=", "~", "^"]
        .iter()
        .find_map(|op| t.strip_prefix(op).map(|r| (*op, r)))
        .unwrap_or(("", t));
    // X-ranges: "1.21.x", "1.x".
    if let Some(prefix) = rest.strip_suffix(".x").or_else(|| rest.strip_suffix(".X").or_else(|| rest.strip_suffix(".*"))) {
        if !op.is_empty() && op != "=" {
            return None;
        }
        let lo = parse_ver(prefix)?;
        let mut hi = lo.nums.clone();
        *hi.last_mut()? += 1;
        let ge = cmp_ver(&Ver { nums: v.nums.clone(), pre: None }, &lo) != Less;
        return Some(ge && cmp_ver(v, &Ver { nums: hi, pre: Some(String::new()) }) == Less);
    }
    let w = parse_ver(rest)?;
    let c = cmp_ver(v, &w);
    Some(match op {
        ">=" => c != Less,
        "<=" => c != Greater,
        ">" => c == Greater,
        "<" => c == Less,
        "" | "=" => c == Equal,
        "~" => {
            // Same major and minor, at least this version.
            let mut hi = w.nums.iter().take(2).copied().collect::<Vec<_>>();
            if hi.len() < 2 {
                hi.push(0);
            }
            hi[1] += 1;
            c != Less && cmp_ver(v, &Ver { nums: hi, pre: Some(String::new()) }) == Less
        }
        "^" => {
            let hi = vec![w.nums[0] + 1];
            c != Less && cmp_ver(v, &Ver { nums: hi, pre: Some(String::new()) }) == Less
        }
        _ => return None,
    })
}

/// A Maven range: "[1.20.1,1.20.2)", "[1.20,)", "(,1.21]", "[1.20.1]", or several
/// joined by commas. A bare version is only a recommendation, so it accepts anything.
fn maven_range(m: &str, v: &Ver) -> Option<bool> {
    use std::cmp::Ordering::*;
    let m = m.trim();
    if m.is_empty() || !m.starts_with(['[', '(']) {
        return parse_ver(m).map(|_| true);
    }
    let mut rest = m;
    let mut ok = false;
    while !rest.is_empty() {
        let open = rest.chars().next()?;
        if !matches!(open, '[' | '(') {
            return None;
        }
        let end = rest.find([']', ')'])?;
        let close = rest[end..].chars().next()?;
        let body = &rest[1..end];
        rest = rest[end + 1..].trim_start_matches(',').trim();
        let hit = match body.split_once(',') {
            None => {
                let w = parse_ver(body)?;
                cmp_ver(v, &w) == Equal
            }
            Some((lo, hi)) => {
                let lo_ok = if lo.trim().is_empty() {
                    true
                } else {
                    let c = cmp_ver(v, &parse_ver(lo)?);
                    if open == '[' { c != Less } else { c == Greater }
                };
                let hi_ok = if hi.trim().is_empty() {
                    true
                } else {
                    let c = cmp_ver(v, &parse_ver(hi)?);
                    if close == ']' { c != Greater } else { c == Less }
                };
                lo_ok && hi_ok
            }
        };
        ok |= hit;
    }
    Some(ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
        for (n, b) in files {
            z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    fn jar(files: &[(&str, &[u8])]) -> Jar {
        let mut z = zip::ZipArchive::new(Cursor::new(zip_bytes(files))).unwrap();
        let mut j = Jar::default();
        scan(&mut z, &mut j, true, 0);
        j
    }

    #[test]
    fn finds_missing_wrong_and_duplicate_mods() {
        // Fabric API: provides "fabric" and bundles its modules as nested jars.
        let module = zip_bytes(&[("fabric.mod.json", br#"{"id":"fabric-api-base"}"#)]);
        let api = jar(&[
            ("fabric.mod.json", br#"{"id":"fabric-api","name":"Fabric API","provides":["fabric"],"jars":[{"file":"META-INF/jars/base.jar"}],"depends":{"fabricloader":">=0.16"}}"#),
            ("META-INF/jars/base.jar", &module),
        ]);
        let a = jar(&[("fabric.mod.json", br#"{"id":"a","name":"Mod A","depends":{"minecraft":"~1.21","fabric":"*","fabric-api-base":"*","cloth-config":"*"},"recommends":{"modmenu":"*"}}"#)]);
        let a2 = jar(&[("fabric.mod.json", br#"{"id":"a","name":"Mod A"}"#)]);
        let neo = jar(&[("META-INF/neoforge.mods.toml", b"[[mods]]\nmodId=\"jei\"\ndisplayName=\"JEI\"\n[[dependencies.jei]]\nmodId=\"neoforge\"\ntype=\"required\"\n")]);
        let jars = vec![("api.jar".to_string(), api), ("a-1.jar".to_string(), a), ("a-2.jar".to_string(), a2), ("jei.jar".to_string(), neo)];
        let r = report(Loader::Fabric, "1.21.1", &jars);
        let msgs: Vec<_> = r.problems.iter().map(|p| (p.kind.clone(), p.detail.clone())).collect();
        assert_eq!(
            msgs,
            vec![
                (Kind::MissingDependency, "cloth-config".into()),
                (Kind::Duplicate, "a-1.jar".into()),
                (Kind::WrongLoader, "neoforge".into()),
            ],
            "{:#?}",
            r.problems
        );
        assert!(r.problems[0].message.contains("Mod A needs the mod \"cloth-config\""));
    }

/// Read-only: check every instance in a real data folder for false alarms.
    /// MIO_CHECK_ROOT=<data folder> cargo test -p launcher-core scans_real_instances -- --ignored --nocapture
    #[test]
    #[ignore]
    fn scans_real_instances() {
        let root = std::path::PathBuf::from(std::env::var("MIO_CHECK_ROOT").expect("set MIO_CHECK_ROOT"));
        for e in std::fs::read_dir(root.join("instances")).unwrap().flatten() {
            let Ok(inst) = serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(e.path().join("instance.json")).unwrap_or_default()) else { continue };
            let Ok(loader) = serde_json::from_value::<Loader>(inst["loader"].clone()) else { continue };
            let dir = e.path().join("minecraft").join("mods");
            let mut files: Vec<String> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|f| f.file_name().to_string_lossy().to_string()).filter(|f| f.ends_with(".jar")).collect();
            files.sort();
            let jars: Vec<(String, Jar)> = files.into_iter().filter_map(|f| read_jar_uncached(&dir.join(&f)).map(|j| (f, j))).collect();
            let r = report(loader, inst["mc_version"].as_str().unwrap_or(""), &jars);
            println!("{:?}: {} mods, {} problems", loader, r.checked, r.problems.len());
            for p in r.problems {
                println!("   {}", p.message);
            }
        }
    }

    #[test]
    fn reads_version_requirements() {
        let any = |l: &[&str]| Req::Any(l.iter().map(|s| s.to_string()).collect());
        let m = |r: &str| Req::Maven(r.into());
        assert_eq!(matches_version(&any(&["~1.21"]), "1.21.1"), Some(true));
        assert_eq!(matches_version(&any(&["~1.21"]), "1.22"), Some(false));
        assert_eq!(matches_version(&any(&[">=1.20.5 <1.21"]), "1.20.6"), Some(true));
        assert_eq!(matches_version(&any(&[">=1.20.5 <1.21"]), "1.21"), Some(false));
        assert_eq!(matches_version(&any(&["1.21.x"]), "1.21.4"), Some(true));
        assert_eq!(matches_version(&any(&["1.20.1", "1.20.2"]), "1.20.2"), Some(true));
        assert_eq!(matches_version(&any(&["1.21"]), "1.21.1"), Some(false));
        assert_eq!(matches_version(&any(&[">=1.21.2-alpha.24.33.a"]), "1.21.2"), Some(true));
        assert_eq!(matches_version(&any(&[">=1.21.2-"]), "1.21.1"), Some(false));
        assert_eq!(matches_version(&any(&["^1.19"]), "1.21"), Some(true));
        assert_eq!(matches_version(&any(&["*"]), "whatever"), Some(true));
        assert_eq!(matches_version(&any(&["weird"]), "1.21"), None);
        assert_eq!(matches_version(&m("[1.20.1,1.20.2)"), "1.20.1"), Some(true));
        assert_eq!(matches_version(&m("[1.20.1,1.20.2)"), "1.21"), Some(false));
        assert_eq!(matches_version(&m("[1.20,)"), "1.21.4"), Some(true));
        assert_eq!(matches_version(&m("(,1.19]"), "1.20"), Some(false));
        assert_eq!(matches_version(&m("[1.12.2]"), "1.12.2"), Some(true));
        assert_eq!(matches_version(&m("[1.18,1.19),[1.20,)"), "1.20.1"), Some(true));
        assert_eq!(matches_version(&m("1.20.1"), "1.7.10"), Some(true), "a bare version is only a recommendation");
        // Mod versions with build metadata.
        assert_eq!(matches_version(&any(&["<0.6"]), "0.5.8+mc1.21"), Some(true));
        assert_eq!(matches_version(&any(&["<0.6"]), "mc1.21-0.5.8"), None);
        assert_eq!(describe(&m("[1.20.1,1.20.2)")), "1.20.1 up to (not including) 1.20.2");
        assert_eq!(describe(&m("[1.21,)")), "1.21 or newer");
        assert_eq!(describe(&any(&["~1.20"])), "1.20.x");
        assert_eq!(describe(&any(&[">=26.1.2 <26.2.0"])), "26.1.2 up to (not including) 26.2.0");
        assert_eq!(describe(&any(&["~26.1-", "1.21"])), "26.1.x or 1.21");
    }

    #[test]
    fn finds_wrong_minecraft_and_incompatible_mods() {
        let sodium = jar(&[("fabric.mod.json", br#"{"id":"sodium","name":"Sodium","version":"0.5.8+mc1.21","depends":{"minecraft":"~1.21"}}"#)]);
        let old = jar(&[("fabric.mod.json", br#"{"id":"old","name":"Old Mod","depends":{"minecraft":["1.20.1","1.20.2"]}}"#)]);
        let breaker = jar(&[("fabric.mod.json", br#"{"id":"opti","name":"Breaker","breaks":{"sodium":"<0.6","lithium":"*"},"depends":{"minecraft":">=1.21"}}"#)]);
        let fine = jar(&[("fabric.mod.json", br#"{"id":"fine","breaks":{"sodium":">=0.7"},"depends":{"minecraft":"weird-range"}}"#)]);
        let jars = vec![("sodium.jar".to_string(), sodium), ("old.jar".to_string(), old), ("b.jar".to_string(), breaker), ("fine.jar".to_string(), fine)];
        let r = report(Loader::Fabric, "1.21.1", &jars);
        let got: Vec<_> = r.problems.iter().map(|p| (p.kind.clone(), p.file.as_str(), p.detail.as_str())).collect();
        assert_eq!(got, vec![(Kind::WrongMinecraft, "old.jar", "1.20.1 or 1.20.2"), (Kind::Incompatible, "b.jar", "sodium.jar")], "{:#?}", r.problems);
        assert_eq!(r.problems[0].message, "Old Mod is made for Minecraft 1.20.1 or 1.20.2, not 1.21.1");
        // Snapshots aren't checked.
        assert!(report(Loader::Fabric, "25w46a", &jars).problems.iter().all(|p| p.kind != Kind::WrongMinecraft));
        // NeoForge: minecraft range and an incompatible mod.
        let neo = jar(&[(
            "META-INF/neoforge.mods.toml",
            b"[[mods]]\nmodId=\"a\"\n[[dependencies.a]]\nmodId=\"minecraft\"\ntype=\"required\"\nversionRange=\"[1.21.1,1.21.2)\"\n[[dependencies.a]]\nmodId=\"b\"\ntype=\"incompatible\"\n",
        )]);
        let b = jar(&[("META-INF/neoforge.mods.toml", b"[[mods]]\nmodId=\"b\"\nversion=\"1.0\"\n")]);
        let r = report(Loader::Neoforge, "1.21.4", &[("a.jar".into(), neo.clone()), ("b.jar".into(), b.clone())]);
        assert_eq!(r.problems.iter().map(|p| p.kind.clone()).collect::<Vec<_>>(), vec![Kind::WrongMinecraft]);
        let r = report(Loader::Neoforge, "1.21.1", &[("a.jar".into(), neo), ("b.jar".into(), b)]);
        assert_eq!(r.problems.iter().map(|p| p.kind.clone()).collect::<Vec<_>>(), vec![Kind::Incompatible]);
    }

    #[test]
    fn reads_neoforge_and_forge_dependencies() {
        let lib = zip_bytes(&[("META-INF/neoforge.mods.toml", b"[[mods]]\nmodId=\"bundled_lib\"\n")]);
        let j = jar(&[
            ("META-INF/neoforge.mods.toml", b"[[mods]]\nmodId=\"create\"\n[[dependencies.create]]\nmodId=\"flywheel\"\ntype=\"required\"\n[[dependencies.create]]\nmodId=\"jei\"\ntype=\"optional\"\n[[dependencies.create]]\nmodId=\"bundled_lib\"\ntype=\"required\"\n[[dependencies.create]]\nmodId=\"server_only\"\ntype=\"required\"\nside=\"SERVER\"\n"),
            ("META-INF/jarjar/lib.jar", &lib),
        ]);
        let r = report(Loader::Neoforge, "1.21.1", &[("create.jar".into(), j)]);
        assert_eq!(r.problems.iter().map(|p| p.detail.as_str()).collect::<Vec<_>>(), vec!["flywheel"]);
        let old = jar(&[("META-INF/mods.toml", b"[[mods]]\nmodId=\"x\"\n[[dependencies.x]]\nmodId=\"y\"\nmandatory=true\n")]);
        assert_eq!(old.requires.iter().collect::<Vec<_>>(), vec!["y"]);
        // Quilt runs Fabric mods; Fabric doesn't run Quilt-only ones.
        let q = jar(&[("quilt.mod.json", br#"{"quilt_loader":{"id":"q","depends":["minecraft",{"id":"org.quiltmc:qsl"},{"id":"opt","optional":true}]}}"#)]);
        assert_eq!(q.requires.iter().collect::<Vec<_>>(), vec!["minecraft", "qsl"]);
        assert!(loader_ok(Loader::Quilt, &BTreeSet::from(["fabric"])));
        assert!(!loader_ok(Loader::Fabric, &BTreeSet::from(["quilt"])));
        assert!(loader_ok(Loader::Fabric, &BTreeSet::new()));
    }
}

/// Read-only: runs the check over every instance of the other launchers on this
/// computer (working setups, so new problems there are likely false alarms).
/// Prints mod names and counts, never instance names.
/// `cargo test -p launcher-core mod_check_other_launchers -- --ignored --nocapture`
#[cfg(test)]
#[test]
#[ignore]
fn mod_check_other_launchers() {
    use crate::import_launchers::{scan_origin, Origin};
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let (mut instances, mut mods) = (0, 0);
    for origin in Origin::ALL {
        for c in scan_origin(origin).1 {
            let (Some(loader), Some(mc)) = (c.loader, c.mc_version.clone()) else { continue };
            let dir = c.game_dir.join("mods");
            let mut files: Vec<String> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|f| f.file_name().to_string_lossy().to_string()).filter(|f| f.ends_with(".jar")).collect();
            files.sort();
            let jars: Vec<(String, Jar)> = files.into_iter().filter_map(|f| read_jar_uncached(&dir.join(&f)).map(|j| (f, j))).collect();
            instances += 1;
            mods += jars.len();
            for p in report(loader, &mc, &jars).problems {
                *kinds.entry(format!("{:?}", p.kind)).or_default() += 1;
                if matches!(p.kind, Kind::WrongMinecraft | Kind::Incompatible) {
                    println!("  [{origin:?} {loader:?} {mc}] {}", p.message);
                }
            }
        }
    }
    println!("{instances} instances, {mods} mods, problems: {kinds:?}");
}
