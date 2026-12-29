# What to add next: what people ask for

Date: 2026-12-30. This is research, not a plan. Nothing here is decided.

## Limits of this research

- **Reddit was not read.** It blocks automated readers, both in search and in the browser. Nothing below comes from Reddit.
- The numbers are thumbs-up votes on public GitHub requests, read today. They come from people who use Files or PowerToys and have a GitHub account. That group is more technical than most Windows users.
- Votes build up over years, so old requests look bigger than new ones.
- The Hacker News numbers count comments that contain a word. A comment can mention "search" without asking for it.
- "Work" is my estimate from reading our code. Nothing was built to test it.

## Done since this was written

One window only, and folders from Windows opening in our app (point 1), were built on 2026-12-30. Win+E and "Show in folder" in other programs still open Explorer. The next section describes how things were before.

Also built on 2026-12-30, from the list of what other Rust file managers have: two folders side by side with "Select differences", search for text inside files, a finder for files that are the same, groups by kind, date or size, a view remembered per folder, small rows, pins that can be dragged, and a folder tree that stays open after a restart. Then: archives (zip, 7z, RAR, tar, gz) that open like folders, previews of code, Markdown and the first page of PDFs with facts about pictures and music, colour labels and notes, and a map of disk use. Then: find and replace in names, shortcuts you can change, a column view, and making 7z files.

Still missing compared with them, in the order planned:

1. Archives with a password.
2. Phones and cameras, SFTP and other servers, Git status, folder history.
3. Things that change more than this app, so they need a clear yes first: a keyboard hook for Win+E and a search pop-up (runs all the time), steering Open and Save windows (reaches into other programs), automatic updates, plugins.
4. An own copy engine. Fast with many small files, but a mistake in it loses files.

## The weak spot in our app

The app has many features, but Windows still opens folders in Explorer. Nothing sends a folder to our app: not Win+E, not a folder on the desktop, not "Show in folder" in a browser. Each new feature only helps after the user remembers to start our app first.

There is a second fault next to it. Every start opens a separate window, and each window saves the same settings file. The last window closed wins, so changes made in the other one can be lost. This came up in our own use today.

## Ranked list

| # | Feature | What people say | We have now | Work |
|---|---|---|---|---|
| 1 | **Open folders in our app by default, in one window** | [File Pilot][fp] shipped this in 0.5. Four of 221 comments in its [Hacker News thread][hn] raise it | No. Two windows can overwrite each other's settings | Medium |
| 2 | **Compact rows** | [67 votes][compact] | No, rows are always 34 points high | Small |
| 3 | **Remember the open tree, and drag pins to reorder** | [21 votes][sidebar] and [26 votes][pins] | Neither | Small |
| 4 | **Two folders side by side** | [Files 4.0][dual] made it a headline feature. Fans of [Total Commander][tc] name it as the reason they use it | Tabs only | Large |
| 5 | **Group files by date, type or size** | [24 votes][group]. File Pilot added it in July 2026 | Sort only | Medium |
| 6 | **Jump to our folder from Open and Save windows** | [23][dialog1] and [20][dialog2] votes on PowerToys, [17][dialog3] on Files | No | Medium to large, fragile |
| 7 | **Show which program is using a file** | Microsoft built [File Locksmith][lock] for this | No | Small |
| 8 | **Column view, as on a Mac** | [38 votes][miller] and [17 votes][miller2]. Still planned in File Pilot | Tree in the sidebar | Large |
| 9 | **Remote servers (SFTP)** | [43 votes][sftp] | No | Large, needs a new library |
| 10 | **Find duplicate files** | [5 votes][dup] | No, but the drive list already holds names and sizes | Medium |

## The case against the top choices

**1. Default app.** This changes how Windows opens folders. If our app crashes, the user could be left unable to open folders by clicking. It needs an off switch that works without our app, and Explorer must stay in place for the desktop, taskbar and special folders such as Control Panel. The strongest counter-argument: the app is not proven in daily use yet, so making it the default may be too early. The one-window part has no such risk and could go first.

**2. Compact rows.** Small, but it adds one more switch to a menu that already has several.

**3. Tree and pins.** Low risk. The gain is small for someone with few pinned folders.

**4. Two folders side by side.** The evidence is mixed. Other apps promote it, but only 2 of 221 Hacker News comments do. We already have tabs, dragging between them, and copy and paste. It would touch most of the code that assumes one visible folder.

**6. Open and Save windows.** Those windows belong to other programs. Steering them from outside can break with any Windows update.

## Already in our app

People ask for these elsewhere, and we have them:

- Folder tree ([93 votes][tree], the top open request on Files)
- Fast whole-drive search ([66 votes][everything])
- Search filters ([90 comments][filters])
- Folder sizes in the list ([57 votes][size])
- Undo (still planned in File Pilot), paths over 260 letters, previews, zip, terminal

