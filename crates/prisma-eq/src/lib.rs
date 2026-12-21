//! Equalizador do Prisma: a mesma conta serve ao APO (som) e à página (curva desenhada).
//! Sem Windows e sem alocação em `Chain::process`.

mod apo;
pub mod binary;
mod biquad;
mod chain;
mod profile;

pub use binary::{
    DeviceSlot, MAX_STREAM_SLOTS, SHARED_STATE_NAME, SHARED_STATE_SIZE, STATE_HEADER_LEN, StateSnapshot, StreamOverride, StreamSlot, StreamTable,
    crc32, guid_hash, peek_generation,
};
pub use biquad::{Biquad, Kind};
pub use chain::{Chain, LIMIT_DB, MAX_DELAY_MS, channel_names};
pub use profile::{Filter, Group, PROTECT_HP_HZ, PROTECT_LP_HZ, Profile, graphic_freqs};
