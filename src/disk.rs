//! On-disk MBR partition-table I/O for [`crate::PartitionTable`].
//!
//! Bridges the in-memory partition model to real disk images through
//! [`sigmaos_parted::mbr`], which handles sector-0 layout, CHS fields,
//! and the 0x55AA signature.

use std::path::Path;

use sigmaos_parted::gpt::{self, GptEntry, GptTable};
use sigmaos_parted::mbr::{self, MbrEntry, MbrTable};

use crate::{FsType, Partition, PartitionManager, PartitionTable, TableType};

/// Errors reading or writing partition tables on disk images.
#[derive(Debug)]
pub enum DiskError {
    /// Underlying MBR I/O failed.
    Mbr(mbr::MbrError),
    /// Filesystem metadata failed.
    Io(std::io::Error),
    /// GPT read/write failed.
    Gpt(gpt::GptError),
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
            Self::Gpt(e) => write!(f, "GPT error: {e}"),
            Self::Model(e) => write!(f, "{e}"),
            Self::TooManyForMbr(n) => write!(f, "{n} partitions exceed the 4 MBR slots"),
        }
    }
}
impl std::error::Error for DiskError {}
impl From<gpt::GptError> for DiskError {
    fn from(e: gpt::GptError) -> Self {
        Self::Gpt(e)
    }
}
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
        "efi-system" | "esp" | "gpt-efi-system" => FsType::GptEfiSystem,
        "bios-boot" | "gpt-bios-boot" => FsType::GptBiosBoot,
        "linux-root" | "gpt-linux-root" => FsType::GptLinuxRoot,
        "linux-home" | "gpt-linux-home" => FsType::GptLinuxHome,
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

/// Full GPT type GUID for a filesystem type, or `None` when the type
/// has no standard GPT GUID.
pub fn fs_type_guid(fs: &FsType) -> Option<&'static str> {
    Some(match fs {
        FsType::GptEfiSystem => "C12A7328-F81F-11D2-BA4B-00A0C93EC93B",
        FsType::GptBiosBoot => "21686148-6449-6E6F-744E-656564454649",
        FsType::GptLinuxRoot => "4F68BCE3-E8CD-4DB1-96E7-FBCAF984B709",
        FsType::GptLinuxHome => "933AC7E1-2EB4-4F13-B844-0E14E2AEF915",
        FsType::GptLinuxSwap => "0657FD6D-E38E-4D3D-A501-F33C805891CC",
        FsType::GptLinuxLvm => "E6D6D379-F507-44C2-A23C-238F2A3DF928",
        FsType::GptLinuxRaid => "A19D880F-05FC-4D3B-A006-743F0F84911E",
        _ => "0FC63DAF-8483-4772-8E79-3D69D8477DE4", // Linux filesystem data
    })
}

/// Map a GPT type GUID back to a [`FsType`].
pub fn fs_type_from_guid(guid: &str) -> FsType {
    let g = guid.to_ascii_uppercase();
    if g.starts_with("C12A7328") {
        FsType::GptEfiSystem
    } else if g.starts_with("21686148") {
        FsType::GptBiosBoot
    } else if g.starts_with("4F68BCE3") {
        FsType::GptLinuxRoot
    } else if g.starts_with("933AC7E1") {
        FsType::GptLinuxHome
    } else if g.starts_with("0657FD6D") {
        FsType::GptLinuxSwap
    } else if g.starts_with("E6D6D379") {
        FsType::GptLinuxLvm
    } else if g.starts_with("A19D880F") {
        FsType::GptLinuxRaid
    } else {
        FsType::Ext4 // generic Linux filesystem data GUID
    }
}

