//! LR2-compatible random number sequence.
//!
//! The implementation moved to `bms-battle-proto` so that `bms-battle` (which must stay small for
//! the relay build) can use the same sequence without depending on this crate (docs/battle.md
//! 23.8). The public API of this module is unchanged.

pub use bms_battle_proto::lr2_random::{LR2_SEED_MAX, Lr2Mt19937};

#[cfg(test)]
mod tests {
    use super::*;

    /// The sequence moved to `bms-battle-proto`; this module keeps the names `bmz-chart` users
    /// know, and they are the same type (the importer's `lr2_random_state` is that type).
    #[test]
    fn reexports_the_proto_sequence_under_the_old_names() {
        assert_eq!(LR2_SEED_MAX, 0x7ffe);
        let mut rng: bms_battle_proto::lr2_random::Lr2Mt19937 = Lr2Mt19937::new(2179);
        assert_eq!(rng.shuffle_key_table(7), [0, 1, 5, 2, 6, 3, 7, 4]);
    }
}
