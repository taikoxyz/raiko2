//! Stage the locked guest engine sources before applying local optimizations.
//! Cargo path overrides preserve the lockfile and apply to transitive users too.
//! Each stage stays next to its guest so relative dependencies keep working.
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use cargo_metadata::MetadataCommand;

use crate::{Backend, provenance::collect_files, util};

pub(super) const STATE_PATCH: &str = "guests/patches/evm2-state.patch";
pub(super) const SP1_STAGE: &str = "guests/.sp1-guest";
const RISC0_STAGE: &str = "guests/.risc0-guest";
const ALETHIA: &str = "aa78c015d0936cca2a806a303f5399cdba596ec4";

/// Whole files of `guests/sp1/patches` and their places in the stage.
const SP1_FILES: [(&str, &str); 3] = [
    ("deferred.rs", "evm2/src/bytecode/deferred.rs"),
    ("u256.rs", "evm2/src/interpreter/instructions/u256.rs"),
    // The entrypoint of sp1-zkvm assembles this file, which defines `memset` too.
    ("mem.s", "zkvm/src/memcpy.s"),
];

pub(super) struct GuestStage {
    path: PathBuf,
    _lock: fs::File,
}

impl GuestStage {
    fn acquire(path: PathBuf) -> Result<Self> {
        let lock = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        lock.try_lock()
            .with_context(|| format!("lock guest build directory {}", path.display()))?;

        match fs::remove_dir_all(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied && path.is_dir() => {
                let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
                let stale = path.with_extension(format!("stale-{stamp}"));
                fs::rename(&path, &stale).with_context(|| {
                    format!("move stale guest build directory {}", path.display())
                })?;
                eprintln!(
                    "[WARN] Could not clean guest build directory ({err}). Moved it to {}",
                    stale.display()
                );
            }
            Err(err) => return Err(err).with_context(|| format!("clean {}", path.display())),
        }
        fs::create_dir(&path)
            .with_context(|| format!("create guest build directory {}", path.display()))?;
        Ok(Self { path, _lock: lock })
    }
}

impl Drop for GuestStage {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.path) {
            eprintln!("[WARN] Could not clean {}: {err}", self.path.display());
        }
    }
}

fn copy_sources(from: &Path, to: &Path, entries: &[&str]) -> Result<()> {
    let mut paths = BTreeSet::new();
    for entry in entries {
        let path = from.join(entry);
        ensure!(path.exists(), "missing guest input {}", path.display());
        collect_files(&path, &mut paths)?;
    }
    for file in paths {
        let dest = to.join(file.strip_prefix(from)?);
        fs::create_dir_all(dest.parent().context("missing parent directory")?)?;
        fs::copy(&file, dest).with_context(|| format!("copy {}", file.display()))?;
    }
    Ok(())
}

/// SP1 uses this stage for compilation. RISC0 consumes the shared patch only in
/// the compatibility test until a separate change opts in its release build.
pub(super) fn prepare(root: &Path, backend: Backend) -> Result<GuestStage> {
    let (guest, stage_dir) = match backend {
        Backend::Sp1 => (root.join("guests/sp1"), SP1_STAGE),
        Backend::Risc0 => (root.join("guests/risc0"), RISC0_STAGE),
        Backend::All => unreachable!("stage one guest at a time"),
    };
    let metadata = MetadataCommand::new()
        .manifest_path(guest.join("Cargo.toml"))
        .other_options(vec!["--locked".into()])
        .exec()?;
    let source = |name: &str, version: &str, origin: &str| -> Result<&Path> {
        let package = metadata
            .packages
            .iter()
            .find(|p| {
                p.name == name
                    && p.version.to_string() == version
                    && p.source.as_ref().is_some_and(|s| s.repr == origin)
            })
            .with_context(|| format!("review {backend:?} patches for changed {name} dependency"))?;
        Ok(package
            .manifest_path
            .parent()
            .context("missing package directory")?
            .as_std_path())
    };
    let evm = source(
        "evm2",
        "1.0.0",
        "registry+https://github.com/rust-lang/crates.io-index",
    )?;
    let stage = GuestStage::acquire(root.join(stage_dir))?;
    copy_sources(&guest, &stage.path, &["Cargo.toml", "Cargo.lock", "src"])?;
    copy_sources(
        evm,
        &stage.path.join("evm2"),
        &["Cargo.toml", "README.md", "build.rs", "src"],
    )?;
    let apply = |patch: &Path| {
        let mut cmd = Command::new("git");
        cmd.current_dir(root)
            .arg("apply")
            .arg(format!("--directory={stage_dir}"))
            .arg(patch);
        util::run(cmd)
    };
    apply(&root.join(STATE_PATCH))?;

    let overrides = if backend == Backend::Sp1 {
        let alethia = source(
            "alethia-reth-evm",
            "1.5.1",
            &format!("git+https://github.com/taikoxyz/alethia-reth?rev={ALETHIA}#{ALETHIA}"),
        )?;
        let zkvm = source(
            "sp1-zkvm",
            "6.8.1",
            "registry+https://github.com/rust-lang/crates.io-index",
        )?;
        copy_sources(&guest, &stage.path, &["embedded-alloc"])?;
        copy_sources(alethia, &stage.path.join("ale-evm"), &["Cargo.toml", "src"])?;
        copy_sources(
            zkvm,
            &stage.path.join("zkvm"),
            &["Cargo.toml", "build.rs", "src"],
        )?;
        let patches = guest.join("patches");
        apply(&patches.join("evm2.patch"))?;
        apply(&patches.join("alethia-reth-evm.patch"))?;
        for (file, target) in SP1_FILES {
            fs::copy(patches.join(file), stage.path.join(target))
                .with_context(|| format!("stage {target}"))?;
        }
        "paths = [\"evm2\", \"ale-evm\", \"zkvm\"]\n"
    } else {
        "paths = [\"evm2\"]\n"
    };
    fs::create_dir(stage.path.join(".cargo"))?;
    fs::write(stage.path.join(".cargo/config.toml"), overrides)?;
    Ok(stage)
}

