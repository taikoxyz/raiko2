//! Build the SP1 guest with local optimizations to the two locked engine crates.
//! Cargo path overrides preserve the lockfile and apply to transitive users too.
//! Keep the same directory depth as guests/sp1 for its relative dependencies.
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use cargo_metadata::MetadataCommand;

use crate::{provenance::collect_files, util};

pub(super) const STAGE: &str = "guests/.sp1-guest";
const ALETHIA: &str = "951a55c40eb2063a83ab0b2ac1ad8e71fca2c933";

pub(super) struct Sp1Guest(PathBuf);

impl Sp1Guest {
    fn acquire(root: &Path) -> Result<Self> {
        let path = root.join(STAGE);
        fs::create_dir(&path)
            .with_context(|| format!("create SP1 build directory {}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for Sp1Guest {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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

pub(super) fn prepare(root: &Path) -> Result<Sp1Guest> {
    let guest = root.join("guests/sp1");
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
            .with_context(|| format!("review SP1 patches for changed {name} dependency"))?;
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
    let alethia = source(
        "alethia-reth-evm",
        "1.5.1",
        &format!("git+https://github.com/taikoxyz/alethia-reth?rev={ALETHIA}#{ALETHIA}"),
    )?;

    let stage = Sp1Guest::acquire(root)?;
    copy_sources(
        &guest,
        &stage.0,
        &["Cargo.toml", "Cargo.lock", "src", "embedded-alloc"],
    )?;
    copy_sources(
        evm,
        &stage.0.join("evm2"),
        &["Cargo.toml", "README.md", "build.rs", "src"],
    )?;
    copy_sources(alethia, &stage.0.join("ale-evm"), &["Cargo.toml", "src"])?;

    let patches = guest.join("patches");
    let mut apply = Command::new("git");
    apply
        .current_dir(root)
        .arg("apply")
        .arg(format!("--directory={STAGE}"))
        .arg(patches.join("evm2.patch"))
        .arg(patches.join("alethia-reth-evm.patch"));
    util::run(apply)?;
    fs::copy(
        patches.join("deferred.rs"),
        stage.0.join("evm2/src/bytecode/deferred.rs"),
    )?;
    fs::create_dir(stage.0.join(".cargo"))?;
    fs::write(
        stage.0.join(".cargo/config.toml"),
        "paths = [\"evm2\", \"ale-evm\"]\n",
    )?;
    Ok(stage)
}

#[test]
fn sp1_stage_recovers_after_interruption_and_rejects_a_live_writer() -> Result<()> {
    let root = crate::tests::temp_test_dir();
    let path = root.join(STAGE);
    fs::create_dir_all(&path)?;
    let marker = path.join("Cargo.toml");
    fs::write(&marker, "interrupted")?;

    let stage = Sp1Guest::acquire(&root)?;
    assert!(!marker.exists());
    fs::write(&marker, "live")?;
    assert!(Sp1Guest::acquire(&root).is_err());
    assert_eq!(fs::read_to_string(&marker)?, "live");

    drop(stage);
    assert!(!path.exists());
    drop(Sp1Guest::acquire(&root)?);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn locked_sp1_guest_resolves_both_engine_overrides() -> Result<()> {
    let root = crate::repo_root();
    let stage = prepare(&root)?;
    let resolved = MetadataCommand::new()
        .current_dir(&stage.0)
        .other_options(vec!["--locked".into()])
        .exec()?;
    for (name, dir) in [("evm2", "evm2"), ("alethia-reth-evm", "ale-evm")] {
        let paths = resolved
            .packages
            .iter()
            .filter(|p| p.name == name)
            .map(|p| p.manifest_path.as_std_path())
            .collect::<Vec<_>>();
        assert_eq!(paths, [stage.0.join(dir).join("Cargo.toml")]);
    }
    assert_eq!(
        fs::read(stage.0.join("Cargo.lock"))?,
        fs::read(root.join("guests/sp1/Cargo.lock"))?
    );

    // The unpatched host and a tracing build both miss the SP1 cursor fast path.
    // Keep the stage alive and let Cargo resolve the same two path overrides here.
    let mut test = Command::new(env!("CARGO"));
    test.current_dir(&stage.0)
        .env("EVM2_DISPATCH_BACKEND", "packed")
        .args(["test", "--locked", "--manifest-path"])
        .arg(root.join("crates/zk-gas-conformance/Cargo.toml"))
        .arg("--target-dir")
        .arg(root.join("guests/sp1/target"))
        .args(["--lib", "harness::steps"]);
    util::run(test)
}
