//! Replay a complete Etna packet locally or prove it for the SP1 child verifier.

use std::{
    cell::LazyCell,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};

use alloy_primitives::{Address, B256, U256};
use anyhow::{Context, Result, ensure};
use bincode::Options;
use clap::{Parser, ValueEnum};
use raiko2_guest_common::etna::{EtnaAcceptancePolicy, SP1_ETNA_MAX_BLOCKS};
use raiko2_guests::load_sp1_etna_guest_elves;
use raiko2_primitives_shasta::instance::sp1_contract_block_program_id;
use raiko2_protocol_shasta::libhash::{hash_public_input, hash_two_values};
use raiko2_prover::{
    remote_prover::{
        ETNA_NATIVE_STACK_BYTES, RAIKO2_ETNA_MAX_REQUEST_BYTES, Raiko2EtnaRequest,
        verify_native_etna_request,
    },
    sp1::encode_sp1_aggregation_proof_payload,
};
use serde::Serialize;
use sp1_sdk::{
    HashableKey, ProvingKey, SP1_CIRCUIT_VERSION, SP1Proof, SP1ProofMode, SP1ProofWithPublicValues,
    SP1ProvingKey, SP1Stdin, SP1VerifyingKey,
    blocking::{CpuProver, LightProver, ProveRequest, Prover},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Execute,
    Compressed,
    Plonk,
    Groth16,
}

/// Local CPU only. Plonk and Groth16 use Docker by default and can download public
/// circuit artifacts and the SP1 gnark image.
#[derive(Parser)]
struct Cli {
    /// Binary v9 backend request from `prepare_etna_request`.
    #[arg(long)]
    request: PathBuf,
    /// Concrete SP1 child verifier. Replaces the packet's SGX child address.
    #[arg(long)]
    verifier: Address,
    #[arg(long)]
    l1_chain_id: u64,
    #[arg(long)]
    inbox: Address,
    #[arg(long)]
    max_blocks: usize,
    /// Execute checks the range journal only. Plonk and Groth16 also prove the wrapper.
    #[arg(long, value_enum, default_value = "execute")]
    mode: Mode,
    /// Save the verified compressed range proof before wrapping. Required for compressed mode.
    #[arg(long, conflicts_with = "load_range")]
    save_range: Option<PathBuf>,
    /// Resume Plonk or Groth16 from a compressed proof. The original request is still required.
    #[arg(long)]
    load_range: Option<PathBuf>,
    /// Save the same private range input as a fresh input file for the guest in `guests/zisk`.
    #[arg(long)]
    zisk_input: Option<PathBuf>,
    /// Fresh JSON file. Defaults to stdout. Only SNARK modes return a landing proof.
    #[arg(long)]
    output: Option<PathBuf>,
}

impl Cli {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.l1_chain_id != 0 && !self.inbox.is_zero() && !self.verifier.is_zero(),
            "L1 chain ID, Inbox and SP1 verifier must be nonzero"
        );
        ensure!(
            (1..=SP1_ETNA_MAX_BLOCKS).contains(&self.max_blocks),
            "max-blocks must be in 1..={SP1_ETNA_MAX_BLOCKS}"
        );
        match self.mode {
            Mode::Execute => ensure!(
                self.save_range.is_none() && self.load_range.is_none(),
                "execute does not produce or load proofs"
            ),
            Mode::Compressed => ensure!(
                self.save_range.is_some(),
                "compressed mode requires --save-range"
            ),
            Mode::Plonk | Mode::Groth16 => {}
        }
        Ok(())
    }

    fn reserve_outputs(&self) -> Result<Outputs<'_>> {
        Ok(Outputs {
            report: Output::reserve(self.output.as_deref())?,
            proof: Output::reserve(self.save_range.as_deref())?,
            zisk: Output::reserve(self.zisk_input.as_deref())?,
        })
    }
}

struct Outputs<'a> {
    report: Option<Output<'a>>,
    proof: Option<Output<'a>>,
    zisk: Option<Output<'a>>,
}

struct Output<'a> {
    path: &'a Path,
    file: File,
    written: bool,
}