Speed is the most common complaint about Explorer in the press. Microsoft said in late 2026 that it had [removed about 80% of the causes of lag][ms]. If that holds up, "faster than Explorer" becomes a weaker reason to use our app, and points 1 to 5 matter more.

## My pick

Do the one-window fix first, then the default app switch, then 2 and 3. Leave 4 until daily use shows that tabs are not enough. Leave 6, 8, 9 and 10.

## File managers others made in Rust

Read on 2026-12-30: star counts from GitHub, features and speeds from each project's own page. I did not install or time any of them, and copied no code. Stars show interest, not quality.

### Closest to ours: Windows apps with a window

| Project | Stars | What it has that we don't | Licence |
|---|---|---|---|
| [Arke][arke] | 31,179 | Two folders side by side, workspaces, each folder remembers its view, grouping, copies you can pause one by one, 7z and RAR, phones, SFTP | AGPL-3.0 |
| [rustyfiles][rusty] | 26,396 | Two folders side by side, archives that open like folders, its own copy engine, finds duplicate files, a map of disk use, runs in the background | MIT |
| [WinRust][winrust] | 20,030 | Replaces the taskbar and Start menu too, so it is a much bigger thing | Apache-2.0 |
| [Atlas][atlas] | 980 | Its own copy and delete engine, graphics-card drawing | AGPL-3.0 |
| [Glint][glint] | 783 | Search inside files, labels and notes on files, folder history, compare two folders, steers Open and Save windows | MIT |
| [EdenExplorer][eden] | 353 | Plugins. Uses the same drawing library as ours (egui) | MIT |

### Others worth knowing

- [Yazi][yazi] (44,383 stars): runs in a terminal, and is the most starred Rust file manager.
- [Spacedrive][spacedrive] (39,993): one view over files on several devices.
- [COSMIC Files][cosmic] (327): the file manager of the COSMIC desktop on Linux.

### What this means for us

- **We are not first.** Glint, Arke and rustyfiles already cover most of our list, including folder sizes or disk use, whole-drive search and undo. If the goal is only to have a fast file manager, installing one of them is less work than building ours. Building ours makes sense for the look, for learning, or for full control.
- **Copying many small files is where they claim the largest gains.** Arke reports 22 seconds against 208 for Explorer on 20,011 files. Our app hands copies to Windows, so it should be about as slow as Explorer there. This is not in the ranked list above, because voters rarely ask for it by name. It is risky work: a mistake in a copy engine loses files.
- **Two folders side by side** is in Arke, rustyfiles and Glint. That is a reason to rate it higher than the Hacker News count suggests.
- **Win+E** needs a program that listens to the keyboard all the time on newer Windows. [Arke does it that way][arkekeys].
- Code from the AGPL projects can't go into ours unless ours takes the same licence. MIT and Apache-2.0 code can, with credit.

[arke]: https://github.com/Koimsurai/Arke
[arkekeys]: https://github.com/Koimsurai/Arke/blob/HEAD/docs/system-changes.md
[rusty]: https://github.com/gelenmedya/rustyfiles
[winrust]: https://github.com/HuhDept/WinRust
[atlas]: https://github.com/neondeex/atlas-filemanager
[glint]: https://github.com/shadijhade/glint
[eden]: https://github.com/mtucciarone/EdenExplorer
[yazi]: https://github.com/sxyazi/yazi
[spacedrive]: https://github.com/spacedriveapp/spacedrive
[cosmic]: https://github.com/pop-os/cosmic-files
[fp]: https://filepilot.tech/roadmap
[hn]: https://news.ycombinator.com/item?id=43091466
[compact]: https://github.com/files-community/Files/issues/1940
[sidebar]: https://github.com/files-community/Files/issues/4128
[pins]: https://github.com/files-community/Files/issues/1069
[dual]: https://www.windowscentral.com/software-apps/files-v4-ultimate-file-explorer-replacement-windows-11
[tc]: https://news.ycombinator.com/item?id=37347564
[group]: https://github.com/files-community/Files/issues/1874
[dialog1]: https://github.com/microsoft/PowerToys/issues/3610
[dialog2]: https://github.com/microsoft/PowerToys/issues/14351
[dialog3]: https://github.com/files-community/Files/issues/6314
[lock]: https://learn.microsoft.com/windows/powertoys/file-locksmith
[miller]: https://github.com/files-community/Files/issues/147
[miller2]: https://github.com/microsoft/PowerToys/issues/15210
[sftp]: https://github.com/files-community/Files/issues/2407
[dup]: https://github.com/files-community/Files/issues/11385
[tree]: https://github.com/files-community/Files/issues/1928
[everything]: https://github.com/files-community/Files/issues/5845
[filters]: https://github.com/files-community/Files/issues/4813
[size]: https://github.com/microsoft/PowerToys/issues/356
[ms]: https://www.techspot.com/news/114758-microsoft-claims-have-solved-80-lag-issues-windows.html
