//! Local control API (127.0.0.1 only, bearer token). Used by the launcher's
//! own UI and by the MCP server that Claude Code runs.

use std::convert::Infallible;
use std::net::SocketAddr;

use anyhow::Result;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

use crate::{auth, browse, claude_code, config, crash, discord, live, live_content, logfiles, mod_check, mod_sets, modpack, instances, launch, loaders, mods, mojang, outfit, process, servers, projects, resource_packs, scene, shaders, storage, Launcher};

#[derive(Clone)]
struct AppState {
    l: Launcher,
    token: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ApiInfo {
    pub port: u16,
    pub token: String,
    pub pid: u32,
    pub version: String,
}

struct ApiError(anyhow::Error);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("{:#}", self.0) }))).into_response()
    }
}

impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(e: E) -> Self {
        Self(e.into())
    }
}

type R<T> = std::result::Result<Json<T>, ApiError>;

fn ok() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn require_token(
    State(s): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
    req: Request,
    next: Next,
) -> Response {
    let bearer = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .map(str::to_string);
    let given = bearer.or_else(|| q.get("token").cloned());
    if given.as_deref() != Some(s.token.as_str()) {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "bad or missing token" }))).into_response();
    }
    next.run(req).await
}

pub fn router(l: Launcher, token: String) -> Router {
    let state = AppState { l, token };
    let api = Router::new()
        .route("/status", get(status))
        .route("/config", get(get_config).patch(patch_config))
        .route("/versions", get(versions))
        .route("/loaders/{loader}/{mc}", get(loader_versions))
        .route("/mod-templates/{loader}/{mc}", get(mod_template_support))
        .route("/accounts", get(accounts))
        .route("/accounts/login", post(login))
        .route("/accounts/{id}", delete(remove_account))
        .route("/accounts/{id}/skin", get(account_skin).post(upload_skin).delete(reset_skin))
        .route("/accounts/{id}/outfit", get(account_outfit))
        .route("/accounts/{id}/cape", get(worn_cape).put(set_cape))
        .route("/skins", get(skin_library).post(save_skin))
        .route("/skins/{id}", patch(update_skin).delete(delete_skin))
        .route("/scene/textures", post(scene_textures))
        .route("/instances", get(list_instances).post(create_instance))
        .route("/instances/{id}", get(get_instance).patch(patch_instance).delete(delete_instance))
        .route("/instances/{id}/install", post(install_instance))
        .route("/instances/{id}/duplicate", post(duplicate_instance))
        .route("/instances/{id}/mod-check", get(check_mods))
        .route("/instances/{id}/memory-advice", get(memory_advice))
        .route("/instances/{id}/mod-sets", get(list_mod_sets).post(create_mod_set))
        .route("/instances/{id}/mod-sets/switch", post(switch_mod_set))
        .route("/instances/{id}/mod-sets/rename", post(rename_mod_set))
        .route("/instances/{id}/mod-sets/remove", post(remove_mod_set))
        .route("/instances/{id}/servers", get(list_servers).post(add_server))
        .route("/instances/{id}/worlds", get(list_worlds))
        .route("/instances/{id}/worlds/{folder}/backup", post(backup_world))
        .route("/instances/{id}/worlds/{folder}/backups/{file}", delete(delete_world_backup))
        .route("/instances/{id}/worlds/{folder}/backups/{file}/restore", post(restore_world))
        .route("/instances/{id}/servers/{index}", patch(update_server).delete(remove_server))
        .route("/game-options/sources", get(game_option_sources))
        .route("/game-options/copy", post(copy_game_options))
        .route(
            "/instances/{id}/files/{name}",
            post(add_file).layer(axum::extract::DefaultBodyLimit::max(1024 * 1024 * 1024)),
        )
        .route("/instances/{id}/launch", post(launch_instance))
        .route("/instances/{id}/stop", post(stop_instance))
        .route("/instances/{id}/logs", get(instance_logs))
        .route("/changelog/curseforge/{mod_id}/{file_id}", get(curseforge_changelog))
        .route("/storage/clean", post(storage_clean))
        .route("/storage/{part}", get(storage_part))
        .route("/instances/{id}/log-files", get(list_log_files))
        .route("/instances/{id}/log-files/{kind}/{name}", get(read_log_file))
        .route("/instances/{id}/mods", get(list_mods))
        .route("/instances/{id}/mods/{file}", delete(delete_mod))
        .route("/instances/{id}/mods/{file}/enabled", post(set_mod_enabled))
        .route("/instances/{id}/online-mods", post(install_online))
        .route("/instances/{id}/resourcepacks", get(list_resource_packs).post(install_resource_pack))
        .route("/instances/{id}/resourcepacks/{file}", delete(delete_resource_pack))
        .route("/instances/{id}/resourcepacks/{file}/enabled", post(enable_resource_pack))
        .route("/instances/{id}/shaders", get(list_shaders).post(install_shader))
        .route("/instances/{id}/shaders/{file}", delete(delete_shader))
        .route("/instances/{id}/updates", get(check_updates).post(apply_updates))
        .route("/instances/{id}/export", post(export_pack))
        .route("/instances/{id}/crash", get(get_crash))
        .route("/instances/{id}/live", get(live_status))
        .route("/instances/{id}/live/blocks", post(live_block))
        .route("/instances/{id}/live/items", post(live_item))
        .route("/instances/{id}/live/{kind}/{cid}", delete(live_remove))
        .route("/instances/{id}/live/give", post(live_give))
        .route("/instances/{id}/live/command", post(live_command))
        .route("/projects/{id}/hotswap", post(hotswap_project))
        .route("/instances/{id}/crash/dismiss", post(dismiss_crash))
        .route("/import/launchers", get(scan_launchers).post(import_from_launcher))
        .route(
            "/modpacks/import",
            post(import_pack).layer(axum::extract::DefaultBodyLimit::max(1024 * 1024 * 1024)),
        )
        .route("/browse/{source}/search", get(browse_search))
        .route("/browse/{source}/projects/{pid}/versions", get(browse_versions))
        .route("/projects", get(list_projects).post(create_project))
        .route("/projects/{id}", get(get_project))
        .route("/projects/{id}/build", post(build_project))
        .route("/projects/{id}/install", post(install_project))
        .route("/projects/{id}/dev", post(start_dev).delete(stop_dev))
        .route("/projects/{id}/dev/logs", get(dev_logs))
        .route("/claude-code", get(claude_status))
        .route("/claude-code/connect", post(claude_connect))
        .route("/claude-code/open", post(claude_open))
        .route("/events", get(events))
        .layer(middleware::from_fn_with_state(state.clone(), require_token))
        .with_state(state);
    Router::new()
        .nest("/api", api)
        .layer(tower_http::cors::CorsLayer::permissive())
}

