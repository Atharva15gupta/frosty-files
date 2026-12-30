//! Looks on GitHub for a newer version, and puts it in place of this one when asked to.

use std::io::{self, Error, Read};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::OnceLock;

use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::start;

pub const PAGE: &str = "https://github.com/Atharva15gupta/frosty-files/releases";

/// How far an update is, with its version.
#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    Found(String),
    Getting(String),
    Ready(String),
    Failed(String),
}

/// Starts after the window has closed: the new version.
pub static NEXT: OnceLock<PathBuf> = OnceLock::new();

/// Comes with Windows, so the app needs no code of its own for safe connections.
fn curl(args: &[&str]) -> io::Result<Output> {
    let windows = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
    // -q: the user's own curl settings could change what comes back.
    let out = Command::new(PathBuf::from(windows).join(r"System32\curl.exe")).args(["-q", "-sf", "--proto", "=https"]).args(args).creation_flags(CREATE_NO_WINDOW).output()?;
    if out.status.success() { Ok(out) } else { Err(Error::other("no connection to GitHub")) }
}

fn numbers(version: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = version.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// The version in the address GitHub sends us on to, if it is newer than `ours`.
fn newer(address: &str, ours: &str) -> Option<String> {
    let found = address.trim().strip_prefix(PAGE)?.strip_prefix("/tag/v")?;
    (numbers(found)? > numbers(ours)?).then(|| found.to_owned())
}

pub fn check() -> Option<String> {
    let out = curl(&["-m", "20", "-o", "NUL", "-w", "%{redirect_url}", &format!("{PAGE}/latest")]).ok()?;
    newer(&String::from_utf8_lossy(&out.stdout), env!("CARGO_PKG_VERSION"))
}

/// Downloads a version and puts it where this program is. It counts from the next start.
pub fn get(version: &str) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    // Beside the program, where no other app expects it and only we put files.
    let new = exe.with_extension("download");
    let result = (|| {
        let zip = curl(&["-L", "-m", "600", &format!("{PAGE}/download/v{version}/Frosty-Files-{version}-windows-x64.zip")])?.stdout;
        std::fs::write(&new, unpack(zip)?)?;
        start::place(&new, &exe)
    })();
    let _ = std::fs::remove_file(&new);
    result
}

fn unpack(zip: Vec<u8>) -> io::Result<Vec<u8>> {
    let mut program = vec![];
    // Reading to the end also checks that nothing got lost on the way.
    zip::ZipArchive::new(io::Cursor::new(zip))?.by_name("Frosty Files.exe")?.read_to_end(&mut program)?;
    if program.starts_with(b"MZ") { Ok(program) } else { Err(Error::other("not a program")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn knows_what_is_newer() {
        let at = |v: &str| newer(&format!("{PAGE}/tag/v{v}"), "0.9.2");
        assert_eq!(at("0.10.0").as_deref(), Some("0.10.0"));
        assert_eq!(at("1.0.0").as_deref(), Some("1.0.0"));
        for not in ["0.9.2", "0.9.1", "0.10", "1.0.0-beta", "1.0.0/../x", ""] {
            assert_eq!(at(not), None, "{not}");
        }
        assert_eq!(newer("https://example.com/releases/tag/v9.9.9", "0.9.2"), None);
    }

    #[test]
    fn takes_only_a_whole_program() {
        let zip = |name: &str, data: &[u8]| {
            let mut z = zip::ZipWriter::new(io::Cursor::new(vec![]));
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
            z.finish().unwrap().into_inner()
        };
        let good = zip("Frosty Files.exe", b"MZ and the rest");
        assert_eq!(unpack(good.clone()).unwrap(), b"MZ and the rest");
        assert!(unpack(good[..good.len() / 2].to_vec()).is_err());
        assert!(unpack(zip("Frosty Files.exe", b"<html>")).is_err());
        assert!(unpack(zip("other.exe", b"MZ")).is_err());
        assert!(unpack(b"Not found".to_vec()).is_err());
    }
}
