use clap::Parser;
use zkgas::unzen_guard::{UnzenGuardArgs, run_unzen_guard};

fn main() -> anyhow::Result<()> {
    run_unzen_guard(&UnzenGuardArgs::parse())?;
    Ok(())
}