/// Bind on 127.0.0.1 (random port), write `api.json`, and serve forever.
pub async fn serve(l: Launcher) -> Result<ApiInfo> {
    let token = {
        use rand::Rng;
        let bytes: [u8; 24] = rand::rng().random();
        hex::encode(bytes)
    };
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
    let port = listener.local_addr()?.port();
    let info = ApiInfo {
        port,
        token: token.clone(),
        pid: std::process::id(),
        version: env!("CARGO_PKG_VERSION").into(),
    };
    crate::http::write_json(&l.paths.api_file(), &info).await?;
    discord::start(&l);
    let l2 = l.clone();
    tokio::spawn(async move { crate::import_launchers::clean_staging(&l2).await });
    let app = router(l, token);
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("API server stopped: {e}");
        }
    });
    Ok(info)
}

// ---------- handlers ----------

async fn status(State(s): State<AppState>) -> R<Value> {
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "data_dir": s.l.paths.root,
        "running": s.l.processes.running().await,
        "signed_in": !auth::load_accounts(&s.l).await.is_empty(),
        "has_client_id": auth::effective_client_id(&s.l).await.is_some(),
        "has_builtin_client_id": auth::DEFAULT_MS_CLIENT_ID.is_some(),
        "has_discord_app_id": discord::DISCORD_APP_ID.is_some(),
        "has_curseforge_key": s.l.config.read().await.curseforge_api_key.is_some(),
    })))
}

async fn get_config(State(s): State<AppState>) -> R<config::Config> {
    Ok(Json(s.l.config.read().await.clone()))
}

async fn patch_config(State(s): State<AppState>, Json(p): Json<config::ConfigPatch>) -> R<config::Config> {
    let mut c = s.l.config.write().await;
    c.apply(p);
    c.save(&s.l.paths).await?;
    s.l.emit(crate::Event::ConfigChanged);
    Ok(Json(c.clone()))
}

#[derive(Deserialize)]
struct VersionsQuery {
    #[serde(default)]
    snapshots: bool,
}

async fn versions(State(s): State<AppState>, Query(q): Query<VersionsQuery>) -> R<Value> {
    let m = mojang::manifest(&s.l).await?;
    let list: Vec<_> = m
        .versions
        .iter()
        .filter(|v| v.kind == "release" || (q.snapshots && v.kind == "snapshot"))
        .map(|v| json!({ "id": v.id, "type": v.kind, "release_time": v.release_time }))
        .collect();
    Ok(Json(json!({ "latest": m.latest, "versions": list })))
}

async fn loader_versions(State(s): State<AppState>, Path((loader, mc)): Path<(String, String)>) -> R<Vec<loaders::LoaderVersion>> {
    let loader = loaders::Loader::parse(&loader).ok_or_else(|| anyhow::anyhow!("unknown mod loader {loader:?}"))?;
    Ok(Json(loaders::versions(&s.l, loader, &mc).await?))
}

/// Whether Claude's mod templates cover a loader and Minecraft version, and why not.
async fn mod_template_support(Path((loader, mc)): Path<(String, String)>) -> R<Value> {
    let loader = loaders::Loader::parse(&loader).ok_or_else(|| anyhow::anyhow!("unknown mod loader {loader:?}"))?;
    Ok(Json(json!({ "unsupported_reason": crate::templates::unsupported_reason(loader, &mc) })))
}

async fn accounts(State(s): State<AppState>) -> R<Vec<auth::AccountInfo>> {
    Ok(Json(auth::list(&s.l).await))
}

