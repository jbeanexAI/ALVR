use alvr_common::{
    anyhow::{anyhow, bail, Context, Result},
    info, show_e, show_w,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PIN_FILE: &str = "steamvr_pin.json";
const STEAMVR_APP_ID: &str = "250820";

/// Optional SteamVR version pin, read from steamvr_pin.json next to session.json:
///
/// { "version": "2.15.6", "files": "C:\\alvr-debug\\steamvr-2.15.6",
///   "depot_manifests": { "250821": "8656455625348860565", "250824": "8448055372836238157" } }
///
/// "files" holds the pinned depot folders (depot_250821, ...) as written by the Steam console's download_depot. With a
/// pin, SteamVR is started directly instead of through Steam, which would install any pending update first. If Steam
/// has replaced the pinned version, the pinned files are copied back over its install before starting.
#[derive(Deserialize)]
struct SteamVrPin {
    version: String,
    files: PathBuf,
    #[serde(default)]
    depot_manifests: BTreeMap<String, String>,
}

pub fn start_steamvr() {
    let config_dir = crate::get_filesystem_layout().config_dir;
    let pin_path = config_dir.join(PIN_FILE);
    if !pin_path.exists() {
        Command::new("cmd")
            .args(["/C", "start", "steam://rungameid/250820"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .ok();
        return;
    }

    let result = fs::read_to_string(&pin_path)
        .with_context(|| format!("Failed to read {}", pin_path.display()))
        .and_then(|text| {
            serde_json::from_str::<SteamVrPin>(&text).context("Invalid steamvr_pin.json")
        })
        .and_then(|pin| ensure_pinned_steamvr(&pin, &config_dir));
    match result {
        Ok(vrstartup) => {
            if let Err(e) = Command::new(&vrstartup)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
            {
                show_e(format!("Failed to start {}: {e}", vrstartup.display()));
            }
        }
        Err(e) => show_e(format!("SteamVR was not started: {e:#}")),
    }
}

pub fn kill_process(pid: u32) {
    Command::new("taskkill.exe")
        .args(["/PID", &pid.to_string(), "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok();
}

/// Returns vrstartup.exe of an install holding the pinned version, restoring the pinned files first if needed.
fn ensure_pinned_steamvr(pin: &SteamVrPin, config_dir: &Path) -> Result<PathBuf> {
    let runtime = alvr_server_io::steamvr_root_dir()?;
    let vrstartup = runtime.join(r"bin\win64\vrstartup.exe");
    let installed = product_version(&runtime.join(r"bin\win64\vrserver.exe"));
    if installed.as_deref() == Some(pin.version.as_str()) {
        return Ok(vrstartup);
    }

    // The pin's own copy first, then download_depot's output folder in the same Steam library.
    let downloaded = runtime
        .parent()
        .and_then(Path::parent)
        .map(|steamapps| steamapps.join(r"content\app_250820"));
    let Some(source) = [Some(pin.files.clone()), downloaded]
        .into_iter()
        .flatten()
        .find(|dir| {
            product_version(&dir.join(r"depot_250821\bin\win64\vrserver.exe")).as_deref()
                == Some(pin.version.as_str())
        })
    else {
        request_download(pin, config_dir);
        bail!(
            "SteamVR {} was not found in {}. Download it from the Steam console (see the open Notepad window), then \
             launch SteamVR again.",
            pin.version,
            pin.files.display()
        );
    };

    let backup = config_dir
        .join("steamvr-pin-backups")
        .join(chrono::Local::now().format("%Y%m%d-%H%M%S").to_string());
    let moved = restore_pinned(&source, &runtime, &backup)?;
    if source != pin.files {
        copy_tree(&source, &pin.files)?;
    }

    let restored = product_version(&runtime.join(r"bin\win64\vrserver.exe"));
    if restored.as_deref() != Some(pin.version.as_str()) {
        bail!(
            "Restored SteamVR reports version {restored:?}, expected {}",
            pin.version
        );
    }
    let note = if moved.is_empty() {
        String::new()
    } else {
        format!(
            " Moved newer drivers {} to {}.",
            moved.join(", "),
            backup.display()
        )
    };
    show_w(format!(
        "Steam had replaced SteamVR {} with {}. Restored {} from {}.{note}",
        pin.version,
        installed.as_deref().unwrap_or("an unknown version"),
        pin.version,
        source.display()
    ));

    Ok(vrstartup)
}

/// Copies every depot folder in `source` over the install, and moves out driver folders that the pinned version doesn't
/// have but a newer one updated (the pinned SteamVR would still load them). Returns the moved driver names.
fn restore_pinned(source: &Path, runtime: &Path, backup: &Path) -> Result<Vec<String>> {
    let mut pinned_drivers = HashSet::new();
    let mut pinned_newest = SystemTime::UNIX_EPOCH;
    for depot in fs::read_dir(source)?.flatten().map(|entry| entry.path()) {
        if !depot.is_dir() {
            continue;
        }
        pinned_newest = pinned_newest.max(newest_modification(&depot));
        if let Ok(drivers) = fs::read_dir(depot.join("drivers")) {
            pinned_drivers.extend(drivers.flatten().map(|entry| entry.file_name()));
        }
        info!("Copying {} to {}", depot.display(), runtime.display());
        copy_tree(&depot, runtime)?;
    }

    let mut moved = vec![];
    for driver in fs::read_dir(runtime.join("drivers"))?.flatten() {
        let path = driver.path();
        if path.is_dir()
            && !pinned_drivers.contains(&driver.file_name())
            && newest_modification(&path) > pinned_newest
        {
            fs::create_dir_all(backup.join("drivers"))?;
            fs::rename(&path, backup.join("drivers").join(driver.file_name()))
                .with_context(|| format!("Failed to move {}", path.display()))?;
            moved.push(driver.file_name().to_string_lossy().into_owned());
        }
    }

    Ok(moved)
}

/// Writes the download_depot commands for the pinned manifests to a text file, opens it and the Steam console.
fn request_download(pin: &SteamVrPin, config_dir: &Path) {
    if pin.depot_manifests.is_empty() {
        return;
    }
    let commands = pin
        .depot_manifests
        .iter()
        .map(|(depot, manifest)| format!("download_depot {STEAMVR_APP_ID} {depot} {manifest}"))
        .collect::<Vec<_>>()
        .join("\r\n");
    let text = format!(
        "SteamVR {} isn't installed and no copy of it was found.\r\n\r\nPaste each line below into the Steam console \
         (it just opened) and wait for \"Depot download complete\" after each one. Then press Launch SteamVR in ALVR \
         again; it copies the downloaded files into place and keeps a copy in {}.\r\n\r\n{commands}\r\n",
        pin.version,
        pin.files.display()
    );
    let path = config_dir.join("steamvr-pin-download.txt");
    if fs::write(&path, text).is_ok() {
        Command::new("notepad.exe").arg(&path).spawn().ok();
    }
    Command::new("cmd")
        .args(["/C", "start", "steam://open/console"])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok();
}

/// ProductVersion from an executable's version resource. SteamVR 2.19 and later report a placeholder 1.1.1 here.
fn product_version(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let key = "ProductVersion\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let start = bytes
        .windows(key.len())
        .position(|window| window == key.as_slice())?
        + key.len();
    let value = bytes[start..]
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .skip_while(|&unit| unit == 0)
        .take_while(|&unit| unit != 0)
        .collect::<Vec<_>>();
    String::from_utf16(&value)
        .ok()
        .map(|version| version.trim().to_owned())
}

fn newest_modification(dir: &Path) -> SystemTime {
    let mut newest = SystemTime::UNIX_EPOCH;
    let Ok(entries) = fs::read_dir(dir) else {
        return newest;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let time = if path.is_dir() {
            newest_modification(&path)
        } else {
            entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH)
        };
        newest = newest.max(time);
    }
    newest
}

fn copy_tree(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(target).with_context(|| format!("Failed to create {}", target.display()))?;
    for entry in
        fs::read_dir(source).with_context(|| format!("Failed to read {}", source.display()))?
    {
        let entry = entry?;
        let destination = target.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &destination)?;
        } else {
            fs::copy(entry.path(), &destination)
                .map_err(|e| anyhow!("Failed to copy to {}: {e}", destination.display()))?;
        }
    }
    Ok(())
}
