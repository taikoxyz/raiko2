"""Install a diagnostic decoder into a disposable source archive."""
import argparse
import hashlib
from pathlib import Path
import shutil


def stage(root: Path, msgpack: bool) -> None:
    if (root / ".git").exists():
        raise ValueError("use a disposable git archive")
    common = root / "crates/guest-common"
    here = Path(__file__).resolve().parent
    etna = common / "src/etna"
    wire, sp1 = etna / "wire.rs", etna / "sp1.rs"
    for path, expected in (
        (wire, "a774ab1c5b5e095f69b0b7d1d5194391558588ff34e2848ef7b1f613fb23ff05"),
        (sp1, "73edf45f883ff04f3263a03648c5188600804b7accf9a23ccfa765993b5f8f96"),
    ):
        if hashlib.sha256(path.read_bytes()).hexdigest() != expected:
            raise ValueError(f"unexpected source in {path.name}, check the benchmark base")
    # Keep the v9 encoder and decoder available to the native fixture tool.
    code = wire.read_text().replace(
        ".strip_prefix(MAGIC)",
        '.strip_prefix(MAGIC)\n            .or_else(|| bytes.strip_prefix(b"ETX1"))',
    ).replace(
        "let mut frames = &bytes[HEADER_LEN + metadata.len()..];",
        """let mut frames = &bytes[HEADER_LEN + metadata.len()..];
        if bytes.starts_with(b"ETX1") {
            frames::restore(&mut request, &mut frames)?;
        }""",
    )
    # Preserve the normal SP1 code hints and run the full acceptance relation.
    guest = sp1.read_text().replace(
        "let aligned = bytes.starts_with(SP1_MAGIC);\n    if aligned {",
        """let experiment = bytes.starts_with(b"EPX1");
    let aligned = experiment || bytes.starts_with(SP1_MAGIC);
    if experiment {
        bytes[..4].copy_from_slice(b"ETX1");
    } else if aligned {""",
    )
    if msgpack:
        manifest = common / "Cargo.toml"
        manifest.write_text(manifest.read_text().replace(
            "[dependencies]\n", '[dependencies]\nrmp-serde = "=1.3.1"\n', 1
        ))
        code = code.replace("ETX1", "ETX2").replace(
            'serde_json::from_slice(metadata).context("invalid Etna metadata")?;',
            """if bytes.starts_with(b"ETX2") {
                let mut remaining = metadata;
                let mut de = rmp_serde::Deserializer::new(&mut remaining).with_human_readable();
                let request = Self::deserialize(&mut de)?;
                ensure!(remaining.len() < 8 && remaining.iter().all(|&b| b == 0), "invalid padding");
                request
            } else {
                serde_json::from_slice(metadata).context("invalid Etna metadata")?
            };""",
        )
        guest = guest.replace("EPX1", "EPX2").replace("ETX1", "ETX2")
    else:
        examples = common / "examples"
        examples.mkdir(exist_ok=True)
        shutil.copyfile(here / "transport.rs", examples / "transport.rs")
    shutil.copyfile(here / "frames.rs", etna / "frames.rs")
    wire.write_text(code + '\n#[path = "frames.rs"]\nmod frames;\n')
    sp1.write_text(guest)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshot", type=Path)
    parser.add_argument("--msgpack", action="store_true")
    args = parser.parse_args()
    stage(args.snapshot, args.msgpack)