async fn login(State(s): State<AppState>) -> R<auth::DeviceCode> {
    let mut code = auth::begin_login(&s.l).await?;
    code.device_code.clear(); // never hand out the polling secret
    Ok(Json(code))
}

/// The account's skin as a PNG; the `x-skin-model` header is `slim` or `default`.
async fn account_skin(State(s): State<AppState>, Path(id): Path<String>) -> std::result::Result<Response, ApiError> {
    let skin = auth::skin(&s.l, &id).await?;
    let model = if skin.slim { "slim" } else { "default" };
    let cape = skin.cape.unwrap_or_default();
    Ok(([("content-type", "image/png"), ("x-skin-model", model), ("x-cape-id", cape.as_str()), ("cache-control", "no-store")], skin.png).into_response())
}

/// The cape the account is wearing, as a PNG (404-ish error when none).
async fn worn_cape(State(s): State<AppState>, Path(id): Path<String>) -> std::result::Result<Response, ApiError> {
    let png = outfit::worn_cape(&s.l, &id).await?;
    Ok(([("content-type", "image/png"), ("cache-control", "no-store")], png).into_response())
}

async fn memory_advice(State(s): State<AppState>, Path(id): Path<String>) -> R<crate::memory::Advice> {
    Ok(Json(crate::memory::advise(&s.l, &id).await?))
}

async fn list_worlds(State(s): State<AppState>, Path(id): Path<String>) -> R<crate::worlds::Worlds> {
    Ok(Json(crate::worlds::list(&s.l, &id).await?))
}

async fn backup_world(State(s): State<AppState>, Path((id, folder)): Path<(String, String)>) -> R<crate::worlds::Backup> {
    Ok(Json(crate::worlds::backup(&s.l, &id, &folder).await?))
}

async fn restore_world(State(s): State<AppState>, Path((id, folder, file)): Path<(String, String, String)>) -> R<Value> {
    let folder = crate::worlds::restore(&s.l, &id, &folder, &file).await?;
    Ok(Json(json!({ "folder": folder })))
}

async fn delete_world_backup(State(s): State<AppState>, Path((id, folder, file)): Path<(String, String, String)>) -> R<Value> {
    crate::worlds::delete_backup(&s.l, &id, &folder, &file).await?;
    Ok(ok())
}

async fn check_mods(State(s): State<AppState>, Path(id): Path<String>) -> R<mod_check::Report> {
    Ok(Json(mod_check::check(&s.l, &id).await?))
}

#[derive(Deserialize)]
struct SetBody {
    name: String,
    #[serde(default)]
    new_name: String,
}

async fn list_mod_sets(State(s): State<AppState>, Path(id): Path<String>) -> R<mod_sets::SetsView> {
    Ok(Json(mod_sets::list(&s.l, &id).await?))
}

async fn create_mod_set(State(s): State<AppState>, Path(id): Path<String>, Json(b): Json<SetBody>) -> R<mod_sets::SetsView> {
    Ok(Json(mod_sets::create(&s.l, &id, &b.name).await?))
}

async fn switch_mod_set(State(s): State<AppState>, Path(id): Path<String>, Json(b): Json<SetBody>) -> R<mod_sets::SetsView> {
    Ok(Json(mod_sets::switch(&s.l, &id, &b.name).await?))
}

async fn rename_mod_set(State(s): State<AppState>, Path(id): Path<String>, Json(b): Json<SetBody>) -> R<mod_sets::SetsView> {
    Ok(Json(mod_sets::rename(&s.l, &id, &b.name, &b.new_name).await?))
}

async fn remove_mod_set(State(s): State<AppState>, Path(id): Path<String>, Json(b): Json<SetBody>) -> R<mod_sets::SetsView> {
    Ok(Json(mod_sets::remove(&s.l, &id, &b.name).await?))
}

async fn list_servers(State(s): State<AppState>, Path(id): Path<String>) -> R<Vec<servers::Server>> {
    Ok(Json(servers::list(&s.l, &id).await?))
}

async fn add_server(State(s): State<AppState>, Path(id): Path<String>, Json(b): Json<servers::ServerInput>) -> R<Vec<servers::Server>> {
    Ok(Json(servers::add(&s.l, &id, &b).await?))
}

async fn update_server(State(s): State<AppState>, Path((id, index)): Path<(String, usize)>, Json(b): Json<servers::ServerInput>) -> R<Vec<servers::Server>> {
    Ok(Json(servers::update(&s.l, &id, index, &b).await?))
}

async fn remove_server(State(s): State<AppState>, Path((id, index)): Path<(String, usize)>) -> R<Vec<servers::Server>> {
    Ok(Json(servers::remove(&s.l, &id, index).await?))
}

async fn account_outfit(State(s): State<AppState>, Path(id): Path<String>) -> R<outfit::Outfit> {
    Ok(Json(outfit::outfit(&s.l, &id).await?))
}

#[derive(Deserialize)]
struct SkinQuery {
    /// `slim` or `classic`.
    #[serde(default)]
    model: String,
    #[serde(default)]
    name: String,
}

/// Upload a PNG (the raw body) as the account's skin.
async fn upload_skin(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<SkinQuery>, body: axum::body::Bytes) -> R<outfit::Outfit> {
    Ok(Json(outfit::set_skin(&s.l, &id, body.to_vec(), q.model == "slim").await?))
}

