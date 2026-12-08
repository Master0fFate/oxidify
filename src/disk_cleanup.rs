use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::time::{Duration, SystemTime};

use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_WRITE_DATA, FileDispositionInfo, SetFileInformationByHandle,
};

use crate::paths::AppDirs;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_ENTRIES: usize = 256;
const MAX_CANDIDATES: usize = 16;
const MAX_SCRATCH_ENTRIES: usize = 1024;
const MAX_SCRATCH_DEPTH: usize = 12;

pub(crate) fn sweep(dirs: &AppDirs) {
    let now = SystemTime::now();
    let bin = dirs.bin_dir();
    for name in ["ytdlp-tmp", "ytdlp-playlist-tmp"] {
        sweep_root(
            &bin.join(name),
            now,
            DAY,
            is_pyinstaller_dir,
            clean_pyinstaller,
        );
    }
    sweep_root(
        &dirs.cache.join("updates"),
        now,
        DAY * 7,
        crate::updates::is_windows_download_dir,
        clean_download,
    );
}

fn sweep_root(
    root: &Path,
    now: SystemTime,
    retention: Duration,
    matches: impl Fn(&str) -> bool,
    clean: impl Fn(&Path, SystemTime) -> io::Result<()>,
) {
    let Some(cutoff) = now.checked_sub(retention) else {
        return;
    };
    let Ok(_parents) = pin_ancestors(root) else {
        return;
    };
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut candidates = 0;
    for entry in entries.take(MAX_ENTRIES).flatten() {
        if !entry.file_name().to_str().is_some_and(&matches)
            || !entry.metadata().is_ok_and(|metadata| {
                metadata.is_dir() && is_regular(&metadata) && is_older(&metadata, cutoff)
            })
        {
            continue;
        }
        let _ = clean(&entry.path(), cutoff);
        candidates += 1;
        if candidates == MAX_CANDIDATES {
            break;
        }
    }
}

fn pin_ancestors(path: &Path) -> io::Result<Vec<File>> {
    if !path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let ancestors: Vec<_> = path
        .ancestors()
        .take_while(|ancestor| ancestor.file_name().is_some())
        .collect();
    ancestors
        .into_iter()
        .rev()
        .map(|ancestor| pin_directory(ancestor, 0))
        .collect()
}

pub(crate) fn pin_directory(path: &Path, access: u32) -> io::Result<File> {
    let directory = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = directory.metadata()?;
    if !metadata.is_dir() || !is_regular(&metadata) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(directory)
}

fn is_regular(metadata: &Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

fn is_older(metadata: &Metadata, cutoff: SystemTime) -> bool {
    metadata.modified().is_ok_and(|time| time < cutoff)
}

fn is_pyinstaller_dir(name: &str) -> bool {
    let Some(suffix) = name.strip_prefix("_MEI") else {
        return false;
    };
    let suffix = suffix.as_bytes();
    let padded_pid = suffix.split_at_checked(8).is_some_and(|(pid, counter)| {
        pid.iter().all(u8::is_ascii_hexdigit)
            && (1..=10).contains(&counter.len())
            && counter.iter().all(u8::is_ascii_digit)
    });
    let legacy_decimal = (2..=20).contains(&suffix.len())
        && suffix[0] != b'0'
        && suffix.iter().all(u8::is_ascii_digit);
    padded_pid || legacy_decimal
}

fn clean_download(path: &Path, cutoff: SystemTime) -> io::Result<()> {
    let candidate = pin_directory(path, DELETE)?;
    if !is_older(&candidate.metadata()?, cutoff) {
        return Ok(());
    }
    let mut entries = fs::read_dir(path)?;
    if let Some(entry) = entries.next().transpose()? {
        if entries.next().is_some()
            || !entry
                .file_name()
                .to_str()
                .is_some_and(crate::updates::is_windows_package)
        {
            return Ok(());
        }
        mark_deleted(open_old_file(&entry.path(), cutoff, 0)?)?;
    }
    mark_deleted(candidate)
}

fn clean_pyinstaller(path: &Path, cutoff: SystemTime) -> io::Result<()> {
    let mut left = MAX_SCRATCH_ENTRIES;
    let scratch = ScratchDirectory::inspect(path, cutoff, 0, &mut left)?;
    if scratch.runtime.is_some() {
        scratch.remove()?;
    }
    Ok(())
}

fn open_old_file(path: &Path, cutoff: SystemTime, access: u32) -> io::Result<File> {
    let file = OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES | access)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || !is_regular(&metadata) || !is_older(&metadata, cutoff) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

fn mark_deleted(file: File) -> io::Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

struct ScratchDirectory {
    pin: File,
    runtime: Option<File>,
    files: Vec<File>,
    dirs: Vec<Self>,
}

impl ScratchDirectory {
    fn inspect(
        path: &Path,
        cutoff: SystemTime,
        depth: usize,
        left: &mut usize,
    ) -> io::Result<Self> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        if depth > MAX_SCRATCH_DEPTH {
            return Err(invalid());
        }
        let pin = pin_directory(path, DELETE)?;
        if !is_older(&pin.metadata()?, cutoff) {
            return Err(invalid());
        }
        let mut runtime = None;
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        for entry in fs::read_dir(path)? {
            *left = left.checked_sub(1).ok_or_else(invalid)?;
            let entry = entry?;
            let metadata = entry.metadata()?;
            if !is_regular(&metadata) || !is_older(&metadata, cutoff) {
                return Err(invalid());
            }
            if metadata.is_dir() {
                dirs.push(Self::inspect(&entry.path(), cutoff, depth + 1, left)?);
            } else if !metadata.is_file() {
                return Err(invalid());
            } else if depth == 0 && entry.file_name().to_str().is_some_and(is_python_runtime) {
                let file = open_old_file(&entry.path(), cutoff, FILE_WRITE_DATA)?;
                if runtime.replace(file).is_some() {
                    return Err(invalid());
                }
            } else {
                files.push(open_old_file(&entry.path(), cutoff, 0)?);
            }
        }
        Ok(Self {
            pin,
            runtime,
            files,
            dirs,
        })
    }

    fn remove(self) -> io::Result<()> {
        for dir in self.dirs {
            dir.remove()?;
        }
        for file in self.files {
            mark_deleted(file)?;
        }
        if let Some(runtime) = self.runtime {
            mark_deleted(runtime)?;
        }
        mark_deleted(self.pin)
    }
}

fn is_python_runtime(name: &str) -> bool {
    name.strip_prefix("python3")
        .and_then(|suffix| suffix.strip_suffix(".dll"))
        .is_some_and(|suffix| {
            (1..=2).contains(&suffix.len()) && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
}
