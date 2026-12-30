//! Finds the room's files: next to the program, or in the workspace it was built in.

use std::path::{Path, PathBuf};

use runout_scene::Look;

const ASSETS: &str = "assets";
const FILES: [&str; 4] = ["scene.json", "room.bin", "masks.png", "tone.bin"];

/// The `assets` folder, given the folder the program is in. It has to hold the room that is shown
/// when nothing else can be.
pub fn find(program: &Path) -> Result<PathBuf, String> {
    let workspace = program
        .ancestors()
        .skip(1)
        .find(|folder| folder.join("Cargo.toml").is_file());
    let mut problems = Vec::new();
    for base in std::iter::once(program).chain(workspace) {
        let assets = base.join(ASSETS);
        let folder = assets.join(Look::default().folder());
        let missing = missing(&folder);
        if missing.is_empty() {
            return Ok(assets);
        }
        problems.push(format!("  {}: no {}", folder.display(), missing.join(", ")));
    }
    Err(format!(
        "The room's pictures are missing. The `assets` folder belongs next to the program. Looked in:\n{}",
        problems.join("\n")
    ))
}

/// Whether the files of this view are there.
pub fn has(assets: &Path, look: &Look) -> bool {
    missing(&assets.join(look.folder())).is_empty()
}

fn missing(folder: &Path) -> Vec<&'static str> {
    FILES
        .into_iter()
        .filter(|file| !folder.join(file).is_file())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use runout_scene::SceneKind;
    use std::fs;

    /// Deletes its folder at the end, also when a test fails.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("runout-{}-{name}", std::process::id()));
            fs::create_dir_all(&folder).expect("a folder");
            Self(folder)
        }

        fn room(&self, base: &str, files: &[&str]) -> PathBuf {
            let assets = self.0.join(base).join("assets");
            let folder = assets.join("evening").join("wide");
            fs::create_dir_all(&folder).expect("a folder");
            for file in files {
                fs::write(folder.join(file), "x").expect("a file");
            }
            assets
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn next_to_the_program_comes_before_the_workspace() {
        let scratch = Scratch::new("assets-order");
        let program = scratch.0.join("target").join("release");
        fs::create_dir_all(&program).expect("a folder");
        let in_workspace = scratch.room("", &FILES);
        // Not a workspace yet, so nothing above the program counts.
        assert!(find(&program).is_err());
        fs::write(scratch.0.join("Cargo.toml"), "").expect("a file");
        assert_eq!(find(&program), Ok(in_workspace));
        let beside = scratch.room("target/release", &FILES);
        assert_eq!(find(&program), Ok(beside.clone()));
        assert!(has(&beside, &Look::default()));
        let day = Look {
            scene: SceneKind::Day,
            ..Look::default()
        };
        assert!(!has(&beside, &day));
    }

    #[test]
    fn the_error_names_what_is_missing() {
        let scratch = Scratch::new("assets-missing");
        scratch.room("", &["scene.json", "tone.bin"]);
        let error = find(&scratch.0).expect_err("incomplete");
        assert!(error.contains("room.bin, masks.png"), "{error}");
        assert!(!error.contains("scene.json"), "{error}");
    }
}
