//! Instances from other launchers (Prism Launcher and PolyMC, the CurseForge app,
//! the Modrinth app and the official launcher), copied in with their mods,
//! worlds and settings.
//!
//! Only ever reads the other launcher's files: everything is copied, nothing
//! there is moved or changed. Accounts and sign-in tokens are never queried or
//! imported, and commands, wrapper programs, environment variables and JVM
//! arguments are never carried over (only the memory setting is). Links are never followed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::browse::{OnlineMod, OnlineTags, Source};
use crate::instances::{self, Instance};
use crate::loaders::{self, Loader};
use crate::{Event, Launcher};

/// Custom icon pictures bigger than this aren't brought over (same limit as instance icons).
const ICON_MAX: u64 = 200_000;
/// Config files bigger than this aren't the files we're looking for.
const CONFIG_MAX: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Prism,
    Curseforge,
    Modrinth,
    Official,
}

impl Origin {
    pub const ALL: [Origin; 4] = [Origin::Prism, Origin::Curseforge, Origin::Modrinth, Origin::Official];

    pub fn label(self) -> &'static str {
        match self {
            Origin::Prism => "Prism Launcher",
            Origin::Curseforge => "CurseForge",
            Origin::Modrinth => "Modrinth App",
            Origin::Official => "Minecraft Launcher",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Origin::Prism => "prism",
            Origin::Curseforge => "curseforge",
            Origin::Modrinth => "modrinth",
            Origin::Official => "official",
        }
    }
}

/// Which files of the other launcher's game folder are copied.
#[derive(Debug, Clone, Default)]
pub(crate) enum CopyRule {
    /// Everything but the launcher's own files, logs and caches (see [`DENY`]).
    #[default]
    Deny,
    /// Only these top-level names (the official launcher's shared folder).
    Allow(&'static [&'static str]),
}

/// Never copied from the top of a game folder: launcher bookkeeping, logs,
/// caches and anything a launcher keeps accounts in.
const DENY: &[&str] = &[
    "logs",
    "crash-reports",
    ".curseclient",
    "downloads",
    "cache",
    ".cache",
    ".fabric",
    ".quilt",
    ".mixin.out",
    ".tmp",
    "debug",
    "natives",
    "versions",
    "libraries",
    "assets",
    "essential",
    "usercache.json",
    "usernamecache.json",
    "instance.cfg",
    "mmc-pack.json",
    "minecraftinstance.json",
    "manifest.json",
    "modlist.html",
    "profile.json",
    "instance.json",
    "online-mods.json",
    "backups",
    "webcache",
    "webcache2",
    "runtime",
    "bin",
    "install_logs",
    "treatment_tags.json",
];

fn denied(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    DENY.contains(&n.as_str()) || n.starts_with("launcher_") || n.starts_with(".importing-")
}

