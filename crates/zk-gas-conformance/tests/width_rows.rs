//! Runs the vectors behind taiko-mono's Lean width rows through alethia-reth's production factory:
//! natively, and with the `risc0` feature inside the riscv32 RISC Zero width guest (execute only).

use std::path::PathBuf;

use raiko2_zk_gas_conformance::{corpus::WidthSuite, harness::run_cases};

/// Whether `ZK_GAS_VECTORS_REQUIRED=1` turns missing inputs into failures.
fn required() -> bool {
    std::env::var_os("ZK_GAS_VECTORS_REQUIRED").is_some_and(|value| value == "1")
}

/// The path in environment variable `name`, or `None` to skip.
fn env_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os(name).map(PathBuf::from);
    assert!(
        path.is_some() || !required(),
        "ZK_GAS_VECTORS_REQUIRED=1 needs {name}"
    );
    path
}

/// The width suite of the corpus in `ZK_GAS_VECTORS_DIR`.
fn suite() -> Option<WidthSuite> {
    let dir = env_path("ZK_GAS_VECTORS_DIR")?;
    Some(WidthSuite::load(&dir).unwrap_or_else(|err| panic!("{err}")))
}

#[test]
fn native_runs_match_corpus_and_lean_rows() {
    let Some(suite) = suite() else {
        eprintln!("skip: ZK_GAS_VECTORS_DIR unset");
        return;
    };
    let output = run_cases(&suite.guest_cases()).unwrap_or_else(|err| panic!("{err}"));
    let summary = suite
        .check(&output, usize::BITS)
        .unwrap_or_else(|err| panic!("native run: {err}"));
    eprintln!("native {}-bit run: {summary:?}", usize::BITS);
}

#[cfg(feature = "risc0")]
#[test]
fn risc0_guest_runs_match_corpus_and_lean_rows() {
    use raiko2_zk_gas_conformance::harness::GuestOutput;
    use risc0_zkvm::{ExecutorEnv, ExitCode, compute_image_id, local_executor};

    let Some(suite) = suite() else {
        eprintln!("skip: ZK_GAS_VECTORS_DIR unset");
        return;
    };
    let Some(elf_path) = env_path("ZK_GAS_WIDTH_GUEST_ELF") else {
        eprintln!("skip: ZK_GAS_WIDTH_GUEST_ELF unset");
        return;
    };
    let elf =
        std::fs::read(&elf_path).unwrap_or_else(|err| panic!("{}: {err}", elf_path.display()));
    let binary = risc0_binfmt::ProgramBinary::new(&elf, risc0_zkos_v1compat::V1COMPAT_ELF).encode();
    let mut builder = ExecutorEnv::builder();
    builder
        .write(&suite.guest_cases())
        .unwrap_or_else(|err| panic!("guest input: {err}"));
    let env = builder
        .build()
        .unwrap_or_else(|err| panic!("guest env: {err}"));
    // Execute only: no segment is proven.
    let session = local_executor()
        .execute(env, &binary)
        .unwrap_or_else(|err| panic!("guest execution: {err}"));
    assert_eq!(session.exit_code, ExitCode::Halted(0), "guest exit");
    let output: GuestOutput = session
        .journal
        .decode()
        .unwrap_or_else(|err| panic!("guest journal: {err}"));
    let summary = suite
        .check(&output, 32)
        .unwrap_or_else(|err| panic!("riscv32 guest: {err}"));
    let image_id = compute_image_id(&binary).unwrap_or_else(|err| panic!("image id: {err}"));
    eprintln!(
        "riscv32 RISC Zero guest {image_id}: {summary:?}, {} user cycles in {} segments",
        session.cycles(),
        session.segments.len()
    );
}