async fn reset_skin(State(s): State<AppState>, Path(id): Path<String>) -> R<outfit::Outfit> {
    Ok(Json(outfit::reset_skin(&s.l, &id).await?))
}

#[derive(Deserialize)]
struct CapeReq {
    cape_id: Option<String>,
}

async fn set_cape(State(s): State<AppState>, Path(id): Path<String>, Json(req): Json<CapeReq>) -> R<outfit::Outfit> {
    Ok(Json(outfit::set_cape(&s.l, &id, req.cape_id.as_deref()).await?))
}

async fn skin_library(State(s): State<AppState>) -> R<Vec<outfit::SavedSkin>> {
    Ok(Json(outfit::library(&s.l).await))
}

/// Save a PNG (the raw body) to the skin library.
async fn save_skin(State(s): State<AppState>, Query(q): Query<SkinQuery>, body: axum::body::Bytes) -> R<outfit::SavedSkin> {
    Ok(Json(outfit::save(&s.l, &q.name, q.model == "slim", &body).await?))
}

#[derive(Deserialize)]
struct SkinPatch {
    name: Option<String>,
    slim: Option<bool>,
}

async fn update_skin(State(s): State<AppState>, Path(id): Path<String>, Json(p): Json<SkinPatch>) -> R<Value> {
    outfit::update(&s.l, &id, p.name.as_deref(), p.slim).await?;
    Ok(ok())
}

async fn delete_skin(State(s): State<AppState>, Path(id): Path<String>) -> R<Value> {
    outfit::delete(&s.l, &id).await?;
    Ok(ok())
}

#[derive(Deserialize)]
struct SceneTexturesReq {
    names: Vec<String>,
}

async fn scene_textures(State(s): State<AppState>, Json(req): Json<SceneTexturesReq>) -> R<scene::SceneTextures> {
    Ok(Json(scene::textures(&s.l, &req.names).await?))
}

async fn remove_account(State(s): State<AppState>, Path(id): Path<String>) -> R<Value> {
    auth::remove(&s.l, &id).await?;
    Ok(ok())
}

async fn list_instances(State(s): State<AppState>) -> R<Vec<Value>> {
    let mut out = vec![];
    for i in instances::list(&s.l).await? {
        out.push(instance_json(&s.l, &i).await);
    }
    Ok(Json(out))
}

async fn instance_json(l: &Launcher, i: &instances::Instance) -> Value {
    let mut v = serde_json::to_value(i).unwrap_or_default();
    v["installed"] = json!(i.version_id.is_some());
    v["running"] = json!(l.processes.is_running(&launch::game_source(&i.id)).await);
    v["game_dir"] = json!(l.paths.game_dir(&i.id));
    v["mods_dir"] = json!(l.paths.mods_dir(&i.id));
    // Why Claude can't make a mod for this instance, if it can't.
    v["mod_template_unsupported"] = json!(crate::templates::unsupported_reason(i.loader, &i.mc_version));
    v
}

async fn create_instance(State(s): State<AppState>, Json(req): Json<instances::NewInstance>) -> R<Value> {
    let i = instances::create(&s.l, req).await?;
    Ok(Json(instance_json(&s.l, &i).await))
}

async fn game_option_sources(State(s): State<AppState>) -> R<Vec<crate::game_options::Source>> {
    Ok(Json(crate::game_options::sources(&s.l).await?))
}

async fn copy_game_options(State(s): State<AppState>, Json(req): Json<crate::game_options::CopyRequest>) -> R<Vec<crate::game_options::CopyResult>> {
    Ok(Json(crate::game_options::copy(&s.l, req).await?))
}

#[derive(Deserialize, Default)]
struct DuplicateBody {
    name: Option<String>,
}

async fn duplicate_instance(State(s): State<AppState>, Path(id): Path<String>, body: Option<Json<DuplicateBody>>) -> R<Value> {
    let i = instances::duplicate(&s.l, &id, body.map(|b| b.0).unwrap_or_default().name).await?;
    Ok(Json(instance_json(&s.l, &i).await))
}

/// A file dragged onto the launcher: the raw bytes, named in the path.
async fn add_file(State(s): State<AppState>, Path((id, name)): Path<(String, String)>, body: axum::body::Bytes) -> R<crate::dropped::Added> {
    let inst = instances::get(&s.l, &id).await?;
    if body.is_empty() {
        return Err(anyhow::anyhow!("send the file as the request body").into());
    }
    Ok(Json(crate::dropped::add(&s.l, &inst, &name, body.to_vec()).await?))
}

async fn get_instance(State(s): State<AppState>, Path(id): Path<String>) -> R<Value> {
    let i = instances::get(&s.l, &id).await?;
    Ok(Json(instance_json(&s.l, &i).await))
}

async fn patch_instance(State(s): State<AppState>, Path(id): Path<String>, Json(p): Json<instances::InstancePatch>) -> R<Value> {
    let i = instances::update(&s.l, &id, p).await?;
    Ok(Json(instance_json(&s.l, &i).await))
}

