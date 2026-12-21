//! Inclusion of the parent block's anchor transaction in its transaction trie.

use alloy_eips::eip2718::Encodable2718;
use alloy_primitives::{B256, Bytes};
use alloy_trie::{
    HashBuilder, Nibbles,
    proof::{ProofRetainer, verify_proof},
    root::adjust_index_for_rlp,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParentAnchorProof {
    /// EIP-2718 envelope at transaction index zero.
    pub transaction: Bytes,
    /// RLP-encoded nodes from the root to the leaf.
    pub proof_nodes: Vec<Bytes>,
}

impl ParentAnchorProof {
    fn key() -> Nibbles {
        Nibbles::unpack(alloy_rlp::encode_fixed_size(&0usize))
    }

    /// Build the proof locally and return the root for comparison with the parent header.
    ///
    /// # Errors
    /// Returns an error if the parent has no transactions.
    pub fn build<T: Encodable2718>(transactions: &[T]) -> Result<(B256, Self)> {
        ensure!(
            !transactions.is_empty(),
            "parent block has no anchor transaction"
        );
        let mut builder =
            HashBuilder::default().with_proof_retainer(ProofRetainer::new(vec![Self::key()]));
        let mut encoded = Vec::new();
        for i in 0..transactions.len() {
            // The trie builder needs lexicographic RLP key order, which places 0 after 127.
            let index = adjust_index_for_rlp(i, transactions.len());
            encoded.clear();
            transactions[index].encode_2718(&mut encoded);
            builder.add_leaf(
                Nibbles::unpack(alloy_rlp::encode_fixed_size(&index)),
                &encoded,
            );
        }
        let root = builder.root();
        let proof_nodes = builder
            .take_proof_nodes()
            .into_nodes_sorted()
            .into_iter()
            .map(|(_, node)| node)
            .collect();
        Ok((
            root,
            Self {
                transaction: transactions[0].encoded_2718().into(),
                proof_nodes,
            },
        ))
    }

    /// Verify the raw transaction before interpreting its calldata.
    ///
    /// # Errors
    /// Returns an error unless the parent's transaction trie contains this value at index zero.
    pub fn verify(&self, transactions_root: B256) -> Result<()> {
        verify_proof(
            transactions_root,
            Self::key(),
            Some(self.transaction.to_vec()),
            &self.proof_nodes,
        )
        .map_err(|err| anyhow::anyhow!("invalid parent anchor transaction proof: {err}"))
    }
}
