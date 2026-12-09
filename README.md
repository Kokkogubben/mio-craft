# MioCraft

A lightweight, multi-instance Minecraft: Java Edition launcher for Windows, with
a built-in Modrinth and CurseForge browser for mods and shader packs, and Claude
Code integration.

**[Download the Windows installer](https://github.com/Kokkogubben/mio-craft/releases/latest)**
· Source: <https://github.com/Kokkogubben/mio-craft>

![The mod browser showing Modrinth results for a Fabric instance](docs/mod-browser.png)

MioCraft does three things:

1. **Runs as many separate Minecraft setups as you like.** Each instance has its
   own Minecraft version, mod loader, mods, worlds and settings, so a vanilla
   1.21 world, a Fabric modpack and a Forge 1.12.2 modpack never get in each
   other's way.
2. **Finds and installs mods for you.** The mod browser searches Modrinth and
   CurseForge from inside the launcher and only shows mods that fit the instance
   you're looking at.
3. **Lets Claude Code build mods.** Ask Claude Code for a mod and it creates the
   project, writes the code, builds it and installs it. The mod then shows up in
   the instance's mod list, tagged **✦ Made by Claude**, ready to play.

## Features

**Launcher**

- **A home screen with your player**: your skin sits in a small 3D scene, with a Play button for your current instance and your recently played instances below. The scene uses the block textures from your own copy of the game once you're signed in, and flat colours until then. The original layout is still there as **Settings → Legacy → Legacy look**, next to **Legacy colors**
- **Change your skin and cape**: click your player on the home screen (or **Outfit** under Accounts) to upload a skin, switch between saved skins, pick classic or slim arms and choose one of your capes, with a 3D preview. The skin you replace is kept in your skin library, so changing never loses one. Rename a saved skin with the pencil on its tile
- **Multiple instances** for any Minecraft version in Mojang's list (releases and snapshots), each **vanilla** or with a mod loader:

  | Loader | Minecraft versions |
  |---|---|
  | **Fabric** | 1.14 and newer |
  | **NeoForge** | 1.20.2 and newer |
  | **Forge** | 1.7.10 and newer, including the old favourites 1.7.10, 1.8.9 and 1.12.2 |
  | **Quilt** | 1.14 and newer; runs most Fabric mods too |
  | **Legacy Fabric** | 1.3 to 1.13.2 (Fabric for old versions) |

  LiteLoader, Rift and ModLoader are not supported: they are no longer maintained.
- Every instance keeps its **own game folder** (mods, saves, resource packs, logs) and its own memory and Java arguments (under **Edit**, which suggests how much memory to give from the mod count and your computer's RAM); game files, libraries and Java are shared between instances so they're only downloaded once
- **Instance icons**: a colour, a pixel symbol or your own picture, under **Edit**
- **Right-click an instance** to play, open its folder, edit, **duplicate** (a full copy with worlds and mods), export or delete it
- **Search and group instances**: type in the box above the instance list to filter by name, version, loader or group. Right-click → **Move to group…** puts instances in folders you can fold away
- **Playtime**: each instance adds up how long its game has run (shown on the instance page), and the home screen shows the total across all instances
- **Desktop shortcuts** (Windows): right-click an instance → **Create desktop shortcut**. The shortcut has the instance's icon and plays it; if MioCraft is already open, it uses that window instead of opening a second one
- **Launch options per instance**: in **Edit**, pick the game window size or fullscreen, and under **Advanced launch options** a command to run before the game starts (it must succeed; its output goes to the Console) and environment variables. Modpack exports leave these out and imports never set them
- **Mod sets**: in the Mods tab, save the mods that are on as a set ("Full", "Light") and switch between sets with one pick. Sets remember mods by project or mod id, so updates don't break them; a mod you add joins the set you're in. Switching waits until the game is closed
- **Mod check**: the Mods tab warns about required mods that are missing (mods bundled inside other jars count), mods made for another loader or another Minecraft version, the same mod installed twice, and mods that say they break another installed mod. Pressing Play runs the same check first and, if something is wrong, offers to play anyway or go to the Mods tab
- **Resource packs** tab: every instance (vanilla too) lists its resource packs with their icons; turn them on or off for the next start, delete them, or **Find resource packs** on Modrinth and CurseForge
- **Worlds** tab: every world with its game mode, version, size and when it was last played. **Back up** zips a world into the instance's `backups` folder (outside the game folder); backups can be restored as a copy next to the original, and backups of deleted worlds stay listed so they can still be brought back
- **Servers** tab: the instance's multiplayer list (the same `servers.dat` the game uses, so changes show up in game too). Add, edit and remove servers, and press **Join** to start the game straight into a server
- **Copy game settings** between instances: keybinds (mods’ too), video, sound, accessibility, chat, skin parts and language, from another instance, the Minecraft Launcher or an `options.txt` file. Each instance keeps its other settings, keybinds are converted between the pre-1.13 and current formats, and the old file is kept as `options.txt.bak`
- **Java downloaded automatically**: the launcher fetches the Java version each Minecraft version needs
- **Microsoft account sign-in**, with **tokens kept in Windows Credential Manager**, not in a plain file
- **Console** tab with the live log, older logs and crash reports, search, filters for game, build and test-client output, and jumps between errors. Plus a **crash helper**: when the game crashes, a banner shows what went wrong and which mods were involved, and opens the report
- **Storage** in Settings: a bar showing how much space instances, Minecraft versions, game assets, Java and mod project builds take, and removing what nothing uses any more (always asks first, with the size)
- **First-run setup** that walks through connecting Claude Code, sign-in and CurseForge
- **Minimize while playing** (optional, in Settings → While playing): the launcher minimizes when a game starts and comes back when it closes or crashes
- **Discord status** (optional, off by default): shows the instance you're playing on your Discord profile
- **Updates itself**: checks GitHub for a new release at startup, asks before installing, and only installs updates signed with the project's key. Turn on **Stable versions only** in Settings → About to get only versions that have been out a while without known problems (see [STABLE.md](STABLE.md))
- Small: a Tauri app (Rust + a web UI), not Electron

**Mods**

- **Built-in mod browser** for **Modrinth** and **CurseForge**: results are filtered to the instance's Minecraft version and loader (Quilt instances also see Fabric mods), required dependencies install automatically, and downloads are checked against their checksums
- **Mod list** per instance: enable/disable, delete, search (**Ctrl+F**), and a *Rebuild* button for Claude-made mods
- **Drag and drop**: drop mod `.jar` files, shader or resource pack `.zip` files onto the window (or onto an instance in the list) to add them, or a `.mrpack` to import a modpack. Mods made for another loader get a warning
- **Built-in shader browser**: the same browser has a **Shaders** switch that finds shader packs for the instance's Minecraft version on Modrinth and CurseForge, installs them into its `shaderpacks` folder, lists and removes installed packs, and offers to install **Iris** (the mod that loads them) if it's missing
- **Mod updates**: check browser-installed mods for newer compatible versions, read what changed in each version (from Modrinth and CurseForge), and update one or all
- **Import from other launchers**: bring instances over from Prism Launcher (and PolyMC), the CurseForge app, the Modrinth App and the Minecraft Launcher, with their mods, worlds, settings, playtime, groups and memory setting. Everything is copied: the other launcher is left as it was, and accounts are never imported
- **Modpacks**: import Modrinth `.mrpack` files (Fabric, Quilt, Forge and NeoForge) and export instances to share, with Claude's mods included

**Claude Code**

- **Make a mod with Claude**: describe a mod in the launcher and it opens Claude Code with your idea and the instance ready; "Ask Claude" does the same for changing an existing mod. Mod templates exist for **Fabric, Quilt, NeoForge and Forge** instances (Forge 1.7.10, 1.12.2, and 1.17 and newer)
- **Build a modpack with Claude**: in **New instance**, describe a pack. Claude Code makes the instance, finds the mods on Modrinth or CurseForge, checks them and starts the game once to make sure it loads
- **Ask Claude to fix** on the crash banner opens Claude Code with the crash details
- **Live mode** (experimental, Fabric on Minecraft 26.x): change the game while it runs: hotswap code, add new blocks and items with live textures, and an experimental mode that registers real content mid-game. Each part is a toggle in the instance's settings
- **Gradle downloaded automatically**, so you don't need to install anything to build mods
- **MCP server for Claude Code** with 34 tools: create instances and mods, build, install, run a test client, read logs and crash reports

## How it fits together

```
 Claude Code ──stdio──► MCP server (mcp/) ──HTTP──┐
                                                  ▼
 Launcher window (ui/) ──HTTP + live events──► launcher core (crates/core)
                                               127.0.0.1, random port, token
```

All the launcher logic lives in `crates/core`. The desktop app (`src-tauri/`) is
a thin shell that starts the core and shows the UI. While the launcher is open,
the core serves a local API on `127.0.0.1`, protected by a random token. It
writes the port and token to `api.json` in the data folder, which is how the MCP
server finds it.

Data lives in `%APPDATA%\MioCraft`:

```
instances/<id>/minecraft/      game folder (mods/, saves/, logs/ …)
instances/<id>/claude-mods.json which jars in mods/ Claude built
instances/<id>/online-mods.json which jars came from Modrinth / CurseForge
instances/<id>/online-shaders.json which shader packs did
exports/                       exported .mrpack modpacks
projects/<mod_id>/             mod source code Claude Code edits (has its own CLAUDE.md)
versions/ libraries/ assets/   shared Minecraft files
java/ gradle/                  downloaded JDKs and Gradle
```

## Getting started

### 1. Build or download

Download the installer from the
[latest release](https://github.com/Kokkogubben/mio-craft/releases/latest). It
isn't code-signed, so Windows SmartScreen will warn the first time you run it.
Every push is also built by the **Build** workflow on
[GitHub Actions](https://github.com/Kokkogubben/mio-craft/actions).

**macOS and Linux (untested):** each run of the Build workflow also makes a
macOS `.dmg` (Apple silicon and Intel) and a Linux AppImage and `.deb`, as
downloads on the run's page (`mio-craft-macos-untested`,
`mio-craft-linux-untested`). They haven't been tried on real machines yet, so
they aren't part of releases and don't update themselves. They're unsigned:
on macOS, right-click the app → **Open** the first time.

To build locally on Windows you need [Rust](https://rustup.rs), Node 18+ and the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) (WebView2 is
already on Windows 10/11):

```
npm run setup
npm run dev      # run with hot reload
npm run build    # make the installer in target/release/bundle/
```

`npm run build` signs the installer for the auto-updater, so it needs the
project's private update key in `TAURI_SIGNING_PRIVATE_KEY` (the release
workflow gets it from a repository secret). To build your own copy without the
key, turn `bundle.createUpdaterArtifacts` off in `src-tauri/tauri.conf.json`; a
fork that wants its own updates should generate its own key with
`npm run tauri signer generate` and replace `plugins.updater.pubkey` and the
endpoint.

### 2. Make an instance and add mods

Press **+** next to *Instances*, pick a Minecraft version and a loader (Fabric,
NeoForge, Forge, Quilt, Legacy Fabric or vanilla) and give it a name. The
loader version list marks Forge's recommended build and picks it for you. The first time you press **Play** the
launcher downloads Minecraft, the loader and Java for that instance. Make as
many instances as you like; **Folder** opens an instance's game folder and
**Edit** changes its settings.

On an instance with a mod loader, open the **Browse** tab to search Modrinth
(and CurseForge, once you've added a key, see below). Installing a mod also
installs the mods it requires. Installed mods appear on the **Mods** tab, where
you can turn them off, delete them or update them. Vanilla instances can't load
mods.

For shaders, switch the Browse tab from **Mods** to **Shaders**. If the instance
doesn't have Iris yet, press **Install Iris** there first. After installing a
pack, turn it on in the game under Options → Video Settings → Shader Packs.

### 3. Connect Claude Code

The launcher's MCP server runs on [Node.js](https://nodejs.org) (LTS), so install
that alongside [Claude Code](https://claude.com/claude-code). Then open the
launcher, go to **Settings → Claude Code** and press **Connect
automatically**. Or run the command it shows, which looks like this:

```
claude mcp add --scope user mio-craft -- node "C:\Program Files\MioCraft\mcp\mio-craft-mcp.mjs"
```

Keep the launcher open while Claude Code works. Then ask something like:

> Make a Fabric mod for my "Creative Lab" instance that makes ores glow faintly.

Claude Code creates the project, edits the code, runs `build_mod` until it
compiles, installs it with `install_mod`, and can test it in an offline dev client
with `run_dev_client`.

![The Claude projects tab with the "Make a mod with Claude" box](docs/claude-projects.png)

You can also start from the launcher: on an instance's **Claude projects** tab,
describe the mod and press **Open in Claude Code**. A terminal opens with Claude
Code and a prompt that already names the instance, its Minecraft version and
loader, and the tools to use.

### 4. CurseForge (optional)

Modrinth works out of the box. To browse CurseForge too, get a free API key at
[console.curseforge.com](https://console.curseforge.com/) and paste it into
**Settings → Mod browser → CurseForge API key**. Some CurseForge authors don't allow downloads
from other apps; for those, the launcher shows a link to the mod's page so you
can download it yourself and drop it in the mods folder.

### 5. Microsoft sign-in (needed to play)

Testing mods in the dev client needs no account. To **play** an instance you
sign in with a Microsoft account that owns Minecraft: Java Edition, using
**Sign in with Microsoft** in the bottom-left corner.

The launcher shows a short code and opens Microsoft's sign-in page in your
browser; you enter the code there and MioCraft never sees your password.
MioCraft signs you in with its own app ID, which Mojang has approved for the
Minecraft API, so there is nothing to set up. Developers working on a fork can
use their own approved Azure app instead by entering its client ID under
**Settings → Dev → Azure client ID**.

## MCP tools

| Tool | What it does |
|---|---|
| `launcher_status` | Check the launcher is running; data folder, sign-in state |
| `list_instances`, `create_instance` | See or make instances (downloads Minecraft, the loader and Java) |
| `list_minecraft_versions`, `list_loader_versions` | Available versions |
| `list_mods`, `set_mod_enabled` | An instance's mod list |
| `check_mods` | Missing required mods, mods for another loader, and mods installed twice, without starting the game |
| `list_worlds`, `backup_world` | List worlds and their backups, and back up a world (for example before trying live mode) |
| `search_online_mods`, `install_online_mod` | Find and install Modrinth / CurseForge mods (with required dependencies), or shader packs with `kind: "shader"` |
| `check_mod_updates`, `update_mods` | Update browser-installed mods |
| `export_modpack` | Export an instance as a `.mrpack` |
| `list_mod_projects`, `get_mod_project`, `create_mod` | Mod projects from version-matched templates |
| `build_mod` | Compile with Gradle; returns compiler errors |
| `install_mod` | Build and install into the instance (replaces older builds) |
| `run_dev_client`, `stop_dev_client`, `read_dev_log` | Offline test client (`gradle runClient`) |
| `launch_game`, `stop_game`, `read_game_log` | Play the real instance; read `latest.log`, raw output or the newest crash report |
| `get_crash_info` | Summary of the latest crash and the mods in its stack trace |
| `get_live_status`, `hotswap_mod` | Live mode state; push code changes into the running game |
| `define_live_block`, `define_live_item`, `remove_live_content` | Add or change content while the game runs |
| `give_live_content`, `run_game_command` | Give live content to the player; run a command in the singleplayer world |

## Version support

- **Playing**: any Minecraft version in Mojang's manifest, including snapshots,
  with the loaders listed under [Features](#features).
- **Claude's mod templates**: Fabric and Quilt on Minecraft 1.14.4 and newer
  (official Mojang mappings; no mappings from 26.1, which is unobfuscated; Quilt
  projects are Fabric mods, which Quilt runs), NeoForge on 1.20.2 and newer, and
  Forge on 1.7.10, 1.12.2 (RetroFuturaGradle) and 1.17 and newer (from Forge's
  own MDK). There are no templates for Legacy Fabric instances; they can still
  play and use mods from the browser.

## Developing

```
cargo test -p launcher-core                         # core unit + API tests
cargo run -p launcher-core --bin launcher-headless  # the core without a window
cd ui && npx vite                                   # then open http://localhost:5173/?port=<port>&token=<token> from api.json
```

Set `MIO_CRAFT_HOME` to use a separate data folder while developing (both
the core and the MCP server respect it).
## Live mode

**Experimental.** Live mode has had little real-world testing, and the
companion mod behind content slots has not yet been verified against a released
Minecraft 26.x. Expect rough edges and back up your worlds.

Change a game while it runs, without restarting. Open an instance's **Edit**
dialog; the toggles apply the next time you press Play. Fabric on Minecraft
26.1+ only (unobfuscated), singleplayer.

| Toggle | What it does | Risk |
|---|---|---|
| **Hotswap code** | Runs the game on JetBrains Runtime with enhanced class redefinition, Mixin's hot-swap agent, and the launcher's agent. `hotswap_mod` (or ⚡ Hotswap on a project) compiles and pushes only changed classes. Adding methods and fields works; code that only runs at startup doesn't re-run. The jar is updated when the game exits. | Experimental |
| **Content slots** | The companion mod pre-registers blank blocks and items (64 of each by default). Claude fills a slot with a name, texture, hardness, light, drops and behaviour code, all live. Behaviour classes reload in a fresh class loader whenever they're recompiled. | Experimental |
| **Instant textures** | Paints new textures straight into the block atlas, in spots reserved at startup. Off: textures go into a resource pack and the game reloads resources automatically (a few seconds). | Experimental |
| **Unfreeze registries** | Experimental. Registers real blocks and items after startup (both threads paused), patches the lookups Minecraft builds from its registries, then reloads resources for the new models. | Can glitch or crash; back up worlds |

Limits of content slots: light changes apply to blocks placed afterwards, the
slot count is fixed per session, and content keeps the slot's id
(`claude_live:slot_block_3`) in the world. Turning content slots off removes the
companion mod, so blocks placed from slots disappear from worlds.

The companion mod is generated and built by the launcher the first time live
content is enabled (`%APPDATA%\MioCraft\live`), and installed or
removed at each launch to match the toggles. It also installs Fabric API, which
it needs.

## Crashes

If a game crashes (it writes a crash report, or exits with an error), the
instance shows a banner with the crash description, the first exception and the
installed mods that appear in the stack trace. **Ask Claude to fix** opens Claude
Code with all of that. If one of Claude's own mods is involved, it opens in that
mod's project and Claude fixes and reinstalls it. For third-party mods it explains
the problem and asks before changing anything.

## Modpacks

**From other launchers**: the download button next to *Instances* (or *New
instance*) lists the instances of Prism Launcher, PolyMC, the CurseForge app,
the Modrinth App and the Minecraft Launcher found on this computer (MultiMC
is portable, so it isn't found by itself). Tick the
ones to bring over; each is copied into a new instance with its mods, worlds,
configs and options. The other launcher's files are only read, never changed.
Its logs, caches and own files are skipped, accounts and sign-in data are never
imported (the Modrinth App's database is read from a temporary copy, and only
its instance tables are queried), and commands, wrapper programs, environment
variables and JVM arguments are not carried over (only the memory setting is).
From the Minecraft
Launcher's shared `.minecraft` folder only worlds, mods, configs, resource and
shader packs, screenshots, options and the server list are copied. Mods that
came from Modrinth or CurseForge keep their origin, so update checks work.

**Import a file**: the same window takes a `.mrpack`. Fabric,
Quilt, Forge and NeoForge packs are supported. Files are only downloaded
from the hosts the format allows (Modrinth's CDN, GitHub, GitLab) and checked
against their hashes.

**Export**: *Export* on an instance writes a `.mrpack` to the `exports` folder.
Modrinth mods are linked rather than copied, and mods Claude made are included.
Mods installed from CurseForge are always left out: their files may only be
downloaded from CurseForge, so players install them from there. Mods added by
hand are left out unless you tick the box confirming you're allowed to share
them.

## Privacy

MioCraft has no telemetry, analytics or accounts of its own, and nothing is
sent to the author. It only contacts the services it needs (Mojang, the mod
loaders, Modrinth, CurseForge if you add a key, and Microsoft for sign-in). You
sign in on Microsoft's own page, so MioCraft never sees your password, and the
sign-in tokens are kept in Windows Credential Manager.

The full details are in the [privacy policy](PRIVACY.md).

## Legal

NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR
MICROSOFT. Not affiliated with Anthropic either.

Playing an instance requires signing in with a Microsoft account that owns
Minecraft: Java Edition. The only thing that runs without an account is the mod
development test client that Fabric's and NeoForge's own build tools provide
(`gradle runClient`), which is for testing a mod you're building, not for
playing. The launcher downloads game files from
Mojang's servers and doesn't redistribute them.

MioCraft is open source under the [MIT License](LICENSE). The
[Monocraft](https://github.com/IdreesInc/Monocraft) font in `ui/public/fonts` is by Idrees Hassan,
under the [SIL Open Font License 1.1](ui/public/fonts/Monocraft-OFL.txt).
