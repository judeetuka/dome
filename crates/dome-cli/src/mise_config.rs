//! The tools a foundation installs, written the way mise reads them.
//!
//! mise has around twenty backends - aqua, ubi, npm, cargo, go, pypi, github, http, vfox and the
//! rest - and each tool can carry options (components, targets, asset_pattern, npm_args). Trying
//! to translate that into command-line arguments would mean following mise's releases forever and
//! supporting a subset forever. Writing the configuration and letting mise read it supports what
//! mise supports, because mise is doing the reading.

use dome_config::foundation_recipe::{PackageSource, PackageSpec};

/// Render a `mise.toml` for the tools a recipe asks for.
///
/// Returns None when the recipe asks mise for nothing, so an image with no manager stays a shell.
pub fn config(packages: &[PackageSpec]) -> Option<String> {
    let mut tools = toml::map::Map::new();

    for package in packages {
        if package.source != PackageSource::Mise {
            continue;
        }

        let value = match (&package.options.is_empty(), &package.version) {
            // A plain version is what mise calls a request.
            (true, Some(version)) => toml::Value::String(version.clone()),
            (true, None) => toml::Value::String("latest".to_owned()),
            // Options mean a table, and the version joins it as mise's own key.
            _ => {
                let mut table = toml::map::Map::new();

                for (key, value) in &package.options {
                    table.insert(key.clone(), value.clone());
                }

                if let Some(version) = &package.version {
                    table.insert("version".to_owned(), toml::Value::String(version.clone()));
                }

                toml::Value::Table(table)
            }
        };

        tools.insert(package.name.clone(), value);
    }

    if tools.is_empty() {
        return None;
    }

    let mut document = toml::map::Map::new();
    document.insert("tools".to_owned(), toml::Value::Table(tools));

    toml::to_string(&toml::Value::Table(document)).ok()
}