impl CopyRule {
    fn keeps_top(&self, name: &str) -> bool {
        match self {
            CopyRule::Deny => !denied(name),
            CopyRule::Allow(names) => names.iter().any(|n| n.eq_ignore_ascii_case(name)),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub origin: Origin,
    /// Identifies it within its launcher (a folder name or a profile id).
    pub key: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mc_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loader: Option<Loader>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loader_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ram_mb: Option<u32>,
    pub playtime_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_played: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub mods: usize,
    pub worlds: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_glyph: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_image: Option<String>,
    /// Why it can't be imported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// Other profiles that use the same game folder (the official launcher's
    /// shared `.minecraft`): importing each copies the same worlds again.
    #[serde(skip_serializing_if = "is_zero")]
    pub shares_folder_with: usize,
    /// Our instance it was imported as before, if that still exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imported_as: Option<String>,
    #[serde(skip)]
    pub(crate) game_dir: PathBuf,
    #[serde(skip)]
    pub(crate) rule: CopyRule,
    /// Where mods came from, by jar file name.
    #[serde(skip)]
    pub(crate) tags: OnlineTags,
}

impl Candidate {
    fn new(origin: Origin, key: String, name: String, game_dir: PathBuf) -> Self {
        Candidate {
            origin,
            key,
            name,
            mc_version: None,
            loader: None,
            loader_version: None,
            ram_mb: None,
            playtime_secs: 0,
            last_played: None,
            group: None,
            mods: 0,
            worlds: 0,
            icon_glyph: None,
            icon_image: None,
            problem: None,
            shares_folder_with: 0,
            imported_as: None,
            game_dir,
            rule: CopyRule::Deny,
            tags: OnlineTags::new(),
        }
    }

    /// Counts mods and worlds and notes anything that stops the import.
    fn finish(mut self) -> Self {
        self.mods = count(&self.game_dir.join("mods"), |n, dir| !dir && (n.ends_with(".jar") || n.ends_with(".jar.disabled")));
        self.worlds = count(&self.game_dir.join("saves"), |_, dir| dir);
        if self.problem.is_none() {
            self.problem = match (&self.mc_version, self.loader) {
                (None, _) => Some("Its Minecraft version couldn't be read".into()),
                (_, None) => Some("It uses a mod loader MioCraft doesn't support".into()),
                _ => None,
            };
        }
        self
    }

    fn import_key(&self) -> String {
        format!("{}:{}", self.origin.id(), self.key)
    }
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn count(dir: &Path, keep: impl Fn(&str, bool) -> bool) -> usize {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let Ok(t) = e.file_type() else { return false };
            !t.is_symlink() && keep(&e.file_name().to_string_lossy().to_ascii_lowercase(), t.is_dir())
        })
        .count()
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceInfo {
    pub origin: Origin,
    pub label: String,
    /// The folder looked in, or None if there's nowhere to look on this system.
    pub root: Option<String>,
    pub found: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Scan {
    pub sources: Vec<SourceInfo>,
    pub candidates: Vec<Candidate>,
}

// ---------- where to look ----------

/// Where each launcher keeps its data. `MIO_CRAFT_IMPORT_ROOT` replaces the
/// user's folders (for tests): `<root>/PrismLauncher`, `<root>/curseforge/...`.
fn roots(origin: Origin) -> Vec<PathBuf> {
    if let Some(r) = std::env::var_os("MIO_CRAFT_IMPORT_ROOT") {
        let r = PathBuf::from(r);
        return match origin {
            Origin::Prism => vec![r.join("PrismLauncher"), r.join("PolyMC")],
            Origin::Curseforge => vec![r.join("curseforge/minecraft/Instances")],
            Origin::Modrinth => vec![r.join("ModrinthApp")],
            Origin::Official => vec![r.join(".minecraft")],
        };
    }
    let data = dirs::data_dir();
    let home = dirs::home_dir();
    let mut out = vec![];
    match origin {
        Origin::Prism => {
            if let Some(d) = &data {
                out.push(d.join("PrismLauncher"));
                out.push(d.join("PolyMC"));
            }
            if cfg!(target_os = "linux") {
                if let Some(h) = &home {
                    out.push(h.join(".var/app/org.prismlauncher.PrismLauncher/data/PrismLauncher"));
                }
            }
        }
        Origin::Curseforge => {
            if let Some(h) = &home {
                out.push(h.join("curseforge/minecraft/Instances"));
                out.push(h.join("Documents/curseforge/minecraft/Instances"));
            }
        }
        Origin::Modrinth => {
            if let Some(d) = &data {
                out.push(d.join("ModrinthApp"));
            }
        }
        Origin::Official => out.extend(crate::game_options::official_dir()),
    }
    out
}

/// Every instance the other launchers on this computer have.
pub async fn scan(l: &Launcher) -> Result<Scan> {
    let imported: HashMap<String, String> = instances::list(l)
        .await?
        .into_iter()
        .filter_map(|i| Some((i.imported_from?, i.id)))
        .collect();
    tokio::task::spawn_blocking(move || {
        let mut sources = vec![];
        let mut candidates = vec![];
        for origin in Origin::ALL {
            let (info, mut found) = scan_origin(origin);
            for c in &mut found {
                c.imported_as = imported.get(&c.import_key()).cloned();
            }
            sources.push(info);
            candidates.extend(found);
        }
        candidates.sort_by(|a, b| b.last_played.cmp(&a.last_played).then_with(|| a.name.cmp(&b.name)));
        Scan { sources, candidates }
    })
    .await
    .map_err(|e| anyhow!(e))
}

pub(crate) fn scan_origin(origin: Origin) -> (SourceInfo, Vec<Candidate>) {
    let roots = roots(origin);
    let mut info = SourceInfo { origin, label: origin.label().into(), root: None, found: false, error: None };
    let mut out = vec![];
    for root in roots.iter().filter(|r| r.is_dir()) {
        info.found = true;
        info.root.get_or_insert_with(|| root.display().to_string());
        let res = match origin {
            Origin::Prism => scan_prism(root),
            Origin::Curseforge => scan_curseforge(root),
            Origin::Modrinth => scan_modrinth(root),
            Origin::Official => scan_official(root),
        };
        match res {
            Ok(c) => out.extend(c),
            Err(e) => info.error = Some(format!("{e:#}")),
        }
    }
    if info.root.is_none() {
        info.root = roots.first().map(|r| r.display().to_string());
    }
    // Two roots can hold the same instance folder (a moved InstanceDir).
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| seen.insert(c.key.clone()));
    (info, out)
}

fn find(origin: Origin, key: &str) -> Result<Candidate> {
    let (_, found) = scan_origin(origin);
    found
        .into_iter()
        .find(|c| c.key == key)
        .ok_or_else(|| anyhow!("{} no longer has that instance", origin.label()))
}

// ---------- small readers ----------

fn read_small(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > CONFIG_MAX {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// A PNG as a data URL, if it is one and small enough.
fn png_data_url(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    // Base64 grows it by a third; keep the result under the instance icon limit.
    if !meta.is_file() || meta.len() * 4 / 3 + 32 > ICON_MAX {
        return None;
    }
    let b = std::fs::read(path).ok()?;
    b.starts_with(b"\x89PNG\r\n\x1a\n").then(|| format!("data:image/png;base64,{}", crate::scene::base64(&b)))
}

/// The game folder a launcher's instance keeps (`.minecraft` or `minecraft`).
fn game_folder(dir: &Path) -> Option<PathBuf> {
    [".minecraft", "minecraft"].iter().map(|n| dir.join(n)).find(|p| {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
    })
}

/// A Qt settings (INI) file as flat keys; `[General]` and other sections are ignored.
fn parse_ini(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('[') || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        let v = if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
            v[1..v.len() - 1].replace("\\\"", "\"").replace("\\\\", "\\")
        } else {
            v.to_string()
        };
        out.insert(k.trim().to_string(), v);
    }
    out
}

/// A built-in icon of another launcher as one of ours (we never copy theirs).
fn glyph_for(icon: &str) -> Option<&'static str> {
    let i = icon.to_ascii_lowercase();
    let i = i.as_str();
    Some(match i {
        "flame" | "tnt" | "fire" | "blaze" => "flame",
        "diamond" | "gold" | "iron" | "coal" | "emerald" | "redstone" | "gem" => "gem",
        "netherstar" | "infinity" | "star" | "magitech" => "star",
        "grass" | "dirt" | "planks" | "tree" | "oak" | "jungle" | "spruce" | "birch" => "tree",
        "creeper" | "squarecreeper" | "skeleton" | "enderman" | "herobrine" | "steve" | "sword" | "zombie" => "sword",
        "brick" | "chest" | "house" | "furnace" | "crafting_table" | "bookshelf" | "stone" => "house",
        "meat" | "chicken" | "bee" | "heart" | "cake" | "pig" => "heart",
        "enderpearl" | "moon" | "end" | "end_stone" => "moon",
        "gear" | "bolt" | "redstone_block" | "lightning" => "bolt",
        "pickaxe" | "iron_pickaxe" | "diamond_pickaxe" => "pickaxe",
        "potion" | "brewing" => "potion",
        _ => return None,
    })
}

fn modrinth_tag(project: &str, version: &str, title: &str, url: Option<String>) -> OnlineMod {
    OnlineMod {
        source: Source::Modrinth,
        project_id: project.into(),
        version_id: version.into(),
        title: title.into(),
        page_url: format!("https://modrinth.com/project/{project}"),
        as_dependency: false,
        download_url: url,
    }
}

fn curseforge_tag(project: u64, file: u64, title: &str, page: Option<String>, url: Option<String>) -> OnlineMod {
    OnlineMod {
        source: Source::Curseforge,
        project_id: project.to_string(),
        version_id: file.to_string(),
        title: title.into(),
        page_url: page.unwrap_or_else(|| format!("https://www.curseforge.com/projects/{project}")),
        as_dependency: false,
        download_url: url,
    }
}

/// Mod origins from packwiz metadata (`mods/.index/*.pw.toml`), which Prism writes.
fn packwiz_tags(mods: &Path) -> OnlineTags {
    #[derive(Deserialize)]
    struct Pw {
        name: Option<String>,
        filename: String,
        download: Option<PwDownload>,
        update: Option<PwUpdate>,
    }
    #[derive(Deserialize)]
    struct PwDownload {
        url: Option<String>,
    }
    #[derive(Deserialize)]
    struct PwUpdate {
        modrinth: Option<PwModrinth>,
        curseforge: Option<PwCurseforge>,
    }
    #[derive(Deserialize)]
    struct PwModrinth {
        #[serde(rename = "mod-id")]
        mod_id: String,
        version: String,
    }
    #[derive(Deserialize)]
    struct PwCurseforge {
        #[serde(rename = "project-id")]
        project_id: u64,
        #[serde(rename = "file-id")]
        file_id: u64,
    }
    let mut out = OnlineTags::new();
    for e in std::fs::read_dir(mods.join(".index")).into_iter().flatten().flatten() {
        let p = e.path();
        if !p.to_string_lossy().ends_with(".pw.toml") {
            continue;
        }
        let Some(pw) = read_small(&p).and_then(|t| toml::from_str::<Pw>(&t).ok()) else { continue };
        // Only a plain file name; it names a jar in mods/.
        if pw.filename.contains(['/', '\\']) {
            continue;
        }
        let title = pw.name.clone().unwrap_or_else(|| pw.filename.clone());
        let url = pw.download.and_then(|d| d.url);
        let tag = match pw.update {
            Some(PwUpdate { modrinth: Some(m), .. }) => modrinth_tag(&m.mod_id, &m.version, &title, url),
            Some(PwUpdate { curseforge: Some(c), .. }) => curseforge_tag(c.project_id, c.file_id, &title, None, url),
            _ => continue,
        };
        out.insert(pw.filename, tag);
    }
    out
}

// ---------- Prism Launcher (and PolyMC, MultiMC-style folders) ----------

fn scan_prism(root: &Path) -> Result<Vec<Candidate>> {
    let cfg = ["prismlauncher.cfg", "polymc.cfg", "multimc.cfg"]
        .iter()
        .find_map(|n| read_small(&root.join(n)))
        .map(|t| parse_ini(&t))
        .unwrap_or_default();
    let rel = |key: &str, default: &str| {
        let v = cfg.get(key).filter(|v| !v.is_empty()).map(String::as_str).unwrap_or(default);
        let p = Path::new(v);
        if p.is_absolute() { p.to_path_buf() } else { root.join(p) }
    };
    let inst_dir = rel("InstanceDir", "instances");
    let icons_dir = rel("IconsDir", "icons");
    let groups = prism_groups(&inst_dir);
    let rd = std::fs::read_dir(&inst_dir).with_context(|| format!("reading {}", inst_dir.display()))?;
    let mut out = vec![];
    for e in rd.flatten() {
        let folder = e.file_name().to_string_lossy().to_string();
        if folder.starts_with('.') || folder.starts_with('_') || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = e.path();
        let Some(cfg) = read_small(&dir.join("instance.cfg")).map(|t| parse_ini(&t)) else { continue };
        out.push(prism_instance(&dir, &folder, &cfg, &icons_dir, groups.get(&folder).cloned()));
    }
    Ok(out)
}

fn prism_groups(inst_dir: &Path) -> HashMap<String, String> {
    #[derive(Deserialize)]
    struct Groups {
        #[serde(default)]
        groups: HashMap<String, Group>,
    }
    #[derive(Deserialize)]
    struct Group {
        #[serde(default)]
        instances: Vec<String>,
    }
    let Some(g) = read_small(&inst_dir.join("instgroups.json")).and_then(|t| serde_json::from_str::<Groups>(&t).ok()) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for (name, group) in g.groups {
        let name: String = name.trim().chars().take(40).collect();
        if name.is_empty() {
            continue;
        }
        for i in group.instances {
            out.insert(i, name.clone());
        }
    }
    out
}

fn prism_instance(dir: &Path, folder: &str, cfg: &HashMap<String, String>, icons: &Path, group: Option<String>) -> Candidate {
    let name = cfg.get("name").filter(|n| !n.trim().is_empty()).cloned().unwrap_or_else(|| folder.to_string());
    let Some(game) = game_folder(dir) else {
        let mut c = Candidate::new(Origin::Prism, folder.into(), name, dir.join(".minecraft"));
        c.problem = Some("It has no game folder yet (it was never started)".into());
        return c;
    };
    let mut c = Candidate::new(Origin::Prism, folder.into(), name, game);
    c.group = group;
    let num = |k: &str| cfg.get(k).and_then(|v| v.trim().parse::<u64>().ok());
    c.playtime_secs = num("totalTimePlayed").unwrap_or(0);
    c.last_played = num("lastLaunchTime").filter(|&ms| ms > 0).map(|ms| ms / 1000);
    if cfg.get("OverrideMemory").is_some_and(|v| v == "true") {
        c.ram_mb = num("MaxMemAlloc").map(|m| m.clamp(512, 65536) as u32);
    }
    if let Some(key) = cfg.get("iconKey").filter(|k| !k.is_empty() && *k != "default") {
        // A picture the user added is in the icons folder; built-in ones aren't.
        let custom = std::fs::read_dir(icons).into_iter().flatten().flatten().find(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.rsplit_once('.').is_some_and(|(stem, _)| stem == key)
        });
        match custom {
            Some(e) => c.icon_image = png_data_url(&e.path()),
            None => c.icon_glyph = glyph_for(key).map(String::from),
        }
    }
    if let Some(pack) = read_small(&dir.join("mmc-pack.json")).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) {
        let comps: Vec<(&str, &str)> = pack["components"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| Some((x["uid"].as_str()?, x["version"].as_str().or(x["cachedVersion"].as_str())?)))
            .collect();
        let get = |uid: &str| comps.iter().find(|(u, _)| *u == uid).map(|(_, v)| v.to_string());
        c.mc_version = get("net.minecraft");
        let legacy = get("net.legacyfabric.intermediary").is_some();
        (c.loader, c.loader_version) = if let Some(v) = get("net.fabricmc.fabric-loader") {
            (Some(if legacy { Loader::LegacyFabric } else { Loader::Fabric }), Some(v))
        } else if let Some(v) = get("org.quiltmc.quilt-loader") {
            (Some(Loader::Quilt), Some(v))
        } else if let Some(v) = get("net.neoforged") {
            (Some(Loader::Neoforge), Some(v))
        } else if let Some(v) = get("net.minecraftforge") {
            (Some(Loader::Forge), Some(v))
        } else if comps.iter().any(|(u, _)| u.starts_with("com.mumfrey.liteloader")) {
            (None, None)
        } else {
            (Some(Loader::Vanilla), None)
        };
    }
    c.tags = packwiz_tags(&c.game_dir.join("mods"));
    c.finish()
}

