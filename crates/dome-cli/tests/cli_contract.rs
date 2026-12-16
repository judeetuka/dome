use dome_cli::{CliError, run};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

const VALID: &str = "../../tests/fixtures/valid.cell.toml";
const INVALID_LIMITS: &str = "../../tests/fixtures/invalid-limits.cell.toml";

#[test]
fn version_reports_the_crate_version() -> TestResult {
    let output = run(argv(&["--version"]))?;

    assert!(output.contains("dome"), "got {output}");
    assert!(output.contains("0.1.0"), "got {output}");
    Ok(())
}

#[test]
fn validate_accepts_the_shared_fixture() -> TestResult {
    let output = run(argv(&["validate", VALID]))?;

    assert!(output.contains("[validation]"));
    assert!(output.contains("valid = true"));
    assert!(output.contains("foundation = \"dome/buildroot:minimal\""));
    assert!(output.contains("published_ports = 1"));
    Ok(())
}

#[test]
fn validate_human_format_is_readable() -> TestResult {
    let output = run(argv(&["validate", VALID, "--format", "human"]))?;

    assert!(output.contains("valid"));
    assert!(output.contains("foundation: dome/buildroot:minimal"));
    assert!(output.contains("512 MiB memory"));
    Ok(())
}

#[test]
fn validate_reports_every_rule_violation_at_once() {
    let error = run(argv(&["validate", INVALID_LIMITS])).unwrap_err();

    match error {
        CliError::InvalidBlueprint {
            count, messages, ..
        } => {
            assert_eq!(count, 4, "expected four problems, got {messages}");
            assert!(messages.contains("memory_mib"));
            assert!(messages.contains("storage_mib"));
            assert!(messages.contains("published twice"));
            assert!(messages.contains("blocked host path"));
        }
        other => panic!("expected InvalidBlueprint, got {other:?}"),
    }
}

#[test]
fn validation_failure_exits_3() {
    let error = run(argv(&["validate", INVALID_LIMITS])).unwrap_err();
    assert_eq!(error.exit_code(), 3);
}

#[test]
fn unreadable_blueprint_is_a_validation_failure() {
    let error = run(argv(&["validate", "definitely-not-here.cell.toml"])).unwrap_err();

    assert!(matches!(error, CliError::UnreadableFile { .. }));
    assert_eq!(error.exit_code(), 3);
    assert!(error.to_string().contains("definitely-not-here"));
}

#[test]
fn unimplemented_commands_exit_2_and_say_so() {
    // run, stop, ps, build, release, inspect, export and import are all implemented now. Only
    // the one command that genuinely does not exist yet is listed here.
    let cases: [&[&str]; 1] = [&["foundation", "info", "base.dome"]];

    for case in cases {
        let error = run(argv(case)).unwrap_err();
        assert!(
            matches!(error, CliError::NotYetImplemented(_)),
            "{case:?} gave {error:?}"
        );
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("not implemented"));
    }
}

#[test]
fn run_without_an_installed_foundation_explains_itself() {
    // The chamber commands are real now, so a missing foundation is an environment failure
    // rather than "not implemented": exit code 5, and a message naming the path it wanted.
    let error = run(argv(&[
        "run",
        VALID,
        "--foundations",
        "/nonexistent-dome-foundations",
    ]))
    .unwrap_err();

    assert!(matches!(error, CliError::Failed(_)), "{error:?}");
    assert_eq!(error.exit_code(), 5);
    assert!(error.to_string().contains("is not installed"), "{error}");
}

