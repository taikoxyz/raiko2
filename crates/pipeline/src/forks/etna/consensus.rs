//! Plan native consensus resources and supplemental storage for an exact Etna range.

use std::collections::HashMap;

use alloy_primitives::{Address, B256, b256};
use etna_core::{
    comet::{native::CommitSig, validators::Validators, verify::header_hash},
    key::ConsensusKey,
    miss,
    params::MAX_SET_MEMBERS,
    staking::{key_to_seat_slot, snapshot_slots},
};
use futures::{StreamExt, TryStreamExt, stream};
use raiko2_guest_common::etna::EtnaAcceptancePolicy;
use raiko2_primitives::RaikoResult;
use raiko2_protocol_etna::input::{LandStatementInput, ParentConsensusInput};
use raiko2_provider::{
    StorageProofTargets,
    etna::{EtnaCometBlock, EtnaCometSource},
};
use tendermint::{Hash, block::Header};

use super::resources::{EtnaRange, ResourceBudget, preflight};

const COMET_CONCURRENCY: usize = 8;
const IMPLEMENTATION_SLOT: B256 =
    b256!("360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc");

pub(super) struct ParentBootstrap {
    pub(super) header: Header,
    pub(super) active: Vec<(ConsensusKey, u64)>,
    pub(super) next: Vec<(ConsensusKey, u64)>,
}

impl ParentBootstrap {
    pub(super) fn with_anchor(
        self,
        anchor_header: Option<Vec<u8>>,
    ) -> RaikoResult<ParentConsensusInput> {
        Ok(ParentConsensusInput {
            header: self.header,
            active: self.active,
            next: self.next,
            anchor_header: anchor_header
                .ok_or_else(|| preflight("parent anchor", "missing raw header"))?,
        })
    }
}

pub(super) struct ConsensusResources {
    pub(super) blocks: Vec<EtnaCometBlock>,
    pub(super) parent: Option<ParentBootstrap>,
    pub(super) commits: Vec<Vec<u8>>,
    pub(super) storage_targets: StorageProofTargets,
}

pub(super) async fn collect_consensus(
    source: &dyn EtnaCometSource,
    statement: &LandStatementInput,
    range: &EtnaRange,
    origin: u64,
    switch_proxy: Option<Address>,
    policy: &EtnaAcceptancePolicy,
    budget: &mut ResourceBudget,
) -> RaikoResult<ConsensusResources> {
    let mut sets = HashMap::new();
    let parent_block = if range.parent == origin {
        None
    } else {
        let parent = source.block(range.parent).await?;
        check_block_len(&parent, policy)?;
        if parent.block.header.height.value() != range.parent
            || header_hash(&parent.block.header).as_bytes()
                != statement.parent_comet_hash.as_slice()
        {
            return Err(preflight("Comet parent", "caller identity mismatch"));
        }
        Some(parent)
    };
    let parent = if let Some(block) = &parent_block {
        let header = &block.block.header;
        let (active, active_set) = read_set(source, range.parent, header.validators_hash).await?;
        let (next, next_set) =
            read_set(source, range.parent + 1, header.next_validators_hash).await?;
        sets.insert(header.validators_hash, active_set);
        sets.insert(header.next_validators_hash, next_set);
        Some(ParentBootstrap {
            header: header.clone(),
            active,
            next,
        })
    } else {
        None
    };

    let mut blocks = Vec::new();
    let mut previous = parent_block.as_ref().map(|block| block.id);
    let pending = stream::iter(range.parent + 1..=range.last)
        .map(|height| async move { source.block(height).await.map(|block| (height, block)) })
        .buffered(COMET_CONCURRENCY);
    let mut pending = std::pin::pin!(pending);
    while let Some((height, block)) = pending.try_next().await? {
        check_block_len(&block, policy)?;
        budget.charge(block.original.len(), "native Comet block")?;
        let header = &block.block.header;
        if header.height.value() != height
            || previous.is_some_and(|id| header.last_block_id != Some(id))
        {
            return Err(preflight(
                "Comet blocks",
                format_args!("identity or ancestry mismatch at {height}"),
            ));
        }
        previous = Some(block.id);
        blocks.push(block);
    }
    let last = &blocks
        .last()
        .ok_or_else(|| preflight("Comet blocks", "missing terminal block"))?
        .block
        .header;
    if header_hash(last).as_bytes() != statement.input.last_comet_hash.as_slice() {
        return Err(preflight("Comet terminal", "caller identity mismatch"));
    }

    let mut storage_targets = Vec::with_capacity(blocks.len());
    for (index, (predecessor, block)) in (range.parent..range.last).zip(&blocks).enumerate() {
        let predecessor_block = if index == 0 {
            parent_block.as_ref()
        } else {
            blocks.get(index - 1)
        };
        let missing = missing_signers(
            source,
            predecessor,
            origin,
            block,
            predecessor_block,
            &mut sets,
        )
        .await?;
        let targets = staking_targets(
            policy.chain.staking,
            predecessor,
            origin,
            &missing,
            switch_proxy.filter(|_| index == 0),
        );
        for (_, slots) in &targets {
            // Each row contains a fixed snapshot plus at most one seat slot per signer.
            budget.charge(slots.len() * 32, "staking proof targets")?;
        }
        storage_targets.push(targets);
    }

    let commits = collect_commits(source, &blocks, range.last, policy, budget).await?;

    Ok(ConsensusResources {
        blocks,
        parent,
        commits,
        storage_targets,
    })
}