#[test]
fn sp1_stage_recovers_after_interruption_and_rejects_a_live_writer() -> Result<()> {
    let root = crate::tests::temp_test_dir();
    let path = root.join(SP1_STAGE);
    fs::create_dir_all(&path)?;
    let marker = path.join("Cargo.toml");
    fs::write(&marker, "interrupted")?;

    let stage = GuestStage::acquire(path.clone())?;
    assert!(!marker.exists());
    fs::write(&marker, "live")?;
    assert!(GuestStage::acquire(path.clone()).is_err());
    assert_eq!(fs::read_to_string(&marker)?, "live");

    drop(stage);
    assert!(!path.exists());
    drop(GuestStage::acquire(path)?);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn locked_sp1_guest_resolves_every_override() -> Result<()> {
    let root = crate::repo_root();
    let stage = prepare(&root, Backend::Sp1)?;
    check_overrides(
        &root,
        &stage,
        "sp1",
        &[
            ("evm2", "evm2"),
            ("alethia-reth-evm", "ale-evm"),
            ("sp1-zkvm", "zkvm"),
        ],
    )?;

    // The unpatched host and a tracing build both miss the SP1 cursor fast path.
    // Keep the stage alive and let Cargo resolve the same path overrides here.
    let mut test = Command::new(env!("CARGO"));
    test.current_dir(&stage.path)
        .env("EVM2_DISPATCH_BACKEND", "packed")
        .args(["test", "--locked", "--manifest-path"])
        .arg(root.join("crates/zk-gas-conformance/Cargo.toml"))
        .arg("--target-dir")
        .arg(root.join("guests/sp1/target"))
        .args(["--lib", "harness::steps"]);
    util::run(test)
}

#[test]
fn locked_risc0_guest_resolves_only_the_shared_engine_patch() -> Result<()> {
    let root = crate::repo_root();
    let stage = prepare(&root, Backend::Risc0)?;
    check_overrides(&root, &stage, "risc0", &[("evm2", "evm2")])?;
    assert!(!stage.path.join("ale-evm").exists());
    assert!(!stage.path.join("evm2/src/bytecode/deferred.rs").exists());

    // Replay the fixture with the guest's ordered maps and the staged evm2.
    let mut test = Command::new(env!("CARGO"));
    test.current_dir(&stage.path)
        .env("CARGO_PROFILE_TEST_DEBUG", "0")
        .args(["test", "--locked", "--test", "ordered_state"])
        .arg("--target-dir")
        .arg(root.join("guests/risc0/target"));
    util::run(test)
}

#[cfg(test)]
fn check_overrides(
    root: &Path,
    stage: &GuestStage,
    guest: &str,
    expected: &[(&str, &str)],
) -> Result<()> {
    // Metadata alone cannot distinguish a patched copy from a pristine one.
    let mut check = Command::new("git");
    check
        .current_dir(root)
        .args(["apply", "--reverse", "--check"])
        .arg(format!(
            "--directory={}",
            stage.path.strip_prefix(root)?.display()
        ))
        .arg(STATE_PATCH);
    util::run(check)?;
    let resolved = MetadataCommand::new()
        .current_dir(&stage.path)
        .other_options(vec!["--locked".into()])
        .exec()?;
    for &(name, dir) in expected {
        let paths = resolved
            .packages
            .iter()
            .filter(|p| p.name == name)
            .map(|p| p.manifest_path.as_std_path())
            .collect::<Vec<_>>();
        assert_eq!(paths, [stage.path.join(dir).join("Cargo.toml")]);
    }
    assert_eq!(
        fs::read(stage.path.join("Cargo.lock"))?,
        fs::read(root.join(format!("guests/{guest}/Cargo.lock")))?
    );
    Ok(())
}