async fn delete_instance(State(s): State<AppState>, Path(id): Path<String>) -> R<Value> {
    instances::delete(&s.l, &id).await?;
    Ok(ok())
}

async fn install_instance(State(s): State<AppState>, Path(id): Path<String>) -> R<Value> {
    let i = instances::install(&s.l, &id).await?;
    Ok(Json(instance_json(&s.l, &i).await))
}

#[derive(Deserialize, Default)]
struct LaunchBody {
    account_id: Option<String>,
    /// Join this server (`host` or `host:port`) once the game has started.
    server: Option<String>,
}

async fn launch_instance(State(s): State<AppState>, Path(id): Path<String>, body: Option<Json<LaunchBody>>) -> R<Value> {
    let b = body.map(|b| b.0).unwrap_or_default();
    launch::launch(&s.l, &id, b.account_id.as_deref(), b.server.as_deref()).await?;
    Ok(ok())
}

async fn stop_instance(State(s): State<AppState>, Path(id): Path<String>) -> R<Value> {
    let stopped = s.l.processes.stop(&launch::game_source(&id)).await;
    Ok(Json(json!({ "stopped": stopped })))
}

#[derive(Deserialize)]
struct LogQuery {
    /// `game` (latest.log), `launcher` (raw process output) or `crash`.
    #[serde(default = "default_log_kind")]
    kind: String,
    #[serde(default = "default_lines")]
    lines: usize,
}
fn default_log_kind() -> String {
    "game".into()
}
fn default_lines() -> usize {
    200
}

async fn instance_logs(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<LogQuery>) -> R<Value> {
    let i = instances::get(&s.l, &id).await?;
    let game = s.l.paths.game_dir(&i.id);
    let path = match q.kind.as_str() {
        "launcher" => s.l.paths.instance_dir(&i.id).join("launcher-output.log"),
        "crash" => {
            let dir = game.join("crash-reports");
            let newest = std::fs::read_dir(&dir)
                .ok()
                .and_then(|rd| {
                    rd.filter_map(|e| e.ok())
                        .map(|e| e.path())
                        .filter(|p| p.extension().map(|x| x == "txt").unwrap_or(false))
                        .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
                });
            match newest {
                Some(p) => p,
                None => return Ok(Json(json!({ "path": null, "text": "No crash reports." }))),
            }
        }
        _ => game.join("logs").join("latest.log"),
    };
    let text = process::tail_file(&path, q.lines.min(5000))
        .await
        .unwrap_or_else(|_| "No log yet.".into());
    Ok(Json(json!({ "path": path, "text": text })))
}

async fn list_log_files(State(s): State<AppState>, Path(id): Path<String>) -> R<Vec<logfiles::LogFile>> {
    Ok(Json(logfiles::list(&s.l, &id).await?))
}

async fn read_log_file(State(s): State<AppState>, Path((id, kind, name)): Path<(String, String, String)>) -> R<logfiles::LogText> {
    Ok(Json(logfiles::read(&s.l, &id, &kind, &name).await?))
}

async fn curseforge_changelog(State(s): State<AppState>, Path((m, f)): Path<(String, String)>) -> R<serde_json::Value> {
    Ok(Json(serde_json::json!({ "text": browse::curseforge_changelog(&s.l, &m, &f).await? })))
}

async fn storage_part(State(s): State<AppState>, Path(part): Path<String>) -> R<storage::Part> {
    Ok(Json(storage::part(&s.l, &part).await?))
}

#[derive(Deserialize)]
struct CleanBody {
    part: String,
    key: String,
}

async fn storage_clean(State(s): State<AppState>, Json(b): Json<CleanBody>) -> R<serde_json::Value> {
    let freed = storage::clean(&s.l, &b.part, &b.key).await?;
    Ok(Json(serde_json::json!({ "freed": freed })))
}

async fn list_mods(State(s): State<AppState>, Path(id): Path<String>) -> R<Vec<mods::ModEntry>> {
    instances::get(&s.l, &id).await?;
    Ok(Json(mods::list(&s.l, &id).await?))
}

#[derive(Deserialize)]
struct EnabledBody {
    enabled: bool,
}

async fn set_mod_enabled(State(s): State<AppState>, Path((id, file)): Path<(String, String)>, Json(b): Json<EnabledBody>) -> R<Value> {
    instances::get(&s.l, &id).await?;
    let f = mods::set_enabled(&s.l, &id, &file, b.enabled).await?;
    Ok(Json(json!({ "file_name": f })))
}

async fn delete_mod(State(s): State<AppState>, Path((id, file)): Path<(String, String)>) -> R<Value> {
    instances::get(&s.l, &id).await?;
    mods::delete(&s.l, &id, &file).await?;
    Ok(ok())
}

#[derive(Deserialize)]
struct BrowseQuery {
    instance_id: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    sort: browse::Sort,
    #[serde(default)]
    offset: u64,
    #[serde(default = "default_page")]
    limit: u64,
    #[serde(default)]
    kind: browse::Kind,
}
fn default_page() -> u64 {
    20
}

