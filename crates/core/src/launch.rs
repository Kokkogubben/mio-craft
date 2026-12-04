//! Building the Java command line and starting the game.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};

use crate::auth::Account;
use crate::mojang::{rules_allow_with, Argument, VersionJson};
use crate::{auth, http, instances, java, mojang, platform, process, Launcher};

pub struct LaunchPlan {
    pub java: PathBuf,
    pub args: Vec<String>,
    pub game_dir: PathBuf,
}

/// Substitute `${name}` placeholders. Unknown names are left as-is.
pub fn substitute(s: &str, vars: &HashMap<&str, String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end) => {
                let key = &after[..end];
                match vars.get(key) {
                    Some(v) => out.push_str(v),
                    None => {
                        out.push_str("${");
                        out.push_str(key);
                        out.push('}');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn expand(args: &[Argument], vars: &HashMap<&str, String>, features: &[&str]) -> Vec<String> {
    let mut out = vec![];
    for a in args {
        match a {
            Argument::Plain(s) => out.push(substitute(s, vars)),
            Argument::Ruled { rules, value } => {
                if rules_allow_with(&Some(rules.clone()), features) {
                    out.extend(value.to_vec().iter().map(|s| substitute(s, vars)));
                }
            }
        }
    }
    out
}

fn extract_natives(v: &VersionJson, libs: &Path, natives_dir: &Path) -> Result<()> {
    let _ = std::fs::remove_dir_all(natives_dir);
    std::fs::create_dir_all(natives_dir)?;
    for lib in &v.libraries {
        if let Some(d) = lib.natives_download(libs) {
            http::extract_zip(&d.path, natives_dir, |n| !n.starts_with("META-INF/"), false)
                .with_context(|| format!("extracting natives from {}", d.path.display()))?;
        }
    }
    Ok(())
}

/// Does this version's launch arguments offer joining a server with Quick Play (1.20+)?
fn has_quick_play(v: &VersionJson) -> bool {
    has_feature(v, "is_quick_play_multiplayer")
}

/// Does one of the version's game arguments depend on this launcher feature?
fn has_feature(v: &VersionJson, feature: &str) -> bool {
    v.arguments.as_ref().is_some_and(|a| {
        a.game.iter().any(|x| match x {
            Argument::Ruled { rules, .. } => rules.iter().any(|r| r.features.as_ref().is_some_and(|f| f.contains_key(feature))),
            _ => false,
        })
    })
}

/// The game arguments for the instance's window: fullscreen, or a size through the
/// version's own resolution arguments where it has them.
fn window(v: &VersionJson, o: &instances::LaunchOptions, vars: &mut HashMap<&str, String>) -> (Vec<&'static str>, Vec<String>) {
    if o.fullscreen {
        return (vec![], vec!["--fullscreen".into()]);
    }
    let (Some(w), Some(h)) = (o.width, o.height) else { return (vec![], vec![]) };
    if has_feature(v, "has_custom_resolution") {
        vars.insert("resolution_width", w.to_string());
        vars.insert("resolution_height", h.to_string());
        (vec!["has_custom_resolution"], vec![])
    } else {
        (vec![], vec!["--width".into(), w.to_string(), "--height".into(), h.to_string()])
    }
}

/// Run the instance's command before launch, with its output in the Console. The game
/// starts only if it succeeds. It counts as the instance running while it runs, so
/// Stop cancels it and nothing else (a second launch, mod changes) starts meanwhile.
pub(crate) async fn before_launch(l: &Launcher, inst: &instances::Instance, command: &str, java: &std::path::Path) -> Result<()> {
    let source = game_source(&inst.id);
    let Some(stop) = l.processes.claim(&source).await else { anyhow::bail!("{} is already running", inst.name) };
    l.emit(crate::Event::ProcessStarted { source: source.clone() });
    let r = run_before_launch(l, inst, command, java, stop).await;
    l.processes.release(&source).await;
    if r.is_err() {
        l.emit(crate::Event::ProcessExited { source, code: None });
    }
    r
}

async fn run_before_launch(l: &Launcher, inst: &instances::Instance, command: &str, java: &std::path::Path, stop: tokio::sync::oneshot::Receiver<()>) -> Result<()> {
    use tokio::io::AsyncBufReadExt;
    let source = game_source(&inst.id);
    let say = |line: String| l.emit(crate::Event::Log { source: source.clone(), line });
    say(format!("[MioCraft] Running the command before launch: {command}"));
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("cmd");
        // /S: the command line is everything between the outer quotes, as typed.
        c.args(["/D", "/S", "/C"]).raw_arg(format!("\"{command}\""));
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    let game_dir = l.paths.game_dir(&inst.id);
    tokio::fs::create_dir_all(&game_dir).await?;
    cmd.current_dir(&game_dir)
        .envs(inst.launch.env.iter().map(|e| (&e.name, &e.value)))
        .env("INST_ID", &inst.id)
        .env("INST_NAME", &inst.name)
        .env("INST_DIR", l.paths.instance_dir(&inst.id))
        .env("INST_MC_DIR", &game_dir)
        .env("INST_JAVA", java)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    process::hide_window(&mut cmd);
    // Its own process group, so stopping it also stops what it started.
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| anyhow!("Couldn't run the command before launch: {e}"))?;
    let mut readers = vec![];
    let outs: Vec<Box<dyn tokio::io::AsyncRead + Unpin + Send>> = vec![Box::new(child.stdout.take().unwrap()), Box::new(child.stderr.take().unwrap())];
    for r in outs {
        let (l, source) = (l.clone(), source.clone());
        readers.push(tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(r).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                l.emit(crate::Event::Log { source: source.clone(), line });
            }
        }));
    }
    let status = tokio::select! {
        s = child.wait() => s?,
        _ = stop => {
            process::kill_tree(&mut child).await;
            anyhow::bail!("The command before launch was stopped, so the game wasn't started.");
        }
        _ = tokio::time::sleep(std::time::Duration::from_secs(10 * 60)) => {
            process::kill_tree(&mut child).await;
            anyhow::bail!("The command before launch took longer than 10 minutes and was stopped. The game wasn't started.");
        }
    };
    // Something it left running in the background can keep its output open: read
    // what's there, but don't wait for that.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    for r in readers {
        let abort = r.abort_handle();
        if tokio::time::timeout_at(deadline, r).await.is_err() {
            abort.abort();
        }
    }
    if !status.success() {
        let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "none".into());
        anyhow::bail!("The command before launch failed (exit code {code}), so the game wasn't started. Its output is in the Console.");
    }
    Ok(())
}