#[test]
fn ps_on_an_empty_state_directory_says_so() {
    let dir = std::env::temp_dir().join(format!("dome-ps-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let output = run(argv(&["ps", "--state", dir.to_str().unwrap()])).expect("ps");
    assert!(
        output.contains("no chambers") || output.contains("CHAMBER"),
        "{output}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn release_requires_an_output_path() {
    let error = run(argv(&[
        "release", "--cell", VALID, "--kernel", "vmlinuz", "--keys", "keys",
    ]))
    .unwrap_err();

    assert!(matches!(error, CliError::Usage(_)));
    assert!(error.to_string().contains("--output"));
}

#[test]
fn release_rejects_an_unknown_protection_tier() {
    let error = run(argv(&[
        "release",
        "--cell",
        VALID,
        "--kernel",
        "vmlinuz",
        "--keys",
        "keys",
        "--output",
        "out.dome",
        "--captured-on",
        "wishful-thinking",
    ]))
    .unwrap_err();

    assert!(matches!(error, CliError::Usage(_)));
    assert!(error.to_string().contains("protection tier"));
}

#[test]
fn the_cli_offers_the_release_commands() {
    // The contract is that these exist and parse; they are exercised for real in release.rs.
    for case in [
        &["keygen", "--out", "/tmp/dome-keys-"][..],
        &["inspect", "artifact.dome", "--keys", "keys"][..],
    ] {
        let result = run(argv(case));
        assert!(
            result.is_ok() || matches!(result.unwrap_err(), CliError::Failed(_)),
            "{case:?}"
        );
    }
}

#[test]
fn unknown_subcommand_is_a_usage_error() {
    let error = run(argv(&["bogus"])).unwrap_err();

    assert!(matches!(error, CliError::Usage(_)));
    assert!(error.to_string().contains("bogus"));
    assert_eq!(error.exit_code(), 2);
}

#[test]
fn unknown_format_is_a_usage_error() {
    let error = run(argv(&["doctor", "--format", "yaml"])).unwrap_err();

    assert!(matches!(error, CliError::Usage(_)));
    assert!(error.to_string().contains("yaml"));
}

#[test]
fn completions_are_generated_for_every_shell() -> TestResult {
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        let output = run(argv(&["completions", shell]))?;
        assert!(!output.trim().is_empty(), "{shell} produced nothing");
    }

    let bash = run(argv(&["completions", "bash"]))?;
    assert!(
        bash.contains("dome"),
        "completion should mention the binary"
    );
    Ok(())
}

#[test]
fn build_list_reports_where_recipes_come_from() {
    // build --list used to be a stub; it now answers, because recipes are ordinary files.
    let output = run(argv(&["build", "--list"])).expect("list");
    assert!(output.contains("--recipe"), "{output}");
}

#[test]
fn build_without_inputs_is_a_usage_error() {
    let error = run(argv(&["build"])).unwrap_err();
    assert!(matches!(error, CliError::Usage(_)), "{error:?}");
    assert!(error.to_string().contains("--recipe"), "{error}");
}

#[test]
fn doctor_toml_declares_a_schema_version() -> TestResult {
    // docs/cli-contract.md section 4: --format toml is a stable contract and must
    // carry schema_version so consumers can detect a break.
    let output = run(argv(&["doctor"]))?;

    assert!(
        output.starts_with("schema_version = 1"),
        "schema_version must come first, got: {}",
        output.lines().next().unwrap_or_default()
    );
    Ok(())
}

#[test]
fn foundation_list_on_an_empty_store_says_so() {
    let dir = std::env::temp_dir().join(format!("dome-store-empty-list-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let output = run(argv(&[
        "foundation",
        "list",
        "--store",
        dir.to_str().unwrap(),
    ]))
    .expect("list");
    assert!(output.contains("no foundations"), "{output}");
}

#[test]
fn foundation_prune_on_an_empty_store_says_so() {
    let dir = std::env::temp_dir().join(format!("dome-store-prune-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let output = run(argv(&[
        "foundation",
        "prune",
        "--store",
        dir.to_str().unwrap(),
    ]))
    .expect("prune");
    assert!(output.contains("nothing to prune"), "{output}");
}

#[test]
fn foundation_list_reports_what_is_stored() {
    let dir = std::env::temp_dir().join(format!("dome-store-full-list-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");

    let image = dir.join("base.img");
    std::fs::write(&image, vec![0xEEu8; 2048]).expect("image");

    let store = dome_image::store::FoundationStore::at(dir.join("store"));
    store
        .insert(&image, dome_image::store::ARCH_X86_64, "alpine")
        .expect("insert");

    let output = run(argv(&[
        "foundation",
        "list",
        "--store",
        dir.join("store").to_str().unwrap(),
    ]))
    .expect("list");

    assert!(output.contains("x86_64"), "{output}");
    assert!(output.contains("alpine"), "{output}");
    assert!(output.contains("2.0 KiB"), "a readable size: {output}");

    let _ = std::fs::remove_dir_all(&dir);
}