// ---------- dates ----------

/// Unix seconds from an ISO 8601 UTC time (`2026-03-08T18:49:10.81Z`).
fn iso_secs(s: &str) -> Option<u64> {
    let s = s.trim();
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (hh, mm, ss) = (num(11, 13).unwrap_or(0), num(14, 16).unwrap_or(0), num(17, 19).unwrap_or(0));
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let t = days * 86400 + hh * 3600 + mm * 60 + ss;
    // A time zone offset other than Z is rare in these files; it's off by hours at most.
    u64::try_from(t).ok().filter(|&t| t > 0)
}

// ---------- the CurseForge app ----------

fn scan_curseforge(root: &Path) -> Result<Vec<Candidate>> {
    let rd = std::fs::read_dir(root).with_context(|| format!("reading {}", root.display()))?;
    let mut out = vec![];
    for e in rd.flatten() {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = e.path();
        let Some(json) = read_small(&dir.join("minecraftinstance.json")).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        else {
            continue;
        };
        out.push(curseforge_instance(&dir, &e.file_name().to_string_lossy(), &json));
    }
    Ok(out)
}

fn curseforge_instance(dir: &Path, folder: &str, j: &serde_json::Value) -> Candidate {
    let name = j["name"].as_str().filter(|n| !n.trim().is_empty()).unwrap_or(folder).to_string();
    // The instance folder is the game folder.
    let mut c = Candidate::new(Origin::Curseforge, folder.into(), name, dir.to_path_buf());
    c.mc_version = j["gameVersion"].as_str().or(j["baseModLoader"]["minecraftVersion"].as_str()).filter(|v| !v.is_empty()).map(String::from);
    let base = &j["baseModLoader"];
    if j["isVanilla"].as_bool() == Some(true) || base.is_null() {
        c.loader = Some(Loader::Vanilla);
    } else {
        // `forge-47.4.0`, `neoforge-21.1.77`, `fabric-0.16.9-1.21.1`, `quilt-0.26.0-1.21.1`.
        let full = base["name"].as_str().unwrap_or("");
        let (kind, rest) = full.split_once('-').unwrap_or((full, ""));
        let version = base["forgeVersion"].as_str().filter(|v| !v.is_empty()).map(String::from).or_else(|| {
            let mc = c.mc_version.as_deref().unwrap_or("");
            Some(rest.strip_suffix(&format!("-{mc}")).unwrap_or(rest).to_string()).filter(|v| !v.is_empty())
        });
        c.loader = match kind {
            "forge" => Some(Loader::Forge),
            "neoforge" => Some(Loader::Neoforge),
            "fabric" => Some(Loader::Fabric),
            "quilt" => Some(Loader::Quilt),
            _ => None,
        };
        c.loader_version = version.filter(|_| c.loader.is_some());
    }
    if j["isMemoryOverride"].as_bool() == Some(true) {
        c.ram_mb = j["allocatedMemory"].as_u64().filter(|&m| m > 0).map(|m| m.clamp(512, 65536) as u32);
    }
    // Milliseconds.
    c.playtime_secs = j["timePlayed"].as_u64().unwrap_or(0) / 1000;
    c.last_played = j["lastPlayed"].as_str().and_then(iso_secs).filter(|&t| t > 86400 * 365);
    if let Some(img) = j["profileImagePath"].as_str().filter(|p| !p.is_empty()) {
        c.icon_image = png_data_url(Path::new(img));
    }
    for a in j["installedAddons"].as_array().into_iter().flatten() {
        let f = &a["installedFile"];
        let file = f["fileNameOnDisk"].as_str().or(a["fileNameOnDisk"].as_str()).unwrap_or("");
        let is_mod = a["categoryClassID"].as_u64() == Some(6) || file.ends_with(".jar");
        let (Some(project), Some(file_id)) = (a["addonID"].as_u64(), f["id"].as_u64()) else { continue };
        if !is_mod || file.is_empty() || file.contains(['/', '\\']) {
            continue;
        }
        let title = a["name"].as_str().unwrap_or(file);
        let page = a["webSiteURL"].as_str().filter(|u| u.starts_with("https://")).map(String::from);
        let url = f["downloadUrl"].as_str().filter(|u| u.starts_with("https://")).map(String::from);
        let tag = curseforge_tag(project, file_id, title, page, url);
        // A disabled mod keeps its tag under the name it has on disk.
        if !dir.join("mods").join(file).exists() && dir.join("mods").join(format!("{file}.disabled")).exists() {
            c.tags.insert(format!("{file}.disabled"), tag);
        } else {
            c.tags.insert(file.to_string(), tag);
        }
    }
    c.finish()
}