impl<'a> Output<'a> {
    fn reserve(path: Option<&'a Path>) -> Result<Option<Self>> {
        let Some(path) = path else { return Ok(None) };
        let file = File::create_new(path).with_context(|| {
            format!(
                "cannot create {} (output paths must differ and be new)",
                path.display()
            )
        })?;
        Ok(Some(Self {
            path,
            file,
            written: false,
        }))
    }

    fn write(mut self, bytes: &[u8]) -> Result<()> {
        self.file.write_all(bytes)?;
        self.file.sync_all()?;
        self.written = true;
        Ok(())
    }
}

impl Drop for Output<'_> {
    fn drop(&mut self) {
        if self.written {
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let (Ok(file), Ok(path)) = (self.file.metadata(), self.path.symlink_metadata()) else {
                return;
            };
            if (file.dev(), file.ino()) != (path.dev(), path.ino()) {
                return;
            }
        }
        let _ = std::fs::remove_file(self.path);
    }
}

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "input exceeds {limit} bytes");
    Ok(bytes)
}

/// The ziskos input format: the length, the bytes, then zeros up to a multiple of eight.
fn frame_zisk_input(input: &[u8]) -> Vec<u8> {
    let padded = input.len().next_multiple_of(8);
    let mut framed = Vec::with_capacity(8 + padded);
    framed.extend_from_slice(&(input.len() as u64).to_le_bytes());
    framed.extend_from_slice(input);
    framed.resize(8 + padded, 0);
    framed
}

// Match the SDK's fixed-width bincode save format, accepting exactly one proof.
fn decode_range_proof(bytes: &[u8]) -> Result<SP1ProofWithPublicValues> {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .reject_trailing_bytes()
        .deserialize(bytes)
        .context("decode saved SP1 range proof")
}

fn preflight(cli: &Cli) -> Result<(Vec<u8>, B256, B256)> {
    let mut request =
        Raiko2EtnaRequest::decode_owned(read_bounded(&cli.request, RAIKO2_ETNA_MAX_REQUEST_BYTES)?)
            .context("decode Etna backend packet")?;
    request.payload.verifier_address = cli.verifier;
    let policy = EtnaAcceptancePolicy::devnet(
        U256::from(cli.l1_chain_id),
        u64::try_from(request.payload.input.range.statement.l2_chain_id)
            .context("Etna L2 chain ID exceeds uint64")?,
        cli.inbox,
        request.payload.staking,
        request.payload.unsettled_limit,
        cli.max_blocks,
    );
    verify_native_etna_request(&request, &policy)?;
    let digest = request.payload.expected_statement_hash;
    let range_pi = hash_public_input(
        digest,
        policy.chain.l2_chain_id,
        cli.verifier,
        Address::ZERO,
    );
    Ok((request.encode_sp1()?, digest, range_pi))
}

fn setup(client: &LightProver, elf: &[u8], artifact: &[u8]) -> Result<SP1ProvingKey> {
    let pk = client.setup(elf.into())?;
    ensure!(
        bincode::serialize(pk.verifying_key())? == artifact,
        "SP1 ELF and VK artifact differ"
    );
    Ok(pk)
}

fn check_journal(exit_code: u64, journal: &[u8], expected: B256) -> Result<()> {
    ensure!(exit_code == 0, "SP1 execution exited with {exit_code}");
    ensure!(
        journal == expected.as_slice(),
        "SP1 public values differ from expected {expected}"
    );
    Ok(())
}

fn check_envelope(
    proof: &SP1ProofWithPublicValues,
    mode: SP1ProofMode,
    expected: B256,
) -> Result<()> {
    ensure!(
        matches!(
            (&proof.proof, mode),
            (SP1Proof::Compressed(_), SP1ProofMode::Compressed)
                | (SP1Proof::Groth16(_), SP1ProofMode::Groth16)
                | (SP1Proof::Plonk(_), SP1ProofMode::Plonk)
        ) && proof.tee_proof.is_none(),
        "unexpected SP1 proof type"
    );
    ensure!(
        proof.public_values.as_slice() == expected.as_slice(),
        "SP1 proof journal mismatch"
    );
    Ok(())
}

