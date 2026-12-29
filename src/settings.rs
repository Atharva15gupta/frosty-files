//! What the app remembers between runs, as "name=value" lines in the user's app data.

use std::path::{Path, PathBuf};
use std::{fs, io};

use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_RoamingAppData};

use crate::ops::{self, SortBy};

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub sort: SortBy,
    pub descending: bool,
    pub hidden: bool,
    pub grid: bool,
    pub preview: bool,
    pub dark: bool,
    /// Search every drive rather than only the one shown.
    pub all_drives: bool,
    pub size: [f32; 2],
    pub pins: Vec<PathBuf>,
    pub tabs: Vec<PathBuf>,
    pub active: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { sort: SortBy::Name, descending: false, hidden: false, grid: false, preview: false, dark: false, all_drives: true, size: [1100.0, 700.0], pins: vec![], tabs: vec![], active: 0 }
    }
}

const SORTS: [(&str, SortBy); 3] = [("name", SortBy::Name), ("modified", SortBy::Modified), ("size", SortBy::Size)];

impl Settings {
    fn write(&self) -> String {
        let sort = SORTS.iter().find(|s| s.1 == self.sort).map_or("name", |s| s.0);
        let mut out = format!(
            "sort={sort}\ndescending={}\nhidden={}\ngrid={}\npreview={}\ndark={}\nall_drives={}\nwidth={}\nheight={}\nactive={}\n",
            self.descending, self.hidden, self.grid, self.preview, self.dark, self.all_drives, self.size[0], self.size[1], self.active
        );
        for (name, paths) in [("pin", &self.pins), ("tab", &self.tabs)] {
            paths.iter().for_each(|p| out += &format!("{name}={}\n", p.display()));
        }
        out
    }

    /// Lines that make no sense are skipped, so a damaged file never stops the app.
    fn read(text: &str) -> Settings {
        let mut s = Settings::default();
        for (name, value) in text.lines().filter_map(|l| l.split_once('=')) {
            let on = value == "true";
            let length = value.parse::<f32>().ok().filter(|v| (300.0..10_000.0).contains(v));
            match name {
                "sort" => s.sort = SORTS.iter().find(|x| x.0 == value).map_or(SortBy::Name, |x| x.1),
                "descending" => s.descending = on,
                "hidden" => s.hidden = on,
                "grid" => s.grid = on,
                "preview" => s.preview = on,
                "dark" => s.dark = on,
                "all_drives" => s.all_drives = on,
                "width" => s.size[0] = length.unwrap_or(s.size[0]),
                "height" => s.size[1] = length.unwrap_or(s.size[1]),
                "active" => s.active = value.parse().unwrap_or(0),
                "pin" => s.pins.push(value.into()),
                "tab" => s.tabs.push(value.into()),
                _ => {}
            }
        }
        s
    }

    pub fn file() -> Option<PathBuf> {
        // For trying things out without touching the user's own settings.
        if let Some(file) = std::env::var_os("FILES_SETTINGS") {
            return Some(file.into());
        }
        Some(ops::known_folder(&FOLDERID_RoamingAppData)?.join("Rust Files").join("settings.txt"))
    }

    /// Where the list of a drive's files is kept between runs.
    pub fn list(root: &Path) -> Option<PathBuf> {
        let dir = match std::env::var_os("FILES_SETTINGS") {
            Some(file) => PathBuf::from(file).parent()?.to_owned(),
            None => ops::known_folder(&FOLDERID_LocalAppData)?.join("Rust Files"),
        };
        let name: String = root.to_string_lossy().chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
        Some(dir.join(format!("{name}.list")))
    }

    pub fn load(file: &PathBuf) -> Settings {
        fs::read_to_string(file).map(|t| Settings::read(&t)).unwrap_or_default()
    }

    pub fn save(&self, file: &PathBuf) -> io::Result<()> {
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir)?;
        }
        // Written aside first, so a crash can't leave half a file.
        let new = file.with_extension("new");
        fs::write(&new, self.write())?;
        fs::rename(new, file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers() {
        let file = std::env::temp_dir().join(format!("fm-set-{}", std::process::id())).join("in/settings.txt");
        assert_eq!(Settings::load(&file), Settings::default());
        let s = Settings { sort: SortBy::Size, descending: true, dark: true, all_drives: false, size: [800.0, 512.5], pins: vec![r"C:\a=b\文".into()], tabs: vec!["C:\\".into(), r"D:\x".into()], active: 1, ..Default::default() };
        s.save(&file).unwrap();
        s.save(&file).unwrap();
        assert_eq!(Settings::load(&file), s);
        let odd = Settings::read("width=NaN\nheight=-5\nnonsense\nactive=x\nsort=?");
        assert_eq!(odd, Settings::default());
        fs::remove_dir_all(file.parent().unwrap().parent().unwrap()).unwrap();
    }
}