/// Read the MBR table of a disk image into a [`PartitionManager`].
/// The image size comes from file metadata; block devices reporting
/// size 0 yield `total_sectors == 0` (partitions still load).
pub fn read_mbr(path: &Path) -> Result<PartitionManager, DiskError> {
    let table = mbr::read(path)?;
    let size = std::fs::metadata(path)?.len();
    let sector_size = 512u64;
    let mut pt = PartitionTable::new(TableType::Mbr, size);
    pt.sector_size = sector_size;
    pt.total_sectors = size / sector_size;
    pt.total_bytes = size;
    pt.partitions = table
        .entries
        .iter()
        // Skip empty slots and the 0xEE protective entry (GPT disks are
        // handled by read_gpt; read_mbr alone sees only the protective MBR).
        .filter(|e| e.part_type != 0x00 && e.part_type != 0xEE)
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

// ---------------------------------------------------------------------------
// GPT
// ---------------------------------------------------------------------------

/// Read the GPT of a disk image into a [`PartitionManager`].
pub fn read_gpt(path: &Path) -> Result<PartitionManager, DiskError> {
    let table = gpt::read(path)?;
    let size = std::fs::metadata(path)?.len();
    let sector_size = 512u64;
    let mut pt = PartitionTable::new(TableType::Gpt, size);
    pt.sector_size = sector_size;
    pt.total_sectors = size / sector_size;
    pt.total_bytes = size;
    pt.partitions = table
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| Partition {
            number: (i + 1) as u8,
            start_lba: e.first_lba,
            end_lba: e.last_lba,
            size_bytes: e
                .last_lba
                .saturating_sub(e.first_lba)
                .saturating_add(1)
                .saturating_mul(sector_size),
            fs_type: fs_type_from_guid(&gpt::guid_to_string(&e.type_guid)),
            name: e.name.clone(),
            bootable: e.attrs & 0x0400_0000_0000_0000 != 0, // legacy BIOS bootable bit
            hidden: e.attrs & 0x10 != 0,                    // hidden attribute
            guid: Some(gpt::guid_to_string(&e.type_guid)),
            unique_guid: Some(gpt::guid_to_string(&e.unique_guid)),
            alignment: sector_size,
        })
        .collect();
    pt.valid = pt.validate().is_ok();
    Ok(PartitionManager::new(pt))
}

/// Write a [`PartitionManager`]'s GPT table back to a disk image.
/// Preserves each partition's unique GUID when present.
pub fn write_gpt(path: &Path, mgr: &PartitionManager) -> Result<(), DiskError> {
    let pt = mgr.table();
    if pt.table_type != TableType::Gpt {
        return Err(DiskError::Model(crate::PartitionError::InvalidTable));
    }
    if pt.partitions.len() > 128 {
        return Err(DiskError::TooManyForMbr(pt.partitions.len()));
    }
    let mut sorted = pt.partitions.clone();
    sorted.sort_by_key(|p| p.start_lba);
    let entries: Vec<GptEntry> = sorted
        .iter()
        .map(|p| {
            let type_guid = fs_type_guid(&p.fs_type)
                .and_then(gpt::guid_from_str)
                .unwrap_or([0u8; 16]);
            let unique_guid = p
                .unique_guid
                .as_deref()
                .and_then(gpt::guid_from_str)
                .unwrap_or_else(gpt::random_guid);
            let mut attrs = 0u64;
            if p.bootable {
                attrs |= 0x0400_0000_0000_0000;
            }
            if p.hidden {
                attrs |= 0x10;
            }
            GptEntry {
                type_guid,
                unique_guid,
                first_lba: p.start_lba,
                last_lba: p.end_lba,
                attrs,
                name: p.name.clone(),
            }
        })
        .collect();
    // Keep the disk GUID stable across rewrites when possible.
    let disk_guid = gpt::read(path)
        .map(|t| t.disk_guid)
        .unwrap_or_else(|_| gpt::random_guid());
    gpt::write(path, &GptTable { disk_guid, entries })?;
    Ok(())
}

/// Auto-detect the table type of a disk image: GPT when a valid GPT
/// header exists, otherwise MBR.
pub fn detect_table_type(path: &Path) -> TableType {
    if gpt::is_gpt(path) {
        TableType::Gpt
    } else {
        TableType::Mbr
    }
}

/// Read whichever partition table the image carries.
pub fn read_disk(path: &Path) -> Result<PartitionManager, DiskError> {
    if detect_table_type(path) == TableType::Gpt {
        read_gpt(path)
    } else {
        read_mbr(path)
    }
}

/// Write the manager's table in its own format (MBR or GPT).
pub fn write_disk(path: &Path, mgr: &PartitionManager) -> Result<(), DiskError> {
    match mgr.table().table_type {
        TableType::Gpt => write_gpt(path, mgr),
        TableType::Mbr => write_mbr(path, mgr),
    }
}
