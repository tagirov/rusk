//! Reading what another program says without taking whatever amount it sends
//! into memory.

use std::io::Read;

/// Up to `limit` bytes of `reader`, and whether there was more. That is
/// all that is read: the caller decides what becomes of the rest.
pub(crate) fn read_at_most(reader: &mut impl Read, limit: u64) -> std::io::Result<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    reader.by_ref().take(limit + 1).read_to_end(&mut out)?;
    let more = out.len() as u64 > limit;
    if more {
        out.truncate(limit as usize);
    }
    Ok((out, more))
}
