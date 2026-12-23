//! Reading files that come from the analysed repository.

use std::io::{Error, ErrorKind, Read, Result};
use std::path::Path;

/// The text of a regular file of at most `limit` bytes. A link is followed,
/// but what it leads to may be a device or a pipe, which never ends.
pub fn read_text(path: &Path, limit: u64) -> Result<String> {
    let bad = |what: String| Error::new(ErrorKind::InvalidInput, what);
    let check = |m: std::fs::Metadata| {
        if !m.is_file() {
            return Err(bad("not a regular file".into()));
        }
        if m.len() > limit {
            return Err(bad(format!("larger than {limit} bytes")));
        }
        Ok(())
    };
    // Before opening as well: that alone can block on a pipe.
    check(std::fs::metadata(path)?)?;
    let file = std::fs::File::open(path)?;
    check(file.metadata()?)?;
    let mut bytes = Vec::new();
    // It may have grown, or not know its size.
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(bad(format!("larger than {limit} bytes")));
    }
    String::from_utf8(bytes).map_err(|_| Error::new(ErrorKind::InvalidData, "not UTF-8 text"))
}
