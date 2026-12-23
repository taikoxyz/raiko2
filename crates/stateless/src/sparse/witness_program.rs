use alloy_primitives::{B256, Bytes, keccak256};
use raiko2_primitives::StatelessValidationError;
use reth_revm::bytecode::opcode;
use reth_revm::state::Bytecode;

const PREWARM: u32 = 1 << 31;

impl super::WitnessCodePool {
    /// Private ETP9 length word. The packet cap keeps bit 31 free for a scheduling hint.
    #[must_use]
    pub fn sp1_code_header(code: &[u8]) -> Option<u32> {
        let len = u32::try_from(code.len()).ok().filter(|&n| n < PREWARM)?;
        Some(if should_prewarm_jumps(code) {
            len | PREWARM
        } else {
            len
        })
    }
}

/// The first 32 bytes need no index. Follow one direct jump there to check for later jumps.
fn should_prewarm_jumps(code: &[u8]) -> bool {
    let mut remaining = code;
    let mut followed = false;
    while let Some((&op, rest)) = remaining.split_first() {
        remaining = match op {
            opcode::STOP
            | opcode::RETURN
            | opcode::REVERT
            | opcode::SELFDESTRUCT
            | opcode::INVALID => return false,
            opcode::JUMP | opcode::JUMPI => return true,
            opcode::PUSH1..=opcode::PUSH32 => {
                let n = usize::from(op - opcode::PUSH1) + 1;
                let Some((imm, tail)) = rest.split_at_checked(n) else {
                    return false;
                };
                let target = usize::from(imm[n - 1]);
                if !followed
                    && tail.first() == Some(&opcode::JUMP)
                    && target < 32
                    && imm[..n - 1].iter().all(|&b| b == 0)
                    && code.get(target) == Some(&opcode::JUMPDEST)
                {
                    followed = true;
                    &code[target..]
                } else {
                    tail
                }
            }
            _ => rest,
        };
    }
    false
}

pub(super) fn collect(codes: &[Bytes]) -> Result<Vec<(B256, Bytecode)>, StatelessValidationError> {
    let mut entries = Vec::with_capacity(codes.len());
    for frame in codes {
        let Some((header, body)) = frame.split_first_chunk::<4>() else {
            return Err(StatelessValidationError::Custom("missing program size"));
        };
        let word = u32::from_le_bytes(*header);
        let n = (word & !PREWARM) as usize;
        if n > body.len() {
            return Err(StatelessValidationError::Custom("truncated SP1 program"));
        }
        if body.len() != super::WitnessCodePool::sp1_body_len(n)
            || body[n..].iter().any(|&v| v != 0)
        {
            return Err(StatelessValidationError::Custom(
                "invalid SP1 execution padding",
            ));
        }
        let hash = keccak256(&body[..n]);
        let code = decode(frame, n, word & PREWARM != 0)?;
        entries.push((hash, code));
    }
    Ok(entries)
}

fn decode(frame: &Bytes, n: usize, _prewarm: bool) -> Result<Bytecode, StatelessValidationError> {
    let raw = frame.slice(4..4 + n);
    #[cfg(all(target_os = "zkvm", target_arch = "riscv64"))]
    if n >= 256 && raw[0] != 0xef {
        let jumps = reth_revm::bytecode::JumpTable::deferred(raw, _prewarm);
        // SAFETY: the length and every guard byte have been checked. Even a
        // truncated PUSH32 has its full immediate followed by STOP. The table
        // derives targets only from the original n bytes and excludes the guard.
        #[allow(unsafe_code)]
        return Ok(unsafe { Bytecode::new_analyzed(frame.slice(4..4 + n + 33), n, jumps) });
    }
    Bytecode::new_raw_checked(raw)
        .map_err(|_| StatelessValidationError::Custom("invalid witness bytecode"))
}