fn verify(
    client: &LightProver,
    proof: &SP1ProofWithPublicValues,
    vk: &SP1VerifyingKey,
    mode: SP1ProofMode,
    expected: B256,
) -> Result<()> {
    check_envelope(proof, mode, expected)?;
    // SDK verification with None requires a successful exit in addition to the cryptographic check.
    client
        .verify(proof, vk, None)
        .context("SP1 proof verification failed")
}

fn run(cli: &Cli) -> Result<()> {
    cli.validate()?;
    let resumed = cli
        .load_range
        .as_ref()
        .map(|path| {
            let bytes = read_bounded(path, 64 * 1024 * 1024)
                .with_context(|| format!("cannot read --load-range {}", path.display()))?;
            decode_range_proof(&bytes)
        })
        .transpose()?;
    let outputs = cli.reserve_outputs()?;
    let (input, statement_hash, range_pi) = preflight(cli)?;
    if let Some(zisk) = outputs.zisk {
        zisk.write(&frame_zisk_input(&input))?;
    }
    let mut stdin = SP1Stdin::new();
    stdin.write_vec(input);
    let elves = load_sp1_etna_guest_elves()?;
    let client = LightProver::new();
    let range = setup(&client, &elves.range, &elves.range_vk).context("range setup")?;
    let wrapper =
        setup(&client, &elves.aggregation, &elves.aggregation_vk).context("wrapper setup")?;
    let range_vk = range.verifying_key();
    let wrapper_vk = wrapper.verifying_key();
    let image_id = range_vk.hash_u32();
    let block_program_id = sp1_contract_block_program_id(&image_id);
    let aggregation_pi = hash_two_values(block_program_id, range_pi);
    let mut report = serde_json::json!({
        "mode": cli.mode,
        "circuit_version": SP1_CIRCUIT_VERSION,
        "verifier": cli.verifier,
        "statement_hash": statement_hash,
        "range_pi": range_pi,
        "aggregation_pi": aggregation_pi,
        "block_program_id": block_program_id,
        "aggregation_program_id": wrapper_vk.bytes32(),
    });

    if cli.mode == Mode::Execute {
        let (journal, execution) = client
            .execute(range.elf().clone(), stdin)
            .calculate_gas(true)
            .run()?;
        check_journal(execution.exit_code, journal.as_slice(), range_pi)?;
        report["instructions"] = execution.total_instruction_count().into();
        report["gas"] = execution.gas().into();
        report["exit_code"] = execution.exit_code.into();
    } else {
        // Verify a resumed proof before allocating any CPU proving resources.
        let cpu = LazyCell::new(CpuProver::new);
        let proof = if let Some(proof) = resumed {
            proof
        } else {
            cpu.prove(&range, stdin).compressed().run()?
        };
        verify(
            &client,
            &proof,
            range_vk,
            SP1ProofMode::Compressed,
            range_pi,
        )?;
        if let Some(file) = outputs.proof {
            file.write(&bincode::serialize(&proof)?)?;
        }
        if let Mode::Plonk | Mode::Groth16 = cli.mode {
            let SP1Proof::Compressed(reduced) = proof.proof else {
                anyhow::bail!("wrapper requires a compressed proof");
            };
            let mut wrapper_input = SP1Stdin::new();
            wrapper_input.write(&(image_id, range_pi.0));
            wrapper_input.write_proof(*reduced, range_vk.vk.clone());
            let mode = if cli.mode == Mode::Plonk {
                SP1ProofMode::Plonk
            } else {
                SP1ProofMode::Groth16
            };
            let snark = cpu.prove(&wrapper, wrapper_input).mode(mode).run()?;
            verify(&client, &snark, wrapper_vk, mode, aggregation_pi)?;
            report["proof"] = encode_sp1_aggregation_proof_payload(&snark, wrapper_vk, range_vk)
                .context("missing on-chain SP1 proof bytes")?
                .into();
        }
    }
    if let Some(file) = outputs.report {
        file.write(&serde_json::to_vec_pretty(&report)?)?;
    } else {
        println!("{report}");
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    std::thread::Builder::new()
        .stack_size(ETNA_NATIVE_STACK_BYTES)
        .spawn(move || run(&cli))?
        .join()
        .map_err(|_| anyhow::anyhow!("SP1 worker panicked"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use sp1_sdk::SP1PublicValues;

    fn args(extra: &[&str]) -> Cli {
        Cli::try_parse_from(
            [
                "prove_etna_sp1",
                "--request",
                "packet.bin",
                "--l1-chain-id",
                "1",
                "--inbox",
                "0x1111111111111111111111111111111111111111",
                "--verifier",
                "0x2222222222222222222222222222222222222222",
                "--max-blocks",
                "1",
            ]
            .into_iter()
            .chain(extra.iter().copied()),
        )
        .unwrap()
    }

    #[test]
    fn proof_files_require_explicit_proving_mode() {
        let cli = args(&[]);
        assert_eq!(cli.mode, Mode::Execute);
        cli.validate().unwrap();
        assert!(args(&["--load-range", "range.bin"]).validate().is_err());
        assert!(args(&["--save-range", "range.bin"]).validate().is_err());
        assert!(args(&["--mode", "compressed"]).validate().is_err());
        assert!(
            args(&["--mode", "compressed", "--load-range", "range.bin"])
                .validate()
                .is_err()
        );
    }

    #[test]
    fn output_files_must_all_differ() {
        let dir = std::env::temp_dir().join(format!("etna-outputs-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut cli = args(&["--mode", "plonk"]);
        for (report, proof, input) in [
            ("a", "a", "c"),
            ("a", "b", "a"),
            ("a", "b", "b"),
            ("a", "b", "./a"),
        ] {
            cli.output = Some(dir.join(report));
            cli.save_range = Some(dir.join(proof));
            cli.zisk_input = Some(dir.join(input));
            assert!(cli.reserve_outputs().is_err());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        }
        cli.output = Some(dir.join("report"));
        cli.save_range = Some(dir.join("proof"));
        cli.zisk_input = Some(dir.join("input"));
        {
            let outputs = cli.reserve_outputs().unwrap();
            outputs.zisk.unwrap().write(b"input").unwrap();
            outputs.proof.unwrap().write(b"proof").unwrap();
        }
        assert_eq!(std::fs::read(dir.join("input")).unwrap(), b"input");
        assert_eq!(std::fs::read(dir.join("proof")).unwrap(), b"proof");
        assert!(!dir.join("report").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn output_aliases_fail_before_writing_any_file() {
        let dir = std::env::temp_dir().join(format!("etna-aliases-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        let mut aliases = vec![dir.join("sub/../report")];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&dir, dir.join("link")).unwrap();
            aliases.push(dir.join("link/report"));
        }
        if dir.join("SUB").exists() {
            aliases.push(dir.join("REPORT"));
        }
        let report = dir.join("report");
        let proof = dir.join("proof");
        let mut cli = args(&["--mode", "plonk"]);
        cli.output = Some(report.clone());
        cli.save_range = Some(proof.clone());
        for alias in aliases {
            cli.zisk_input = Some(alias);
            assert!(cli.reserve_outputs().is_err(), "{:?}", cli.zisk_input);
            assert!(!report.exists() && !proof.exists());
        }
        let input = dir.join("input");
        std::fs::write(&input, b"existing").unwrap();
        cli.zisk_input = Some(input.clone());
        assert!(cli.reserve_outputs().is_err());
        assert_eq!(std::fs::read(&input).unwrap(), b"existing");
        assert!(!report.exists() && !proof.exists());
        #[cfg(unix)]
        {
            let reserved = Output::reserve(Some(&report)).unwrap();
            std::fs::remove_file(&report).unwrap();
            std::fs::write(&report, b"replacement").unwrap();
            drop(reserved);
            assert_eq!(std::fs::read(&report).unwrap(), b"replacement");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_range_proof_is_never_created_as_zisk_input() {
        let dir = std::env::temp_dir().join(format!("etna-resume-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut cli = args(&["--mode", "plonk"]);
        cli.request = dir.join("request");
        std::fs::write(&cli.request, b"invalid packet").unwrap();
        cli.load_range = Some(dir.join("range"));
        cli.zisk_input = Some(dir.join("./range"));
        cli.output = Some(dir.join("report"));

        let err = run(&cli).unwrap_err().downcast::<std::io::Error>().unwrap();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(!dir.join("range").exists() && !dir.join("report").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn zisk_input_holds_the_length_and_whole_words() {
        assert_eq!(frame_zisk_input(&[]), [0; 8]);
        assert_eq!(
            frame_zisk_input(&[7; 3]),
            [3, 0, 0, 0, 0, 0, 0, 0, 7, 7, 7, 0, 0, 0, 0, 0]
        );
        assert_eq!(frame_zisk_input(&[7; 8]).len(), 16);
    }

    #[test]
    fn rejects_invalid_operator_policy() {
        let mut cli = args(&[]);
        cli.max_blocks = SP1_ETNA_MAX_BLOCKS + 1;
        assert!(cli.validate().is_err());
        cli.max_blocks = 1;
        cli.inbox = Address::ZERO;
        assert!(cli.validate().is_err());
        let mut cli = args(&[]);
        cli.verifier = Address::ZERO;
        assert!(cli.validate().is_err());
    }

    #[test]
    fn range_journal_must_match_the_exact_child_domain_and_success_status() {
        let digest = B256::repeat_byte(7);
        let pi = hash_public_input(digest, 167_001, Address::repeat_byte(2), Address::ZERO);
        let wrong = hash_public_input(digest, 167_001, Address::repeat_byte(3), Address::ZERO);
        check_journal(0, pi.as_slice(), pi).unwrap();
        assert!(check_journal(1, pi.as_slice(), pi).is_err());
        assert!(check_journal(0, wrong.as_slice(), pi).is_err());
        assert!(check_journal(0, &pi[..31], pi).is_err());
        assert!(check_journal(0, &[0; 33], pi).is_err());
    }

    #[test]
    fn wrong_mode_or_wrong_journal_cannot_be_reused() {
        let mut proof = SP1ProofWithPublicValues::new(
            SP1Proof::Plonk(Default::default()),
            SP1PublicValues::from(&[1; 32]),
            SP1_CIRCUIT_VERSION.to_owned(),
        );
        let pi = B256::repeat_byte(1);
        assert!(check_envelope(&proof, SP1ProofMode::Compressed, pi).is_err());
        assert!(check_envelope(&proof, SP1ProofMode::Groth16, pi).is_err());
        assert!(check_envelope(&proof, SP1ProofMode::Plonk, B256::ZERO).is_err());
        proof.tee_proof = Some(vec![1]);
        assert!(check_envelope(&proof, SP1ProofMode::Plonk, pi).is_err());
    }

    #[test]
    fn matching_journal_without_valid_proof_is_rejected() {
        // Use a small, checked-in VK fixture so this test doesn't need the Etna guest build.
        let vk =
            bincode::deserialize(include_bytes!("../../guests/elf/sp1_opcode_lab.vk.bin")).unwrap();
        let pi = B256::repeat_byte(7);
        let client = LightProver::new();
        for mode in [
            SP1ProofMode::Compressed,
            SP1ProofMode::Groth16,
            SP1ProofMode::Plonk,
        ] {
            let proof = SP1ProofWithPublicValues::create_mock_proof(
                &vk,
                SP1PublicValues::from(pi.as_slice()),
                mode,
                SP1_CIRCUIT_VERSION,
            );
            let mut bytes = bincode::serialize(&proof).unwrap();
            let proof = decode_range_proof(&bytes).unwrap();
            bytes.push(0);
            assert!(decode_range_proof(&bytes).is_err());
            check_envelope(&proof, mode, pi).unwrap();
            assert!(verify(&client, &proof, &vk, mode, pi).is_err());
        }
    }
}
