//! On-disk MBR partition-table I/O for [`crate::PartitionTable`].
//!
//! Bridges the in-memory partition model to real disk images through
//! [`sigmaos_parted::mbr`], which handles sector-0 layout, CHS fields,
//! and the 0x55AA signature.

use std::path::Path;

use sigmaos_parted::mbr::{self, MbrEntry, MbrTable};

use crate::{FsType, Partition, PartitionManager, PartitionTable, TableType};

/// Errors reading or writing partition tables on disk images.
#[derive(Debug)]
pub enum DiskError {
    /// Underlying MBR I/O failed.
    Mbr(mbr::MbrError),
    /// Filesystem metadata failed.
    Io(std::io::Error),
    /// Image carries a GPT protective MBR — GPT tables are not yet
    /// writable through this module.
    GptProtective,
    /// Model rejected the converted table.
    Model(crate::PartitionError),
    /// More than four partitions cannot fit an MBR table.
    TooManyForMbr(usize),
}

impl std::fmt::Display for DiskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mbr(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "i/o error: {e}"),
            Self::GptProtective => {
                write!(f, "image has a GPT protective MBR (GPT not supported here)")
            }
            Self::Model(e) => write!(f, "{e}"),
            Self::TooManyForMbr(n) => write!(f, "{n} partitions exceed the 4 MBR slots"),
        }
    }
}
impl std::error::Error for DiskError {}
impl From<mbr::MbrError> for DiskError {
    fn from(e: mbr::MbrError) -> Self {
        Self::Mbr(e)
    }
}
impl From<std::io::Error> for DiskError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Parse a filesystem name as accepted by the CLI (`ext4`, `ntfs`, …).
pub fn fs_type_by_name(name: &str) -> Option<FsType> {
    Some(match name.to_ascii_lowercase().as_str() {
        "empty" => FsType::Empty,
        "fat16" | "fat" => FsType::Fat16,
        "fat32" => FsType::Fat32,
        "ntfs" => FsType::Ntfs,
        "ext2" => FsType::Ext2,
        "ext3" => FsType::Ext3,
        "ext4" => FsType::Ext4,
        "swap" | "linux-swap" => FsType::LinuxSwap,
        "lvm" | "linux-lvm" => FsType::LinuxLvm,
        "raid" | "linux-raid" => FsType::LinuxRaid,
        "xfs" => FsType::Xfs,
        "btrfs" => FsType::Btrfs,
        _ => return None,
    })
}

/// Map an MBR partition-type byte back to a [`FsType`].
pub fn fs_type_from_mbr(part_type: u8) -> FsType {
    match part_type {
        0x00 => FsType::Empty,
        0x06 => FsType::Fat16,
        0x07 => FsType::Ntfs,
        0x0B | 0x0C | 0x0E => FsType::Fat32,
        0x82 => FsType::LinuxSwap,
        0x83 => FsType::Ext4,
        0x8E => FsType::LinuxLvm,
        0xFD => FsType::LinuxRaid,
        other => FsType::Unknown(other),
    }
}

/// Read the MBR table of a disk image into a [`PartitionManager`].
/// The image size comes from file metadata; block devices reporting
/// size 0 yield `total_sectors == 0` (partitions still load).
pub fn read_mbr(path: &Path) -> Result<PartitionManager, DiskError> {
    let table = mbr::read(path)?;
    if table.gpt_protective {
        return Err(DiskError::GptProtective);
    }
    let size = std::fs::metadata(path)?.len();
    let sector_size = 512u64;
    let mut pt = PartitionTable::new(TableType::Mbr, size);
    pt.sector_size = sector_size;
    pt.total_sectors = size / sector_size;
    pt.total_bytes = size;
    pt.partitions = table
        .entries
        .iter()
        .filter(|e| e.part_type != 0x00)
        .enumerate()
        .map(|(i, e)| Partition {
            number: (i + 1) as u8,
            start_lba: e.start_lba as u64,
            end_lba: e.start_lba as u64 + e.sector_count as u64 - 1,
            size_bytes: e.sector_count as u64 * sector_size,
            fs_type: fs_type_from_mbr(e.part_type),
            name: String::new(),
            bootable: e.bootable,
            hidden: false,
            guid: None,
            unique_guid: None,
            alignment: sector_size,
        })
        .collect();
    pt.valid = pt.validate().is_ok();
    Ok(PartitionManager::new(pt))
}

/// Write a [`PartitionManager`]'s table back to a disk image as MBR.
/// Fails when the table is GPT or holds more than four partitions.
pub fn write_mbr(path: &Path, mgr: &PartitionManager) -> Result<(), DiskError> {
    let pt = mgr.table();
    if pt.table_type != TableType::Mbr {
        return Err(DiskError::Model(crate::PartitionError::InvalidTable));
    }
    if pt.partitions.len() > 4 {
        return Err(DiskError::TooManyForMbr(pt.partitions.len()));
    }
    let mut sorted = pt.partitions.clone();
    sorted.sort_by_key(|p| p.start_lba);
    let entries: Vec<MbrEntry> = sorted
        .iter()
        .map(|p| MbrEntry {
            bootable: p.bootable,
            part_type: p.fs_type.mbr_type(),
            start_lba: p.start_lba as u32,
            sector_count: p.sectors() as u32,
        })
        .collect();
    mbr::write(
        path,
        &MbrTable {
            entries,
            gpt_protective: false,
        },
    )?;
    Ok(())
}
