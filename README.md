# Frostfiles

A fast file manager for Windows, written in Rust. It has tabs, search on all drives, archives that open like folders, and previews.

![The file list with a code preview and colour labels](docs/list.png)

## What it does

**Find things**
- Search by name on every drive at once, with filters for kind, size and date. It needs no admin rights.
- Search in the text inside files, and find files that are the same.
- See what takes up space, as a list or as a map.

**Look at things**
- List, grid with pictures, or columns. Light or dark.
- Two folders side by side, with copy, move and compare between them.
- Previews of pictures, code, Markdown and the first page of a PDF.
- Colour labels and notes on files.

**Work with files**
- Open zip, 7z, RAR, tar and gz files like folders. Make zip and 7z files.
- Rename many files at once, by pattern or with find and replace.
- Undo and redo for moves, renames and deletes.
- Copy, paste and drag files to and from Explorer.
- Folders update by themselves when something changes.

| Columns | Inside a 7z file |
|---|---|
| ![Folders next to each other in columns](docs/columns.png) | ![A 7z file opened like a folder, with a Markdown preview](docs/archive.png) |

| Grid | Map of what takes up space |
|---|---|
| ![Photos in a grid](docs/grid.png) | ![A map with bigger boxes for bigger folders](docs/map.png) |

## Get it

There is no ready-made download yet, so you build it yourself. You need Windows, [Rust](https://rustup.rs) and the C++ part of the [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/).

```powershell
git clone https://github.com/Atharva15gupta/frostfiles
cd frostfiles
cargo run --release
```

The program is then at `target\release\file-manager.exe`. Its window is called "Files".

To have Windows open folders in it, click the gear and choose **Open folders from Windows here**. The same entry turns it off again.

## Shortcuts

| Keys | What they do |
|---|---|
| `Ctrl F` | Filter this folder |
| `Ctrl Shift F` | Search everywhere |
| `Ctrl L` | Type a path |
| `Ctrl T`, `Ctrl W` | New tab, close tab |
| `Ctrl 1`, `Ctrl 2`, `Ctrl 3` | List, grid, columns |
| `Ctrl \` | Two folders side by side |
| `Space` | Preview |
| `F2` | Rename, also many files at once |
| `Ctrl Z`, `Ctrl Y` | Undo, redo |

To change most of them, click the gear and choose **Shortcuts…**.

## Good to know

- It is only tested on Windows 11.
- The first search reads your drives, which can keep the computer busy for some seconds.
- Archives are read-only. Unpack them to change something. Archives with a password do not open.
- Labels follow files that you move or rename in this app, but not in other programs.
- 7z, RAR and tar files need a Windows version that has its own reader for them.
