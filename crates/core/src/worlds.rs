//! An instance's worlds (`saves/`): listed with what their `level.dat` says,
//! backed up to zip files in `instances/<id>/backups/<world folder>/`, and
//! restored as copies next to the original.
//!
//! Backups live outside the game folder so the game never sees them, and are
//! kept per world folder, so backups of a world that was deleted or renamed
//! still show up (and can be restored).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;

use crate::{instances, launch, nbt, paths, Launcher};

/// World icons bigger than this aren't sent to the UI.
const ICON_MAX: u64 = 256 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct World {
    /// The folder in `saves/`; the world's id here.
    pub folder: String,
    /// The name shown in the game (falls back to the folder).
    pub name: String,
    /// survival, creative, adventure or spectator.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    pub hardcore: bool,
    /// The Minecraft version that last saved it (1.9 and newer record this).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Unix seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_played: Option<u64>,
    pub size: u64,
    /// `icon.png` as a data URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// `level.dat` couldn't be read (the world is still listed).
    pub unreadable: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Backup {
    pub file: String,
    pub size: u64,
    /// Unix seconds when it was made.
    pub created: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Worlds {
    pub worlds: Vec<World>,
    /// World folder → its backups, newest first. Includes folders with no world any more.
    pub backups: BTreeMap<String, Vec<Backup>>,
    pub saves_dir: PathBuf,
    pub backups_dir: PathBuf,
}

pub fn saves_dir(l: &Launcher, instance_id: &str) -> PathBuf {
    l.paths.game_dir(instance_id).join("saves")
}

pub fn backups_dir(l: &Launcher, instance_id: &str) -> PathBuf {
    l.paths.instance_dir(instance_id).join("backups")
}

/// A single file or folder name: no separators, no `..`.
fn one_name(s: &str) -> Result<&str> {
    if s.is_empty() || s.contains(['/', '\\']) || s.starts_with('.') {
        bail!("invalid name {s:?}");
    }
    paths::safe_join(Path::new(""), s)?;
    Ok(s)
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(true)
}

pub async fn list(l: &Launcher, instance_id: &str) -> Result<Worlds> {
    instances::get(l, instance_id).await?;
    let saves = saves_dir(l, instance_id);
    let backups = backups_dir(l, instance_id);
    let (s2, b2) = (saves.clone(), backups.clone());
    let (worlds, backups_map) = tokio::task::spawn_blocking(move || (read_worlds(&s2), read_backups(&b2))).await?;
    Ok(Worlds { worlds, backups: backups_map, saves_dir: saves, backups_dir: backups })
}

fn read_worlds(saves: &Path) -> Vec<World> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(saves) else { return out };
    for e in rd.flatten() {
        let path = e.path();
        let folder = e.file_name().to_string_lossy().to_string();
        if folder.starts_with('.') || is_link(&path) || !path.is_dir() || !path.join("level.dat").is_file() {
            continue;
        }
        let mut w = World {
            name: folder.clone(),
            folder,
            mode: None,
            hardcore: false,
            version: None,
            last_played: None,
            size: dir_size(&path),
            icon: None,
            unreadable: false,
        };
        match read_level(&path.join("level.dat")) {
            Ok(info) => {
                if let Some(n) = info.name.filter(|n| !n.trim().is_empty()) {
                    w.name = n;
                }
                w.mode = info.mode;
                w.hardcore = info.hardcore;
                w.version = info.version;
                w.last_played = info.last_played;
            }
            Err(_) => w.unreadable = true,
        }
        let icon = path.join("icon.png");
        if std::fs::metadata(&icon).map(|m| m.len() <= ICON_MAX).unwrap_or(false) {
            if let Ok(b) = std::fs::read(&icon) {
                if b.starts_with(b"\x89PNG") {
                    w.icon = Some(format!("data:image/png;base64,{}", crate::scene::base64(&b)));
                }
            }
        }
        out.push(w);
    }
    // Most recently played first, like the game's list.
    out.sort_by(|a, b| b.last_played.cmp(&a.last_played).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

#[derive(Debug, Default, PartialEq)]
struct LevelInfo {
    name: Option<String>,
    mode: Option<String>,
    hardcore: bool,
    version: Option<String>,
    last_played: Option<u64>,
}

fn read_level_tag(file: &Path) -> Result<nbt::Tag> {
    let raw = std::fs::read(file)?;
    let mut bytes = vec![];
    if raw.starts_with(&[0x1f, 0x8b]) {
        flate2::read::GzDecoder::new(&raw[..]).read_to_end(&mut bytes)?;
    } else {
        bytes = raw;
    }
    nbt::read(&bytes)
}

fn read_level(file: &Path) -> Result<LevelInfo> {
    let root = read_level_tag(file)?;
    let data = root.get("Data").ok_or_else(|| anyhow!("no Data in level.dat"))?;
    Ok(LevelInfo {
        name: data.get("LevelName").and_then(|t| t.as_str()).map(str::to_string),
        mode: data.get("GameType").and_then(|t| t.as_i64()).and_then(|m| match m {
            0 => Some("survival".to_string()),
            1 => Some("creative".to_string()),
            2 => Some("adventure".to_string()),
            3 => Some("spectator".to_string()),
            _ => None,
        }),
        hardcore: data.get("hardcore").and_then(|t| t.as_i64()).unwrap_or(0) != 0,
        version: data.get("Version").and_then(|v| v.get("Name")).and_then(|t| t.as_str()).map(str::to_string),
        last_played: data.get("LastPlayed").and_then(|t| t.as_i64()).filter(|&ms| ms > 0).map(|ms| ms as u64 / 1000),
    })
}

fn read_backups(dir: &Path) -> BTreeMap<String, Vec<Backup>> {
    let mut out = BTreeMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let folder = e.file_name().to_string_lossy().to_string();
        if folder.starts_with('.') || is_link(&e.path()) || !e.path().is_dir() {
            continue;
        }
        let mut list = vec![];
        if let Ok(files) = std::fs::read_dir(e.path()) {
            for f in files.flatten() {
                let file = f.file_name().to_string_lossy().to_string();
                let Ok(m) = f.metadata() else { continue };
                if !m.is_file() || !file.to_lowercase().ends_with(".zip") || file.starts_with('.') {
                    continue;
                }
                let created = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
                list.push(Backup { file, size: m.len(), created });
            }
        }
        if !list.is_empty() {
            list.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| b.file.cmp(&a.file)));
            out.insert(folder, list);
        }
    }
    out
}

