"""Independent integer oracle for the frozen Unzen reserve profiles."""
from artifacts import require

POLICY = 'unzen-guard-33858680912-over-8514368607-v1'
FIELDS = (
    'successful_ecmul_work_units', 'effective_access_list_items', 'raw_access_list_storage_keys',
    'access_list_same_low32_pairs', 'access_list_other_key_pairs', 'access_list_address_pairs',
    'storage_journal_work_units', 'account_journal_work_units', 'account_cache_work_units',
    'storage_transition_work_units',
)
PROFILES = ('linear-key', 'pair-aware')


def u64(number):
    require(type(number) is int and 0 <= number < 2 ** 64, 'expected u64')
    return number


def quote(raw, reserves, profile):
    u64(raw)
    require(profile in PROFILES, 'unknown profile')
    require(isinstance(reserves, dict) and set(reserves) == set(FIELDS), 'invalid reserve fields')
    mul, items, keys, low, other, addr, storage, account, cache, transitions = (
        u64(reserves[field]) for field in FIELDS)
    converted = -(-raw * 33858680912 // 8514368607)
    ecmul = 572936 * mul
    linear = 8192 * items + (913612 if profile == 'linear-key' else 0) * keys
    pairs = 384 * low + 96 * other + 128 * addr
    containers = 384 * (storage + transitions) + 128 * (account + cache)
    return dict(raw_unzen=raw, converted_unzen_pgu_equivalent=converted,
                ecmul_pgu_equivalent=ecmul, access_list_linear_pgu_equivalent=linear,
                access_list_pairs_pgu_equivalent=pairs, access_list_pgu_equivalent=linear + pairs,
                containers_pgu_equivalent=containers,
                total_pgu_equivalent=u64(converted + ecmul + linear + pairs + containers))


def proposal(blocks, profile, field='reserves'):
    require(isinstance(blocks, list) and blocks, 'missing block receipts')
    require(field in ('reserves', 'attempted_reserves'), 'unknown receipt scope')
    quotes = [quote(block['raw_unzen'], block[field], profile) for block in blocks]
    return dict(profile=profile, blocks=quotes,
                sum_of_block_pgu_equivalent=str(sum(q['total_pgu_equivalent'] for q in quotes)))


def check_report(report):
    blocks = report['observations']['blocks']
    actual = {row['profile']: row for row in report['profiles']}
    for profile in PROFILES:
        expected = proposal(blocks, profile)
        require(actual.get(profile) == expected, f'formula mismatch: {profile}')
    return len(blocks)