async fn browse_search(State(s): State<AppState>, Path(source): Path<String>, Query(q): Query<BrowseQuery>) -> R<browse::SearchPage> {
    let source = browse::Source::parse(&source)?;
    let inst = instances::get(&s.l, &q.instance_id).await?;
    let mut page = browse::search(&s.l, source, q.kind, &inst, &q.q, q.sort, q.offset, q.limit).await?;
    let tags = match q.kind {
        browse::Kind::Mod => browse::prune_tags(&s.l, &inst.id).await,
        browse::Kind::Shader => shaders::load_tags(&s.l, &inst.id).await,
        browse::Kind::ResourcePack => shaders::load_pack_tags(&s.l, &inst.id, browse::Kind::ResourcePack).await,
    };
    let installed: std::collections::HashSet<_> =
        tags.values().filter(|t| t.source == source).map(|t| t.project_id.clone()).collect();
    for h in &mut page.hits {
        h.installed = installed.contains(&h.project_id);
    }
    Ok(Json(page))
}

#[derive(Deserialize)]
struct VersionsQ {
    instance_id: String,
    #[serde(default)]
    kind: browse::Kind,
}

async fn browse_versions(State(s): State<AppState>, Path((source, pid)): Path<(String, String)>, Query(q): Query<VersionsQ>) -> R<Vec<browse::ModVersion>> {
    let source = browse::Source::parse(&source)?;
    let inst = instances::get(&s.l, &q.instance_id).await?;
    Ok(Json(browse::versions(&s.l, source, q.kind, &pid, &inst).await?))
}

async fn install_online(State(s): State<AppState>, Path(id): Path<String>, Json(req): Json<browse::InstallRequest>) -> R<browse::InstallReport> {
    Ok(Json(browse::install(&s.l, &id, req).await?))
}

async fn list_resource_packs(State(s): State<AppState>, Path(id): Path<String>) -> R<resource_packs::PackList> {
    Ok(Json(resource_packs::list(&s.l, &id).await?))
}

async fn install_resource_pack(State(s): State<AppState>, Path(id): Path<String>, Json(req): Json<browse::InstallRequest>) -> R<browse::InstallReport> {
    Ok(Json(resource_packs::install(&s.l, &id, req).await?))
}

async fn delete_resource_pack(State(s): State<AppState>, Path((id, file)): Path<(String, String)>) -> R<Value> {
    resource_packs::delete(&s.l, &id, &file).await?;
    Ok(ok())
}

async fn enable_resource_pack(State(s): State<AppState>, Path((id, file)): Path<(String, String)>, Json(b): Json<EnabledBody>) -> R<Value> {
    resource_packs::set_enabled(&s.l, &id, &file, b.enabled).await?;
    Ok(ok())
}

async fn list_shaders(State(s): State<AppState>, Path(id): Path<String>) -> R<shaders::ShaderList> {
    instances::get(&s.l, &id).await?;
    Ok(Json(shaders::list(&s.l, &id).await?))
}

async fn install_shader(State(s): State<AppState>, Path(id): Path<String>, Json(req): Json<browse::InstallRequest>) -> R<browse::InstallReport> {
    Ok(Json(shaders::install(&s.l, &id, req).await?))
}

async fn delete_shader(State(s): State<AppState>, Path((id, file)): Path<(String, String)>) -> R<Value> {
    shaders::delete(&s.l, &id, &file).await?;
    Ok(ok())
}

async fn check_updates(State(s): State<AppState>, Path(id): Path<String>) -> R<browse::UpdateCheck> {
    Ok(Json(browse::check_updates(&s.l, &id).await?))
}

#[derive(Deserialize, Default)]
struct UpdateBody {
    files: Option<Vec<String>>,
}

async fn apply_updates(State(s): State<AppState>, Path(id): Path<String>, body: Option<Json<UpdateBody>>) -> R<browse::InstallReport> {
    let b = body.map(|b| b.0).unwrap_or_default();
    Ok(Json(browse::apply_updates(&s.l, &id, b.files).await?))
}

async fn scan_launchers(State(s): State<AppState>) -> R<crate::import_launchers::Scan> {
    Ok(Json(crate::import_launchers::scan(&s.l).await?))
}

#[derive(Deserialize)]
struct ImportFromLauncher {
    origin: crate::import_launchers::Origin,
    key: String,
}

async fn import_from_launcher(State(s): State<AppState>, Json(b): Json<ImportFromLauncher>) -> R<Value> {
    let i = crate::import_launchers::import(&s.l, b.origin, &b.key).await?;
    Ok(Json(instance_json(&s.l, &i).await))
}

async fn import_pack(State(s): State<AppState>, body: axum::body::Bytes) -> R<modpack::ImportReport> {
    if body.is_empty() {
        return Err(anyhow::anyhow!("send the .mrpack file as the request body").into());
    }
    Ok(Json(modpack::import(&s.l, body.to_vec()).await?))
}

async fn export_pack(State(s): State<AppState>, Path(id): Path<String>, body: Option<Json<modpack::ExportOptions>>) -> R<modpack::ExportReport> {
    Ok(Json(modpack::export(&s.l, &id, body.map(|b| b.0).unwrap_or_default()).await?))
}

async fn claude_status() -> R<claude_code::Status> {
    Ok(Json(claude_code::status().await))
}

#[derive(Deserialize)]
struct ConnectBody {
    mcp_path: String,
}

