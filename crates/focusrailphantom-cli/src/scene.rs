// SPDX-License-Identifier: GPL-3.0-only
//! Finds a shipped scene: beside the program, in the library's source folder, or
//! by downloading it beside the program.

use std::path::Path;
use std::process::{self, Command};
use std::{env, fs};

use focusrailphantom::image::Scene;

/// The files of a scene folder that are downloaded.
const FILES: [&str; 5] = [
    "scene.json",
    "image.png",
    "depth.f32",
    "LICENSE",
    "ATTRIBUTION.txt",
];

/// Where the shipped scenes of this version are downloaded from.
const SCENES_URL: &str = concat!(
    "https://raw.githubusercontent.com/jjjsood/FocusRailPhantom/v",
    env!("CARGO_PKG_VERSION"),
    "/crates/focusrailphantom/scenes"
);

/// The shipped scene `name`: `scenes/<name>` beside the program, else the one
/// in the library's source folder, else downloaded beside the program.
/// `FOCUSRAILPHANTOM_SCENE_URL` names another address to download from and
/// passes over the source folder.
pub(crate) fn shipped(name: &str) -> Result<Scene, String> {
    if !Scene::names().contains(&name) {
        return Scene::shipped(name).map_err(|e| e.to_string());
    }
    let program = env::current_exe().map_err(|e| format!("cannot find the program: {e}"))?;
    let scenes = program.with_file_name("scenes");
    let dir = scenes.join(name);
    if dir.exists() {
        return load(&dir);
    }
    let other = env::var("FOCUSRAILPHANTOM_SCENE_URL").ok();
    if other.is_none()
        && let Ok(scene) = Scene::shipped(name)
    {
        return Ok(scene);
    }
    let url = format!("{}/{name}", other.as_deref().unwrap_or(SCENES_URL));
    download(&url, &scenes, name)
}

fn load(dir: &Path) -> Result<Scene, String> {
    Scene::load(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Fetches the scene at `url` into `scenes/<name>`. The files arrive in a folder
/// of their own, which takes the name once they load as a scene. A failure
/// leaves nothing behind.
fn download(url: &str, scenes: &Path, name: &str) -> Result<Scene, String> {
    let dir = scenes.join(name);
    eprintln!("downloading the scene from {url} into {}", dir.display());
    let part = scenes.join(format!(".{name}.part-{}", process::id()));
    let new = !scenes.exists();
    let fetched = fetch_scene(url, &part).and_then(|()| match fs::rename(&part, &dir) {
        // Another run of the program may have put the scene there meanwhile.
        Err(e) if !dir.exists() => Err(format!("cannot create {}: {e}", dir.display())),
        _ => Ok(()),
    });
    // Both are there only as far as this run came; a folder that stays does no
    // harm.
    let _ = fs::remove_dir_all(&part);
    if fetched.is_err() && new {
        let _ = fs::remove_dir(scenes);
    }
    fetched.map_err(|cause| by_hand(&cause, url, &dir))?;
    load(&dir)
}

/// Downloads the files of the scene at `url` into the folder `part`.
fn fetch_scene(url: &str, part: &Path) -> Result<(), String> {
    fs::create_dir_all(part).map_err(|e| format!("cannot create {}: {e}", part.display()))?;
    for file in FILES {
        fetch(&format!("{url}/{file}"), &part.join(file))?;
    }
    Scene::load(part)
        .map(drop)
        .map_err(|e| format!("the downloaded files are no scene: {e}"))
}

/// The error of a download, with what it takes to fetch the scene by hand.
fn by_hand(cause: &str, url: &str, dir: &Path) -> String {
    let files: String = FILES
        .iter()
        .map(|file| format!("\n  {url}/{file}"))
        .collect();
    format!(
        "{cause}\nTo get the scene by hand, save these files{files}\ninto the folder\n  {}\n\
         or into a folder of your own and pass it as --scene <folder>.",
        dir.display()
    )
}

/// Downloads `url` to `file` with the system's `curl`.
fn fetch(url: &str, file: &Path) -> Result<(), String> {
    let output = Command::new("curl")
        .args(["--fail", "--location", "--silent", "--show-error"])
        .arg("--output")
        .arg(file)
        .arg(url)
        .output()
        .map_err(|e| format!("cannot run curl: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}