// ---------- the Modrinth app ----------

/// The app keeps its instances in a SQLite database that it may have open.
/// It's read from a copy (with its write-ahead log), and only the instance
/// tables are queried: never the ones with accounts.
fn scan_modrinth(root: &Path) -> Result<Vec<Candidate>> {
    let db = root.join("app.db");
    if !db.is_file() {
        return Ok(vec![]);
    }
    let tmp = std::env::temp_dir().join(format!("miocraft-mrdb-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&tmp)?;
    let res = (|| {
        for ext in ["", "-wal"] {
            let from = root.join(format!("app.db{ext}"));
            if from.is_file() {
                std::fs::copy(&from, tmp.join(format!("app.db{ext}"))).context("copying the Modrinth app's database")?;
            }
        }
        let conn = rusqlite::Connection::open(tmp.join("app.db"))?;
        let r = modrinth_rows(&conn, root);
        drop(conn);
        r
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    res
}

fn modrinth_rows(conn: &rusqlite::Connection, root: &Path) -> Result<Vec<Candidate>> {
    let mut groups: HashMap<String, String> = HashMap::new();
    if let Ok(mut st) = conn.prepare(
        "SELECT m.instance_id, g.name FROM instance_group_memberships m JOIN instance_groups g ON g.id = m.group_id",
    ) {
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for (i, g) in rows.flatten() {
            groups.entry(i).or_insert(g);
        }
    }
    let mut memory: HashMap<String, u64> = HashMap::new();
    if let Ok(mut st) = conn.prepare("SELECT instance_id, json_extract(json(overrides), '$.memory.maximum') FROM instance_launch_overrides") {
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)))?;
        for (i, m) in rows.flatten() {
            if let Some(m) = m.filter(|&m| m > 0) {
                memory.insert(i, m as u64);
            }
        }
    }
    let mut files: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
    if let Ok(mut st) = conn.prepare(
        "SELECT e.instance_id, f.relative_path, e.project_id, e.version_id FROM instance_content_entries e \
         JOIN instance_files f ON f.id = e.file_id WHERE e.project_type = 'mod' AND e.project_id IS NOT NULL AND e.version_id IS NOT NULL",
    ) {
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?;
        for (i, path, p, v) in rows.flatten() {
            files.entry(i).or_default().push((path, p, v));
        }
    }
    let mut st = conn.prepare(
        "SELECT i.id, i.path, i.name, i.icon_path, i.last_played, COALESCE(i.submitted_time_played, 0) + COALESCE(i.recent_time_played, 0), \
         s.game_version, s.loader, s.loader_version FROM instances i LEFT JOIN instance_content_sets s ON s.id = i.applied_content_set_id",
    )?;
    type Row = (String, String, Option<String>, Option<String>, Option<i64>, i64, Option<String>, Option<String>, Option<String>);
    let rows: Vec<Row> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)))?
        .flatten()
        .collect();
    let mut out = vec![];
    for (id, path, name, icon, last, played, mc, loader, loader_version) in rows {
        // The folder in profiles/; one plain name.
        if path.is_empty() || path.contains(['/', '\\']) || path.starts_with('.') {
            continue;
        }
        let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| path.clone());
        let mut c = Candidate::new(Origin::Modrinth, path.clone(), name, root.join("profiles").join(&path));
        if !std::fs::symlink_metadata(&c.game_dir).is_ok_and(|m| m.is_dir()) {
            c.problem = Some("Its folder is missing".into());
        }
        c.mc_version = mc.filter(|v| !v.is_empty());
        (c.loader, c.loader_version) = match loader.as_deref() {
            Some("vanilla") | None => (Some(Loader::Vanilla), None),
            Some("fabric") => (Some(Loader::Fabric), loader_version),
            Some("quilt") => (Some(Loader::Quilt), loader_version),
            Some("neoforge") => (Some(Loader::Neoforge), loader_version),
            Some("forge") => (Some(Loader::Forge), loader_version),
            Some(_) => (None, None),
        };
        // `latest`/`stable` placeholders get resolved on import.
        if c.loader_version.as_deref().is_some_and(|v| matches!(v, "latest" | "stable" | "")) {
            c.loader_version = None;
        }
        c.ram_mb = memory.get(&id).map(|&m| m.clamp(512, 65536) as u32);
        c.playtime_secs = played.max(0) as u64;
        c.last_played = last.filter(|&t| t > 0).map(|t| t as u64);
        c.group = groups.get(&id).map(|g| g.trim().chars().take(40).collect::<String>()).filter(|g| !g.is_empty());
        if let Some(icon) = icon.filter(|p| !p.is_empty()) {
            c.icon_image = png_data_url(Path::new(&icon));
        }
        for (rel, project, version) in files.remove(&id).unwrap_or_default() {
            let rel = rel.replace('\\', "/");
            let Some(file) = rel.strip_prefix("mods/").filter(|f| !f.contains('/')) else { continue };
            let title = file.trim_end_matches(".disabled").trim_end_matches(".jar");
            c.tags.insert(file.to_string(), modrinth_tag(&project, &version, title, None));
        }
        out.push(c.finish());
    }
    Ok(out)
}

// ---------- the official launcher ----------

/// What's copied from the official launcher's shared `.minecraft` folder: the
/// user's own things, never the launcher's (it keeps accounts there).
const OFFICIAL_ALLOW: &[&str] = &[
    "saves",
    "mods",
    "config",
    "resourcepacks",
    "shaderpacks",
    "screenshots",
    "options.txt",
    "optionsof.txt",
    "optionsshaders.txt",
    "servers.dat",
];