/// Bytes in a folder, not following links or junctions.
fn dir_size(p: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else { return 0 };
    if m.file_type().is_symlink() {
        return 0;
    }
    if m.is_file() {
        return m.len();
    }
    std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| dir_size(&e.path())).sum()).unwrap_or(0)
}

/// Holds the instance's game slot while a backup or restore runs, so Play
/// (and mod changes) wait. No "process started" event: nothing is playing.
struct Busy<'a> {
    l: &'a Launcher,
    source: String,
}

impl<'a> Busy<'a> {
    async fn take(l: &'a Launcher, instance_id: &str, what: &str) -> Result<Busy<'a>> {
        let source = launch::game_source(instance_id);
        if l.processes.claim(&source).await.is_none() {
            bail!("Close the game before {what}. If it isn't running, wait for the other backup or restore to finish.");
        }
        Ok(Busy { l, source })
    }
    async fn done(self) {
        self.l.processes.release(&self.source).await;
    }
}

/// Zip a world into `backups/<folder>/<date>.zip`.
pub async fn backup(l: &Launcher, instance_id: &str, folder: &str) -> Result<Backup> {
    instances::get(l, instance_id).await?;
    let folder = one_name(folder)?.to_string();
    let src = saves_dir(l, instance_id).join(&folder);
    if is_link(&src) || !src.join("level.dat").is_file() {
        bail!("There's no world named {folder}");
    }
    let busy = Busy::take(l, instance_id, "backing up a world").await?;
    let dest_dir = backups_dir(l, instance_id).join(&folder);
    let l2 = l.clone();
    let r = tokio::task::spawn_blocking(move || -> Result<Backup> {
        std::fs::create_dir_all(&dest_dir)?;
        let stamp = utc_stamp(now());
        let mut name = format!("{stamp}.zip");
        let mut n = 2;
        while dest_dir.join(&name).exists() {
            name = format!("{stamp} ({n}).zip");
            n += 1;
        }
        // Written under a dot name first, so a half-made backup is never listed.
        let tmp = dest_dir.join(format!(".{name}.part"));
        let res = zip_world(&l2, &src, &tmp, &folder);
        if let Err(e) = res {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        let dest = dest_dir.join(&name);
        std::fs::rename(&tmp, &dest)?;
        let size = std::fs::metadata(&dest)?.len();
        Ok(Backup { file: name, size, created: now() })
    })
    .await
    .map_err(anyhow::Error::from)
    .and_then(|r| r);
    busy.done().await;
    if r.is_ok() {
        l.progress("worlds", 1, 1, "Backup done");
    }
    r
}

fn zip_world(l: &Launcher, src: &Path, out: &Path, label: &str) -> Result<()> {
    let mut files = vec![];
    collect_files(src, src, &mut files)?;
    let total: u64 = files.iter().map(|(_, _, size)| size).sum::<u64>().max(1);
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(std::fs::File::create(out)?));
    let mut done = 0u64;
    let mut last_pct = u64::MAX;
    let mut buf = vec![0u8; 1 << 20];
    for (path, rel, size) in files {
        // Region and data files are already compressed: storing them is much faster.
        let stored = rel.ends_with(".mca") || rel.ends_with(".mcc") || rel.ends_with(".dat") || rel.ends_with(".png") || rel.ends_with(".dat_old");
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(if stored { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated })
            .compression_level(if stored { None } else { Some(1) })
            .large_file(size >= u32::MAX as u64);
        zip.start_file(&rel, opts)?;
        let mut f = std::fs::File::open(&path).with_context(|| format!("reading {rel}"))?;
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            zip.write_all(&buf[..n])?;
            done += n as u64;
            let pct = done * 100 / total;
            if pct != last_pct {
                last_pct = pct;
                l.progress("worlds", done, total, format!("Backing up {label}"));
            }
        }
    }
    zip.finish()?.flush()?;
    Ok(())
}

