//! An aperture is declared, checked, and refused when it would mean the wrong directory.

use dome_config::foundation_recipe::{Aperture, Recipe};

#[test]
fn an_aperture_is_declared_with_a_mount_point() {
    let recipe = Recipe::from_toml(
        "[foundation]\nname = \"app\"\n\n[aperture]\nhost = \"/home/dev/project\"\nmount = \"/project\"\n",
    )
    .expect("recipe");

    let aperture = recipe.aperture.expect("an aperture");
    assert_eq!(aperture.host, "/home/dev/project");
    assert_eq!(aperture.mount, "/project");
}

#[test]
fn an_aperture_without_a_mount_point_appears_at_work() {
    let recipe = Recipe::from_toml(
        "[foundation]\nname = \"app\"\n\n[aperture]\nhost = \"/home/dev/project\"\n",
    )
    .expect("recipe");

    assert_eq!(
        recipe.aperture.expect("an aperture").mount,
        Aperture::DEFAULT_MOUNT
    );
}

#[test]
fn a_relative_aperture_is_refused() {
    // A relative path would mean a different directory depending on where the build ran, which is
    // exactly the kind of quiet difference an aperture must not have.
    let error =
        Recipe::from_toml("[foundation]\nname = \"app\"\n\n[aperture]\nhost = \"project\"\n")
            .expect_err("a relative host is refused");

    assert!(format!("{error}").contains("absolute"), "{error}");
}

#[test]
fn a_recipe_without_an_aperture_has_none() {
    let recipe = Recipe::from_toml("[foundation]\nname = \"app\"\n").expect("recipe");
    assert!(recipe.aperture.is_none(), "no aperture unless asked for");
}
