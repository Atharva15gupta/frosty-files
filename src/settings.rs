//! What the app remembers between runs, as "name=value" lines in the user's app data.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{fs, io};

use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_RoamingAppData};

use crate::ops::{self, GroupBy, SortBy};

/// How a folder is shown.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    pub sort: SortBy,
    pub descending: bool,
    pub grid: bool,
    pub group: GroupBy,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// For folders that have no view of their own.
    pub view: View,
    pub views: Vec<(PathBuf, View)>,
    pub hidden: bool,
    pub preview: bool,
    pub compact: bool,
    pub dark: bool,
    /// See-through all over, not only behind the side bar.
    pub glass: bool,
    /// Search every drive rather than only the one shown.
    pub all_drives: bool,
    /// Show in every list how much each folder and file takes.
    pub bars: bool,
    pub size: [f32; 2],
    pub pins: Vec<PathBuf>,
    /// Folders open in the tree on the left.
    pub open: Vec<PathBuf>,
    pub tabs: Vec<PathBuf>,
    pub active: usize,
    /// The two of the tabs that are side by side.
    pub split: Option<[usize; 2]>,
    /// The space finder shows a map instead of a list.
    pub map: bool,
    /// Show the folders above and inside in columns, instead of a list or grid.
    pub columns: bool,
    /// Shortcuts that are not the usual ones.
    pub keys: crate::keys::Changed,
    /// Colour, or 0 for none, and note.
    pub labels: BTreeMap<PathBuf, (u8, String)>,
}

impl Default for Settings {
    fn default() -> Self {
        let view = View { sort: SortBy::Name, descending: false, grid: false, group: GroupBy::Nothing };
        Settings { view, views: vec![], hidden: false, preview: false, compact: false, dark: false, glass: true, all_drives: true, bars: true, size: [1100.0, 700.0], pins: vec![], open: vec![], tabs: vec![], active: 0, split: None, map: false, columns: false, keys: BTreeMap::new(), labels: BTreeMap::new() }
    }
}

const SORTS: [(&str, SortBy); 4] = [("name", SortBy::Name), ("modified", SortBy::Modified), ("type", SortBy::Type), ("size", SortBy::Size)];
const GROUPS: [(&str, GroupBy); 4] = [("none", GroupBy::Nothing), ("kind", GroupBy::Kind), ("date", GroupBy::Date), ("size", GroupBy::Size)];
/// The oldest are forgotten first.
const VIEWS: usize = 500;

