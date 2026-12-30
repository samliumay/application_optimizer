//! The parity harness as a test. Ignored by default: it needs the Rust server to be implemented (and
//! Python 3.12+ for the comparison). Run it with `rust/parity/run.sh` or
//! `cargo test -p giga-parity -- --ignored`.

#[test]
#[ignore = "starts both servers; run rust/parity/run.sh (inside unshare -rn)"]
fn python_and_rust_answer_the_same() {
    if std::env::var_os("GIGA_PARITY_SANDBOXED").is_none() {
        eprintln!("skipped: run inside `unshare -rn` with GIGA_PARITY_SANDBOXED=1 (rust/parity/run.sh does)");
        return;
    }
    let options = giga_parity::Options {
        python_only: false,
        record: None,
        sandboxed: std::env::var_os("GIGA_PARITY_SANDBOXED").is_some(),
    };
    let report = giga_parity::run(&options).expect("the harness runs");
    print!("{}", report.render());
    assert!(!report.failed(), "the servers differ; see the report above");
}

#[test]
fn the_fixture_prepares_without_python() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("rs");
    giga_parity::prepare_root(&root, false).unwrap();
    let profile = std::fs::read_to_string(root.join("config/profile.json")).unwrap();
    assert!(!profile.contains("{ROOT}") && profile.contains(&root.display().to_string()));
    assert!(std::fs::read(root.join("data/cvs/Fixture_CV.pdf")).unwrap().starts_with(b"%PDF-"));
    assert!(giga_parity::cases(false).len() > 40);
}
