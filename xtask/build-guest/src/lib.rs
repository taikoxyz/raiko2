use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use risc0_binfmt::ProgramBinary;
use risc0_zkos_v1compat::V1COMPAT_ELF;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sp1_sdk::{
    HashableKey, ProvingKey as _, SP1VerifyingKey,
    blocking::{Prover as _, ProverClient},
};

#[cfg(feature = "digests")]
pub mod guest_digests;
mod provenance;
mod sp1_engine;
mod util;

// evm2 uses core::mem::DropGuard, still gated on the guest toolchains.
const DEFAULT_RISC0_RUSTFLAGS: &str = "-Zcrate-attr=feature(drop_guard) -C passes=lower-atomic -C link-arg=-Ttext=0x00200800 -C link-arg=--fatal-warnings -C panic=abort --cfg getrandom_backend=\"custom\"";
// cargo prove sets CARGO_ENCODED_RUSTFLAGS, which takes precedence over target rustflags.
const SP1_DROP_GUARD: &str = "--rustflags=-Zcrate-attr=feature(drop_guard)";
const DEFAULT_SP1_RUSTFLAGS: &str = "-C passes=lower-atomic -C link-arg=-Ttext=0x00200800 -C panic=abort --cfg getrandom_backend=\"custom\"";
const DEFAULT_RISC0_TOOLCHAIN_IMAGE: &str = "raiko2-risc0-toolchain:local";
const DEFAULT_SP1_TOOLCHAIN_IMAGE: &str = "raiko2-sp1-toolchain:local";
const DEFAULT_RISC0_GUEST_BUILDER_TAG: &str = "r0.1.97.0";
const RISC0_GUEST_BUILDER_TAG_LABEL: &str = "org.raiko2.risc0.guest-builder-tag";
const DEFAULT_RISC0_CC: &str = "/root/.risc0/toolchains/v2024.1.5-cpp-x86_64-unknown-linux-gnu/riscv32im-linux-x86_64/bin/riscv32-unknown-elf-gcc";
const DEFAULT_RISC0_CXX: &str = "/root/.risc0/toolchains/v2024.1.5-cpp-x86_64-unknown-linux-gnu/riscv32im-linux-x86_64/bin/riscv32-unknown-elf-g++";
const DEFAULT_RISC0_AR: &str = "/root/.risc0/toolchains/v2024.1.5-cpp-x86_64-unknown-linux-gnu/riscv32im-linux-x86_64/bin/riscv32-unknown-elf-ar";
const SP1_TARGET_RUSTFLAGS_ENV: &str = "CARGO_TARGET_RISCV64IM_SUCCINCT_ZKVM_ELF_RUSTFLAGS";
const DEFAULT_SP1_CC_ENV: &str = "CC_riscv64im_succinct_zkvm_elf";
const DEFAULT_SP1_CXX_ENV: &str = "CXX_riscv64im_succinct_zkvm_elf";
const DEFAULT_SP1_AR_ENV: &str = "AR_riscv64im_succinct_zkvm_elf";
const DEFAULT_SP1_CC: &str = "riscv64-unknown-elf-gcc -specs=picolibc.specs";
const DEFAULT_SP1_CXX: &str = "riscv64-unknown-elf-g++ -specs=picolibcpp.specs";
const DEFAULT_SP1_AR: &str = "riscv64-unknown-elf-ar";
const HOST_LAUNCHER_PROFILE_OVERRIDES: &[&str] = &["CARGO_PROFILE_RELEASE_OPT_LEVEL"];

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Risc0,
    Sp1,
    All,
}

#[derive(Args)]
pub struct BuildGuestArgs {
    #[arg(value_enum)]
    pub backend: Backend,
    /// Include benchmark binaries (requires bins in Cargo.toml).
    #[arg(long)]
    pub bench: bool,
    /// Force rebuilding even when guest inputs and checked-in outputs match.
    #[arg(long, conflicts_with = "check")]
    pub force: bool,
    /// Verify checked-in guest artifacts without invoking a guest compiler.
    #[arg(long, conflicts_with = "force")]
    pub check: bool,
}

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask-build-guest lives under xtask/")
        .to_path_buf()
}

pub fn run(root: &Path, args: BuildGuestArgs) -> Result<()> {
    if args.check {
        verify_release_guest_elves(root, args.backend, args.bench, None)?;
        println!("[INFO] Guest artifact provenance check complete!");
        return Ok(());
    }
    refresh_release_guest_elves(root, args.backend, args.bench, None, args.force)?;
    println!("[INFO] Build complete!");
    Ok(())
}

pub fn build(
    root: &Path,
    backend: Backend,
    bench: bool,
    sp1_docker_tag: Option<&str>,
) -> Result<()> {
    match backend {
        Backend::Risc0 => {
            build_risc0(root, bench)?;
        }
        Backend::Sp1 => {
            build_sp1(root, bench, sp1_docker_tag)?;
        }
        Backend::All => {
            build_risc0(root, bench)?;
            build_sp1(root, bench, sp1_docker_tag)?;
        }
    }
    Ok(())
}

pub fn resolve_sp1_docker_tag(root: &Path, override_tag: Option<&str>) -> String {
    let override_tag = override_tag.and_then(non_empty_str);
    let env_tag = env::var("SP1_DOCKER_TAG").ok().and_then(non_empty);
    let lock_tag = default_sp1_docker_tag(root);
    override_tag
        .or(env_tag)
        .or(lock_tag)
        .unwrap_or_else(|| "v5.2.4".to_string())
}

#[derive(Deserialize)]
struct CargoManifest {
    package: PackageSection,
    #[serde(default)]
    bin: Vec<BinSection>,
}

#[derive(Deserialize)]
struct PackageSection {
    name: String,
}

#[derive(Deserialize)]
struct BinSection {
    name: String,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

// Keep Cargo feature unification in one set of binaries from changing other program VKs.
fn sp1_build_groups(manifest: &CargoManifest, bench: bool) -> BTreeMap<Vec<String>, Vec<&str>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for bin in &manifest.bin {
        let mut features = bin.required_features.clone();
        if bench {
            features.push("bench".to_owned());
        }
        features.sort();
        features.dedup();
        groups.entry(features).or_default().push(bin.name.as_str());
    }
    groups
}

#[derive(Deserialize)]
struct CargoLockFile {
    #[serde(default)]
    package: Vec<CargoLockPackage>,
}

#[derive(Deserialize)]
struct CargoLockPackage {
    name: String,
    version: String,
}

pub fn ensure_release_guest_elves(
    root: &Path,
    backend: Backend,
    bench: bool,
    sp1_docker_tag: Option<&str>,
) -> Result<()> {
    refresh_release_guest_elves(root, backend, bench, sp1_docker_tag, false)
}

fn verify_release_guest_elves(
    root: &Path,
    backend: Backend,
    bench: bool,
    sp1_docker_tag: Option<&str>,
) -> Result<()> {
    match backend {
        Backend::Risc0 | Backend::Sp1 => {
            verify_release_backend(root, backend, bench, sp1_docker_tag)
        }
        Backend::All => {
            verify_release_backend(root, Backend::Risc0, bench, sp1_docker_tag)?;
            verify_release_backend(root, Backend::Sp1, bench, sp1_docker_tag)
        }
    }
}

fn verify_release_backend(
    root: &Path,
    backend: Backend,
    bench: bool,
    sp1_docker_tag: Option<&str>,
) -> Result<()> {
    let backend_key = match backend {
        Backend::Risc0 => "risc0",
        Backend::Sp1 => "sp1",
        Backend::All => unreachable!("guest provenance is verified per concrete backend"),
    };
    match provenance::check_backend(root, backend, bench, sp1_docker_tag)? {
        provenance::GuestProvenanceStatus::Current => {
            println!("[INFO] Guest artifacts for backend `{backend_key}` are current.");
            Ok(())
        }
        provenance::GuestProvenanceStatus::Stale(reason) => bail!(
            "Guest artifacts for `{backend_key}` are stale: {reason}. Run `just build-guest {backend_key}`."
        ),
    }
}

fn refresh_release_guest_elves(
    root: &Path,
    backend: Backend,
    bench: bool,
    sp1_docker_tag: Option<&str>,
    force: bool,
) -> Result<()> {
    match backend {
        Backend::Risc0 => {
            ensure_release_backend(root, Backend::Risc0, bench, sp1_docker_tag, force)
        }
        Backend::Sp1 => ensure_release_backend(root, Backend::Sp1, bench, sp1_docker_tag, force),
        Backend::All => {
            ensure_release_backend(root, Backend::Risc0, bench, sp1_docker_tag, force)?;
            ensure_release_backend(root, Backend::Sp1, bench, sp1_docker_tag, force)
        }
    }
}