async fn claude_connect(Json(b): Json<ConnectBody>) -> R<Value> {
    claude_code::connect(&b.mcp_path).await?;
    Ok(ok())
}

#[derive(Deserialize)]
struct OpenBody {
    instance_id: Option<String>,
    project_id: Option<String>,
    #[serde(default)]
    request: String,
    /// Ask about the instance's latest crash instead of a new mod.
    #[serde(default)]
    crash: bool,
    /// Only build the prompt (for "Copy prompt").
    #[serde(default)]
    dry_run: bool,
    /// Build a whole modpack from `request` instead.
    #[serde(default)]
    modpack: Option<claude_code::ModpackRequest>,
}

/// Build the prompt and try to open Claude Code with it. Always returns the
/// prompt so the UI can offer to copy it if opening fails.
async fn claude_open(State(s): State<AppState>, Json(b): Json<OpenBody>) -> R<Value> {
    if b.request.trim().is_empty() && !b.crash {
        return Err(anyhow::anyhow!("describe what you want first").into());
    }
    let (prompt, cwd) = match (&b.project_id, &b.instance_id) {
        _ if b.modpack.is_some() => (claude_code::modpack_prompt(&b.request, b.modpack.as_ref().unwrap())?, s.l.paths.projects()),
        (None, Some(iid)) if b.crash => {
            let i = instances::get(&s.l, iid).await?;
            let c = crash::latest(&s.l, &i).await?.ok_or_else(|| anyhow::anyhow!("no recent crash for this instance"))?;
            // Work inside the mod's own project when one of Claude's mods is involved.
            let cwd = match c.suspects.iter().find_map(|x| x.claude_project.clone()) {
                Some(pid) => projects::get(&s.l, &pid).await.map(|p| p.path).unwrap_or_else(|_| s.l.paths.projects()),
                None => s.l.paths.projects(),
            };
            (claude_code::crash_prompt(&i, &c), cwd)
        }
        (Some(pid), _) => {
            let p = projects::get(&s.l, pid).await?;
            (claude_code::project_prompt(&p, &b.request), p.path.clone())
        }
        (None, Some(iid)) => {
            let i = instances::get(&s.l, iid).await?;
            (claude_code::new_mod_prompt(&i, &b.request), s.l.paths.projects())
        }
        _ => return Err(anyhow::anyhow!("give an instance_id or project_id").into()),
    };
    if b.dry_run {
        return Ok(Json(json!({ "opened": false, "prompt": prompt })));
    }
    match claude_code::open(&s.l, &cwd, &prompt).await {
        Ok(()) => Ok(Json(json!({ "opened": true, "prompt": prompt }))),
        Err(e) => Ok(Json(json!({ "opened": false, "prompt": prompt, "error": format!("{e:#}") }))),
    }
}

async fn live_status(State(s): State<AppState>, Path(id): Path<String>) -> R<Value> {
    let i = instances::get(&s.l, &id).await?;
    let running = s.l.processes.is_running(&launch::game_source(&i.id)).await;
    let agent = running && live::agent_info(&live::agent_json(&s.l, &i.id)).await.is_ok();
    let content = live_content::load(&s.l, &i).await;
    let ids = |kind: &str, slot: i32, reg: &Option<String>| live_content::game_id(kind, slot, reg);
    Ok(Json(json!({
        "settings": i.live,
        "unsupported_reason": live::unsupported_reason(&i),
        "running": running,
        "hotswap_connected": agent,
        "slots_used": { "blocks": content.blocks.iter().filter(|d| d.register_as.is_none()).count(), "items": content.items.iter().filter(|d| d.register_as.is_none()).count(), "total": i.live.slot_count },
        "blocks": content.blocks.iter().map(|d| json!({ "id": d.id, "name": d.name, "game_id": ids("block", d.slot, &d.register_as), "registered": d.register_as.is_some(), "has_behaviour": d.behaviour.is_some() })).collect::<Vec<_>>(),
        "items": content.items.iter().map(|d| json!({ "id": d.id, "name": d.name, "game_id": ids("item", d.slot, &d.register_as), "registered": d.register_as.is_some(), "has_behaviour": d.behaviour.is_some() })).collect::<Vec<_>>(),
    })))
}

async fn live_block(State(s): State<AppState>, Path(id): Path<String>, Json(b): Json<live_content::BlockInput>) -> R<live_content::BlockDef> {
    Ok(Json(live_content::define_block(&s.l, &id, b).await?))
}

async fn live_item(State(s): State<AppState>, Path(id): Path<String>, Json(b): Json<live_content::ItemInput>) -> R<live_content::ItemDef> {
    Ok(Json(live_content::define_item(&s.l, &id, b).await?))
}

async fn live_remove(State(s): State<AppState>, Path((id, kind, cid)): Path<(String, String, String)>) -> R<Value> {
    live_content::remove(&s.l, &id, &kind, &cid).await?;
    Ok(ok())
}

#[derive(Deserialize)]
struct GiveBody {
    kind: String,
    id: String,
    #[serde(default = "one")]
    count: u32,
}
fn one() -> u32 {
    1
}