/// Files under `dir` as (path, zip name with `/`, size). Skips links, junctions and the game's lock file.
fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, String, u64)>) -> Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        let m = std::fs::symlink_metadata(&p)?;
        if m.file_type().is_symlink() {
            continue;
        }
        if m.is_dir() {
            collect_files(root, &p, out)?;
        } else if m.is_file() {
            let rel = p.strip_prefix(root)?.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
            if rel == "session.lock" {
                continue;
            }
            out.push((p, rel, m.len()));
        }
    }
    Ok(())
}

/// Unpack a backup into a new world next to the others, named "<name> (restored <date>)".
/// Returns the new world's folder.
pub async fn restore(l: &Launcher, instance_id: &str, folder: &str, file: &str) -> Result<String> {
    instances::get(l, instance_id).await?;
    let folder = one_name(folder)?.to_string();
    let file = one_name(file)?.to_string();
    let zip_path = backups_dir(l, instance_id).join(&folder).join(&file);
    if !file.to_lowercase().ends_with(".zip") || !zip_path.is_file() {
        bail!("There's no backup named {file}");
    }
    let busy = Busy::take(l, instance_id, "restoring a world").await?;
    let saves = saves_dir(l, instance_id);
    let r = tokio::task::spawn_blocking(move || -> Result<String> {
        std::fs::create_dir_all(&saves)?;
        let created = std::fs::metadata(&zip_path)?.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or_else(now);
        let date = utc_stamp(created)[..10].to_string();
        let mut new_folder = format!("{folder} (restored {date})");
        let mut n = 2;
        while saves.join(&new_folder).exists() {
            new_folder = format!("{folder} (restored {date}, {n})");
            n += 1;
        }
        let tmp = saves.join(format!(".restoring-{}", uuid::Uuid::new_v4().simple()));
        if let Err(e) = unzip(&zip_path, &tmp) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
        if !tmp.join("level.dat").is_file() {
            let _ = std::fs::remove_dir_all(&tmp);
            bail!("{file} doesn't contain a world (no level.dat)");
        }
        // Best effort: give it a name that tells it apart in the game's list.
        let _ = rename_level(&tmp.join("level.dat"), &date);
        std::fs::rename(&tmp, saves.join(&new_folder))?;
        Ok(new_folder)
    })
    .await
    .map_err(anyhow::Error::from)
    .and_then(|r| r);
    busy.done().await;
    r
}

fn unzip(zip_path: &Path, dest: &Path) -> Result<()> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(zip_path)?).context("opening the backup")?;
    std::fs::create_dir_all(dest)?;
    for i in 0..z.len() {
        let mut entry = z.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else { bail!("The backup has an unsafe file name: {}", entry.name()) };
        let out = dest.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut f = std::fs::File::create(&out)?;
        std::io::copy(&mut entry, &mut f)?;
    }
    Ok(())
}