async fn collect_commits(
    source: &dyn EtnaCometSource,
    blocks: &[EtnaCometBlock],
    last: u64,
    policy: &EtnaAcceptancePolicy,
    budget: &mut ResourceBudget,
) -> RaikoResult<Vec<Vec<u8>>> {
    // Header commitments determine which standalone certificates to request. The guest
    // independently authenticates those commitments, coverage and every required certificate.
    let mut commits = Vec::new();
    for block in blocks {
        let header = &block.block.header;
        let height = header.height.value();
        if height == last || header.validators_hash != header.next_validators_hash {
            let commit = source.commit(height).await?;
            if commit.original.is_empty() || commit.original.len() > policy.max_commit_bytes {
                return Err(preflight(
                    "Comet commit",
                    format_args!("byte limit at {height}"),
                ));
            }
            if commit.header != *header || commit.id != block.id {
                return Err(preflight(
                    "Comet commit",
                    format_args!("block or part-set mismatch at {height}"),
                ));
            }
            budget.charge(commit.original.len(), "native Comet commit")?;
            commits.push(commit.original);
        }
    }

    Ok(commits)
}

fn check_block_len(block: &EtnaCometBlock, policy: &EtnaAcceptancePolicy) -> RaikoResult<()> {
    if block.original.is_empty() || block.original.len() > policy.max_block_bytes {
        return Err(preflight("Comet block", "original block byte limit"));
    }
    Ok(())
}

async fn read_set(
    source: &dyn EtnaCometSource,
    height: u64,
    expected: Hash,
) -> RaikoResult<(Vec<(ConsensusKey, u64)>, Validators)> {
    let members = source.validators(height).await?;
    let set = Validators::from_members(&members)
        .map_err(|err| preflight("archived validator set", err))?;
    if set.hash() != expected {
        return Err(preflight(
            "archived validator set",
            format_args!("header hash mismatch at {height}"),
        ));
    }
    Ok((members, set))
}

async fn missing_signers(
    source: &dyn EtnaCometSource,
    predecessor: u64,
    origin: u64,
    block: &EtnaCometBlock,
    predecessor_block: Option<&EtnaCometBlock>,
    sets: &mut HashMap<Hash, Validators>,
) -> RaikoResult<Vec<Address>> {
    if predecessor == origin {
        if block.block.last_commit.is_some() {
            return Err(preflight(
                "Comet last commit",
                "generation first block carries a commitment",
            ));
        }
        return Ok(Vec::new());
    }

    let predecessor_block = predecessor_block
        .ok_or_else(|| preflight("Comet last commit", "missing predecessor block"))?;
    let commit = block
        .block
        .last_commit
        .as_ref()
        .ok_or_else(|| preflight("Comet last commit", "missing predecessor commitment"))?;
    if commit.height.value() != predecessor || commit.block_id != predecessor_block.id {
        return Err(preflight(
            "Comet last commit",
            format_args!("predecessor mismatch at {predecessor}"),
        ));
    }
    if !(1..=MAX_SET_MEMBERS).contains(&commit.signatures.len()) {
        return Err(preflight("Comet last commit", "invalid signer-slot count"));
    }
    let committed: Vec<_> = commit
        .signatures
        .iter()
        .map(|signature| matches!(signature, CommitSig::BlockIdFlagCommit { .. }))
        .collect();
    if committed.iter().all(|&yes| yes) {
        return Ok(Vec::new());
    }
    let hash = predecessor_block.block.header.validators_hash;
    let signers = match sets.entry(hash) {
        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::hash_map::Entry::Vacant(entry) => {
            let (_, set) = read_set(source, predecessor, hash).await?;
            entry.insert(set)
        }
    };
    let addresses: Vec<_> = signers
        .validators()
        .iter()
        .map(|validator| Address::from_slice(validator.address.as_bytes()))
        .collect();
    miss::missing_addresses(&addresses, &committed)
        .ok_or_else(|| preflight("Comet last commit", "signer-slot count mismatch"))
}

