//! Every file a shipped scene names exists and has the size its format and resolution give.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// One line per file of the scene folder that is missing or wrong, naming it.
fn problems(scene: &Path) -> Vec<String> {
    let text = fs::read(scene.join("scene.json")).expect("scene.json");
    let meta: Value = serde_json::from_slice(&text).expect("scene.json is JSON");
    let side = |i: usize| meta["resolution"][i].as_u64().expect("resolution");
    let (width, height) = (side(0), side(1));
    let file = |entry: &Value| entry["file"].as_str().expect("file name").to_owned();

    let mut found = Vec::new();
    let references = meta["references"].as_array().expect("references");
    if references.is_empty() {
        found.push("scene.json: no references".to_owned());
    }
    for name in std::iter::once(file(&meta["image"])).chain(references.iter().map(file)) {
        match fs::read(scene.join(&name)) {
            Ok(png) if is_rgb16_png(&png, width, height) => {}
            Ok(_) => found.push(format!("{name}: not a {width}x{height} 16-bit RGB PNG")),
            Err(e) => found.push(format!("{name}: {e}")),
        }
    }
    let depth = file(&meta["depth"]);
    match fs::metadata(scene.join(&depth)) {
        Ok(m) if m.len() == width * height * 4 => {}
        Ok(m) => found.push(format!("{depth}: {} bytes", m.len())),
        Err(e) => found.push(format!("{depth}: {e}")),
    }
    for name in ["ATTRIBUTION.txt", "LICENSE"] {
        if fs::metadata(scene.join(name)).map_or(0, |m| m.len()) == 0 {
            found.push(format!("{name}: missing or empty"));
        }
    }
    found
}

/// Signature, then the IHDR chunk: width, height, bit depth 16, colour type 2.
fn is_rgb16_png(png: &[u8], width: u64, height: u64) -> bool {
    let be = |at: usize| u64::from(u32::from_be_bytes(png[at..at + 4].try_into().unwrap()));
    png.len() > 26
        && png.starts_with(b"\x89PNG\r\n\x1a\n")
        && &png[12..16] == b"IHDR"
        && (be(16), be(20)) == (width, height)
        && png[24..26] == [16, 2]
}

fn scenes() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes");
    let folders: Vec<PathBuf> = fs::read_dir(&root)
        .expect("the scenes folder")
        .map(|entry| entry.expect("scenes entry").path())
        .collect();
    assert!(!folders.is_empty(), "no scene under {}", root.display());
    folders
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create folder");
    for entry in fs::read_dir(from).expect("read folder") {
        let entry = entry.expect("folder entry");
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy file");
        }
    }
}

#[test]
fn every_file_a_scene_names_is_complete() {
    for scene in scenes() {
        assert_eq!(
            problems(&scene),
            Vec::<String>::new(),
            "{}",
            scene.display()
        );
    }
}

#[test]
fn a_cut_depth_map_and_a_missing_reference_are_each_named() {
    let damaged = Path::new(env!("CARGO_TARGET_TMPDIR")).join("damaged_scene");
    let _ = fs::remove_dir_all(&damaged);
    copy(&scenes()[0], &damaged);
    let depth = fs::read(damaged.join("depth.f32")).expect("depth.f32");
    fs::write(damaged.join("depth.f32"), &depth[..depth.len() - 4]).expect("cut depth.f32");
    let meta: Value =
        serde_json::from_slice(&fs::read(damaged.join("scene.json")).expect("scene.json"))
            .expect("scene.json is JSON");
    let reference = meta["references"][0]["file"].as_str().expect("file name");
    fs::remove_file(damaged.join(reference)).expect("remove one reference");

    let found = problems(&damaged);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].starts_with(reference), "{found:?}");
    assert!(found[1].starts_with("depth.f32"), "{found:?}");
}