fn non_empty(value: String) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn non_empty_str(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn default_sp1_docker_tag(root: &Path) -> Option<String> {
    let workspace_lock_path = root.join("Cargo.lock");
    if let Some(version) = lock_package_version(
        &workspace_lock_path,
        &[
            "sp1-build",
            "sp1-prover",
            "sp1-core-executor",
            "sp1-zkvm",
            "sp1-sdk",
        ],
    ) {
        return Some(format!("v{version}"));
    }

    let lock_path = root.join("guests/sp1/Cargo.lock");
    lock_package_version(&lock_path, &["sp1-zkvm", "sp1-sdk"]).map(|version| format!("v{version}"))
}

fn lock_package_version(lock_path: &Path, package_names: &[&str]) -> Option<String> {
    let contents = fs::read_to_string(lock_path).ok()?;
    let lock: CargoLockFile = toml::from_str(&contents).ok()?;
    package_names.iter().find_map(|package_name| {
        lock.package
            .iter()
            .find(|pkg| pkg.name == *package_name)
            .map(|pkg| pkg.version.clone())
    })
}

fn ensure_release_backend(
    root: &Path,
    backend: Backend,
    bench: bool,
    sp1_docker_tag: Option<&str>,
    force: bool,
) -> Result<()> {
    let started = Instant::now();
    let backend_key = match backend {
        Backend::Risc0 => "risc0",
        Backend::Sp1 => "sp1",
        Backend::All => unreachable!("release backend cache is evaluated per concrete backend"),
    };
    if !force {
        match provenance::check_backend(root, backend, bench, sp1_docker_tag)? {
            provenance::GuestProvenanceStatus::Current => {
                println!(
                    "[INFO] Guest ELFs for backend `{backend_key}` are up to date; skipping rebuild after {}.",
                    util::format_duration(started.elapsed())
                );
                return Ok(());
            }
            provenance::GuestProvenanceStatus::Stale(reason) => {
                println!(
                    "[INFO] Rebuilding guest ELFs for backend `{backend_key}` because {reason}..."
                );
            }
        }
    }

    if force {
        println!(
            "[INFO] Rebuilding guest ELFs for backend `{backend_key}` because --force was passed..."
        );
    }
    build(root, backend, bench, sp1_docker_tag)?;
    provenance::write_backend(root, backend, bench, sp1_docker_tag)?;
    println!(
        "[INFO] Guest ELFs for backend `{backend_key}` refreshed in {}.",
        util::format_duration(started.elapsed())
    );
    Ok(())
}

fn compute_guest_fingerprint(
    root: &Path,
    backend: Backend,
    bench: bool,
    sp1_docker_tag: Option<&str>,
) -> Result<String> {
    let mut hasher = Sha256::new();
    hash_tagged_bytes(&mut hasher, "bench", if bench { b"1" } else { b"0" });

    match backend {
        Backend::Risc0 => compute_backend_fingerprint(root, &mut hasher, "risc0", bench, None)?,
        Backend::Sp1 => compute_backend_fingerprint(
            root,
            &mut hasher,
            "sp1",
            bench,
            Some(resolve_sp1_docker_tag(root, sp1_docker_tag)),
        )?,
        Backend::All => unreachable!("fingerprints are computed per concrete backend"),
    }

    Ok(format!("{:x}", hasher.finalize()))
}

fn compute_backend_fingerprint(
    root: &Path,
    hasher: &mut Sha256,
    backend_key: &str,
    bench: bool,
    sp1_tag: Option<String>,
) -> Result<()> {
    hash_tagged_bytes(hasher, "backend", backend_key.as_bytes());
    if let Some(tag) = sp1_tag {
        hash_tagged_bytes(hasher, "sp1_docker_tag", tag.as_bytes());
    }
    hash_backend_env(hasher, backend_key);

    // Prefer the provenance module's cargo-metadata closure so fingerprint and
    // checked-in provenance stay on one source of truth for guest inputs.
    let paths = provenance::build_input_paths(
        root,
        match backend_key {
            "risc0" => Backend::Risc0,
            "sp1" => Backend::Sp1,
            _ => bail!("unsupported guest backend `{backend_key}`"),
        },
        bench,
    )?;

    for path in paths {
        hash_file(root, hasher, &path)?;
    }

    Ok(())
}

fn hash_backend_env(hasher: &mut Sha256, backend_key: &str) {
    match backend_key {
        "risc0" => {
            hash_effective_env(
                hasher,
                "RISC0_TOOLCHAIN_IMAGE",
                env::var("RISC0_TOOLCHAIN_IMAGE")
                    .unwrap_or_else(|_| DEFAULT_RISC0_TOOLCHAIN_IMAGE.to_string())
                    .trim(),
            );
            hash_effective_env(
                hasher,
                "RISC0_DOCKER_CONTAINER_TAG",
                env::var("RISC0_DOCKER_CONTAINER_TAG").unwrap_or_default(),
            );
            hash_effective_env(
                hasher,
                "RISC0_GUEST_RUSTFLAGS",
                env::var("RISC0_GUEST_RUSTFLAGS")
                    .unwrap_or_else(|_| DEFAULT_RISC0_RUSTFLAGS.to_string()),
            );
            hash_effective_env(
                hasher,
                "RISC0_GUEST_CC",
                env::var("RISC0_GUEST_CC").unwrap_or_default(),
            );
            hash_effective_env(
                hasher,
                "RISC0_GUEST_CFLAGS",
                env::var("RISC0_GUEST_CFLAGS").unwrap_or_default(),
            );
            hash_effective_env(
                hasher,
                "DOCKER_DEFAULT_PLATFORM",
                env::var("DOCKER_DEFAULT_PLATFORM").unwrap_or_default(),
            );
            hash_effective_env(
                hasher,
                "RISC0_DEV_MODE",
                effective_mock_env("RISC0_DEV_MODE", "1"),
            );
        }
        "sp1" => {
            hash_effective_env(
                hasher,
                "SP1_TOOLCHAIN_IMAGE",
                env::var("SP1_TOOLCHAIN_IMAGE")
                    .unwrap_or_else(|_| DEFAULT_SP1_TOOLCHAIN_IMAGE.to_string())
                    .trim(),
            );
            hash_effective_env(
                hasher,
                "SP1_GUEST_RUSTFLAGS",
                env::var("SP1_GUEST_RUSTFLAGS")
                    .unwrap_or_else(|_| DEFAULT_SP1_RUSTFLAGS.to_string()),
            );
            hash_effective_env(
                hasher,
                "SP1_GUEST_CC",
                env::var("SP1_GUEST_CC").unwrap_or_default(),
            );
            hash_effective_env(
                hasher,
                "SP1_GUEST_CFLAGS",
                env::var("SP1_GUEST_CFLAGS").unwrap_or_default(),
            );
            hash_effective_env(
                hasher,
                "DOCKER_DEFAULT_PLATFORM",
                env::var("DOCKER_DEFAULT_PLATFORM").unwrap_or_default(),
            );
            hash_effective_env(
                hasher,
                "SP1_PROVER",
                effective_mock_env("SP1_PROVER", "mock"),
            );
        }
        _ => unreachable!("unknown guest backend {backend_key}"),
    }
}

fn effective_mock_env(name: &str, mock_value: &str) -> String {
    if env::var("MOCK").ok().as_deref() == Some("1") {
        mock_value.to_string()
    } else {
        env::var(name).unwrap_or_default()
    }
}

fn hash_effective_env(hasher: &mut Sha256, key: &str, value: impl AsRef<str>) {
    hash_tagged_bytes(hasher, "env_key", key.as_bytes());
    hash_tagged_bytes(hasher, "env_value", value.as_ref().as_bytes());
}

fn hash_file(root: &Path, hasher: &mut Sha256, path: &Path) -> Result<()> {
    hash_file_with_tags(root, hasher, path, "path", "file")
}

fn hash_file_with_tags(
    root: &Path,
    hasher: &mut Sha256,
    path: &Path,
    path_tag: &str,
    bytes_tag: &str,
) -> Result<()> {
    let relative = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned();
    hash_tagged_bytes(hasher, path_tag, relative.as_bytes());

    let bytes = fs::read(path).with_context(|| format!("read fingerprint input {path:?}"))?;
    hash_tagged_bytes(hasher, bytes_tag, &bytes);
    Ok(())
}

fn hash_tagged_bytes(hasher: &mut Sha256, tag: &str, bytes: &[u8]) {
    hasher.update(tag.as_bytes());
    hasher.update([0]);
    hasher.update(bytes.len().to_le_bytes());
    hasher.update(bytes);
    hasher.update([0xff]);
}

fn build_risc0(root: &Path, bench: bool) -> Result<()> {
    let started = Instant::now();
    println!("[INFO] Building RISC0 guest programs...");
    util::ensure_docker()?;
    let toolchain_image = env::var("RISC0_TOOLCHAIN_IMAGE")
        .unwrap_or_else(|_| DEFAULT_RISC0_TOOLCHAIN_IMAGE.to_string());
    let toolchain_image = toolchain_image.trim();
    if toolchain_image == DEFAULT_RISC0_TOOLCHAIN_IMAGE {
        ensure_local_risc0_toolchain_image(root, toolchain_image)?;
    }
    if !toolchain_image.is_empty()
        && !toolchain_image.eq_ignore_ascii_case("local")
        && !toolchain_image.eq_ignore_ascii_case("none")
    {
        return build_risc0_with_toolchain_image(root, bench, toolchain_image);
    }
    util::ensure_cargo_risczero()?;

    let profile = env::var("PROFILE").unwrap_or_else(|_| "release".to_string());
    if profile != "release" {
        println!("[WARN] PROFILE={profile} is ignored by cargo risczero; building default profile");
    }
    let manifest_path = root.join("guests/risc0/Cargo.toml");
    let manifest = read_manifest(&manifest_path)?;
    if env::var("VERBOSE").ok().as_deref() == Some("1") {
        println!("[WARN] VERBOSE=1 is ignored by cargo risczero build");
    }

    let mut cmd = Command::new("cargo");
    cmd.arg("risczero")
        .arg("build")
        .arg("--manifest-path")
        .arg(&manifest_path);
    if bench {
        cmd.arg("--features").arg("bench");
    }

    let target_root = util::target_root(root).join("risc0");
    cmd.env("CARGO_TARGET_DIR", &target_root);
    clear_host_launcher_profile_overrides(&mut cmd);

    let risc0_docker_tag = env::var("RISC0_DOCKER_CONTAINER_TAG")
        .ok()
        .and_then(non_empty);
    let rustflags =
        env::var("RISC0_GUEST_RUSTFLAGS").unwrap_or_else(|_| DEFAULT_RISC0_RUSTFLAGS.to_string());
    cmd.env("CARGO_TARGET_RISCV32IM_RISC0_ZKVM_ELF_RUSTFLAGS", rustflags);
    cmd.env("RISC0_FEATURE_bigint2", "1");
    cmd.env("CC_riscv32im_risc0_zkvm_elf", DEFAULT_RISC0_CC);
    cmd.env("CXX_riscv32im_risc0_zkvm_elf", DEFAULT_RISC0_CXX);
    cmd.env("AR_riscv32im_risc0_zkvm_elf", DEFAULT_RISC0_AR);
    if let Some(tag) = risc0_docker_tag.as_deref() {
        cmd.env("RISC0_DOCKER_CONTAINER_TAG", tag);
        println!("[INFO] RISC0 docker tag override: {tag}");
    }

    if let Ok(cc) = env::var("RISC0_GUEST_CC")
        && !cc.is_empty()
    {
        cmd.env("CC", cc);
    }
    if let Ok(cflags) = env::var("RISC0_GUEST_CFLAGS")
        && !cflags.is_empty()
    {
        cmd.env("CFLAGS", cflags);
    }
    if let Ok(platform) = env::var("DOCKER_DEFAULT_PLATFORM")
        && !platform.is_empty()
    {
        cmd.env("DOCKER_DEFAULT_PLATFORM", platform);
    }
    if env::var("MOCK").ok().as_deref() == Some("1") {
        cmd.env("RISC0_DEV_MODE", "1");
        println!("[INFO] RISC0_DEV_MODE enabled");
    }

    println!("[INFO] Building RISC0 guest package (docker via cargo risczero)...");
    util::run(cmd)?;

    let export_started = Instant::now();
    export_risc0_elves(root, &manifest, &target_root)?;
    println!(
        "[INFO] RISC0 guest build complete in {} (export {}).",
        util::format_duration(started.elapsed()),
        util::format_duration(export_started.elapsed())
    );
    Ok(())
}

fn build_risc0_with_toolchain_image(root: &Path, bench: bool, image: &str) -> Result<()> {
    let started = Instant::now();
    println!("[INFO] Using RISC0 toolchain image: {image}");

    let profile = env::var("PROFILE").unwrap_or_else(|_| "release".to_string());
    if profile != "release" {
        println!("[WARN] PROFILE={profile} is ignored by cargo risczero; building default profile");
    }
    if bench {
        println!(
            "[WARN] --bench has no effect unless extra bins are defined in guests/risc0/Cargo.toml"
        );
    }
    if env::var("VERBOSE").ok().as_deref() == Some("1") {
        println!("[WARN] VERBOSE=1 is ignored by cargo risczero build");
    }

    let risc0_docker_tag = env::var("RISC0_DOCKER_CONTAINER_TAG")
        .ok()
        .and_then(non_empty);
    let rustflags =
        env::var("RISC0_GUEST_RUSTFLAGS").unwrap_or_else(|_| DEFAULT_RISC0_RUSTFLAGS.to_string());

    let manifest_path = root.join("guests/risc0/Cargo.toml");
    let manifest = read_manifest(&manifest_path)?;
    let container_manifest_path = manifest_path
        .strip_prefix(root)
        .map(|rel| PathBuf::from("/work").join(rel))
        .unwrap_or_else(|_| PathBuf::from("/work/guests/risc0/Cargo.toml"));

    let target_root = util::target_root(root).join("risc0");
    let (container_target_dir, extra_mount) = match target_root.strip_prefix(root).ok() {
        Some(rel) => (PathBuf::from("/work").join(rel), None),
        None => (PathBuf::from("/target"), Some(target_root.clone())),
    };

    let mut cmd = Command::new("docker");
    cmd.arg("run").arg("--rm").arg("--entrypoint").arg("");
    cmd.arg("-v")
        .arg(format!("{}:/work", root.display()))
        .arg("-w")
        .arg("/work");

    if let Some(volume) = util::docker_cargo_cache_volume(root, "risc0")? {
        println!("[INFO] Using docker cargo cache volume: {volume}");
        cmd.arg("-v")
            .arg(format!("{volume}:{}", util::DOCKER_CARGO_HOME));
        cmd.arg("-e")
            .arg(format!("CARGO_HOME={}", util::DOCKER_CARGO_HOME));
    }

    let sccache_enabled = configure_docker_sccache(
        &mut cmd,
        root,
        "risc0",
        image == DEFAULT_RISC0_TOOLCHAIN_IMAGE,
    )?;

    if let Some(extra_mount) = &extra_mount {
        cmd.arg("-v")
            .arg(format!("{}:/target", extra_mount.display()));
    }

    cmd.arg("-e")
        .arg(format!(
            "CARGO_TARGET_DIR={}",
            container_target_dir.display()
        ))
        .arg("-e")
        .arg(format!(
            "CARGO_TARGET_RISCV32IM_RISC0_ZKVM_ELF_RUSTFLAGS={rustflags}"
        ))
        .arg("-e")
        .arg("RISC0_FEATURE_bigint2=1")
        .arg("-e")
        .arg(format!(
            "CC_riscv32im_risc0_zkvm_elf={}",
            sccache_compiler(sccache_enabled, DEFAULT_RISC0_CC)
        ))
        .arg("-e")
        .arg(format!(
            "CXX_riscv32im_risc0_zkvm_elf={}",
            sccache_compiler(sccache_enabled, DEFAULT_RISC0_CXX)
        ))
        .arg("-e")
        .arg(format!("AR_riscv32im_risc0_zkvm_elf={DEFAULT_RISC0_AR}"));
    if let Some(tag) = risc0_docker_tag.as_deref() {
        cmd.arg("-e")
            .arg(format!("RISC0_DOCKER_CONTAINER_TAG={tag}"));
        println!("[INFO] RISC0 docker tag override: {tag}");
    }

    if let Ok(cc) = env::var("RISC0_GUEST_CC")
        && !cc.is_empty()
    {
        cmd.arg("-e").arg(format!("CC={cc}"));
    }
    if let Ok(cflags) = env::var("RISC0_GUEST_CFLAGS")
        && !cflags.is_empty()
    {
        cmd.arg("-e").arg(format!("CFLAGS={cflags}"));
    }
    if let Ok(platform) = env::var("DOCKER_DEFAULT_PLATFORM")
        && !platform.is_empty()
    {
        cmd.arg("-e")
            .arg(format!("DOCKER_DEFAULT_PLATFORM={platform}"));
    }
    if env::var("MOCK").ok().as_deref() == Some("1") {
        cmd.arg("-e").arg("RISC0_DEV_MODE=1");
        println!("[INFO] RISC0_DEV_MODE enabled");
    }

    cmd.arg(image);
    if sccache_enabled {
        cmd.arg("sh").arg("-lc").arg(format!(
            "sccache --zero-stats || true\n\
             cargo +risc0 build --release --ignore-rust-version --locked \
             --target riscv32im-risc0-zkvm-elf --manifest-path {}{}\n\
             status=$?\n\
             sccache --show-stats || true\n\
             exit \"$status\"",
            container_manifest_path.display(),
            if bench { " --features bench" } else { "" }
        ));
    } else {
        cmd.arg("cargo")
            .arg("+risc0")
            .arg("build")
            .arg("--release")
            .arg("--ignore-rust-version")
            .arg("--locked")
            .arg("--target")
            .arg("riscv32im-risc0-zkvm-elf")
            .arg("--manifest-path")
            .arg(&container_manifest_path);
        if bench {
            cmd.arg("--features").arg("bench");
        }
    }

    println!("[INFO] Building RISC0 guest package (toolchain image)...");
    util::run(cmd)?;
    util::restore_docker_ownership(
        image,
        root,
        extra_mount.as_deref(),
        &[target_root.as_path()],
    )?;

    let export_started = Instant::now();
    export_risc0_elves(root, &manifest, &target_root)?;
    println!(
        "[INFO] RISC0 guest build complete in {} (export {}).",
        util::format_duration(started.elapsed()),
        util::format_duration(export_started.elapsed())
    );
    Ok(())
}

fn export_risc0_elves(root: &Path, manifest: &CargoManifest, target_root: &Path) -> Result<()> {
    let output_dir = root.join("crates/guests/elf");
    fs::create_dir_all(&output_dir)?;

    let release_dir = target_root.join("riscv32im-risc0-zkvm-elf/release");
    let target_dir = target_root.join("riscv32im-risc0-zkvm-elf/docker");
    let legacy_dir = target_root
        .join("riscv-guest/riscv32im-risc0-zkvm-elf/docker")
        .join(&manifest.package.name);

    if manifest.bin.is_empty() {
        bail!("No [[bin]] targets found in guests/risc0/Cargo.toml");
    }

    for bin in &manifest.bin {
        let elf_name = format!("{}.elf", bin.name.replace('-', "_"));
        let candidates = [
            release_dir.join(&bin.name),
            release_dir.join(format!("{}.elf", bin.name)),
            release_dir.join(format!("{}.bin", bin.name)),
            target_dir.join(format!("{}.bin", bin.name)),
            target_dir.join(&bin.name),
            target_dir.join(format!("{}.elf", bin.name)),
            legacy_dir.join(format!("{}.bin", bin.name)),
            legacy_dir.join(&bin.name),
            legacy_dir.join(format!("{}.elf", bin.name)),
        ];

        let mut copied = false;
        for candidate in candidates.iter() {
            if candidate.exists() {
                export_risc0_binary(candidate, &output_dir.join(&elf_name))
                    .with_context(|| format!("export {candidate:?} -> {elf_name}"))?;
                println!("[INFO] Exported {elf_name}");
                copied = true;
                break;
            }
        }

        if !copied {
            bail!(
                "Missing ELF for {} (checked {:?}, {:?}, and {:?})",
                bin.name,
                release_dir,
                target_dir,
                legacy_dir
            );
        }
    }

    Ok(())
}

fn export_risc0_binary(source: &Path, destination: &Path) -> Result<()> {
    let bytes = fs::read(source).with_context(|| format!("read {source:?}"))?;
    let output = if ProgramBinary::decode(&bytes).is_ok() {
        bytes
    } else {
        ProgramBinary::new(&bytes, V1COMPAT_ELF).encode()
    };
    fs::write(destination, output).with_context(|| format!("write {destination:?}"))
}

fn build_sp1(root: &Path, bench: bool, sp1_docker_tag: Option<&str>) -> Result<()> {
    let started = Instant::now();
    println!("[INFO] Building SP1 guest programs...");
    util::ensure_docker()?;

    let _stage = sp1_engine::prepare(root)?;
    let sp1_tag = resolve_sp1_docker_tag(root, sp1_docker_tag);
    let toolchain_image =
        env::var("SP1_TOOLCHAIN_IMAGE").unwrap_or_else(|_| DEFAULT_SP1_TOOLCHAIN_IMAGE.to_string());
    let toolchain_image = toolchain_image.trim();
    if toolchain_image == DEFAULT_SP1_TOOLCHAIN_IMAGE {
        ensure_local_sp1_toolchain_image(root, toolchain_image, &sp1_tag)?;
    }
    if !toolchain_image.is_empty()
        && !toolchain_image.eq_ignore_ascii_case("local")
        && !toolchain_image.eq_ignore_ascii_case("none")
    {
        return build_sp1_with_toolchain_image(root, bench, toolchain_image);
    }

    util::ensure_cargo_prove()?;

    let profile = env::var("PROFILE").unwrap_or_else(|_| "release".to_string());
    if profile != "release" {
        println!("[WARN] PROFILE={profile} is ignored by cargo prove; building default profile");
    }
    let manifest_path = root.join("guests/sp1/Cargo.toml");
    let manifest = read_manifest(&manifest_path)?;
    let target_root = std::path::absolute(util::target_root(root))?;
    let export_dir = target_root.join("sp1-export");
    // cargo prove --docker only mounts the checkout.
    let docker_target = if target_root.starts_with(root) {
        target_root
    } else {
        root.join("target")
    };
    let output_dir = root.join("crates/guests/elf");
    fs::create_dir_all(&export_dir)?;
    fs::create_dir_all(&output_dir)?;

    println!("[INFO] SP1 docker tag: {sp1_tag}");

    if manifest.bin.is_empty() {
        bail!("No [[bin]] targets found in guests/sp1/Cargo.toml");
    }

    for (features, binaries) in sp1_build_groups(&manifest, bench) {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(root.join(sp1_engine::STAGE))
            .env("CARGO_TARGET_DIR", &docker_target);
        clear_host_launcher_profile_overrides(&mut cmd);
        cmd.arg("prove")
            .arg("build")
            .arg("--docker")
            .arg("--tag")
            .arg(&sp1_tag)
            .arg("--ignore-rust-version")
            .arg(SP1_DROP_GUARD);
        if !features.is_empty() {
            cmd.arg("--features").arg(features.join(","));
        }
        for bin in binaries {
            cmd.arg("--binaries").arg(bin);
        }
        cmd.arg("--output-directory")
            .arg(&export_dir)
            .arg("--locked")
            .arg("--workspace-directory")
            .arg(root);

        let rustflags =
            env::var("SP1_GUEST_RUSTFLAGS").unwrap_or_else(|_| DEFAULT_SP1_RUSTFLAGS.to_string());
        cmd.env(SP1_TARGET_RUSTFLAGS_ENV, rustflags);

        if let Ok(cc) = env::var("SP1_GUEST_CC")
            && !cc.is_empty()
        {
            cmd.env("CC", cc);
        }
        if let Ok(cflags) = env::var("SP1_GUEST_CFLAGS")
            && !cflags.is_empty()
        {
            cmd.env("CFLAGS", cflags);
        }
        if let Ok(platform) = env::var("DOCKER_DEFAULT_PLATFORM")
            && !platform.is_empty()
        {
            cmd.env("DOCKER_DEFAULT_PLATFORM", platform);
        }
        if env::var("MOCK").ok().as_deref() == Some("1") {
            cmd.env("SP1_PROVER", "mock");
            println!("[INFO] SP1_PROVER=mock enabled");
        }
        if env::var("VERBOSE").ok().as_deref() == Some("1") {
            println!("[WARN] VERBOSE=1 is ignored by cargo prove build");
        }

        util::run(cmd)?;
    }
    let export_started = Instant::now();
    export_sp1_elves(&manifest, &export_dir, &output_dir)?;

    println!(
        "[INFO] SP1 guest build complete in {} (export {}).",
        util::format_duration(started.elapsed()),
        util::format_duration(export_started.elapsed())
    );
    Ok(())
}

fn build_sp1_with_toolchain_image(root: &Path, bench: bool, image: &str) -> Result<()> {
    let started = Instant::now();
    println!("[INFO] Using SP1 toolchain image: {image}");

    let profile = env::var("PROFILE").unwrap_or_else(|_| "release".to_string());
    if profile != "release" {
        println!("[WARN] PROFILE={profile} is ignored by cargo prove; building default profile");
    }
    if env::var("VERBOSE").ok().as_deref() == Some("1") {
        println!("[WARN] VERBOSE=1 is ignored by cargo prove build");
    }

    let manifest_path = root.join("guests/sp1/Cargo.toml");
    let manifest = read_manifest(&manifest_path)?;
    if manifest.bin.is_empty() {
        bail!("No [[bin]] targets found in guests/sp1/Cargo.toml");
    }

    let target_root = util::target_root(root).join("sp1");
    let export_dir = target_root.join("sp1-export");
    let output_dir = root.join("crates/guests/elf");
    fs::create_dir_all(&export_dir)?;
    fs::create_dir_all(&output_dir)?;

    let (container_target_dir, extra_mount) = match target_root.strip_prefix(root).ok() {
        Some(rel) => (PathBuf::from("/work").join(rel), None),
        None => (PathBuf::from("/target"), Some(target_root.clone())),
    };

    let container_export_dir = container_target_dir.join("sp1-export");

    let rustflags =
        env::var("SP1_GUEST_RUSTFLAGS").unwrap_or_else(|_| DEFAULT_SP1_RUSTFLAGS.to_string());

    let mut cmd = Command::new("docker");
    cmd.arg("run").arg("--rm");
    if let Ok(platform) = env::var("DOCKER_DEFAULT_PLATFORM")
        && !platform.is_empty()
    {
        cmd.arg("--platform").arg(platform);
    }
    cmd.arg("-v")
        .arg(format!("{}:/work", root.display()))
        .arg("-w")
        .arg(Path::new("/work").join(sp1_engine::STAGE));

    if let Some(volume) = util::docker_cargo_cache_volume(root, "sp1")? {
        println!("[INFO] Using docker cargo cache volume: {volume}");
        cmd.arg("-v")
            .arg(format!("{volume}:{}", util::DOCKER_CARGO_HOME));
        cmd.arg("-e")
            .arg(format!("CARGO_HOME={}", util::DOCKER_CARGO_HOME));
    }

    let sccache_enabled =
        configure_docker_sccache(&mut cmd, root, "sp1", image == DEFAULT_SP1_TOOLCHAIN_IMAGE)?;

    if let Some(extra_mount) = &extra_mount {
        cmd.arg("-v")
            .arg(format!("{}:/target", extra_mount.display()));
    }

    cmd.arg("-e")
        .arg(format!(
            "CARGO_TARGET_DIR={}",
            container_target_dir.display()
        ))
        .arg("-e")
        .arg(format!("{SP1_TARGET_RUSTFLAGS_ENV}={rustflags}"));

    cmd.arg("-e").arg(format!(
        "{DEFAULT_SP1_CC_ENV}={}",
        sccache_compiler(sccache_enabled, DEFAULT_SP1_CC)
    ));
    cmd.arg("-e").arg(format!(
        "{DEFAULT_SP1_CXX_ENV}={}",
        sccache_compiler(sccache_enabled, DEFAULT_SP1_CXX)
    ));
    cmd.arg("-e")
        .arg(format!("{DEFAULT_SP1_AR_ENV}={DEFAULT_SP1_AR}"));

    if let Ok(cc) = env::var("SP1_GUEST_CC")
        && !cc.is_empty()
    {
        cmd.arg("-e").arg(format!("CC={cc}"));
    }
    if let Ok(cflags) = env::var("SP1_GUEST_CFLAGS")
        && !cflags.is_empty()
    {
        cmd.arg("-e").arg(format!("CFLAGS={cflags}"));
    }

    let mut script = String::from("set -eu\n");
    if sccache_enabled {
        script.push_str("sccache --zero-stats || true\n");
    }
    let quote_arg = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    for (features, binaries) in sp1_build_groups(&manifest, bench) {
        script.push_str("cargo prove build --ignore-rust-version ");
        script.push_str(&quote_arg(SP1_DROP_GUARD));
        script.push(' ');
        if !features.is_empty() {
            script.push_str("--features ");
            script.push_str(&quote_arg(&features.join(",")));
        }
        for bin in binaries {
            script.push_str(" --binaries ");
            script.push_str(&quote_arg(bin));
        }
        script.push_str(" --output-directory ");
        script.push_str(&quote_arg(&container_export_dir.to_string_lossy()));
        script.push_str(" --locked --workspace-directory /work\n");
    }
    if sccache_enabled {
        script.push_str("sccache --show-stats || true\n");
    }

    cmd.arg(image).arg("sh").arg("-lc").arg(script);

    println!("[INFO] Building SP1 guest package (toolchain image)...");
    util::run(cmd)?;
    util::restore_docker_ownership(
        image,
        root,
        extra_mount.as_deref(),
        &[target_root.as_path()],
    )?;
    let export_started = Instant::now();
    export_sp1_elves(&manifest, &export_dir, &output_dir)?;

    println!(
        "[INFO] SP1 guest build complete in {} (export {}).",
        util::format_duration(started.elapsed()),
        util::format_duration(export_started.elapsed())
    );
    Ok(())
}

fn configure_docker_sccache(
    cmd: &mut Command,
    root: &Path,
    backend_key: &str,
    default_enabled: bool,
) -> Result<bool> {
    let Some(volume) = util::docker_sccache_cache_volume(root, backend_key, default_enabled)?
    else {
        println!("[INFO] Docker sccache cache disabled for backend `{backend_key}`");
        return Ok(false);
    };

    println!("[INFO] Using docker sccache cache volume: {volume}");
    cmd.arg("-v")
        .arg(format!("{volume}:{}", util::DOCKER_SCCACHE_DIR));
    cmd.arg("-e")
        .arg(format!("SCCACHE_DIR={}", util::DOCKER_SCCACHE_DIR));
    cmd.arg("-e").arg("SCCACHE_BASEDIRS=/work");
    Ok(true)
}

fn sccache_compiler(enabled: bool, compiler: &str) -> String {
    if enabled {
        format!("sccache {compiler}")
    } else {
        compiler.to_string()
    }
}

fn clear_host_launcher_profile_overrides(cmd: &mut Command) {
    for key in HOST_LAUNCHER_PROFILE_OVERRIDES {
        cmd.env_remove(key);
    }
}

fn export_sp1_elves(manifest: &CargoManifest, export_dir: &Path, output_dir: &Path) -> Result<()> {
    for bin in &manifest.bin {
        let source = export_dir.join(&bin.name);
        let artifact_name = bin.name.replace('-', "_");
        let destination = output_dir.join(format!("{artifact_name}.elf"));
        fs::copy(&source, &destination)
            .with_context(|| format!("export {source:?} -> {destination:?}"))?;
        println!(
            "[INFO] Exported {}",
            destination.file_name().unwrap().to_string_lossy()
        );

        let elf = fs::read(&destination).with_context(|| format!("read {destination:?}"))?;
        let vk_destination = output_dir.join(format!("{artifact_name}.vk.bin"));
        let vk = sp1_vk_bin(elf, artifact_name.clone())?;
        fs::write(&vk_destination, vk).with_context(|| format!("write {vk_destination:?}"))?;
        println!(
            "[INFO] Exported {}",
            vk_destination.file_name().unwrap().to_string_lossy()
        );
    }

    Ok(())
}

fn sp1_vk_bin(elf: Vec<u8>, artifact_name: String) -> Result<Vec<u8>> {
    let vk = derive_sp1_vk(Arc::from(elf), &artifact_name)?;
    serialize_sp1_vk(&vk, &artifact_name)
}

pub fn derive_sp1_vk(elf: Arc<[u8]>, artifact_name: &str) -> Result<SP1VerifyingKey> {
    let artifact_name = artifact_name.to_string();
    let panic_artifact = artifact_name.clone();
    let handle = std::thread::Builder::new()
        .name(format!("sp1-vk-{artifact_name}"))
        .spawn(move || {
            let client = ProverClient::builder().light().build();
            let pk = client
                .setup(elf.as_ref().into())
                .with_context(|| format!("setup SP1 verifying key for {artifact_name}"))?;
            let vk_bytes = serialize_sp1_vk(pk.verifying_key(), &artifact_name)?;
            deserialize_sp1_vk_artifact(&artifact_name, &vk_bytes)
        })
        .with_context(|| format!("spawn SP1 verifying key setup for {panic_artifact}"))?;

    handle
        .join()
        .map_err(|_| anyhow::anyhow!("SP1 verifying key setup panicked for {panic_artifact}"))?
}

pub fn verified_sp1_vk(
    elf: Arc<[u8]>,
    vk_artifact: Option<&[u8]>,
    artifact_name: &str,
) -> Result<SP1VerifyingKey> {
    let derived_vk = derive_sp1_vk(elf, artifact_name)?;
    if let Some(vk_artifact) = vk_artifact {
        let artifact_vk = deserialize_sp1_vk_artifact(artifact_name, vk_artifact)?;
        ensure_sp1_vk_matches(artifact_name, &derived_vk, &artifact_vk)?;
    }
    Ok(derived_vk)
}

pub fn serialize_sp1_vk(vk: &SP1VerifyingKey, artifact_name: &str) -> Result<Vec<u8>> {
    bincode::serialize(vk)
        .with_context(|| format!("serialize SP1 verifying key for {artifact_name}"))
}

fn deserialize_sp1_vk_artifact(artifact_name: &str, bytes: &[u8]) -> Result<SP1VerifyingKey> {
    bincode::deserialize(bytes)
        .with_context(|| format!("failed to load SP1 VK artifact for {artifact_name}"))
}

fn ensure_sp1_vk_matches(
    artifact_name: &str,
    derived_vk: &SP1VerifyingKey,
    artifact_vk: &SP1VerifyingKey,
) -> Result<()> {
    let derived_vk_bn254 = derived_vk.hash_bn254();
    let artifact_vk_bn254 = artifact_vk.hash_bn254();
    let derived_vk_hash_bytes = derived_vk.hash_bytes();
    let artifact_vk_hash_bytes = artifact_vk.hash_bytes();

    if derived_vk_bn254 != artifact_vk_bn254 || derived_vk_hash_bytes != artifact_vk_hash_bytes {
        let derived_vk_hash_bytes_hex = format!("0x{}", hex_lower(&derived_vk_hash_bytes));
        let artifact_vk_hash_bytes_hex = format!("0x{}", hex_lower(&artifact_vk_hash_bytes));
        let derived_vk_bn254_hex = derived_vk.bytes32();
        let artifact_vk_bn254_hex = artifact_vk.bytes32();
        bail!(
            "SP1 VK artifact mismatch for {artifact_name}: derived vk_bn254={derived_vk_bn254_hex}, artifact vk_bn254={artifact_vk_bn254_hex}, derived vk_hash_bytes={derived_vk_hash_bytes_hex}, artifact vk_hash_bytes={artifact_vk_hash_bytes_hex}"
        );
    }

    Ok(())
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn ensure_local_sp1_toolchain_image(root: &Path, image: &str, sp1_tag: &str) -> Result<()> {
    let started = Instant::now();
    let mut inspect = Command::new("docker");
    inspect
        .arg("image")
        .arg("inspect")
        .arg(image)
        .arg("--format")
        .arg("{{index .Config.Labels \"org.opencontainers.image.version\"}}");
    inspect.stderr(Stdio::null());
    if let Ok(output) = inspect.output()
        && output.status.success()
    {
        let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if version == sp1_tag {
            println!(
                "[INFO] Local SP1 toolchain image is up to date; checked in {}.",
                util::format_duration(started.elapsed())
            );
            return Ok(());
        }
        println!(
            "[INFO] Rebuilding local SP1 toolchain image: found version {version}, expected {sp1_tag}"
        );
    }

    println!("[INFO] Building local SP1 toolchain image: {image}");
    let mut build = Command::new("docker");
    build
        .arg("build")
        .arg("-f")
        .arg(root.join("docker/sp1-toolchain/Dockerfile"))
        .arg("-t")
        .arg(image)
        .arg("--build-arg")
        .arg(format!("SP1_DOCKER_TAG={sp1_tag}"))
        .arg(root.join("docker/sp1-toolchain"));
    util::run(build)?;
    println!(
        "[INFO] Built local SP1 toolchain image in {}.",
        util::format_duration(started.elapsed())
    );
    Ok(())
}

fn ensure_local_risc0_toolchain_image(root: &Path, image: &str) -> Result<()> {
    let started = Instant::now();
    let mut inspect = Command::new("docker");
    inspect
        .arg("image")
        .arg("inspect")
        .arg(image)
        .arg("--format")
        .arg(format!(
            r#"{{{{index .Config.Labels "{RISC0_GUEST_BUILDER_TAG_LABEL}"}}}}"#
        ))
        .stderr(Stdio::null());
    if let Ok(output) = inspect.output()
        && output.status.success()
    {
        let tag = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if tag == DEFAULT_RISC0_GUEST_BUILDER_TAG {
            println!(
                "[INFO] Local RISC0 toolchain image is up to date; checked in {}.",
                util::format_duration(started.elapsed())
            );
            return Ok(());
        }
        println!(
            "[INFO] Rebuilding local RISC0 toolchain image: found guest builder tag {tag}, expected {DEFAULT_RISC0_GUEST_BUILDER_TAG}"
        );
    }

    println!("[INFO] Building local RISC0 toolchain image: {image}");
    let mut build = Command::new("docker");
    build
        .arg("build")
        .arg("-f")
        .arg(root.join("docker/risc0-toolchain/Dockerfile"))
        .arg("-t")
        .arg(image)
        .arg("--build-arg")
        .arg(format!(
            "RISC0_GUEST_BUILDER_TAG={DEFAULT_RISC0_GUEST_BUILDER_TAG}"
        ))
        .arg(root.join("docker/risc0-toolchain"));
    util::run(build)?;
    println!(
        "[INFO] Built local RISC0 toolchain image in {}.",
        util::format_duration(started.elapsed())
    );
    Ok(())
}

fn read_manifest(path: &Path) -> Result<CargoManifest> {
    let contents = fs::read_to_string(path).with_context(|| format!("read manifest {path:?}"))?;
    let manifest: CargoManifest =
        toml::from_str(&contents).with_context(|| format!("parse manifest {path:?}"))?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::ensure;
    use clap::Parser;
    use std::collections::BTreeMap;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn etna_features_are_isolated_from_existing_sp1_programs() {
        let manifest = read_manifest(&repo_root().join("guests/sp1/Cargo.toml")).unwrap();
        for bench in [false, true] {
            let groups = sp1_build_groups(&manifest, bench);
            let mut base = if bench {
                vec![String::from("bench")]
            } else {
                vec![]
            };
            assert!(groups[&base].contains(&"sp1-shasta-proposal"));
            assert!(groups[&base].contains(&"sp1-shasta-aggregation"));
            base.push(String::from("etna"));
            assert_eq!(groups[&base], ["sp1-etna-range", "sp1-etna-aggregation"]);
        }
    }

    #[test]
    fn risc0_toolchain_recipe_matches_managed_builder_tag() {
        let recipe = fs::read_to_string(repo_root().join("docker/risc0-toolchain/Dockerfile"))
            .expect("read managed RISC0 toolchain recipe");
        assert!(recipe.contains(&format!(
            "ARG RISC0_GUEST_BUILDER_TAG={DEFAULT_RISC0_GUEST_BUILDER_TAG}"
        )));
    }

    #[derive(Parser)]
    struct TestCli {
        #[command(flatten)]
        args: BuildGuestArgs,
    }

    #[test]
    fn check_mode_parses_without_force() {
        let cli = TestCli::try_parse_from(["test", "all", "--check"]).unwrap();
        assert!(cli.args.check);
        assert!(!cli.args.force);
    }

    #[test]
    fn check_and_force_are_mutually_exclusive() {
        assert!(TestCli::try_parse_from(["test", "all", "--check", "--force"]).is_err());
    }

    #[test]
    fn sp1_guest_fingerprint_changes_with_docker_tag() {
        let root = repo_root();
        let v1 = compute_guest_fingerprint(&root, Backend::Sp1, false, Some("v5.2.4")).unwrap();
        let v2 = compute_guest_fingerprint(&root, Backend::Sp1, false, Some("v5.2.5")).unwrap();
        assert_ne!(v1, v2);
    }

    #[test]
    fn guest_fingerprint_inputs_include_transitive_local_crates() {
        let root = repo_root();
        let paths = provenance::build_input_paths(&root, Backend::Risc0, false).unwrap();
        let rendered: Vec<String> = paths
            .iter()
            .map(|path| {
                path.strip_prefix(&root)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();

        for required in [
            "crates/guest-common/src",
            "crates/primitives/src",
            "crates/primitives-shasta/src",
            "crates/protocol/src",
            "crates/protocol-shasta/src",
            "crates/stateless/src",
            "guests/risc0/src",
        ] {
            assert!(
                rendered.iter().any(
                    |path| path.starts_with(required) || path.contains(&format!("{required}/"))
                ),
                "fingerprint inputs missing local guest crate path prefix {required}; got {rendered:?}"
            );
        }
    }

    const ALETHIA_RETH_REPO: &str = "https://github.com/taikoxyz/alethia-reth";
    const TAIKO_MONO_REPO: &str = "https://github.com/taikoxyz/taiko-mono";
    const RETH_REPO: &str = "https://github.com/paradigmxyz/reth";
    const RETH_TAG: &str = "v2.12.1";
    const RETH_SHA: &str = "749867fecaafa39bdc1b176976df0cee2c8f8f37";
    type GitRevs<'a> = BTreeMap<(&'static str, &'a str), &'a str>;

    #[test]
    fn workspace_and_guest_share_git_revs() {
        check_repository_git_pins(&repo_root()).unwrap();
    }

    fn check_repository_git_pins(root: &Path) -> Result<()> {
        let workspace = read_dependency_manifest(&root.join("Cargo.toml"))?;
        let guest = read_dependency_manifest(&root.join("crates/guest-common/Cargo.toml"))?;
        let xtask = read_dependency_manifest(&root.join("xtask/Cargo.toml"))?;
        let workspace_deps = workspace["workspace"]["dependencies"]
            .as_table()
            .context("missing workspace dependency table")?;
        let guest_revs = checked_guest_manifest_revs(&workspace, &guest)?;
        let workspace_revs = parse_git_revs(std::iter::once(workspace_deps), Some(workspace_deps))?;
        let xtask_revs = checked_xtask_manifest_revs(&workspace_revs, &xtask, workspace_deps)?;
        check_upstream_reth_manifest(
            std::iter::once(workspace_deps).chain(dependency_tables(&workspace, true)),
            workspace_deps,
        )?;
        for manifest in [&guest, &xtask] {
            check_upstream_reth_manifest(dependency_tables(manifest, true), workspace_deps)?;
        }
        for relative in [
            "Cargo.lock",
            "guests/risc0/Cargo.lock",
            "guests/sp1/Cargo.lock",
        ] {
            let lock_path = root.join(relative);
            let contents = fs::read_to_string(&lock_path)
                .with_context(|| format!("read required lock {}", lock_path.display()))?;
            check_guest_lock_revs(&contents, &guest_revs)
                .with_context(|| format!("check git pins in {}", lock_path.display()))?;
            check_alethia_lock(
                &contents,
                alethia_rev(&workspace_revs).context("missing Alethia pin")?,
            )
            .with_context(|| format!("check Alethia replacements in {}", lock_path.display()))?;
            check_upstream_reth_lock(&contents)
                .with_context(|| format!("check upstream reth pins in {}", lock_path.display()))?;
            if relative == "Cargo.lock" {
                check_owner_lock_revs(&contents, "xtask", &xtask_revs)?;
            }
        }
        Ok(())
    }

    fn checked_xtask_manifest_revs<'a>(
        workspace_revs: &GitRevs<'a>,
        xtask: &'a toml::Table,
        workspace_deps: &'a toml::Table,
    ) -> Result<GitRevs<'a>> {
        let pins = parse_git_revs(dependency_tables(xtask, true), Some(workspace_deps))?;
        let expected = alethia_rev(workspace_revs).context("workspace must pin alethia-reth")?;
        ensure!(
            alethia_rev(&pins) == Some(expected),
            "xtask alethia-reth pin must match workspace {expected}"
        );
        for (&(repo, package), &rev) in &pins {
            if repo == TAIKO_MONO_REPO {
                ensure!(
                    workspace_revs.get(&(repo, package)) == Some(&rev),
                    "xtask {package} pin must match workspace"
                );
            }
        }
        Ok(pins)
    }

    fn check_upstream_reth_manifest<'a>(
        tables: impl IntoIterator<Item = &'a toml::Table>,
        workspace: &'a toml::Table,
    ) -> Result<()> {
        for (alias, value) in tables.into_iter().flatten() {
            let Some(mut dep) = value.as_table() else {
                continue;
            };
            if dep.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                let inherited = workspace
                    .get(alias)
                    .with_context(|| format!("missing inherited dependency {alias}"))?;
                let Some(inherited) = inherited.as_table() else {
                    continue;
                };
                dep = inherited;
            }
            if dep
                .get("git")
                .and_then(toml::Value::as_str)
                .map(|repo| repo.trim_end_matches(".git"))
                != Some(RETH_REPO)
            {
                continue;
            }
            ensure!(
                dep.get("tag").and_then(toml::Value::as_str) == Some(RETH_TAG)
                    && !dep.contains_key("rev")
                    && !dep.contains_key("branch"),
                "upstream reth dependency {alias} must select reviewed tag {RETH_TAG}"
            );
        }
        Ok(())
    }

    // A replacement leaves the original package in Cargo.lock. Only its target is compiled.
    fn check_alethia_lock(contents: &str, rev: &str) -> Result<()> {
        let lock: GuestLock = toml::from_str(contents)?;
        let target = format!("git+{ALETHIA_RETH_REPO}?rev={rev}");
        let source = format!("{target}#{rev}");
        for pkg in lock
            .package
            .iter()
            .filter(|p| p.name.starts_with("alethia-reth-"))
        {
            if let Some(replacement) = &pkg.replace {
                ensure!(
                    replacement == &format!("{} {} ({target})", pkg.name, pkg.version)
                        && lock.package.iter().any(|p| p.name == pkg.name
                            && p.version == pkg.version
                            && p.source.as_deref() == Some(&source)
                            && p.replace.is_none()),
                    "{} must be replaced by the workspace revision {rev}",
                    pkg.name
                );
            } else {
                ensure!(
                    pkg.source.as_deref() == Some(&source),
                    "{} must resolve to {rev}",
                    pkg.name
                );
            }
        }
        Ok(())
    }

    fn check_upstream_reth_lock(contents: &str) -> Result<()> {
        let lock: GuestLock = toml::from_str(contents)?;
        let mut count = 0;
        for package in &lock.package {
            let Some(source) = package.source.as_deref() else {
                continue;
            };
            let Some(id) = lock_source_id(source).strip_prefix("git+") else {
                continue;
            };
            let (repo, selector) = id.split_once('?').unwrap_or((id, ""));
            if repo.trim_end_matches(".git") != RETH_REPO {
                continue;
            }
            count += 1;
            ensure!(
                selector == format!("tag={RETH_TAG}"),
                "upstream reth {} must lock tag {RETH_TAG}",
                package.name
            );
            ensure!(
                source
                    .split_once('#')
                    .is_some_and(|(_, sha)| sha.eq_ignore_ascii_case(RETH_SHA)),
                "upstream reth {} must lock precise commit {RETH_SHA}",
                package.name
            );
        }
        ensure!(count > 0, "lock is missing required upstream reth packages");
        Ok(())
    }

    fn read_dependency_manifest(path: &Path) -> Result<toml::Table> {
        let contents = fs::read_to_string(path)?;
        toml::from_str(&contents).with_context(|| format!("parse manifest {}", path.display()))
    }

    fn checked_guest_manifest_revs<'a>(
        workspace: &'a toml::Table,
        guest: &'a toml::Table,
    ) -> Result<GitRevs<'a>> {
        let workspace_deps = workspace
            .get("workspace")
            .and_then(|workspace| workspace.get("dependencies"))
            .and_then(toml::Value::as_table)
            .context("missing workspace dependencies")?;
        let workspace_revs = parse_git_revs(
            std::iter::once(workspace_deps).chain(dependency_tables(workspace, true)),
            Some(workspace_deps),
        )?;
        let all_guest_revs = parse_git_revs(dependency_tables(guest, true), Some(workspace_deps))?;
        check_manifest_revs(&workspace_revs, &all_guest_revs)?;

        // The production guest workspaces do not lock dependency-package dev-dependencies.
        let locked_guest_revs =
            parse_git_revs(dependency_tables(guest, false), Some(workspace_deps))?;
        check_manifest_revs(&workspace_revs, &locked_guest_revs)?;
        Ok(locked_guest_revs)
    }

    fn dependency_tables(
        manifest: &toml::Table,
        include_dev: bool,
    ) -> impl Iterator<Item = &toml::Table> {
        let target_tables = manifest
            .get("target")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flat_map(toml::Table::values)
            .filter_map(toml::Value::as_table);

        std::iter::once(manifest)
            .chain(target_tables)
            .flat_map(move |section| {
                ["dependencies", "build-dependencies", "dev-dependencies"]
                    .into_iter()
                    .filter(move |kind| include_dev || *kind != "dev-dependencies")
                    .filter_map(move |kind| section.get(kind).and_then(toml::Value::as_table))
            })
    }

    fn parse_git_revs<'a>(
        dependencies: impl IntoIterator<Item = &'a toml::Table>,
        workspace: Option<&'a toml::Table>,
    ) -> Result<GitRevs<'a>> {
        let mut pins = BTreeMap::new();
        let mut alethia_rev = None;
        for (alias, value) in dependencies.into_iter().flatten() {
            let Some(mut dependency) = value.as_table() else {
                continue;
            };
            if dependency.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                let inherited = workspace
                    .and_then(|deps| deps.get(alias))
                    .with_context(|| format!("missing workspace dependency {alias}"))?;
                let Some(inherited) = inherited.as_table() else {
                    continue;
                };
                dependency = inherited;
            }

            let package = dependency
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(alias);
            let repo = match dependency
                .get("git")
                .and_then(toml::Value::as_str)
                .map(|url| url.trim_end_matches(".git"))
            {
                Some(ALETHIA_RETH_REPO) => ALETHIA_RETH_REPO,
                Some(TAIKO_MONO_REPO) => TAIKO_MONO_REPO,
                _ => continue,
            };
            let rev = dependency
                .get("rev")
                .and_then(toml::Value::as_str)
                .filter(|rev| !rev.is_empty())
                .with_context(|| format!("Git dependency {alias} from {repo} must pin a rev"))?;

            // Alethia's crates share a release. Taiko-mono packages can use separate pins.
            let previous = pins.insert((repo, package), rev);
            let previous = if repo == ALETHIA_RETH_REPO {
                alethia_rev.replace(rev)
            } else {
                previous
            };
            if let Some(previous) = previous {
                ensure!(
                    previous == rev,
                    "inconsistent git rev pins for {repo} ({package}): {previous} vs {rev}"
                );
            }
        }
        Ok(pins)
    }

    fn check_manifest_revs(workspace: &GitRevs<'_>, guest: &GitRevs<'_>) -> Result<()> {
        let workspace_alethia =
            alethia_rev(workspace).context("workspace must pin alethia-reth")?;
        let guest_alethia = alethia_rev(guest).context("guest-common must pin alethia-reth")?;
        ensure!(
            guest_alethia == workspace_alethia,
            "guest-common alethia-reth rev {guest_alethia} must match workspace {workspace_alethia}"
        );

        let protocol = (TAIKO_MONO_REPO, "protocol");
        workspace
            .get(&protocol)
            .context("workspace must pin protocol")?;
        guest
            .get(&protocol)
            .context("guest-common must pin protocol")?;

        for (&(repo, package), &guest_rev) in guest {
            if repo == TAIKO_MONO_REPO {
                let workspace_rev = workspace
                    .get(&(repo, package))
                    .with_context(|| format!("workspace must pin {package} from {repo}"))?;
                ensure!(
                    guest_rev == *workspace_rev,
                    "guest-common {package} rev {guest_rev} must match workspace {workspace_rev}"
                );
            }
        }
        Ok(())
    }

    fn alethia_rev<'a>(pins: &GitRevs<'a>) -> Option<&'a str> {
        pins.iter()
            .find_map(|(&(repo, _), &rev)| (repo == ALETHIA_RETH_REPO).then_some(rev))
    }

    #[derive(Deserialize)]
    struct GuestLock {
        package: Vec<LockedPackage>,
    }

    #[derive(Deserialize)]
    struct LockedPackage {
        name: String,
        version: String,
        source: Option<String>,
        replace: Option<String>,
        #[serde(default)]
        dependencies: Vec<String>,
    }

    fn check_guest_lock_revs(contents: &str, expected: &GitRevs<'_>) -> Result<()> {
        check_owner_lock_revs(contents, "raiko2-guest-common", expected)
    }

    fn check_owner_lock_revs(contents: &str, owner: &str, expected: &GitRevs<'_>) -> Result<()> {
        let lock: GuestLock = toml::from_str(contents)?;
        let mut guest_entries = lock
            .package
            .iter()
            .filter(|package| package.name == owner && package.source.is_none());
        let guest = guest_entries
            .next()
            .with_context(|| format!("missing local {owner} package"))?;
        ensure!(
            guest_entries.next().is_none(),
            "ambiguous local {owner} package"
        );

        for (&(expected_repo, name), &expected_rev) in expected {
            let package = resolve_lock_dependency(&lock, guest, name)?;
            let source = package.source.as_deref().unwrap_or_default();
            ensure!(
                git_source_rev(source) == Some((expected_repo, expected_rev)),
                "{owner} dependency {name} must resolve to {expected_repo} rev {expected_rev}; found {source:?}"
            );
            // Cargo records the requested revision in the query and checks out the commit in the fragment.
            // A full SHA pin specifies both; a symbolic revision only specifies the query.
            if expected_rev.len() == 40 && expected_rev.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                let resolved = source.split_once('#').map(|(_, commit)| commit);
                ensure!(
                    resolved.is_some_and(|commit| commit.eq_ignore_ascii_case(expected_rev)),
                    "{owner} dependency {name} must lock commit {expected_rev}; found {resolved:?}"
                );
            }
        }
        Ok(())
    }

    fn resolve_lock_dependency<'a>(
        lock: &'a GuestLock,
        guest: &LockedPackage,
        name: &str,
    ) -> Result<&'a LockedPackage> {
        let mut edges = guest.dependencies.iter().filter_map(|edge| {
            // Cargo includes the version and then the source when needed to disambiguate the name.
            let mut fields = edge.splitn(3, ' ');
            (fields.next() == Some(name)).then(|| (fields.next(), fields.next()))
        });
        let (version, source) = edges
            .next()
            .with_context(|| format!("missing raiko2-guest-common dependency {name}"))?;
        ensure!(
            edges.next().is_none(),
            "ambiguous raiko2-guest-common dependency {name}"
        );
        let source = source
            .map(|source| {
                source
                    .strip_prefix('(')
                    .and_then(|source| source.strip_suffix(')'))
                    .with_context(|| {
                        format!("invalid source for locked dependency {name}: {source}")
                    })
            })
            .transpose()?;

        let mut matches = lock.package.iter().filter(|package| {
            package.name == name
                && version.is_none_or(|version| package.version == version)
                && source.is_none_or(|source| {
                    package
                        .source
                        .as_deref()
                        .is_some_and(|value| lock_source_id(value) == source)
                })
        });
        let package = matches.next().with_context(|| {
            format!("missing locked package for raiko2-guest-common dependency {name}")
        })?;
        ensure!(
            matches.next().is_none(),
            "ambiguous locked package for raiko2-guest-common dependency {name}"
        );
        Ok(package)
    }

    fn lock_source_id(source: &str) -> &str {
        source.split_once('#').map_or(source, |(id, _)| id)
    }

    fn git_source_rev(source: &str) -> Option<(&str, &str)> {
        let (repo, query) = lock_source_id(source)
            .strip_prefix("git+")?
            .split_once('?')?;
        let rev = query
            .split('&')
            .find_map(|field| field.strip_prefix("rev="))?;
        Some((repo.trim_end_matches(".git"), rev))
    }

    struct PinFixture(PathBuf);

    impl Drop for PinFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn pin_fixture() -> PinFixture {
        const REV: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let fixture = PinFixture(
            std::env::temp_dir().join(format!("etna-pin-guard-{}-{stamp}", std::process::id())),
        );
        for path in ["crates/guest-common", "xtask", "guests/risc0", "guests/sp1"] {
            fs::create_dir_all(fixture.0.join(path)).unwrap();
        }
        let workspace = format!(
            "{}\nreth-ethereum-primitives = {{ git = \"{RETH_REPO}\", tag = \"{RETH_TAG}\" }}\n",
            TEST_WORKSPACE_PINS.replace("alethia-rev", REV)
        );
        fs::write(fixture.0.join("Cargo.toml"), workspace).unwrap();
        fs::write(
            fixture.0.join("crates/guest-common/Cargo.toml"),
            format!("{TEST_GUEST_PINS}\nreth-ethereum-primitives.workspace = true\n"),
        )
        .unwrap();
        fs::write(
            fixture.0.join("xtask/Cargo.toml"),
            format!(
                r#"
[dependencies]
alethia-reth-evm = {{ git = "{ALETHIA_RETH_REPO}", rev = "{REV}" }}
reth-ethereum-primitives.workspace = true
"#
            ),
        )
        .unwrap();
        let lock = format!(
            r#"
[[package]]
name = "raiko2-guest-common"
version = "0.1.0"
dependencies = ["alethia-reth-block", "protocol", "reth-ethereum-primitives"]
[[package]]
name = "xtask"
version = "0.1.0"
dependencies = ["alethia-reth-evm 1.0.0 (git+{ALETHIA_RETH_REPO}?rev={REV})", "reth-ethereum-primitives"]
[[package]]
name = "alethia-reth-block"
version = "1.0.0"
source = "git+{ALETHIA_RETH_REPO}?rev={REV}#{REV}"
[[package]]
name = "alethia-reth-evm"
version = "1.0.0"
source = "git+{ALETHIA_RETH_REPO}?rev={REV}#{REV}"
[[package]]
name = "alethia-reth-evm"
version = "1.0.0"
source = "git+{ALETHIA_RETH_REPO}?rev=older#0000"
replace = "alethia-reth-evm 1.0.0 (git+{ALETHIA_RETH_REPO}?rev={REV})"
[[package]]
name = "protocol"
version = "1.0.0"
source = "git+{TAIKO_MONO_REPO}?rev=protocol-rev#0000"
dependencies = ["alethia-reth-evm 1.0.0 (git+{ALETHIA_RETH_REPO}?rev=older)"]
[[package]]
name = "reth-ethereum-primitives"
version = "1.0.0"
source = "git+{RETH_REPO}?tag={RETH_TAG}#{RETH_SHA}"
"#
        );
        for path in [
            "Cargo.lock",
            "guests/risc0/Cargo.lock",
            "guests/sp1/Cargo.lock",
        ] {
            fs::write(fixture.0.join(path), &lock).unwrap();
        }
        fixture
    }

    #[test]
    fn pin_guard_rejects_unreplaced_and_misdirected_protocol_dependencies() {
        let fixture = pin_fixture();
        let path = fixture.0.join("guests/sp1/Cargo.lock");
        let original = fs::read_to_string(&path).unwrap();
        let replacement = original
            .lines()
            .find(|line| line.starts_with("replace ="))
            .unwrap();
        for invalid in [
            String::new(),
            replacement.replace("alethia-reth-evm", "alethia-reth-block"),
        ] {
            fs::write(&path, original.replace(replacement, &invalid)).unwrap();
            assert!(check_repository_git_pins(&fixture.0).is_err());
        }
    }

    #[test]
    fn pin_guard_checks_root_and_both_guest_reth_tag_fragments() {
        let fixture = pin_fixture();
        check_repository_git_pins(&fixture.0).unwrap();
        for path in [
            "Cargo.lock",
            "guests/risc0/Cargo.lock",
            "guests/sp1/Cargo.lock",
        ] {
            let path = fixture.0.join(path);
            let original = fs::read_to_string(&path).unwrap();
            fs::write(
                &path,
                original.replace(RETH_SHA, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            )
            .unwrap();
            assert!(
                check_repository_git_pins(&fixture.0).is_err(),
                "{} was not checked",
                path.display()
            );
            fs::write(path, original).unwrap();
        }
        fs::remove_file(fixture.0.join("Cargo.lock")).unwrap();
        assert!(
            check_repository_git_pins(&fixture.0)
                .unwrap_err()
                .to_string()
                .contains("Cargo.lock")
        );
    }

    #[test]
    fn pin_guard_rejects_wrong_reth_selectors_missing_and_mixed_packages() {
        let fixture = pin_fixture();
        let original = fs::read_to_string(fixture.0.join("Cargo.lock")).unwrap();
        for contents in [
            original.replace(RETH_TAG, "other-tag"),
            original.replace(&format!("#{RETH_SHA}"), ""),
            original.replace(&format!("?tag={RETH_TAG}"), ""),
            original.replace(RETH_REPO, "https://example.invalid/other-reth"),
            format!(
                "{original}\n[[package]]\nname = \"reth-no-selector\"\nversion = \"1.0.0\"\nsource = \"git+{RETH_REPO}#{RETH_SHA}\"\n"
            ),
            format!(
                "{original}\n[[package]]\nname = \"reth-other\"\nversion = \"1.0.0\"\nsource = \"git+{RETH_REPO}?tag={RETH_TAG}#bad\"\n"
            ),
        ] {
            assert!(check_upstream_reth_lock(&contents).is_err());
        }
        assert!(check_upstream_reth_lock("package = []").is_err());
    }

    #[test]
    fn pin_guard_checks_reth_manifest_inheritance_and_conflicting_selectors() {
        let fixture = pin_fixture();
        let path = fixture.0.join("Cargo.toml");
        let original = fs::read_to_string(&path).unwrap();
        let selector = format!("tag = \"{RETH_TAG}\"");
        let conflicting = format!("{selector}, branch = \"main\"");
        assert!(original.contains(&selector));
        for replacement in ["tag = \"other-tag\"", "rev = \"some-rev\"", &conflicting] {
            fs::write(&path, original.replace(&selector, replacement)).unwrap();
            assert!(check_repository_git_pins(&fixture.0).is_err());
        }
        fs::write(&path, original).unwrap();
        let target = fixture.0.join("xtask/Cargo.toml");
        let original = fs::read_to_string(&target).unwrap();
        fs::write(target, format!("{original}\n[target.'cfg(unix)'.build-dependencies]\nreth-alias = {{ package = \"reth-ethereum-primitives\", git = \"{RETH_REPO}\", tag = \"wrong\" }}\n")).unwrap();
        assert!(check_repository_git_pins(&fixture.0).is_err());
    }

    #[test]
    fn pin_guard_accepts_inherited_registry_string_dependencies() {
        let fixture = pin_fixture();
        for (path, declaration) in [
            ("Cargo.toml", "registry-dependency = \"1\""),
            (
                "crates/guest-common/Cargo.toml",
                "registry-dependency.workspace = true",
            ),
        ] {
            let path = fixture.0.join(path);
            let original = fs::read_to_string(&path).unwrap();
            fs::write(path, format!("{original}\n{declaration}\n")).unwrap();
        }
        check_repository_git_pins(&fixture.0).unwrap();
    }

    #[test]
    fn pin_guard_checks_xtask_manifest_and_root_direct_edge() {
        let fixture = pin_fixture();
        let path = fixture.0.join("xtask/Cargo.toml");
        let original = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            original.replace(
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            ),
        )
        .unwrap();
        assert!(check_repository_git_pins(&fixture.0).is_err());
        fs::write(path, original).unwrap();
        let path = fixture.0.join("Cargo.lock");
        let original = fs::read_to_string(&path).unwrap();
        let wrong_edge = original.replace(
            "?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa)",
            "?rev=older)",
        );
        fs::write(&path, wrong_edge).unwrap();
        assert!(check_repository_git_pins(&fixture.0).is_err());
        fs::write(
            &path,
            original.replace("name = \"xtask\"", "name = \"unused-owner\""),
        )
        .unwrap();
        assert!(check_repository_git_pins(&fixture.0).is_err());
    }

    #[test]
    fn pin_guard_checks_xtask_precise_fragment_despite_valid_transitive_copy() {
        let fixture = pin_fixture();
        let contents = fs::read_to_string(fixture.0.join("Cargo.lock")).unwrap();
        let pins = BTreeMap::from([(
            (ALETHIA_RETH_REPO, "alethia-reth-evm"),
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        )]);
        check_owner_lock_revs(&contents, "xtask", &pins).unwrap();
        let mut table: toml::Table = toml::from_str(&contents).unwrap();
        for package in table.get_mut("package").unwrap().as_array_mut().unwrap() {
            if package["name"].as_str() == Some("alethia-reth-evm")
                && package["source"]
                    .as_str()
                    .unwrap()
                    .contains("?rev=aaaaaaaa")
            {
                package.as_table_mut().unwrap().insert("source".into(), toml::Value::String(format!("git+{ALETHIA_RETH_REPO}?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")));
            }
        }
        assert!(check_owner_lock_revs(&toml::to_string(&table).unwrap(), "xtask", &pins).is_err());
    }

    const TEST_WORKSPACE_PINS: &str = r#"