async fn live_give(State(s): State<AppState>, Path(id): Path<String>, Json(b): Json<GiveBody>) -> R<Value> {
    let gid = live_content::give(&s.l, &id, &b.kind, &b.id, b.count).await?;
    Ok(Json(json!({ "queued": format!("give @p {gid} {}", b.count) })))
}

#[derive(Deserialize)]
struct CommandBody {
    command: String,
}

async fn live_command(State(s): State<AppState>, Path(id): Path<String>, Json(b): Json<CommandBody>) -> R<Value> {
    live_content::queue_command(&s.l, &id, &b.command).await?;
    Ok(ok())
}

async fn hotswap_project(State(s): State<AppState>, Path(id): Path<String>) -> R<projects::HotswapResult> {
    Ok(Json(projects::hotswap(&s.l, &id).await?))
}

async fn get_crash(State(s): State<AppState>, Path(id): Path<String>) -> R<Option<crash::CrashInfo>> {
    let i = instances::get(&s.l, &id).await?;
    Ok(Json(crash::latest(&s.l, &i).await?))
}

async fn dismiss_crash(State(s): State<AppState>, Path(id): Path<String>) -> R<Value> {
    crash::dismiss(&s.l, &id).await?;
    Ok(ok())
}

async fn list_projects(State(s): State<AppState>) -> R<Vec<projects::ModProject>> {
    Ok(Json(projects::list(&s.l).await?))
}

async fn create_project(State(s): State<AppState>, Json(req): Json<projects::NewProject>) -> R<projects::ModProject> {
    Ok(Json(projects::create(&s.l, req).await?))
}

async fn get_project(State(s): State<AppState>, Path(id): Path<String>) -> R<Value> {
    let p = projects::get(&s.l, &id).await?;
    let mut v = serde_json::to_value(&p)?;
    v["dev_running"] = json!(s.l.processes.is_running(&projects::dev_source(&id)).await);
    Ok(Json(v))
}

async fn build_project(State(s): State<AppState>, Path(id): Path<String>) -> R<projects::BuildResult> {
    Ok(Json(projects::build(&s.l, &id).await?))
}

#[derive(Deserialize, Default)]
struct InstallBody {
    instance_id: Option<String>,
}

async fn install_project(State(s): State<AppState>, Path(id): Path<String>, body: Option<Json<InstallBody>>) -> R<projects::BuildResult> {
    let b = body.map(|b| b.0).unwrap_or_default();
    Ok(Json(projects::install(&s.l, &id, b.instance_id.as_deref()).await?))
}

async fn start_dev(State(s): State<AppState>, Path(id): Path<String>) -> R<Value> {
    projects::run_dev(&s.l, &id).await?;
    Ok(ok())
}

async fn stop_dev(State(s): State<AppState>, Path(id): Path<String>) -> R<Value> {
    let stopped = s.l.processes.stop(&projects::dev_source(&id)).await;
    Ok(Json(json!({ "stopped": stopped })))
}

#[derive(Deserialize)]
struct LinesQuery {
    #[serde(default = "default_lines")]
    lines: usize,
}

async fn dev_logs(State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<LinesQuery>) -> R<Value> {
    let text = projects::dev_log(&s.l, &id, q.lines.min(5000)).await?;
    Ok(Json(json!({ "text": text })))
}

async fn events(State(s): State<AppState>) -> Sse<impl Stream<Item = std::result::Result<SseEvent, Infallible>>> {
    let stream = BroadcastStream::new(s.l.events.subscribe()).filter_map(|e| {
        e.ok().map(|ev| Ok(SseEvent::default().data(serde_json::to_string(&ev).unwrap_or_default())))
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Paths;

    #[tokio::test]
    async fn token_required_and_instances_work() {
        let dir = tempfile::tempdir().unwrap();
        let l = Launcher::new(Paths::new(dir.path())).await.unwrap();
        let info = serve(l.clone()).await.unwrap();
        let base = format!("http://127.0.0.1:{}/api", info.port);
        let c = reqwest::Client::builder().no_proxy().build().unwrap();

        let r = c.get(format!("{base}/status")).send().await.unwrap();
        assert_eq!(r.status(), 401);

        let r: Value = c.get(format!("{base}/status")).bearer_auth(&info.token).send().await.unwrap().json().await.unwrap();
        assert_eq!(r["signed_in"], false);

        // Vanilla instance creation needs no network.
        let r: Value = c
            .post(format!("{base}/instances"))
            .bearer_auth(&info.token)
            .json(&json!({ "name": "Test Pack", "mc_version": "1.21.1", "loader": "vanilla" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r["id"], "test-pack");
        assert_eq!(r["installed"], false);

        let list: Vec<Value> = c.get(format!("{base}/instances")).bearer_auth(&info.token).send().await.unwrap().json().await.unwrap();
        assert_eq!(list.len(), 1);

        let mods: Vec<Value> = c.get(format!("{base}/instances/test-pack/mods")).bearer_auth(&info.token).send().await.unwrap().json().await.unwrap();
        assert!(mods.is_empty());

        let r = c.get(format!("{base}/instances/..%2Fx")).bearer_auth(&info.token).send().await.unwrap();
        assert_eq!(r.status(), 400);
    }
}