/// What we need of `launcher_profiles.json`; nothing else in it is read.
#[derive(Deserialize)]
struct OfficialProfiles {
    #[serde(default)]
    profiles: HashMap<String, OfficialProfile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfficialProfile {
    #[serde(default)]
    name: String,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    last_version_id: String,
    #[serde(default)]
    game_dir: Option<String>,
    #[serde(default)]
    java_args: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    last_used: Option<String>,
}

/// A version the official launcher installed: Minecraft and the mod loader.
fn official_version(root: &Path, id: &str) -> Option<(String, Loader, Option<String>)> {
    let j: serde_json::Value = serde_json::from_str(&read_small(&root.join("versions").join(id).join(format!("{id}.json")))?).ok()?;
    let Some(parent) = j["inheritsFrom"].as_str() else {
        return Some((j["id"].as_str().unwrap_or(id).to_string(), Loader::Vanilla, None));
    };
    let libs: Vec<&str> = j["libraries"].as_array().into_iter().flatten().filter_map(|l| l["name"].as_str()).collect();
    let lib = |group_artifact: &str| {
        libs.iter().find_map(|n| n.strip_prefix(group_artifact).map(|v| v.split(':').next().unwrap_or(v).to_string()))
    };
    let (loader, version) = if let Some(v) = lib("net.fabricmc:fabric-loader:") {
        let legacy = libs.iter().any(|n| n.starts_with("net.legacyfabric"));
        (if legacy { Loader::LegacyFabric } else { Loader::Fabric }, Some(v))
    } else if let Some(v) = lib("org.quiltmc:quilt-loader:") {
        (Loader::Quilt, Some(v))
    } else if let Some(v) = id.strip_prefix("neoforge-").map(String::from).or_else(|| lib("net.neoforged:neoforge:")) {
        (Loader::Neoforge, Some(v))
    } else if let Some(v) = id.split_once("-forge-").map(|(_, v)| v.to_string()).or_else(|| {
        lib("net.minecraftforge:forge:").map(|v| v.strip_prefix(&format!("{parent}-")).unwrap_or(&v).to_string())
    }) {
        (Loader::Forge, Some(v))
    } else {
        return None;
    };
    Some((parent.to_string(), loader, version))
}

fn scan_official(root: &Path) -> Result<Vec<Candidate>> {
    let Some(text) = read_small(&root.join("launcher_profiles.json")) else { return Ok(vec![]) };
    let profiles: OfficialProfiles = serde_json::from_str(&text).context("reading launcher_profiles.json")?;
    drop(text);
    let mut out = vec![];
    for (key, p) in profiles.profiles {
        let name = match (p.name.trim(), p.kind.as_str()) {
            ("", "latest-release") => "Latest release".to_string(),
            ("", "latest-snapshot") => "Latest snapshot".to_string(),
            ("", _) => p.last_version_id.clone(),
            (n, _) => n.to_string(),
        };
        let (game_dir, rule) = match p.game_dir.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
            Some(d) => {
                let d = PathBuf::from(d);
                let d = if d.is_absolute() { d } else { root.join(d) };
                let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
                let (cd, cr) = (canon(&d), canon(root));
                if cd == cr {
                    // The shared folder, named explicitly.
                    (root.to_path_buf(), CopyRule::Allow(OFFICIAL_ALLOW))
                } else if cr.starts_with(&cd) {
                    // A folder around .minecraft (a home or drive folder): far too much to copy.
                    let mut c = Candidate::new(Origin::Official, key, name, d);
                    c.problem = Some("Its game folder contains the launcher's own folder".into());
                    out.push(c);
                    continue;
                } else {
                    // A folder of its own for this profile: everything but launcher files.
                    (d, CopyRule::Deny)
                }
            }
            None => (root.to_path_buf(), CopyRule::Allow(OFFICIAL_ALLOW)),
        };
        let mut c = Candidate::new(Origin::Official, key, name, game_dir);
        c.rule = rule;
        let version = match (p.kind.as_str(), p.last_version_id.as_str()) {
            ("latest-release", _) | (_, "latest-release") => Some(("latest-release".to_string(), Loader::Vanilla, None)),
            ("latest-snapshot", _) | (_, "latest-snapshot") => Some(("latest-snapshot".to_string(), Loader::Vanilla, None)),
            (_, id) if !id.is_empty() && !id.contains(['/', '\\']) && !id.starts_with('.') => {
                let v = official_version(root, id);
                if v.is_none() && !root.join("versions").join(id).is_dir() {
                    // Not installed yet: a plain Minecraft version id.
                    Some((id.to_string(), Loader::Vanilla, None))
                } else {
                    v
                }
            }
            _ => None,
        };
        if let Some((mc, loader, lv)) = version {
            (c.mc_version, c.loader, c.loader_version) = (Some(mc), Some(loader), lv);
        }
        // Only the memory setting is taken from the Java arguments.
        c.ram_mb = p.java_args.as_deref().and_then(xmx_mb);
        c.last_played = p.last_used.as_deref().and_then(iso_secs).filter(|&t| t > 86400 * 365);
        if let Some(icon) = p.icon.as_deref() {
            if let Some(b64) = icon.strip_prefix("data:image/png;base64,") {
                if icon.len() as u64 <= ICON_MAX && b64.chars().all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c)) {
                    c.icon_image = Some(icon.to_string());
                }
            } else {
                c.icon_glyph = glyph_for(icon).map(String::from);
            }
        }
        if !std::fs::symlink_metadata(&c.game_dir).is_ok_and(|m| m.is_dir()) {
            c.problem = Some("Its game folder is missing".into());
        }
        out.push(c.finish());
    }
    let shared = out.iter().filter(|c| c.problem.is_none() && matches!(c.rule, CopyRule::Allow(_))).count();
    for c in out.iter_mut().filter(|c| c.problem.is_none() && matches!(c.rule, CopyRule::Allow(_))) {
        c.shares_folder_with = shared - 1;
    }
    Ok(out)
}

/// `-Xmx4G` / `-Xmx4096M` in a Java argument line, in megabytes.
fn xmx_mb(args: &str) -> Option<u32> {
    let v = args.split_whitespace().find_map(|a| a.strip_prefix("-Xmx"))?;
    let (n, unit) = v.split_at(v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len()));
    let n: u64 = n.parse().ok()?;
    let mb = match unit.to_ascii_lowercase().as_str() {
        "g" => n * 1024,
        "m" => n,
        "k" => n / 1024,
        "" => n / (1024 * 1024),
        _ => return None,
    };
    Some(mb.clamp(512, 65536) as u32)
}

// ---------- copying ----------

struct Copier<'a> {
    rule: &'a CopyRule,
    total: u64,
    done: u64,
    last_pct: u64,
    report: &'a dyn Fn(u64, u64),
}

/// Bytes [`copy_tree`] would copy.
fn tree_size(from: &Path, rule: &CopyRule, top: bool) -> u64 {
    let mut n = 0;
    for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if (top && !rule.keeps_top(&name)) || skip_nested(from, &name) {
            continue;
        }
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            n += tree_size(&e.path(), rule, false);
        } else if t.is_file() {
            n += e.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    n
}

/// Inside the game folder: packwiz metadata becomes mod tags, and the game's
/// lock files belong to the running copy.
fn skip_nested(parent: &Path, name: &str) -> bool {
    name == "session.lock" || (name == ".index" && parent.file_name().is_some_and(|p| p == "mods"))
}

impl Copier<'_> {
    fn copy(&mut self, from: &Path, to: &Path, top: bool) -> Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().to_string();
            if (top && !self.rule.keeps_top(&name)) || skip_nested(from, &name) {
                continue;
            }
            let t = e.file_type()?;
            let dest = to.join(e.file_name());
            // Links (and Windows junctions) are skipped: never follow them out of the folder.
            if t.is_dir() {
                self.copy(&e.path(), &dest, false)?;
            } else if t.is_file() {
                let n = std::fs::copy(e.path(), &dest).with_context(|| format!("copying {}", e.path().display()))?;
                self.done += n;
                let pct = if self.total == 0 { 100 } else { self.done * 100 / self.total };
                if pct != self.last_pct {
                    self.last_pct = pct;
                    (self.report)(self.done.min(self.total), self.total);
                }
            }
        }
        Ok(())
    }
}

