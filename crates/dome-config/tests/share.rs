//! A share is written the way a person writes a path.

use std::path::Path;

use dome_config::foundation_recipe::{Recipe, Share};

#[test]
fn a_share_names_a_directory_and_where_it_appears() {
    let recipe = Recipe::from_toml(
        "[foundation]\nname = \"app\"\n\n[share]\npath = \"/srv/project\"\nat = \"/project\"\n",
    )
    .expect("recipe");

    let share = recipe.share.expect("a share");
    assert_eq!(share.path, "/srv/project");
    assert_eq!(share.at, "/project");
}

#[test]
fn a_share_without_a_mount_point_appears_at_work() {
    let recipe =
        Recipe::from_toml("[foundation]\nname = \"app\"\n\n[share]\npath = \"/srv/project\"\n")
            .expect("recipe");

    assert_eq!(recipe.share.expect("a share").at, Share::DEFAULT_AT);
}

#[test]
fn a_relative_share_is_relative_to_the_recipe_not_the_working_directory() {
    // The point of resolving at build time: the same recipe means the same directory wherever it is
    // run from, even when it was written as ".".
    let dir = std::env::temp_dir().join(format!("dome-share-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("project")).expect("scratch");

    let recipe_file = dir.join("dome.toml");
    std::fs::write(&recipe_file, "").expect("recipe file");

    let share = Share::checked("project", None).expect("a share");
    let resolved = share.directory(&recipe_file).expect("resolved");

    assert_eq!(
        resolved,
        dir.join("project").canonicalize().expect("canonical")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dot_means_the_recipe_directory() {
    let dir = std::env::temp_dir().join(format!("dome-share-dot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");

    let recipe_file = dir.join("dome.toml");
    std::fs::write(&recipe_file, "").expect("recipe file");

    let share = Share::checked(".", None).expect("a share");
    assert_eq!(
        share.directory(&recipe_file).expect("resolved"),
        dir.canonicalize().expect("canonical")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_directory_is_named_in_the_error() {
    let recipe_file = Path::new("/nonexistent/dome.toml");
    let share = Share::checked("somewhere", None).expect("a share");

    let error = share
        .directory(recipe_file)
        .expect_err("a missing directory is refused");
    assert!(error.contains("somewhere"), "{error}");
}

#[test]
fn the_mount_point_must_be_absolute() {
    let error = Share::checked("/srv/project", Some("project")).expect_err("refused");
    assert!(error.contains("absolute"), "{error}");
}

#[test]
fn a_recipe_without_a_share_has_none() {
    let recipe = Recipe::from_toml("[foundation]\nname = \"app\"\n").expect("recipe");
    assert!(recipe.share.is_none(), "no share unless asked for");
}
