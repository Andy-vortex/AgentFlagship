//! What is known about the disks an import touches: free space for the internal copy, and whether
//! the user's folder can be written back to. exFAT and FAT32 can: the write-back does without hard
//! links there. `No` is for a disk known to allow neither way; the write-back itself finds out.
//! The numbers come from block L13a; until then everything is "unknown" and nothing is refused.
//! L13a changes only the body of [`look`].

use std::path::Path;

use serde_json::{Value, json};

use super::scan::GIB;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteBack {
    Unknown,
    Yes,
    No,
}

impl WriteBack {
    pub fn as_str(self) -> &'static str {
        match self {
            WriteBack::Unknown => "unknown",
            WriteBack::Yes => "yes",
            WriteBack::No => "no",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// Of the user's folder, for example `NTFS`, `exFAT`; `None` while unknown.
    pub file_system: Option<String>,
    pub write_back: WriteBack,
    /// Free bytes on the disk of the data folder; `None` while unknown.
    pub free_bytes: Option<u64>,
}

/// Looks at the disk of the user's folder `root` and the disk of `data_dir`. Reads only.
pub fn look(_root: &Path, _data_dir: &Path) -> Volume {
    Volume { file_system: None, write_back: WriteBack::Unknown, free_bytes: None }
}

/// Free space an import of `content` bytes needs (design 4.6, ruling L0): three times it plus 2 GiB.
pub fn needed_bytes(content: u64) -> u64 {
    content.saturating_mul(3).saturating_add(2 * GIB)
}

/// `None` while the free space or the size of the content is unknown.
pub fn enough(free: Option<u64>, content: Option<u64>) -> Option<bool> {
    Some(free? >= needed_bytes(content?))
}

/// `LocalProjectVolume`.
pub fn json(volume: &Volume, content: Option<u64>) -> Value {
    json!({
        "fileSystem": volume.file_system,
        "writeBack": volume.write_back.as_str(),
        "freeBytes": volume.free_bytes,
        "neededBytes": content.map(needed_bytes),
        "enough": enough(volume.free_bytes, content),
    })
}