/// Copy a game folder by `rule`; `report(done, total)` gets byte progress.
pub(crate) fn copy_tree(from: &Path, to: &Path, rule: &CopyRule, report: &dyn Fn(u64, u64)) -> Result<()> {
    let total = tree_size(from, rule, true);
    Copier { rule, total, done: 0, last_pct: u64::MAX, report }.copy(from, to, true)
}

// ---------- importing ----------

/// Copy one instance of another launcher into a new instance here.
pub async fn import(l: &Launcher, origin: Origin, key: &str) -> Result<Instance> {
    let key2 = key.to_string();
    let c = tokio::task::spawn_blocking(move || find(origin, &key2)).await??;
    if let Some(p) = &c.problem {
        bail!("{} can't be imported: {p}", c.name);
    }
    let busy = format!("import:{}", c.import_key());
    if l.processes.claim(&busy).await.is_none() {
        bail!("{} is already being imported", c.name);
    }
    let res = import_candidate(l, c).await;
    l.processes.release(&busy).await;
    res
}

async fn import_candidate(l: &Launcher, c: Candidate) -> Result<Instance> {
    let (Some(mc_version), Some(loader)) = (c.mc_version.clone(), c.loader) else {
        bail!("{} can't be imported", c.name);
    };
    // The official launcher's "latest" profiles.
    let mc_version = match mc_version.as_str() {
        "latest-release" => crate::mojang::manifest(l).await?.latest.release,
        "latest-snapshot" => crate::mojang::manifest(l).await?.latest.snapshot,
        _ => mc_version,
    };
    let loader_version = match (loader, c.loader_version.clone().filter(|v| !v.is_empty())) {
        (Loader::Vanilla, _) => None,
        (loader, want) => {
            // Checked before anything is copied: install would fail later otherwise.
            let v = loaders::versions(l, loader, &mc_version).await?;
            match want {
                Some(w) if v.iter().any(|x| x.version == w) => Some(w),
                Some(w) => bail!("{} {w} for Minecraft {mc_version} can't be installed by MioCraft", loader.display_name()),
                None => Some(
                    loaders::default_version(&v)
                        .ok_or_else(|| anyhow!(loaders::unsupported_message(loader, &mc_version)))?
                        .version
                        .clone(),
                ),
            }
        }
    };
    tokio::fs::create_dir_all(l.paths.instances()).await?;
    let staging = l.paths.instances().join(format!(".importing-{}", uuid::Uuid::new_v4().simple()));
    let res = async {
        let (from, to, rule) = (c.game_dir.clone(), staging.join("minecraft"), c.rule.clone());
        let name = c.name.clone();
        let l2 = l.clone();
        l.progress("import", 0, 100, format!("Copying {name}"));
        tokio::task::spawn_blocking(move || {
            copy_tree(&from, &to, &rule, &|done, total| {
                let pct = if total == 0 { 100 } else { done * 100 / total };
                l2.progress("import", pct, 100, format!("Copying {name}"));
            })
        })
        .await??;
        tokio::fs::create_dir_all(staging.join("minecraft/mods")).await?;
        if !c.tags.is_empty() {
            crate::http::write_json(&staging.join("online-mods.json"), &c.tags).await?;
        }
        let id = instances::free_id(l, &c.name);
        let dir = l.paths.instance_dir(&id);
        tokio::fs::rename(&staging, &dir).await.context("moving the copy into place")?;
        let inst = Instance {
            id,
            name: c.name.clone(),
            mc_version,
            loader,
            loader_version,
            version_id: None,
            ram_mb: c.ram_mb,
            jvm_args: None,
            created_at: instances::now(),
            last_played: c.last_played,
            playtime_secs: c.playtime_secs,
            last_exit: None,
            crash_dismissed_at: None,
            live: Default::default(),
            icon_color: None,
            icon_glyph: c.icon_glyph.clone(),
            icon_image: c.icon_image.clone(),
            launch: Default::default(),
            group: c.group.clone(),
            imported_from: Some(c.import_key()),
        };
        // instance.json last: until it exists the folder isn't an instance.
        if let Err(e) = instances::save(l, &inst).await {
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return Err(e);
        }
        Ok(inst)
    }
    .await;
    if res.is_err() {
        let _ = tokio::fs::remove_dir_all(&staging).await;
    }
    let inst = res?;
    l.progress("import", 100, 100, format!("{} is ready", inst.name));
    l.emit(Event::InstancesChanged);
    Ok(inst)
}

