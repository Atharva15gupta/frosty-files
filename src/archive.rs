//! Makes and reads zip files. Other archives are read by the tar.exe that comes with
//! Windows; it can't do zips here because it crashes on names like "ü.txt".

use std::cell::Cell;
use std::ffi::OsStr;
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::{fs, io};

use zip::write::SimpleFileOptions;
use zip::{DateTime, ZipArchive, ZipWriter};

use crate::ops;

/// Can `unpack` read this kind of file?
pub fn is_archive(lower: &str) -> bool {
    [".zip", ".7z", ".rar", ".tar", ".tgz", ".gz", ".xz", ".bz2", ".zst"].iter().any(|e| lower.ends_with(e))
}

fn tar(dir: &Path, args: &[&OsStr]) -> io::Result<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let windows = std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into());
    let out = Command::new(Path::new(&windows).join("System32\\tar.exe"))
        .args(args)
        .current_dir(dir)
        // It would otherwise wait for a password nobody can type.
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(io::Error::other(said.lines().next().unwrap_or("tar.exe failed").trim_start_matches("tar.exe: ").to_owned()))
}

/// Makes a new zip of `paths`, which must share a folder, in that folder.
pub fn pack(paths: &[PathBuf]) -> io::Result<PathBuf> {
    let Some(dir) = paths.first().and_then(|p| p.parent()) else { return Err(io::Error::other("Nothing to zip")) };
    if paths.iter().any(|p| p.parent() != Some(dir)) {
        return Err(io::Error::other("Files from different folders can't go into one zip"));
    }
    let stem = match paths {
        [one] if one.is_dir() => one.file_name(),
        [one] => one.file_stem(),
        _ => dir.file_name(),
    };
    let stem = stem.unwrap_or(OsStr::new("Archive")).to_string_lossy().into_owned();
    let file = Cell::new(None);
    let zip = ops::fresh(dir, &stem, ".zip", |p| fs::File::create_new(p).map(|f| file.set(Some(f))))?;
    let mut out = ZipWriter::new(io::BufWriter::new(file.take().unwrap()));
    let result = paths.iter().try_for_each(|p| add(&mut out, dir, p));
    if let Err(e) = result.and_then(|_| Ok(out.finish()?.into_inner()?)) {
        // Ours, made a moment ago, and only half full.
        let _ = fs::remove_file(&zip);
        return Err(e);
    }
    Ok(zip)
}

fn add(out: &mut ZipWriter<io::BufWriter<fs::File>>, base: &Path, path: &Path) -> io::Result<()> {
    let said = |e: io::Error| io::Error::other(format!("{}: {e}", path.display()));
    let meta = fs::metadata(path).map_err(said)?;
    let name = path.strip_prefix(base).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let mut options = SimpleFileOptions::default().large_file(meta.len() >= u32::MAX as u64);
    if let Some([year, month, day, hour, minute, second]) = ops::local_time(meta.last_write_time())
        && let Ok(time) = DateTime::from_date_and_time(year, month as u8, day as u8, hour as u8, minute as u8, second as u8)
    {
        options = options.last_modified_time(time);
    }
    if !meta.is_dir() {
        out.start_file(name, options)?;
        return fs::File::open(path).and_then(|mut f| io::copy(&mut f, out)).map(|_| ()).map_err(said);
    }
    out.add_directory(name, options)?;
    for item in fs::read_dir(path).map_err(said)? {
        let item = item?;
        // A link to a folder above would never end.
        if item.file_type()?.is_symlink() && item.path().is_dir() {
            continue;
        }
        add(out, base, &item.path())?;
    }
    Ok(())
}

/// Unpacks into a new folder next to the archive, so nothing can be replaced.
pub fn unpack(archive: &Path) -> io::Result<PathBuf> {
    let (Some(dir), Some(stem)) = (archive.parent(), archive.file_stem()) else { return Err(io::Error::other("Not a file")) };
    let stem = stem.to_string_lossy();
    let stem = stem.strip_suffix(".tar").unwrap_or(&stem).trim_end_matches(['.', ' ']);
    let to = ops::fresh(dir, if stem.is_empty() { "Archive" } else { stem }, "", |p| fs::create_dir(p))?;
    let is_zip = archive.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    let result = if is_zip { unzip(archive, &to) } else { tar(&to, &["-x".as_ref(), "-f".as_ref(), archive.as_os_str()]) };
    // Windows marks downloads and warns before running them. What was inside must keep that.
    let marked = fs::read(stream(archive)).map(|mark| mark_all(&to, &mark)).unwrap_or(Ok(()));
    // Only goes if it is empty, so files that did come out stay.
    if result.is_err() {
        let _ = fs::remove_dir(&to);
    }
    result.and(marked).map(|_| to)
}