fn word<T: PartialEq>(all: &[(&'static str, T)], of: &T) -> &'static str {
    all.iter().find(|s| s.1 == *of).map_or("", |s| s.0)
}

fn meant<T: Copy>(all: &[(&'static str, T)], word: &str) -> T {
    all.iter().find(|s| s.0 == word).unwrap_or(&all[0]).1
}

impl Settings {
    pub fn view_of(&self, path: &Path) -> View {
        self.views.iter().find(|v| v.0 == path).map_or(self.view, |v| v.1)
    }

    pub fn set_view(&mut self, path: &Path, view: View) {
        self.views.retain(|v| v.0 != path);
        if view != self.view {
            self.views.push((path.to_owned(), view));
        }
        self.views.drain(..self.views.len().saturating_sub(VIEWS));
    }

    fn write(&self) -> String {
        let mut out = format!(
            "sort={}\ndescending={}\ngrid={}\ngroup={}\nhidden={}\npreview={}\ncompact={}\ndark={}\nglass={}\nall_drives={}\nbars={}\nmap={}\ncolumns={}\nwidth={}\nheight={}\nactive={}\n",
            word(&SORTS, &self.view.sort), self.view.descending, self.view.grid, word(&GROUPS, &self.view.group), self.hidden, self.preview, self.compact, self.dark, self.glass, self.all_drives, self.bars, self.map, self.columns, self.size[0], self.size[1], self.active
        );
        for (name, paths) in [("pin", &self.pins), ("open", &self.open), ("tab", &self.tabs)] {
            paths.iter().for_each(|p| out += &format!("{name}={}\n", p.display()));
        }
        if let Some([left, right]) = self.split {
            out += &format!("split={left},{right}\n");
        }
        for (command, key) in &self.keys {
            out += &format!("key={command}\t{key}\n");
        }
        // No path has a "|" in it.
        for (path, (color, note)) in &self.labels {
            out += &format!("label={color},{}|{}\n", path.display(), note.replace(['\r', '\n'], " "));
        }
        for (path, v) in &self.views {
            out += &format!("view={},{},{},{},{}\n", word(&SORTS, &v.sort), v.descending, v.grid, word(&GROUPS, &v.group), path.display());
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
                "sort" => s.view.sort = meant(&SORTS, value),
                "group" => s.view.group = meant(&GROUPS, value),
                "descending" => s.view.descending = on,
                "hidden" => s.hidden = on,
                "grid" => s.view.grid = on,
                "preview" => s.preview = on,
                "compact" => s.compact = on,
                "dark" => s.dark = on,
                "glass" => s.glass = on,
                "bars" => s.bars = on,
                "map" => s.map = on,
                "columns" => s.columns = on,
                "key" => {
                    if let Some((command, key)) = value.split_once('\t') && (key.is_empty() || crate::keys::read(key).is_some()) {
                        s.keys.insert(command.into(), key.into());
                    }
                }
                "label" => {
                    if let Some((color, (path, note))) = value.split_once(',').and_then(|(c, rest)| Some((c.parse().ok()?, rest.split_once('|')?))) {
                        s.labels.insert(path.into(), (color, note.into()));
                    }
                }
                "all_drives" => s.all_drives = on,
                "width" => s.size[0] = length.unwrap_or(s.size[0]),
                "height" => s.size[1] = length.unwrap_or(s.size[1]),
                "active" => s.active = value.parse().unwrap_or(0),
                "pin" => s.pins.push(value.into()),
                "open" => s.open.push(value.into()),
                "tab" => s.tabs.push(value.into()),
                "split" => s.split = value.split_once(',').and_then(|(a, b)| Some([a.parse().ok()?, b.parse().ok()?])),
                "view" => {
                    if let [sort, descending, grid, group, path] = value.splitn(5, ',').collect::<Vec<_>>()[..] {
                        let view = View { sort: meant(&SORTS, sort), descending: descending == "true", grid: grid == "true", group: meant(&GROUPS, group) };
                        s.views.push((path.into(), view));
                    }
                }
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
        Some(ops::known_folder(&FOLDERID_RoamingAppData)?.join("Frosty Files").join("settings.txt"))
    }

    /// Where the list of a drive's files is kept between runs.
    pub fn list(root: &Path) -> Option<PathBuf> {
        let dir = match std::env::var_os("FILES_SETTINGS") {
            Some(file) => PathBuf::from(file).parent()?.to_owned(),
            None => ops::known_folder(&FOLDERID_LocalAppData)?.join("Frosty Files"),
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
        let view = View { sort: SortBy::Size, descending: true, grid: false, group: GroupBy::Date };
        let views = vec![(r"C:\a, b=c".into(), View { group: GroupBy::Kind, ..view })];
        let s = Settings { view, views, compact: true, open: vec!["C:\\".into()], dark: true, glass: false, all_drives: false, bars: false, size: [800.0, 512.5], pins: vec![r"C:\a=b\文".into()], tabs: vec!["C:\\".into(), r"D:\x".into()], active: 1, split: Some([1, 0]), map: true, columns: true, keys: [("Ctrl \\".into(), "Ctrl =".into()), ("F2".into(), String::new())].into(), labels: [(r"D:\x=1,2".into(), (3, "a | note, =".into()))].into(), ..Default::default() };
        s.save(&file).unwrap();
        s.save(&file).unwrap();
        assert_eq!(Settings::load(&file), s);
        let odd = Settings::read("width=NaN\nheight=-5\nnonsense\nview=a,b\nactive=x\nkey=F2\tnonsense\nsort=?");
        assert_eq!(odd, Settings::default());
        // Going back to the usual view needs no line of its own.
        let mut s = s;
        s.set_view(Path::new(r"C:\a, b=c"), view);
        assert!(s.views.is_empty());
        fs::remove_dir_all(file.parent().unwrap().parent().unwrap()).unwrap();
    }
}