/// Leftovers of imports that were cut off (the app closed mid-copy).
pub async fn clean_staging(l: &Launcher) {
    let Ok(mut rd) = tokio::fs::read_dir(l.paths.instances()).await else { return };
    while let Ok(Some(e)) = rd.next_entry().await {
        if e.file_name().to_string_lossy().starts_with(".importing-") {
            let _ = tokio::fs::remove_dir_all(e.path()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    fn prism_fixture(root: &Path) {
        write(&root.join("prismlauncher.cfg"), "[General]\nInstanceDir=instances\n");
        let i = root.join("instances/My Pack");
        write(
            &i.join("instance.cfg"),
            "[General]\nname=\"Cosy, Pack\"\niconKey=flame\nOverrideMemory=true\nMaxMemAlloc=6144\ntotalTimePlayed=7200\nlastLaunchTime=1700000000000\nPreLaunchCommand=evil\nJvmArgs=-Devil\n",
        );
        write(
            &i.join("mmc-pack.json"),
            r#"{"components":[{"uid":"net.minecraft","version":"1.21.1"},{"uid":"net.fabricmc.intermediary","version":"1.21.1"},{"uid":"net.fabricmc.fabric-loader","version":"0.16.9"}],"formatVersion":1}"#,
        );
        let g = i.join(".minecraft");
        write(&g.join("mods/sodium.jar"), "jar");
        write(&g.join("mods/old.jar.disabled"), "jar");
        write(
            &g.join("mods/.index/sodium.pw.toml"),
            "name = \"Sodium\"\nfilename = \"sodium.jar\"\n[download]\nurl = \"https://cdn.modrinth.com/x.jar\"\n[update.modrinth]\nmod-id = \"AANobbMI\"\nversion = \"abc\"\n",
        );
        write(&g.join("saves/World/level.dat"), "x");
        write(&g.join("saves/World/session.lock"), "x");
        write(&g.join("options.txt"), "fov:1");
        write(&g.join("config/x.toml"), "a=1");
        write(&g.join("logs/latest.log"), "log");
        write(&g.join("launcher_accounts.json"), "secret");
        write(&root.join("instances/instgroups.json"), r#"{"formatVersion":"1","groups":{"Favs":{"hidden":false,"instances":["My Pack"]}}}"#);
        // Never started: no game folder.
        write(&root.join("instances/Fresh/instance.cfg"), "name=Fresh\n");
        write(&root.join("instances/.tmp/instance.cfg"), "name=Temp\n");
    }

    #[test]
    fn reads_prism_instances() {
        let t = tempfile::tempdir().unwrap();
        prism_fixture(t.path());
        let mut found = scan_prism(t.path()).unwrap();
        found.sort_by(|a, b| a.key.cmp(&b.key));
        assert_eq!(found.len(), 2);
        let fresh = &found[0];
        assert!(fresh.problem.is_some());
        let c = &found[1];
        assert_eq!(c.name, "Cosy, Pack");
        assert_eq!(c.mc_version.as_deref(), Some("1.21.1"));
        assert_eq!(c.loader, Some(Loader::Fabric));
        assert_eq!(c.loader_version.as_deref(), Some("0.16.9"));
        assert_eq!(c.ram_mb, Some(6144));
        assert_eq!(c.playtime_secs, 7200);
        assert_eq!(c.last_played, Some(1_700_000_000));
        assert_eq!(c.group.as_deref(), Some("Favs"));
        assert_eq!(c.icon_glyph.as_deref(), Some("flame"));
        assert_eq!((c.mods, c.worlds), (2, 1));
        assert!(c.problem.is_none());
        let tag = &c.tags["sodium.jar"];
        assert_eq!(tag.project_id, "AANobbMI");
        assert_eq!(tag.title, "Sodium");
    }

    #[test]
    fn copies_without_launcher_files() {
        let t = tempfile::tempdir().unwrap();
        prism_fixture(t.path());
        let from = t.path().join("instances/My Pack/.minecraft");
        let to = t.path().join("out");
        let seen = std::sync::Mutex::new(vec![]);
        copy_tree(&from, &to, &CopyRule::Deny, &|d, total| seen.lock().unwrap().push((d, total))).unwrap();
        assert!(to.join("mods/sodium.jar").exists());
        assert!(to.join("mods/old.jar.disabled").exists());
        assert!(to.join("saves/World/level.dat").exists());
        assert!(to.join("config/x.toml").exists());
        assert!(to.join("options.txt").exists());
        assert!(!to.join("logs").exists());
        assert!(!to.join("launcher_accounts.json").exists());
        assert!(!to.join("mods/.index").exists());
        assert!(!to.join("saves/World/session.lock").exists());
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.last().map(|(d, t)| d == t), Some(true));
        // The source is untouched.
        assert!(from.join("logs/latest.log").exists());
        assert!(from.join("mods/.index/sodium.pw.toml").exists());
    }

    #[test]
    fn allowlist_copies_only_named() {
        let t = tempfile::tempdir().unwrap();
        prism_fixture(t.path());
        let from = t.path().join("instances/My Pack/.minecraft");
        let to = t.path().join("out");
        copy_tree(&from, &to, &CopyRule::Allow(&["saves", "OPTIONS.TXT"]), &|_, _| {}).unwrap();
        assert!(to.join("saves/World/level.dat").exists());
        assert!(to.join("options.txt").exists());
        assert!(!to.join("mods").exists());
        assert!(!to.join("config").exists());
    }

    #[test]
    fn maps_icons_to_our_glyphs() {
        assert_eq!(glyph_for("Diamond"), Some("gem"));
        assert_eq!(glyph_for("creeper"), Some("sword"));
        assert_eq!(glyph_for("something-else"), None);
    }

    #[test]
    fn parses_quoted_ini_values() {
        let m = parse_ini("[General]\nname=\"a \\\"b\\\", c\"\nnotes=plain\n");
        assert_eq!(m["name"], "a \"b\", c");
        assert_eq!(m["notes"], "plain");
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;

    fn write(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn reads_iso_times() {
        assert_eq!(iso_secs("1970-01-02T00:00:00Z"), Some(86400));
        assert_eq!(iso_secs("2026-03-08T18:49:10.8198696Z"), Some(1_772_995_750));
        assert_eq!(iso_secs("nonsense"), None);
    }

    #[test]
    fn reads_xmx() {
        assert_eq!(xmx_mb("-XX:+UseG1GC -Xmx6G -Xms1G"), Some(6144));
        assert_eq!(xmx_mb("-Xmx3072M"), Some(3072));
        assert_eq!(xmx_mb("-Xms1G"), None);
    }

    #[test]
    fn reads_curseforge_instances() {
        let t = tempfile::tempdir().unwrap();
        let i = t.path().join("Pack One");
        write(
            &i.join("minecraftinstance.json"),
            r#"{"name":"Pack One","gameVersion":"1.21.1","isVanilla":false,
               "baseModLoader":{"name":"fabric-0.16.9-1.21.1","forgeVersion":"0.16.9","minecraftVersion":"1.21.1","type":4},
               "allocatedMemory":8192,"isMemoryOverride":true,"timePlayed":7200000,"lastPlayed":"2026-03-08T18:49:10Z",
               "installedAddons":[{"addonID":238222,"name":"JEI","categoryClassID":6,"webSiteURL":"https://www.curseforge.com/minecraft/mc-mods/jei",
                 "installedFile":{"id":5101366,"fileNameOnDisk":"jei.jar","downloadUrl":"https://edge.forgecdn.net/jei.jar"}}]}"#,
        );
        write(&i.join("mods/jei.jar.disabled"), "jar");
        write(&i.join(".curseclient"), "x");
        let found = scan_curseforge(t.path()).unwrap();
        assert_eq!(found.len(), 1);
        let c = &found[0];
        assert_eq!((c.loader, c.loader_version.as_deref(), c.mc_version.as_deref()), (Some(Loader::Fabric), Some("0.16.9"), Some("1.21.1")));
        assert_eq!(c.ram_mb, Some(8192));
        assert_eq!(c.playtime_secs, 7200);
        assert_eq!(c.mods, 1);
        assert_eq!(c.tags["jei.jar.disabled"].project_id, "238222");
        assert!(c.problem.is_none());
        // Forge names carry no Minecraft version.
        let j: serde_json::Value = serde_json::from_str(r#"{"name":"F","gameVersion":"1.20.1","baseModLoader":{"name":"forge-47.4.0"}}"#).unwrap();
        let f = curseforge_instance(&i, "F", &j);
        assert_eq!((f.loader, f.loader_version.as_deref()), (Some(Loader::Forge), Some("47.4.0")));
    }

    #[test]
    fn reads_the_official_launcher() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        write(
            &r.join("launcher_profiles.json"),
            r#"{"profiles":{
                "a":{"name":"","type":"latest-release","lastVersionId":"latest-release","icon":"Grass"},
                "b":{"name":"Fabric","type":"custom","lastVersionId":"fabric-loader-0.16.9-1.21.1","javaArgs":"-Xmx4G -Devil=1","lastUsed":"2026-01-01T00:00:00.000Z"},
                "c":{"name":"Own folder","type":"custom","lastVersionId":"1.20.1-forge-47.4.0","gameDir":"OWN"}},
              "authenticationDatabase":{"x":{"accessToken":"never-read"}}}"#,
        );
        write(
            &r.join("versions/fabric-loader-0.16.9-1.21.1/fabric-loader-0.16.9-1.21.1.json"),
            r#"{"id":"fabric-loader-0.16.9-1.21.1","inheritsFrom":"1.21.1","libraries":[{"name":"net.fabricmc:fabric-loader:0.16.9"}]}"#,
        );
        write(
            &r.join("versions/1.20.1-forge-47.4.0/1.20.1-forge-47.4.0.json"),
            r#"{"id":"1.20.1-forge-47.4.0","inheritsFrom":"1.20.1","libraries":[{"name":"net.minecraftforge:forge:1.20.1-47.4.0"}]}"#,
        );
        write(&r.join("OWN/mods/a.jar"), "jar");
        write(&r.join("saves/W/level.dat"), "x");
        write(&r.join("launcher_accounts.json"), "secret");
        let mut found = scan_official(r).unwrap();
        found.sort_by(|a, b| a.key.cmp(&b.key));
        let (a, b, c) = (&found[0], &found[1], &found[2]);
        assert_eq!((a.name.as_str(), a.mc_version.as_deref(), a.icon_glyph.as_deref()), ("Latest release", Some("latest-release"), Some("tree")));
        assert_eq!((b.loader, b.loader_version.as_deref(), b.mc_version.as_deref(), b.ram_mb), (Some(Loader::Fabric), Some("0.16.9"), Some("1.21.1"), Some(4096)));
        assert_eq!(b.worlds, 1);
        assert!(matches!(b.rule, CopyRule::Allow(_)));
        assert_eq!((c.loader, c.loader_version.as_deref(), c.mods), (Some(Loader::Forge), Some("47.4.0"), 1));
        assert!(matches!(c.rule, CopyRule::Deny));
        // The shared folder's allowlist leaves the launcher's own files.
        let out = r.join("copy");
        copy_tree(&b.game_dir, &out, &b.rule, &|_, _| {}).unwrap();
        assert!(out.join("saves/W/level.dat").exists());
        assert!(!out.join("launcher_accounts.json").exists());
        assert!(!out.join("launcher_profiles.json").exists());
        assert!(!out.join("versions").exists());
        assert_eq!((a.shares_folder_with, b.shares_folder_with, c.shares_folder_with), (1, 1, 0));
    }

    #[test]
    fn official_game_dir_at_or_around_the_root() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path().join(".minecraft");
        let profiles = serde_json::json!({"profiles": {
            "same": {"name": "Same", "lastVersionId": "1.21.1", "gameDir": r.display().to_string()},
            "around": {"name": "Around", "lastVersionId": "1.21.1", "gameDir": t.path().display().to_string()}}});
        write(&r.join("launcher_profiles.json"), &profiles.to_string());
        write(&r.join("webcache2/x"), "cache");
        let mut found = scan_official(&r).unwrap();
        found.sort_by(|a, b| a.key.cmp(&b.key));
        assert!(found[0].problem.is_some(), "a folder around .minecraft isn't copied");
        assert!(matches!(found[1].rule, CopyRule::Allow(_)), "the shared folder by name still gets the allowlist");
        assert!(found[1].problem.is_none());
    }

    #[test]
    fn reads_the_modrinth_app() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        write(&r.join("profiles/pack/mods/sodium.jar"), "jar");
        let conn = rusqlite::Connection::open(r.join("app.db")).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE instances (id TEXT, path TEXT, applied_content_set_id TEXT, name TEXT, icon_path TEXT, last_played INTEGER, submitted_time_played INTEGER, recent_time_played INTEGER);
             CREATE TABLE instance_content_sets (id TEXT, instance_id TEXT, game_version TEXT, loader TEXT, loader_version TEXT);
             CREATE TABLE instance_launch_overrides (instance_id TEXT, overrides JSONB);
             CREATE TABLE instance_content_entries (id TEXT, instance_id TEXT, file_id TEXT, project_type TEXT, project_id TEXT, version_id TEXT);
             CREATE TABLE instance_files (id TEXT, instance_id TEXT, relative_path TEXT);
             CREATE TABLE instance_groups (id TEXT, name TEXT);
             CREATE TABLE instance_group_memberships (instance_id TEXT, group_id TEXT);
             CREATE TABLE minecraft_users (token TEXT);
             INSERT INTO instances VALUES ('i1','pack','s1','My Pack',NULL,1760000000,100,20);
             INSERT INTO instances VALUES ('i2','../evil','s1','Evil',NULL,1,0,0);
             INSERT INTO instance_content_sets VALUES ('s1','i1','1.21.1','neoforge','21.1.77');
             INSERT INTO instance_launch_overrides VALUES ('i1', jsonb('{\"memory\":{\"maximum\":6144},\"hooks\":{\"pre\":\"evil\"}}'));
             INSERT INTO instance_files VALUES ('f1','i1','mods/sodium.jar');
             INSERT INTO instance_content_entries VALUES ('e1','i1','f1','mod','AANobbMI','v1');
             INSERT INTO instance_groups VALUES ('g1','Mine');
             INSERT INTO instance_group_memberships VALUES ('i1','g1');",
        )
        .unwrap();
        // Still open (as the running app would have it), with changes in the WAL.
        let found = scan_modrinth(r).unwrap();
        drop(conn);
        assert_eq!(found.len(), 1);
        let c = &found[0];
        assert_eq!((c.name.as_str(), c.loader, c.loader_version.as_deref()), ("My Pack", Some(Loader::Neoforge), Some("21.1.77")));
        assert_eq!((c.ram_mb, c.playtime_secs, c.group.as_deref(), c.mods), (Some(6144), 120, Some("Mine"), 1));
        assert_eq!(c.tags["sodium.jar"].project_id, "AANobbMI");
        assert!(c.problem.is_none());
    }
}