fn rename_level(level_dat: &Path, date: &str) -> Result<()> {
    let mut root = read_level_tag(level_dat)?;
    let data = root.get_mut("Data").ok_or_else(|| anyhow!("no Data"))?;
    let name = data.get("LevelName").and_then(|t| t.as_str()).unwrap_or("World").to_string();
    data.set("LevelName", nbt::Tag::String(format!("{name} (restored {date})")));
    let bytes = nbt::write(&root)?;
    let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
    gz.write_all(&bytes)?;
    std::fs::write(level_dat, gz.finish()?)?;
    Ok(())
}

pub async fn delete_backup(l: &Launcher, instance_id: &str, folder: &str, file: &str) -> Result<()> {
    instances::get(l, instance_id).await?;
    let dir = backups_dir(l, instance_id).join(one_name(folder)?);
    let path = dir.join(one_name(file)?);
    if !file.to_lowercase().ends_with(".zip") || !path.is_file() {
        bail!("There's no backup named {file}");
    }
    tokio::fs::remove_file(&path).await?;
    // Drop the world's backup folder once it's empty.
    let _ = tokio::fs::remove_dir(&dir).await;
    Ok(())
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// "2026-12-04 15-30-12" (UTC), safe in file names.
fn utc_stamp(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02} {:02}-{:02}-{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::NewInstance;
    use crate::loaders::Loader;
    use crate::Paths;
    use nbt::Tag;

    fn level_dat(name: &str) -> Vec<u8> {
        let root = Tag::Compound(vec![(
            "Data".into(),
            Tag::Compound(vec![
                ("LevelName".into(), Tag::String(name.into())),
                ("GameType".into(), Tag::Int(1)),
                ("hardcore".into(), Tag::Byte(0)),
                ("LastPlayed".into(), Tag::Long(1_764_000_000_000)),
                ("Version".into(), Tag::Compound(vec![("Name".into(), Tag::String("1.21.1".into()))])),
            ]),
        )]);
        let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
        gz.write_all(&nbt::write(&root).unwrap()).unwrap();
        gz.finish().unwrap()
    }

    async fn setup() -> (tempfile::TempDir, Launcher, String) {
        let tmp = tempfile::tempdir().unwrap();
        let l = Launcher::new(Paths::new(tmp.path())).await.unwrap();
        let inst = instances::create(
            &l,
            NewInstance { name: Some("W".into()), mc_version: "1.21.1".into(), loader: Loader::Vanilla, loader_version: None, ram_mb: None },
        )
        .await
        .unwrap();
        let w = saves_dir(&l, &inst.id).join("New World");
        std::fs::create_dir_all(w.join("region")).unwrap();
        std::fs::write(w.join("level.dat"), level_dat("My Base")).unwrap();
        std::fs::write(w.join("region/r.0.0.mca"), vec![7u8; 300_000]).unwrap();
        std::fs::write(w.join("session.lock"), b"x").unwrap();
        // Not a world: no level.dat.
        std::fs::create_dir_all(saves_dir(&l, &inst.id).join("junk")).unwrap();
        (tmp, l, inst.id)
    }

    #[tokio::test]
    async fn lists_backs_up_and_restores() {
        let (_tmp, l, id) = setup().await;
        let ws = list(&l, &id).await.unwrap();
        assert_eq!(ws.worlds.len(), 1);
        let w = &ws.worlds[0];
        assert_eq!((w.folder.as_str(), w.name.as_str(), w.mode.as_deref(), w.version.as_deref()), ("New World", "My Base", Some("creative"), Some("1.21.1")));
        assert_eq!(w.last_played, Some(1_764_000_000));
        assert!(w.size > 300_000);

        let b = backup(&l, &id, "New World").await.unwrap();
        assert!(b.file.ends_with(".zip") && b.size > 0);
        let ws = list(&l, &id).await.unwrap();
        assert_eq!(ws.backups["New World"].len(), 1);

        let restored = restore(&l, &id, "New World", &b.file).await.unwrap();
        assert!(restored.starts_with("New World (restored "), "{restored}");
        let dir = saves_dir(&l, &id).join(&restored);
        assert_eq!(std::fs::read(dir.join("region/r.0.0.mca")).unwrap(), vec![7u8; 300_000]);
        assert!(!dir.join("session.lock").exists());
        let names: Vec<_> = list(&l, &id).await.unwrap().worlds.into_iter().map(|w| w.name).collect();
        assert!(names.iter().any(|n| n.starts_with("My Base (restored ")), "{names:?}");
        // No temp folders left behind.
        assert!(std::fs::read_dir(saves_dir(&l, &id)).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with('.')));

        delete_backup(&l, &id, "New World", &b.file).await.unwrap();
        assert!(list(&l, &id).await.unwrap().backups.is_empty());
    }

    #[tokio::test]
    async fn keeps_backups_of_deleted_worlds() {
        let (_tmp, l, id) = setup().await;
        let b = backup(&l, &id, "New World").await.unwrap();
        std::fs::remove_dir_all(saves_dir(&l, &id).join("New World")).unwrap();
        let ws = list(&l, &id).await.unwrap();
        assert!(ws.worlds.is_empty());
        assert_eq!(ws.backups["New World"][0].file, b.file);
        let restored = restore(&l, &id, "New World", &b.file).await.unwrap();
        assert!(saves_dir(&l, &id).join(restored).join("level.dat").is_file());
    }

    #[tokio::test]
    async fn refuses_while_the_game_runs_and_bad_names() {
        let (_tmp, l, id) = setup().await;
        let source = launch::game_source(&id);
        let _held = l.processes.claim(&source).await.unwrap();
        assert!(backup(&l, &id, "New World").await.unwrap_err().to_string().contains("Close the game"));
        l.processes.release(&source).await;
        assert!(backup(&l, &id, "../New World").await.is_err());
        assert!(backup(&l, &id, "junk").await.is_err());
        assert!(restore(&l, &id, "New World", "..\\x.zip").await.is_err());
        // The slot is free again afterwards.
        backup(&l, &id, "New World").await.unwrap();
        assert!(!l.processes.is_running(&source).await);
    }

    #[tokio::test]
    async fn rejects_zip_slip() {
        let (_tmp, l, id) = setup().await;
        let dir = backups_dir(&l, &id).join("New World");
        std::fs::create_dir_all(&dir).unwrap();
        let mut z = zip::ZipWriter::new(std::fs::File::create(dir.join("evil.zip")).unwrap());
        z.start_file("../../escaped.txt", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(b"x").unwrap();
        z.finish().unwrap();
        assert!(restore(&l, &id, "New World", "evil.zip").await.is_err());
        assert!(!saves_dir(&l, &id).parent().unwrap().join("escaped.txt").exists());
        assert!(std::fs::read_dir(saves_dir(&l, &id)).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with('.')));
    }

    #[test]
    fn stamps() {
        assert_eq!(utc_stamp(0), "1970-01-01 00-00-00");
        assert_eq!(utc_stamp(1_764_855_012), "2025-12-04 13-30-12");
        assert_eq!(utc_stamp(951_782_400), "2000-02-29 00-00-00");
    }

    /// A world bigger than 4 GB (zip64) backs up and restores. Uses a sparse file, so
    /// it takes no space until restored (then about 4.3 GB, removed at the end).
    ///   cargo test -p launcher-core big_world -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn big_world_round_trip() {
        let (_tmp, l, id) = setup().await;
        let big = saves_dir(&l, &id).join("New World").join("big.bin");
        std::fs::File::create(&big).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("fsutil").args(["sparse", "setflag"]).arg(&big).status().unwrap().success());
        let len = (4u64 << 30) + 300 * 1024 * 1024;
        std::fs::OpenOptions::new().write(true).open(&big).unwrap().set_len(len).unwrap();
        let t = std::time::Instant::now();
        let b = backup(&l, &id, "New World").await.unwrap();
        println!("backup {} bytes in {:?}", b.size, t.elapsed());
        let t = std::time::Instant::now();
        let restored = restore(&l, &id, "New World", &b.file).await.unwrap();
        let got = std::fs::metadata(saves_dir(&l, &id).join(&restored).join("big.bin")).unwrap().len();
        println!("restore in {:?}", t.elapsed());
        assert_eq!(got, len);
        std::fs::remove_dir_all(saves_dir(&l, &id).join(&restored)).unwrap();
    }

    /// Reads real `level.dat` files (read-only) and prints which fields were found, never names.
    ///   MIO_LEVEL_DATS="path1;path2" cargo test -p launcher-core real_level_dats -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_level_dats() {
        let files = std::env::var("MIO_LEVEL_DATS").expect("set MIO_LEVEL_DATS");
        for (i, f) in files.split(';').filter(|f| !f.is_empty()).enumerate() {
            match read_level(Path::new(f)) {
                Ok(info) => println!(
                    "#{i}: name={} mode={:?} hardcore={} version={:?} last_played={}",
                    info.name.is_some(),
                    info.mode,
                    info.hardcore,
                    info.version,
                    info.last_played.is_some()
                ),
                Err(e) => println!("#{i}: unreadable: {e}"),
            }
        }
    }
}
