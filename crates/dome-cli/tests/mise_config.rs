//! What a recipe asks mise for, written the way mise reads it.

use dome_cli::mise_config;
use dome_config::foundation_recipe::Packages;

#[test]
fn a_recipe_becomes_mise_configuration() {
    let packages = Packages::parse(&[
        "mise:node@20".to_owned(),
        "mise:aqua:BurntSushi/ripgrep@14".to_owned(),
        "rust@stable".to_owned(),
    ])
    .expect("packages");

    let config = mise_config::config(&packages.packages).expect("configuration");

    // A version becomes a request; a backend-prefixed name is passed through as mise writes it.
    assert!(config.contains("node = \"20\""), "{config}");
    assert!(
        config.contains("[tools]"),
        "mise reads a tools table: {config}"
    );
    assert!(config.contains("ripgrep"), "{config}");
}

#[test]
fn a_recipe_without_tools_asks_for_nothing() {
    let packages = Packages::parse(&[]).expect("packages");
    assert!(mise_config::config(&packages.packages).is_none());
}