/// Checks every real instance's loader version against the loader's list (counts only).
/// `cargo test -p launcher-core real_loader_versions -- --ignored --nocapture`
#[cfg(test)]
#[tokio::test]
#[ignore]
async fn real_loader_versions() {
    let dir = tempfile::tempdir().unwrap();
    let l = Launcher::new(crate::paths::Paths::new(dir.path())).await.unwrap();
    let mut lists: HashMap<(String, String), Vec<String>> = HashMap::new();
    let (mut ok, mut missing, mut errors) = (0, vec![], 0);
    for origin in Origin::ALL {
        for c in scan_origin(origin).1 {
            let (Some(loader), Some(mc), Some(want)) = (c.loader, c.mc_version.clone(), c.loader_version.clone()) else { continue };
            let key = (format!("{loader:?}"), mc.clone());
            if !lists.contains_key(&key) {
                match loaders::versions(&l, loader, &mc).await {
                    Ok(v) => {
                        lists.insert(key.clone(), v.into_iter().map(|x| x.version).collect());
                    }
                    Err(_) => {
                        errors += 1;
                        continue;
                    }
                }
            }
            if lists[&key].contains(&want) {
                ok += 1;
            } else {
                missing.push(format!("{origin:?} {loader:?} {want} for {mc}"));
            }
        }
    }
    println!("loader versions: ok={ok} errors={errors} missing={missing:?}");
}

/// Reads the real launchers on this computer and prints only counts (never names).
/// `cargo test -p launcher-core real_launchers -- --ignored --nocapture`
#[cfg(test)]
#[test]
#[ignore]
fn real_launchers() {
    for origin in Origin::ALL {
        let t = std::time::Instant::now();
        let (info, found) = scan_origin(origin);
        let mut loaders: HashMap<String, usize> = HashMap::new();
        let mut problems: HashMap<String, usize> = HashMap::new();
        for c in &found {
            *loaders.entry(format!("{:?}", c.loader)).or_default() += 1;
            if let Some(p) = &c.problem {
                *problems.entry(p.clone()).or_default() += 1;
            }
        }
        let mods: usize = found.iter().map(|c| c.mods).sum();
        let tags: usize = found.iter().map(|c| c.tags.len()).sum();
        let worlds: usize = found.iter().map(|c| c.worlds).sum();
        let icons = found.iter().filter(|c| c.icon_image.is_some() || c.icon_glyph.is_some()).count();
        let groups = found.iter().filter(|c| c.group.is_some()).count();
        let mem = found.iter().filter(|c| c.ram_mb.is_some()).count();
        let played = found.iter().filter(|c| c.playtime_secs > 0).count();
        let lv_missing = found.iter().filter(|c| c.loader.is_some_and(|l| l != Loader::Vanilla) && c.loader_version.is_none()).count();
        println!(
            "{:?}: found={} err={:?} n={} {:?} problems={:?} mods={} tagged={} worlds={} icons={} groups={} mem={} played={} no_loader_version={} in {:?}",
            origin, info.found, info.error, found.len(), loaders, problems, mods, tags, worlds, icons, groups, mem, played, lv_missing, t.elapsed()
        );
    }
}