[workspace.dependencies]
alethia-reth-block = { git = "https://github.com/taikoxyz/alethia-reth", rev = "alethia-rev" }
upstream-protocol = { git = "https://github.com/taikoxyz/taiko-mono", package = "protocol", rev = "protocol-rev" }
upstream-etna = { git = "https://github.com/taikoxyz/taiko-mono", package = "etna-core", rev = "etna-rev" }
"#;
    const TEST_GUEST_PINS: &str = r#"
[dependencies]
alethia-reth-block.workspace = true
upstream-protocol.workspace = true
"#;

    fn assert_alethia_pin_drift_rejected(group: &str) {
        let workspace = toml::from_str::<toml::Table>(TEST_WORKSPACE_PINS).unwrap();
        let guest = toml::from_str::<toml::Table>(&format!(
            r#"{TEST_GUEST_PINS}

[{group}]
alethia-reth-evm = {{ git = "https://github.com/taikoxyz/alethia-reth", rev = "wrong-alethia-rev" }}
"#
        ))
        .unwrap();
        let err = checked_guest_manifest_revs(&workspace, &guest)
            .expect_err("dependency group must contribute its Git pins");
        assert!(
            err.to_string().contains("wrong-alethia-rev"),
            "unexpected error for {group}: {err}"
        );
    }

    #[test]
    fn pin_guard_rejects_drift_in_guest_target_dependencies() {
        assert_alethia_pin_drift_rejected(r#"target.'cfg(target_os = "zkvm")'.dependencies"#);
    }

    #[test]
    fn pin_guard_rejects_drift_in_guest_target_build_dependencies() {
        assert_alethia_pin_drift_rejected(r#"target.'cfg(target_os = "zkvm")'.build-dependencies"#);
    }

    #[test]
    fn pin_guard_rejects_drift_in_other_guest_dependency_groups() {
        for group in [
            "build-dependencies",
            "dev-dependencies",
            r#"target.'cfg(target_os = "zkvm")'.dev-dependencies"#,
        ] {
            assert_alethia_pin_drift_rejected(group);
        }
    }

    #[test]
    fn pin_guard_rejects_guest_etna_core_rev_mismatch() {
        let workspace = toml::from_str::<toml::Table>(TEST_WORKSPACE_PINS).unwrap();
        let guest = toml::from_str::<toml::Table>(&format!(
            r#"{TEST_GUEST_PINS}
guest-etna = {{ git = "https://github.com/taikoxyz/taiko-mono", package = "etna-core", rev = "wrong-etna-rev" }}
"#
        ))
        .unwrap();
        let err = checked_guest_manifest_revs(&workspace, &guest)
            .expect_err("the guest Etna package must match the workspace pin");
        assert!(err.to_string().contains("wrong-etna-rev"), "{err}");
    }

    #[test]
    fn pin_guard_rejects_git_dependency_without_rev() {
        let workspace = toml::from_str::<toml::Table>(TEST_WORKSPACE_PINS).unwrap();
        let guest = toml::from_str::<toml::Table>(&format!(
            r#"{TEST_GUEST_PINS}
guest-etna = {{ git = "https://github.com/taikoxyz/taiko-mono", package = "etna-core" }}
"#
        ))
        .unwrap();
        let err = checked_guest_manifest_revs(&workspace, &guest)
            .expect_err("the guest Etna package must declare its revision");
        assert!(err.to_string().contains("must pin a rev"), "{err}");
    }

    #[test]
    fn pin_guard_checks_inherited_target_package() {
        let workspace = toml::from_str::<toml::Table>(TEST_WORKSPACE_PINS).unwrap();
        let guest = toml::from_str::<toml::Table>(&format!(
            r#"{TEST_GUEST_PINS}
[target.'cfg(target_os = "zkvm")'.build-dependencies]
upstream-etna.workspace = true
"#
        ))
        .unwrap();
        let guest_revs = checked_guest_manifest_revs(&workspace, &guest).unwrap();
        assert_eq!(
            guest_revs.get(&(TAIKO_MONO_REPO, "etna-core")),
            Some(&"etna-rev")
        );
    }

    #[test]
    fn parse_git_revs_accepts_independent_taiko_mono_packages() {
        let workspace = toml::from_str::<toml::Table>(
            r#"
etna-core = { git = "https://github.com/taikoxyz/taiko-mono", rev = "etna-rev" }

[taiko-client-protocol]
package = "protocol"
git = "https://github.com/taikoxyz/taiko-mono"
rev = "protocol-rev"
"#,
        )
        .unwrap();
        let guest =
            toml::from_str::<toml::Table>("taiko-client-protocol.workspace = true").unwrap();

        let protocol = ((TAIKO_MONO_REPO, "protocol"), "protocol-rev");
        assert_eq!(
            parse_git_revs([&workspace], None).unwrap(),
            BTreeMap::from([protocol, ((TAIKO_MONO_REPO, "etna-core"), "etna-rev")])
        );
        assert_eq!(
            parse_git_revs([&guest], Some(&workspace)).unwrap(),
            BTreeMap::from([protocol])
        );
    }

    #[test]
    fn parse_git_revs_rejects_conflicting_protocol_aliases() {
        let deps = toml::from_str::<toml::Table>(
            r#"
protocol = { git = "https://github.com/taikoxyz/taiko-mono", rev = "protocol-rev" }

[taiko-client-protocol]
package = "protocol"
git = "https://github.com/taikoxyz/taiko-mono"
rev = "other-rev"
"#,
        )
        .unwrap();

        let err = parse_git_revs([&deps], None).unwrap_err();
        assert!(
            err.to_string().contains("protocol-rev vs other-rev"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn parse_git_revs_rejects_missing_protocol_rev() {
        let deps = toml::from_str::<toml::Table>(
            r#"
taiko-client-protocol = { git = "https://github.com/taikoxyz/taiko-mono", package = "protocol" }
"#,
        )
        .unwrap();
        let guest =
            toml::from_str::<toml::Table>("taiko-client-protocol.workspace = true").unwrap();

        for (deps, workspace) in [(&deps, None), (&guest, Some(&deps))] {
            let err = parse_git_revs([deps], workspace).unwrap_err();
            assert!(
                err.to_string().contains("must pin a rev"),
                "unexpected error: {err}"
            );
        }
    }

    #[test]
    fn parse_git_revs_rejects_conflicting_alethia_pins() {
        let deps = toml::from_str::<toml::Table>(
            r#"
alethia-reth-block = { git = "https://github.com/taikoxyz/alethia-reth", rev = "alethia-rev" }
alethia-reth-chainspec = { git = "https://github.com/taikoxyz/alethia-reth", rev = "other-rev" }
"#,
        )
        .unwrap();
        let err = parse_git_revs([&deps], None).unwrap_err();
        assert!(
            err.to_string().contains("inconsistent git rev pins"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn check_manifest_revs_requires_matching_direct_protocol_pins() {
        let alethia = (ALETHIA_RETH_REPO, "alethia-reth-block");
        let protocol = (TAIKO_MONO_REPO, "protocol");
        let workspace = BTreeMap::from([(alethia, "alethia-rev"), (protocol, "protocol-rev")]);
        for guest in [
            BTreeMap::from([(alethia, "alethia-rev")]),
            BTreeMap::from([(alethia, "alethia-rev"), (protocol, "other-rev")]),
        ] {
            let err = check_manifest_revs(&workspace, &guest).unwrap_err();
            assert!(
                err.to_string().contains("protocol"),
                "unexpected error: {err}"
            );
        }
    }

    #[test]
    fn check_guest_lock_revs_requires_protocol_package_at_expected_rev() {
        let expected = BTreeMap::from([((TAIKO_MONO_REPO, "protocol"), "protocol-rev")]);
        let lock = r#"
[[package]]
name = "raiko2-guest-common"
version = "0.1.0"
dependencies = ["protocol"]

[[package]]
name = "etna-core"
version = "1.0.0"
source = "git+https://github.com/taikoxyz/taiko-mono?rev=protocol-rev#0000"
"#;
        let wrong_protocol = format!(
            "{lock}\n{}",
            r#"
[[package]]
name = "protocol"
version = "1.0.0"
source = "git+https://github.com/taikoxyz/taiko-mono?rev=other-rev#1111"
"#,
        );
        for contents in [lock, &wrong_protocol] {
            let err = check_guest_lock_revs(contents, &expected).unwrap_err();
            assert!(
                err.to_string().contains("protocol"),
                "unexpected error: {err}"
            );
        }
    }

    #[test]
    fn check_guest_lock_revs_checks_direct_pins_with_transitive_copies() {
        let expected =
            BTreeMap::from([((ALETHIA_RETH_REPO, "alethia-reth-chainspec"), "alethia-rev")]);
        let lock = r#"
[[package]]
name = "raiko2-guest-common"
version = "0.1.0"
dependencies = [
    "alethia-reth-chainspec 1.0.0 (git+https://github.com/taikoxyz/alethia-reth?rev=alethia-rev)",
]

[[package]]
name = "alethia-reth-chainspec"
version = "1.0.0"
source = "git+https://github.com/taikoxyz/alethia-reth?rev=alethia-rev#0000"

[[package]]
name = "alethia-reth-chainspec"
version = "1.0.0"
source = "git+https://github.com/taikoxyz/alethia-reth?rev=other-rev#1111"
"#;
        check_guest_lock_revs(lock, &expected).unwrap();
        let wrong_edge = lock.replacen("?rev=alethia-rev)", "?rev=other-rev)", 1);
        let err = check_guest_lock_revs(&wrong_edge, &expected).unwrap_err();
        assert!(
            err.to_string().contains("other-rev"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn check_guest_lock_revs_checks_precise_commit_for_full_sha_pin() {
        let rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let expected = BTreeMap::from([((TAIKO_MONO_REPO, "protocol"), rev)]);
        let lock = |fragment: &str| {
            format!(
                r#"
[[package]]
name = "raiko2-guest-common"
version = "0.1.0"
dependencies = ["protocol"]

[[package]]
name = "protocol"
version = "1.0.0"
source = "git+https://github.com/taikoxyz/taiko-mono?rev={rev}{fragment}"
"#
            )
        };

        check_guest_lock_revs(&lock(&format!("#{rev}")), &expected).unwrap();
        for fragment in ["#bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", ""] {
            let err = check_guest_lock_revs(&lock(fragment), &expected).unwrap_err();
            assert!(err.to_string().contains("must lock commit"), "{err}");
        }
    }

    #[test]
    fn export_risc0_elves_fails_when_expected_binary_is_missing() {
        let temp_root = temp_test_dir();
        let manifest = CargoManifest {
            package: PackageSection {
                name: "missing-risc0-guest".to_string(),
            },
            bin: vec![BinSection {
                name: "missing-risc0-bin".to_string(),
                required_features: vec![],
            }],
        };

        let err = export_risc0_elves(&temp_root, &manifest, &temp_root.join("target")).unwrap_err();
        assert!(
            err.to_string()
                .contains("Missing ELF for missing-risc0-bin")
        );

        let _ = fs::remove_dir_all(temp_root);
    }

    #[test]
    fn sccache_compiler_wraps_only_when_enabled() {
        assert_eq!(
            sccache_compiler(true, "riscv64-unknown-elf-gcc"),
            "sccache riscv64-unknown-elf-gcc"
        );
        assert_eq!(
            sccache_compiler(false, "riscv64-unknown-elf-gcc"),
            "riscv64-unknown-elf-gcc"
        );
    }

    #[test]
    fn sp1_vk_match_check_accepts_identical_key() {
        let proposal = read_sp1_vk_artifact("sp1_shasta_proposal.vk.bin");

        ensure_sp1_vk_matches("sp1_shasta_proposal", &proposal, &proposal)
            .expect("identical SP1 VK should match");
    }

    #[test]
    fn sp1_vk_match_check_rejects_swapped_key() {
        let proposal = read_sp1_vk_artifact("sp1_shasta_proposal.vk.bin");
        let aggregation = read_sp1_vk_artifact("sp1_shasta_aggregation.vk.bin");

        let err = ensure_sp1_vk_matches("sp1_shasta_proposal", &proposal, &aggregation)
            .expect_err("swapped SP1 VK should be rejected");

        let message = err.to_string();
        assert!(message.contains("SP1 VK artifact mismatch for sp1_shasta_proposal"));
        assert!(message.contains("derived vk_bn254="));
        assert!(message.contains("artifact vk_bn254="));
        assert!(message.contains("derived vk_hash_bytes="));
        assert!(message.contains("artifact vk_hash_bytes="));
    }

    #[test]
    fn deserialize_sp1_vk_artifact_names_malformed_artifact() {
        let err = match deserialize_sp1_vk_artifact("sp1_shasta_proposal", b"not a verifying key") {
            Ok(_) => panic!("malformed SP1 VK artifact should be rejected"),
            Err(err) => err,
        };

        assert!(
            err.to_string()
                .contains("failed to load SP1 VK artifact for sp1_shasta_proposal")
        );
    }

    fn read_sp1_vk_artifact(file_name: &str) -> SP1VerifyingKey {
        let path = repo_root().join("crates/guests/elf").join(file_name);
        let bytes = fs::read(&path).unwrap_or_else(|err| {
            panic!("read {}: {err}", path.display());
        });
        deserialize_sp1_vk_artifact(file_name.trim_end_matches(".vk.bin"), &bytes)
            .unwrap_or_else(|err| panic!("deserialize {}: {err}", path.display()))
    }

    pub(super) fn temp_test_dir() -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = env::temp_dir().join(format!("raiko2-xtask-build-guest-test-{unique}"));
        fs::create_dir_all(&path).unwrap();
        path
    }
}
