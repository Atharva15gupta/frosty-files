<p align="center">
  <img src="docs/logo.webp" width="200" alt="">
</p>
<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.png">
    <img src="docs/logo-light.png" width="560" alt="FROSTY FILES BY ATHARVA">
  </picture>
</h1>

A fast file manager for Windows, written in Rust. It has tabs, search on all drives, archives that open like folders, and previews. Free and open source.

**[Download for Windows](https://github.com/Atharva15gupta/frosty-files/releases/latest)**

https://github.com/user-attachments/assets/8ef72962-dc65-4a14-ae42-f0b34b5d1c23

[Download this video in full quality](https://github.com/Atharva15gupta/frosty-files/releases/download/v0.1.10/frosty-files-demo-full.mp4) (50 MB)

![The file list with a code preview and colour labels](docs/list.png)

## How fast is it?

| | Frosty Files | File Explorer |
|---|---|---|
| Open a folder window, until the files show | **0.6 s** | about 1.2 s |
| Search by name | **0.01 s**, 3 drives with 2 million names | over 43 s, drive C only |
| Memory | about 300 MB | about 90 MB more for its first window |

- **Made in Rust.** About 11,400 lines of it, with no browser inside.
- **Small.** One 10 MB program in a 4.6 MB download.
- **Quick to read.** A folder with 98 items is read in under 1 ms.

It uses more memory than File Explorer, because it keeps the name of every file ready for search. To build that list it reads your drives once, which took about 9 seconds here. Explorer showed its first match within a second, but added its last ones only after 43 seconds.

<sub>Measured on one laptop (Core i7-12650H, 16 GB, Windows 11) with version 0.1.9. Folder windows: the middle of 7 runs each, with the time of the measuring itself taken off for Explorer. Explorer's search was run once. Your numbers will differ.</sub>

## What it does

**Find things**
- Search by name on every drive at once, with filters for kind, size and date. It needs no admin rights.
- Search in the text inside files, and find files that are the same.
- See what takes up space, as a list or as a map.

**Look at things**
- List, grid with pictures, or columns. Four themes: light, dark, glass light and glass dark.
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
| ![Folders next to each other in columns](docs/columns.png) | ![Photos inside a 7z file, opened like a folder](docs/archive.png) |

| Grid | Map of what takes up space |
|---|---|
| ![Photos in a grid](docs/grid.png) | ![A map with bigger boxes for bigger folders](docs/map.png) |

## Get it

1. Download the zip from the [latest release](https://github.com/Atharva15gupta/frosty-files/releases/latest).
2. Unpack it and start `Frosty Files.exe`. There is nothing to install.

The program is not signed, so Windows may show "Windows protected your PC" the first time. If you trust it, click **More info**, then **Run anyway**. You can also build it yourself, as below.

The first time it starts, it becomes the program that Windows opens folders with, in place of File Explorer. It says so at the bottom of the side bar, where one click undoes it. You can also change it later: click the gear and choose **Open folders from Windows here**. This is only for your own user account and needs no admin rights. For this, the program puts a copy of itself in `%LOCALAPPDATA%\Frosty Files`. Win+E, the taskbar button and "show in folder" in other programs come here too: a small helper runs from when you sign in, closes the File Explorer window and opens the same folder here. Hold Shift to get File Explorer itself. The yellow folder on the Windows taskbar becomes FROSTY FILES too, though it still says "File Explorer" when you point at it. If you use another bar in place of the Windows taskbar, change its icons there. Going back to File Explorer brings the yellow folder back. The Recycle Bin, the Control Panel and phones always open in File Explorer when Windows opens them.

**Quit to File Explorer**, the last item under the gear, closes the program, undoes all of this and opens your folder in File Explorer. Closing the window with the X changes nothing. If the program ever crashes, folders open in File Explorer again by themselves.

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
- When it starts, and every six hours after that, it asks GitHub whether a newer version is out. If there is one, a sign at the bottom of the side bar lets you download it. Nothing is downloaded before you click.
- The first search reads your drives, which can keep the computer busy for some seconds.
- Archives are read-only. Unpack them to change something. Archives with a password do not open.
- Labels follow files that you move or rename in this app, but not in other programs.
- 7z, RAR and tar files need a Windows version that has its own reader for them.

## Build it yourself

You need Windows, [Rust](https://rustup.rs) and the C++ part of the [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/).

```powershell
git clone https://github.com/Atharva15gupta/frosty-files
cd frosty-files
cargo run --release
```

The program is then at `target\release\frosty-files.exe`.

## Licence

[MIT](LICENSE), © 2026 Atharva Gupta. You can use, change and share it, as long as the licence text stays with it.