fn unzip(archive: &Path, to: &Path) -> io::Result<()> {
    let mut zip = ZipArchive::new(io::BufReader::new(fs::File::open(archive)?))?;
    for i in 0..zip.len() {
        let mut item = zip.by_index(i)?;
        // None for names that would land outside the folder.
        let Some(name) = item.enclosed_name() else { continue };
        let path = to.join(safe(&name));
        if item.is_dir() {
            fs::create_dir_all(path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = fs::File::create(&path)?;
        io::copy(&mut item, &mut file)?;
        let time = item.last_modified().map(|t| [t.year(), t.month().into(), t.day().into(), t.hour().into(), t.minute().into(), t.second().into()]);
        if let Some(time) = time.and_then(ops::from_local_time) {
            let _ = file.set_modified(time);
        }
    }
    Ok(())
}

/// Other systems allow letters in names that Windows doesn't. A ":" would even
/// write to a hidden part of another file.
fn safe(name: &Path) -> PathBuf {
    let part = |p: Component| p.as_os_str().to_string_lossy().replace(|c: char| c < ' ' || r#"<>:"|?*"#.contains(c), "_");
    name.components().map(part).collect()
}

fn stream(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(":Zone.Identifier");
    p.into()
}

fn mark_all(dir: &Path, mark: &[u8]) -> io::Result<()> {
    for item in fs::read_dir(dir)? {
        let item = item?;
        let kind = item.file_type()?;
        if kind.is_dir() {
            mark_all(&item.path(), mark)?;
        } else if kind.is_file() {
            let path = item.path();
            // Read-only files refuse the mark.
            let rights = fs::metadata(&path)?.permissions();
            if rights.readonly() {
                let mut open = rights.clone();
                #[allow(clippy::permissions_set_readonly_false)]
                open.set_readonly(false);
                fs::set_permissions(&path, open)?;
            }
            fs::write(stream(&path), mark)?;
            if rights.readonly() {
                fs::set_permissions(&path, rights)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zips_and_unzips() {
        let dir = std::env::temp_dir().join(format!("fm-zip-{}", std::process::id()));
        fs::create_dir_all(dir.join("folder/in")).unwrap();
        let names = ["folder", "@odd.txt", "-v.txt", "ünï 文 😀.txt"];
        fs::write(dir.join("folder/in/x.txt"), "x").unwrap();
        names[1..].iter().for_each(|n| fs::write(dir.join(n), n).unwrap());
        let zip = pack(&names.map(|n| dir.join(n))).unwrap();
        assert!(is_archive(&zip.to_string_lossy()));
        // Downloaded, and with a read-only file.
        fs::write(stream(&zip), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        let out = unpack(&zip).unwrap();
        assert_ne!(out, dir);
        assert_eq!(fs::read_to_string(out.join("folder/in/x.txt")).unwrap(), "x");
        for n in &names[1..] {
            assert_eq!(fs::read_to_string(out.join(n)).unwrap(), *n);
            assert!(fs::read_to_string(stream(&out.join(n))).unwrap().contains("ZoneId=3"));
        }
        assert!(stream(&out.join("folder/in/x.txt")).exists());
        // Windows' own unzip must read it too, names included.
        let ps = format!("Expand-Archive -LiteralPath '{}' -DestinationPath '{}'", zip.display(), dir.join("ps").display());
        assert!(Command::new("powershell").args(["-NoProfile", "-Command", &ps]).status().unwrap().success());
        assert_eq!(fs::read_to_string(dir.join("ps").join(names[3])).unwrap(), names[3]);

        // Dates survive, to the 2 seconds a zip can hold.
        let age = |p: PathBuf| fs::metadata(p).unwrap().modified().unwrap();
        let old = age(dir.join(names[1]));
        assert!(old.duration_since(age(out.join(names[1]))).unwrap_or_default().as_secs() <= 2);

        assert_eq!(safe(Path::new("a/b:c?.txt")), Path::new("a/b_c_.txt"));
        // An entry that tries to climb out is left out.
        let evil = dir.join("evil.zip");
        let mut w = ZipWriter::new(fs::File::create(&evil).unwrap());
        for n in ["../../escaped.txt", "fine.txt"] {
            w.start_file(n, SimpleFileOptions::default()).unwrap();
        }
        w.finish().unwrap();
        let out = unpack(&evil).unwrap();
        assert!(out.join("fine.txt").exists() && fs::read_dir(&out).unwrap().count() == 1 && !dir.join("../escaped.txt").exists());

        // The other kinds, made by tar.exe itself.
        tar(&dir, &["-c", "-a", "-f", "other.7z", "folder"].map(OsStr::new)).unwrap();
        assert!(unpack(&dir.join("other.7z")).unwrap().join("folder/in/x.txt").exists());

        assert_ne!(pack(&[dir.join("folder")]).unwrap(), pack(&[dir.join("folder")]).unwrap());
        fs::write(dir.join("bad.zip"), "not a zip").unwrap();
        assert!(unpack(&dir.join("bad.zip")).is_err() && !dir.join("bad").exists());
        assert!(pack(&[dir.join("gone.txt")]).is_err() && !dir.join("gone.zip").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