fn staking_targets(
    staking: Address,
    predecessor: u64,
    origin: u64,
    missing: &[Address],
    switch_signal_service: Option<Address>,
) -> Vec<(Address, Vec<B256>)> {
    let mut slots = Vec::new();
    if predecessor > origin {
        slots.extend(snapshot_slots());
    }
    slots.extend(missing.iter().copied().map(key_to_seat_slot));
    if switch_signal_service.is_some() {
        slots.push(IMPLEMENTATION_SLOT);
    }

    let mut row = Vec::new();
    if !slots.is_empty() {
        row.push((staking, slots));
    }
    if let Some(signal_service) = switch_signal_service
        && signal_service != staking
    {
        row.push((signal_service, vec![IMPLEMENTATION_SLOT]));
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use etna_core::staking::{key_to_seat_slot, snapshot_slots};

    #[test]
    fn plans_snapshot_and_dynamic_missing_validator_seats() {
        let staking = Address::repeat_byte(1);
        let missing = [Address::repeat_byte(2), Address::repeat_byte(3)];
        let mut expected = snapshot_slots().to_vec();
        expected.extend(missing.map(key_to_seat_slot));
        assert_eq!(
            staking_targets(staking, 8, 3, &missing, None),
            vec![(staking, expected)]
        );
    }

    #[test]
    fn generation_origin_skips_snapshot_but_opens_switch_proxies() {
        let staking = Address::repeat_byte(1);
        let signal_service = Address::repeat_byte(2);
        assert!(staking_targets(staking, 4, 4, &[], None).is_empty());
        let implementation = alloy_primitives::b256!(
            "360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc"
        );
        assert_eq!(
            staking_targets(staking, 4, 4, &[], Some(signal_service)),
            vec![
                (staking, vec![implementation]),
                (signal_service, vec![implementation])
            ]
        );
    }
    #[tokio::test]
    async fn plans_from_generation_origin_with_only_changed_and_terminal_certificates() {
        use std::{collections::BTreeMap, sync::Mutex};

        use alloy_primitives::U256;
        use etna_core::comet::native::{Block, Commit};
        use raiko2_protocol_etna::statement::LandInput;
        use raiko2_provider::etna::EtnaCometCommit;

        struct Source {
            blocks: Mutex<BTreeMap<u64, EtnaCometBlock>>,
            commits: Mutex<BTreeMap<u64, EtnaCometCommit>>,
            members: Vec<(ConsensusKey, u64)>,
            commit_heights: Mutex<Vec<u64>>,
        }

        #[async_trait::async_trait]
        impl EtnaCometSource for Source {
            async fn block(&self, height: u64) -> RaikoResult<EtnaCometBlock> {
                assert_ne!(height, 0, "no Comet block exists at the generation origin");
                Ok(self.blocks.lock().unwrap().remove(&height).unwrap())
            }

            async fn commit(&self, height: u64) -> RaikoResult<EtnaCometCommit> {
                self.commit_heights.lock().unwrap().push(height);
                Ok(self.commits.lock().unwrap().remove(&height).unwrap())
            }

            async fn validators(&self, height: u64) -> RaikoResult<Vec<(ConsensusKey, u64)>> {
                assert_eq!(height, 1, "only the absent vote requires archive input");
                Ok(self.members.clone())
            }
        }

        let key = |prefix| {
            let mut key = alloy_primitives::hex!(
                "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
            );
            key[0] = prefix;
            ConsensusKey::from_slice(&key).unwrap()
        };
        let members = vec![(key(2), 3), (key(3), 1)];
        let active = Validators::from_members(&members).unwrap();
        let changed = Validators::from_members(&[(key(2), 1), (key(3), 3)]).unwrap();
        let absent = Address::from_slice(active.validators()[1].address.as_bytes());

        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../provider/src/etna/testdata/block.json"
        ))
        .unwrap();
        let template: Header = serde_json::from_value(fixture["block"]["header"].clone()).unwrap();
        let template_id: tendermint::block::Id =
            serde_json::from_value(fixture["block_id"].clone()).unwrap();
        let mut previous: Option<tendermint::block::Id> = None;
        let mut blocks = BTreeMap::new();
        let mut commits = BTreeMap::new();
        for height in 1u64..=3 {
            let mut header = template.clone();
            header.height = height.try_into().unwrap();
            header.last_block_id = previous;
            header.validators_hash = if height == 3 {
                changed.hash()
            } else {
                active.hash()
            };
            header.next_validators_hash = if height == 1 {
                active.hash()
            } else {
                changed.hash()
            };
            let mut id = template_id;
            id.hash = header_hash(&header);
            let live_vote = || CommitSig::BlockIdFlagCommit {
                validator_address: active.validators()[0].address,
                timestamp: header.time,
                signature: None,
            };
            let last_commit = previous.map(|previous_id| Commit {
                height: (height - 1).try_into().unwrap(),
                round: 0u32.try_into().unwrap(),
                block_id: previous_id,
                signatures: vec![
                    live_vote(),
                    if height == 2 {
                        CommitSig::BlockIdFlagAbsent
                    } else {
                        live_vote()
                    },
                ],
            });
            if height > 1 {
                commits.insert(
                    height,
                    EtnaCometCommit {
                        original: vec![u8::try_from(height).unwrap()],
                        header: header.clone(),
                        id,
                    },
                );
            }
            // This source tests resource selection. Signature validity remains with native acceptance.
            blocks.insert(
                height,
                EtnaCometBlock {
                    original: vec![u8::try_from(height).unwrap()],
                    block: Block {
                        header,
                        data: vec![],
                        last_commit,
                    },
                    id,
                },
            );
            previous = Some(id);
        }

        let inbox = Address::repeat_byte(1);
        let staking = Address::repeat_byte(2);
        let statement = LandStatementInput {
            l1_chain_id: U256::from(32_382),
            l2_chain_id: U256::from(167_001),
            inbox,
            generation: U256::ZERO,
            parent_hash: B256::ZERO,
            parent_comet_hash: B256::ZERO,
            config_hash: B256::ZERO,
            input: LandInput {
                parent_height: U256::ZERO,
                last_height: U256::from(3),
                last_block_hash: B256::ZERO,
                last_comet_hash: B256::from_slice(previous.unwrap().hash.as_bytes()),
                last_state_root: B256::ZERO,
                l1_reference_block_number: U256::from(100),
                forced_inclusion_head: U256::ZERO,
            },
            l1_reference_block_hash: B256::ZERO,
            blob_hashes: vec![],
            forced_inclusion_head_before: U256::ZERO,
            cut_leaves: vec![B256::ZERO; 2],
        };
        let range = EtnaRange {
            parent: 0,
            last: 3,
            generation: 0,
            reference_number: 100,
            block_count: 3,
            cursor: 0,
        };
        let source = Source {
            blocks: Mutex::new(blocks),
            commits: Mutex::new(commits),
            members,
            commit_heights: Mutex::new(Vec::new()),
        };
        let policy = EtnaAcceptancePolicy::devnet(U256::from(32_382), inbox, staking, 128, 3);
        let mut budget = ResourceBudget::new(32 * 1024);
        let resources =
            collect_consensus(&source, &statement, &range, 0, None, &policy, &mut budget)
                .await
                .unwrap();

        assert!(resources.parent.is_none());
        assert_eq!(resources.commits, vec![vec![2], vec![3]]);
        assert_eq!(*source.commit_heights.lock().unwrap(), [2, 3]);
        assert!(resources.storage_targets[0].is_empty());
        let mut expected = snapshot_slots().to_vec();
        expected.push(key_to_seat_slot(absent));
        assert_eq!(resources.storage_targets[1], [(staking, expected)]);
        assert_eq!(
            resources.storage_targets[2],
            [(staking, snapshot_slots().to_vec())]
        );
    }
}