/// The game arguments that join `server` straight away: Quick Play where the
/// version has it, otherwise the older `--server` and `--port`.
fn join_server(v: &VersionJson, server: &str, vars: &mut HashMap<&str, String>) -> (Vec<&'static str>, Vec<String>) {
    if has_quick_play(v) {
        vars.insert("quickPlayMultiplayer", server.to_string());
        (vec!["is_quick_play_multiplayer"], vec![])
    } else {
        let (host, port) = crate::servers::split_address(server);
        (vec![], vec!["--server".into(), host, "--port".into(), port.to_string()])
    }
}

pub async fn plan(
    l: &Launcher,
    inst: &instances::Instance,
    account: &Account,
    server: Option<&str>,
) -> Result<LaunchPlan> {
    let version_id = inst
        .version_id
        .clone()
        .ok_or_else(|| anyhow!("instance is not installed yet"))?;
    let (v, root_id) = mojang::resolve(l, &version_id).await?;
    let libs = l.paths.libraries();
    let game_dir = l.paths.game_dir(&inst.id);
    tokio::fs::create_dir_all(&game_dir).await?;

    // Client jar. Loaders that inherit from vanilla expect the jar to carry
    // their own version name (NeoForge ignores `${version_name}.jar`).
    let mut client_jar = l.paths.version_jar(&root_id);
    if version_id != root_id {
        let own = l.paths.version_jar(&version_id);
        if !own.exists() {
            if std::fs::hard_link(&client_jar, &own).is_err() {
                tokio::fs::copy(&client_jar, &own).await?;
            }
        }
        client_jar = own;
    }

    let mut cp: Vec<String> = vec![];
    let mut seen = std::collections::HashSet::new();
    for lib in &v.libraries {
        if let Some(d) = lib.artifact_download(&libs)? {
            let p = d.path.to_string_lossy().to_string();
            if seen.insert(p.clone()) {
                cp.push(p);
            }
        }
    }
    cp.push(client_jar.to_string_lossy().to_string());

    let natives_dir = l.paths.instance_dir(&inst.id).join("natives");
    {
        let (v2, libs2, nd) = (v.clone(), libs.clone(), natives_dir.clone());
        tokio::task::spawn_blocking(move || extract_natives(&v2, &libs2, &nd)).await??;
    }

    let assets_index = v.asset_index.as_ref().map(|a| a.id.clone()).or(v.assets.clone()).unwrap_or_else(|| "legacy".into());
    let assets_root = l.paths.assets();
    let virtual_dir = assets_root.join("virtual").join(&assets_index);

    let sep = platform::classpath_separator();
    let mut vars: HashMap<&str, String> = HashMap::new();
    vars.insert("auth_player_name", account.name.clone());
    vars.insert("version_name", version_id.clone());
    vars.insert("game_directory", game_dir.to_string_lossy().into());
    vars.insert("assets_root", assets_root.to_string_lossy().into());
    vars.insert("game_assets", virtual_dir.to_string_lossy().into());
    vars.insert("assets_index_name", assets_index);
    vars.insert("auth_uuid", account.id.clone());
    vars.insert("auth_access_token", account.mc_token.clone());
    vars.insert("auth_session", format!("token:{}:{}", account.mc_token, account.id));
    vars.insert("auth_xuid", "0".into());
    vars.insert("clientid", "0".into());
    vars.insert("user_type", "msa".into());
    vars.insert("user_properties", "{}".into());
    vars.insert("version_type", v.kind.clone().unwrap_or_else(|| "release".into()));
    vars.insert("natives_directory", natives_dir.to_string_lossy().into());
    vars.insert("launcher_name", "mio-craft".into());
    vars.insert("launcher_version", env!("CARGO_PKG_VERSION").into());
    vars.insert("classpath", cp.join(sep));
    vars.insert("classpath_separator", sep.into());
    vars.insert("library_directory", libs.to_string_lossy().into());
    let (mut features, mut join_args) = match server {
        Some(s) => join_server(&v, s, &mut vars),
        None => (vec![], vec![]),
    };
    let (window_features, window_args) = window(&v, &inst.launch, &mut vars);
    features.extend(window_features);
    join_args.extend(window_args);

    let cfg = l.config.read().await.clone();
    let ram = inst.ram_mb.unwrap_or(cfg.default_ram_mb);
    let mut args = vec![
        format!("-Xmx{ram}M"),
        "-Xms512M".to_string(),
        // Belt-and-braces Log4Shell mitigation for old versions.
        "-Dlog4j2.formatMsgNoLookups=true".to_string(),
    ];
    args.extend(inst.jvm_args.as_ref().unwrap_or(&cfg.extra_jvm_args).iter().cloned());
    let live = crate::live::plan(l, inst, &v).await?;
    args.extend(live.jvm_args);

    match &v.arguments {
        Some(a) if !a.jvm.is_empty() => args.extend(expand(&a.jvm, &vars, &features)),
        _ => {
            args.push(format!("-Djava.library.path={}", natives_dir.display()));
            args.push("-cp".into());
            args.push(cp.join(sep));
        }
    }
    args.push(v.main_class.clone().ok_or_else(|| anyhow!("version has no main class"))?);
    if let Some(a) = &v.arguments {
        args.extend(expand(&a.game, &vars, &features));
    }
    if let Some(legacy) = &v.minecraft_arguments {
        args.extend(legacy.split_whitespace().map(|s| substitute(s, &vars)));
    }
    args.extend(join_args);

    let jdk = match live.java_home {
        Some(jbr) => jbr,
        None => java::ensure_jdk(l, java::required_major(&v)).await?,
    };
    Ok(LaunchPlan { java: java::java_bin(&jdk), args, game_dir })
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

pub fn game_source(instance_id: &str) -> String {
    format!("game:{instance_id}")
}

/// Start the game. With `server`, it joins that server (`host` or `host:port`) straight away.
pub async fn launch(l: &Launcher, instance_id: &str, account_id: Option<&str>, server: Option<&str>) -> Result<()> {
    if let Some(s) = server {
        crate::servers::check_address(s)?;
    }
    let mut inst = instances::get(l, instance_id).await?;
    // Also held while one of its worlds is backed up or restored.
    if l.processes.is_running(&game_source(&inst.id)).await {
        anyhow::bail!("{} is already running, or one of its worlds is being backed up or restored", inst.name);
    }
    if inst.version_id.is_none() {
        inst = instances::install(l, instance_id).await?;
    } else {
        // Cheap when everything is already there; repairs missing files.
        let _guard = l.install_lock.lock().await;
        mojang::install_files(l, inst.version_id.as_ref().unwrap()).await?;
    }
    crate::companion::sync(l, &inst).await?;
    let account = auth::usable_account(l, account_id).await?;
    let plan = plan(l, &inst, &account, server).await?;

    let source = game_source(&inst.id);
    if let Some(c) = &inst.launch.before_launch {
        before_launch(l, &inst, c, &plan.java).await?;
    }
    let started = now_secs();
    let spawned = async {
        let mut cmd = tokio::process::Command::new(&plan.java);
        cmd.args(&plan.args).current_dir(&plan.game_dir);
        cmd.envs(inst.launch.env.iter().map(|e| (&e.name, &e.value)));
        // Mark the launch before starting, so a crash that happens instantly is
        // recorded after this, not overwritten by it.
        inst.last_played = Some(now_secs());
        inst.last_exit = None;
        instances::save(l, &inst).await?;
        let log = l.paths.instance_dir(&inst.id).join("launcher-output.log");
        process::spawn_tracked(l, &source, cmd, log, vec![account.mc_token.clone()]).await
    }
    .await;
    let exited = match spawned {
        Ok(e) => e,
        Err(e) => {
            // The command before launch already said the game started; say it stopped.
            if inst.launch.before_launch.is_some() {
                l.emit(crate::Event::ProcessExited { source, code: None });
            }
            return Err(e);
        }
    };
    // Record how the game exits (so crashes show after a restart) and how long it ran.
    let (l2, id) = (l.clone(), inst.id.clone());
    tokio::spawn(async move {
        let code = exited.await.ok().flatten();
        record_exit(&l2, &id, code, now_secs().saturating_sub(started)).await;
        // Save hotswapped code into the mod jars now the files are unlocked.
        crate::projects::install_pending(&l2, &id).await;
    });
    Ok(())
}

/// After the game closes: its exit, and the time it ran added to the instance's playtime.
pub(crate) async fn record_exit(l: &Launcher, id: &str, code: Option<i32>, ran_secs: u64) {
    if let Ok(mut i) = instances::get(l, id).await {
        i.last_exit = Some(instances::LastExit { code, at: now_secs() });
        i.playtime_secs = i.playtime_secs.saturating_add(ran_secs);
        let _ = instances::save(l, &i).await;
        // The UI shows playtime, and a crash banner for a non-zero exit.
        l.emit(crate::Event::InstancesChanged);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitution() {
        let mut v = HashMap::new();
        v.insert("a", "1".to_string());
        assert_eq!(substitute("x${a}y${b}z", &v), "x1y${b}z");
        assert_eq!(substitute("${a", &v), "${a");
        assert_eq!(substitute("-Dp=${a}:${a}", &v), "-Dp=1:1");
    }

    #[tokio::test]
    async fn adds_up_playtime() {
        let dir = tempfile::tempdir().unwrap();
        let l = Launcher::new(crate::Paths::new(dir.path())).await.unwrap();
        let inst = instances::create(&l, instances::NewInstance { name: Some("Time".into()), mc_version: "1.21.1".into(), loader: crate::loaders::Loader::Vanilla, loader_version: None, ram_mb: None })
            .await
            .unwrap();
        record_exit(&l, &inst.id, Some(0), 90).await;
        record_exit(&l, &inst.id, None, 30).await;
        let i = instances::get(&l, &inst.id).await.unwrap();
        assert_eq!(i.playtime_secs, 120);
        assert_eq!(i.last_exit.unwrap().code, None);
        // A copy starts from zero.
        let copy = instances::duplicate(&l, &inst.id, None).await.unwrap();
        assert_eq!(copy.playtime_secs, 0);
    }

    /// A window size goes through the version's resolution arguments where it has them.
    #[test]
    fn sizes_the_window() {
        let modern: VersionJson = serde_json::from_value(serde_json::json!({
            "id": "1.21.1", "mainClass": "net.minecraft.client.main.Main",
            "arguments": { "jvm": [], "game": [
                "--username", "x",
                { "rules": [{ "action": "allow", "features": { "has_custom_resolution": true } }], "value": ["--width", "${resolution_width}", "--height", "${resolution_height}"] },
            ]}
        }))
        .unwrap();
        let old: VersionJson = serde_json::from_value(serde_json::json!({ "id": "1.7.10", "mainClass": "M", "minecraftArguments": "--username x" })).unwrap();
        let sized = instances::LaunchOptions { width: Some(1280), height: Some(720), ..Default::default() };
        let mut vars = HashMap::new();
        let (f, extra) = window(&modern, &sized, &mut vars);
        assert!(extra.is_empty());
        assert_eq!(expand(&modern.arguments.as_ref().unwrap().game, &vars, &f), vec!["--username", "x", "--width", "1280", "--height", "720"]);
        assert_eq!(window(&old, &sized, &mut HashMap::new()).1, vec!["--width", "1280", "--height", "720"]);
        let full = instances::LaunchOptions { fullscreen: true, ..sized };
        assert_eq!(window(&modern, &full, &mut HashMap::new()), (vec![], vec!["--fullscreen".to_string()]));
        assert_eq!(window(&modern, &Default::default(), &mut HashMap::new()), (vec![], vec![]));
    }

    /// The command before launch runs in the game folder with the instance's variables,
    /// and a failing one stops the launch.
    #[tokio::test]
    async fn runs_the_command_before_launch() {
        let dir = tempfile::tempdir().unwrap();
        let l = Launcher::new(crate::Paths::new(dir.path())).await.unwrap();
        let mut inst = instances::create(&l, instances::NewInstance { name: Some("Before".into()), mc_version: "1.21.1".into(), loader: crate::loaders::Loader::Vanilla, loader_version: None, ram_mb: None })
            .await
            .unwrap();
        inst.launch.env = vec![instances::EnvVar { name: "MIO_TEST".into(), value: "hello there".into() }];
        let mut rx = l.events.subscribe();
        #[cfg(windows)]
        let (ok, fail) = ("echo %INST_ID% %MIO_TEST%> out.txt && echo \"quoted & done\"", "exit /b 3");
        #[cfg(not(windows))]
        let (ok, fail) = ("echo $INST_ID $MIO_TEST > out.txt && echo '\"quoted & done\"'", "exit 3");
        before_launch(&l, &inst, ok, std::path::Path::new("java")).await.unwrap();
        let out = std::fs::read_to_string(l.paths.game_dir(&inst.id).join("out.txt")).unwrap();
        assert_eq!(out.trim(), format!("{} hello there", inst.id));
        let mut lines = vec![];
        while let Ok(e) = rx.try_recv() {
            if let crate::Event::Log { line, .. } = e {
                lines.push(line);
            }
        }
        assert!(lines.iter().any(|l| l.contains("quoted & done")), "{lines:?}");
        let e = before_launch(&l, &inst, fail, std::path::Path::new("java")).await.unwrap_err();
        assert!(e.to_string().contains("exit code 3"), "{e}");
        let source = game_source(&inst.id);
        assert!(!l.processes.is_running(&source).await);

        // Something left running in the background doesn't hold up the launch.
        #[cfg(windows)]
        let bg = "start /b ping -n 8 127.0.0.1 >nul & echo started";
        #[cfg(not(windows))]
        let bg = "sleep 8 & echo started";
        let t = std::time::Instant::now();
        before_launch(&l, &inst, bg, std::path::Path::new("java")).await.unwrap();
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "{:?}", t.elapsed());

        // While it runs the instance counts as running: a second one is refused, and Stop cancels it.
        #[cfg(windows)]
        let slow = "ping -n 30 127.0.0.1";
        #[cfg(not(windows))]
        let slow = "sleep 30";
        let (l2, inst2) = (l.clone(), inst.clone());
        let run = tokio::spawn(async move { before_launch(&l2, &inst2, slow, std::path::Path::new("java")).await });
        for _ in 0..50 {
            if l.processes.is_running(&source).await {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(l.processes.is_running(&source).await);
        let e = before_launch(&l, &inst, ok, std::path::Path::new("java")).await.unwrap_err();
        assert!(e.to_string().contains("already running"), "{e}");
        let t = std::time::Instant::now();
        assert!(l.processes.stop(&source).await);
        let e = run.await.unwrap().unwrap_err();
        assert!(e.to_string().contains("was stopped"), "{e}");
        assert!(t.elapsed() < std::time::Duration::from_secs(10), "{:?}", t.elapsed());
        assert!(!l.processes.is_running(&source).await);
    }

    /// 1.20+ joins with Quick Play from the version's own arguments; older
    /// versions get --server and --port.
    #[test]
    fn joins_a_server() {
        let modern: VersionJson = serde_json::from_value(serde_json::json!({
            "id": "1.21.1", "mainClass": "net.minecraft.client.main.Main",
            "arguments": { "jvm": [], "game": [
                "--username", "${auth_player_name}",
                { "rules": [{ "action": "allow", "features": { "is_demo_user": true } }], "value": "--demo" },
                { "rules": [{ "action": "allow", "features": { "has_quick_plays_support": true } }], "value": ["--quickPlayPath", "${quickPlayPath}"] },
                { "rules": [{ "action": "allow", "features": { "is_quick_play_multiplayer": true } }], "value": ["--quickPlayMultiplayer", "${quickPlayMultiplayer}"] },
            ]}
        }))
        .unwrap();
        let mut vars = HashMap::new();
        vars.insert("auth_player_name", "Mio".to_string());
        let (features, extra) = join_server(&modern, "play.example.net:25570", &mut vars);
        assert!(extra.is_empty());
        let args = expand(&modern.arguments.as_ref().unwrap().game, &vars, &features);
        assert_eq!(args, vec!["--username", "Mio", "--quickPlayMultiplayer", "play.example.net:25570"]);
        // Without a server none of the optional arguments appear.
        assert_eq!(expand(&modern.arguments.as_ref().unwrap().game, &vars, &[]), vec!["--username", "Mio"]);

        let old: VersionJson = serde_json::from_value(serde_json::json!({
            "id": "1.12.2", "mainClass": "net.minecraft.client.main.Main",
            "minecraftArguments": "--username ${auth_player_name}"
        }))
        .unwrap();
        let (features, extra) = join_server(&old, "[::1]:25566", &mut vars);
        assert!(features.is_empty());
        assert_eq!(extra, vec!["--server", "::1", "--port", "25566"]);
    }
}
