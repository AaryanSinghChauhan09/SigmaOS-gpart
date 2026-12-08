#![forbid(unsafe_code)]
//! SigmaOS-gpart — partition table editor for disk images.
//!
//! Commands (MBR and GPT images; the table type is auto-detected on
//! read and set by `mklabel`):
//!   print <image>                    Show the partition table
//!   mklabel mbr|gpt <image>          Write a fresh empty table
//!   mkpart <image> <start> <sectors> <fstype> [name]
//!   rm <image> <number>
//!   resize <image> <number> <sectors>
//!   setfs <image> <number> <fstype>
//!   boot <image> <number>            Set the bootable flag
//!   unboot <image> <number>          Clear the bootable flag
//!
//! `<start>`/`<sectors>` are 512-byte sectors. Changes are written back
//! to the image immediately, like `parted`/`fdisk`.

use std::path::PathBuf;
use std::process::ExitCode;

use gpart::disk;
use gpart::{print_table, FsType, PartitionManager, TableType};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-gpart: {msg}");
    ExitCode::FAILURE
}

fn usage() -> ! {
    eprintln!(
        "usage: sigmaos-gpart <command> [args]\n\
         commands:\n\
         \x20 print <image>\n\
         \x20 mklabel mbr|gpt <image>\n\
         \x20 mkpart <image> <start> <sectors> <fstype> [name]\n\
         \x20 rm <image> <number>\n\
         \x20 resize <image> <number> <sectors>\n\
         \x20 setfs <image> <number> <fstype>\n\
         \x20 boot|unboot <image> <number>"
    );
    std::process::exit(2);
}

fn num<T: std::str::FromStr>(s: &str, what: &str) -> Result<T, ExitCode> {
    s.parse::<T>()
        .map_err(|_| fail(format!("invalid {what}: {s}")))
}

fn fstype(s: &str) -> Result<FsType, ExitCode> {
    disk::fs_type_by_name(s).ok_or_else(|| fail(format!("unknown filesystem: {s}")))
}

fn load(path: &std::path::Path) -> Result<PartitionManager, ExitCode> {
    disk::read_disk(path).map_err(fail)
}

fn save(path: &std::path::Path, mgr: &PartitionManager) -> Result<(), ExitCode> {
    disk::write_disk(path, mgr).map_err(fail)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    let cmd = args[0].as_str();
    match cmd {
        "print" => {
            if args.len() != 2 {
                usage();
            }
            match load(&PathBuf::from(&args[1])) {
                Ok(mgr) => {
                    print!("{}", print_table(mgr.table()));
                    ExitCode::SUCCESS
                }
                Err(c) => c,
            }
        }
        "mklabel" => {
            if args.len() != 3 || (args[1] != "mbr" && args[1] != "gpt") {
                usage();
            }
            let table_type = if args[1] == "gpt" {
                TableType::Gpt
            } else {
                TableType::Mbr
            };
            let image = PathBuf::from(&args[2]);
            let size = match std::fs::metadata(&image) {
                Ok(m) => m.len(),
                Err(e) => return fail(format!("cannot stat {}: {e}", image.display())),
            };
            let mut pt = gpart::PartitionTable::new(table_type, size);
            pt.sector_size = 512;
            pt.total_sectors = size / 512;
            let mgr = PartitionManager::new(pt);
            match save(&image, &mgr) {
                Ok(()) => {
                    println!(
                        "wrote empty {} to {}",
                        args[1].to_uppercase(),
                        image.display()
                    );
                    ExitCode::SUCCESS
                }
                Err(c) => c,
            }
        }
        "mkpart" => {
            if args.len() < 5 || args.len() > 6 {
                usage();
            }
            let image = PathBuf::from(&args[1]);
            let start: u64 = match num(&args[2], "start sector") {
                Ok(v) => v,
                Err(c) => return c,
            };
            let sectors: u64 = match num(&args[3], "sector count") {
                Ok(v) => v,
                Err(c) => return c,
            };
            let fs = match fstype(&args[4]) {
                Ok(v) => v,
                Err(c) => return c,
            };
            let name = args.get(5).cloned().unwrap_or_default();
            let mut mgr = match load(&image) {
                Ok(m) => m,
                Err(c) => return c,
            };
            match mgr.create(fs, start, sectors, &name) {
                Ok(num) => {
                    if let Err(c) = save(&image, &mgr) {
                        return c;
                    }
                    println!("created partition {num}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "rm" => {
            if args.len() != 3 {
                usage();
            }
            let image = PathBuf::from(&args[1]);
            let number: u8 = match num(&args[2], "partition number") {
                Ok(v) => v,
                Err(c) => return c,
            };
            let mut mgr = match load(&image) {
                Ok(m) => m,
                Err(c) => return c,
            };
            match mgr.delete(number) {
                Ok(()) => match save(&image, &mgr) {
                    Ok(()) => {
                        println!("deleted partition {number}");
                        ExitCode::SUCCESS
                    }
                    Err(c) => c,
                },
                Err(e) => fail(e),
            }
        }
        "resize" => {
            if args.len() != 4 {
                usage();
            }
            let image = PathBuf::from(&args[1]);
            let number: u8 = match num(&args[2], "partition number") {
                Ok(v) => v,
                Err(c) => return c,
            };
            let sectors: u64 = match num(&args[3], "sector count") {
                Ok(v) => v,
                Err(c) => return c,
            };
            let mut mgr = match load(&image) {
                Ok(m) => m,
                Err(c) => return c,
            };
            match mgr.resize(number, sectors) {
                Ok(()) => match save(&image, &mgr) {
                    Ok(()) => {
                        println!("resized partition {number} to {sectors} sectors");
                        ExitCode::SUCCESS
                    }
                    Err(c) => c,
                },
                Err(e) => fail(e),
            }
        }
        "setfs" => {
            if args.len() != 4 {
                usage();
            }
            let image = PathBuf::from(&args[1]);
            let number: u8 = match num(&args[2], "partition number") {
                Ok(v) => v,
                Err(c) => return c,
            };
            let fs = match fstype(&args[3]) {
                Ok(v) => v,
                Err(c) => return c,
            };
            let mut mgr = match load(&image) {
                Ok(m) => m,
                Err(c) => return c,
            };
            match mgr.set_fs_type(number, fs) {
                Ok(()) => match save(&image, &mgr) {
                    Ok(()) => {
                        println!("partition {number} type set to {}", fs.name());
                        ExitCode::SUCCESS
                    }
                    Err(c) => c,
                },
                Err(e) => fail(e),
            }
        }
        "boot" | "unboot" => {
            if args.len() != 3 {
                usage();
            }
            let image = PathBuf::from(&args[1]);
            let number: u8 = match num(&args[2], "partition number") {
                Ok(v) => v,
                Err(c) => return c,
            };
            let mut mgr = match load(&image) {
                Ok(m) => m,
                Err(c) => return c,
            };
            let flag = cmd == "boot";
            match mgr.set_bootable(number, flag) {
                Ok(()) => match save(&image, &mgr) {
                    Ok(()) => {
                        println!(
                            "partition {number} {}",
                            if flag { "marked bootable" } else { "unmarked" }
                        );
                        ExitCode::SUCCESS
                    }
                    Err(c) => c,
                },
                Err(e) => fail(e),
            }
        }
        _ => usage(),
    }
}
