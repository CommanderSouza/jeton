# Jeton

Jeton is a Linux terminal game launcher in the Noctalia family, built with Rust and ratatui. Its
name is French for an arcade token, shown on the pixel-art launcher icon. It follows Rossignol's
layout and inherits Kitty's Noctalia ANSI palette.

![Jeton demo library](docs/screenshot.png)

## Install on Arch / CachyOS

With [Ricardo's pacman repository](https://github.com/CommanderSouza/arch-packages#set-up) configured:

```sh
sudo pacman -Syu souzaricardo/jeton
```

The package includes Legendary, Nile, gogdl, and butler; no additional store helper install is
needed. It pulls `umu-launcher` as a normal pacman dependency.

## Epic Games

Jeton keeps its own Legendary profile under `${XDG_STATE_HOME:-$HOME/.local/state}/jeton/epic/`.
Installs go under `~/Games/Jeton/Epic/<Game>`; each game has a separate Wine prefix.

```sh
mise exec -- cargo run --locked
```

In **Settings** (`3`), select **Epic sign in** (`l`) and follow Legendary's browser login
instructions in the terminal. The Epic card shows your account, saved sign-in on restart, and
**Connected** after a successful refresh. Use `F5` to sync again.
Select a game and press `i` to install or update, `p` to play, or `u` to uninstall. Uninstall
asks for confirmation and preserves the prefix. Installs and updates go to the download queue
described under [Downloads](#downloads).

Game details show Epic's description, developer, release information, build, and installed size
when available. Jeton fetches cover art on selection from Epic's CDNs, then reuses the original
image from `${XDG_CACHE_HOME:-$HOME/.cache}/jeton/covers/` on later runs. The cache is limited
to 512 MiB and evicts least recently used covers first.

Cover art and the transparent store logos use Kitty's graphics protocol. In other terminals or
when no Kitty client is attached, Jeton keeps the text view. Images also work inside tmux when
its client is Kitty. The Kitty desktop entry opens outside tmux.

## Amazon Luna, GOG, and itch.io

Select a store card in **Settings** to sign in, or use `e` for Epic, `a` for Amazon Luna, `g`
for GOG and `i` for itch.io. `F5` refreshes signed-in stores. Games from all connected stores appear in one library.

- **Amazon Luna:** Nile handles browser sign-in, owned Amazon PC games, updates and launch
  arguments. This does not include Luna cloud streaming. Downloads go to `~/Games/Jeton/Luna/<Game>`.
- **GOG:** Jeton signs in through the browser, checks that the bundled gogdl can read the new
  sign-in back, and reads the Galaxy library directly. If GOG later rejects the saved sign-in,
  the GOG card in **Settings** says **Sign in again**. The bundled
  `gogdl` manages Windows builds and launch. If you previously signed in through LGOGDownloader,
  sign in once more from Settings to set up the new profile.
  GOG games go to `~/Games/Jeton/GOG/<Game>`, and gogdl keeps its build manifests in Jeton's
  GOG state folder. Jeton 0.6 left them in `~/.config/heroic_gogdl`; the next
  update copies a game's manifest over. Press `i` on an installed GOG game to apply the latest
  build; Jeton does not query each GOG title for updates during a library refresh. Products
  GOG has taken off its public catalog get their names from your account; those with no game
  installer (goodies packs, overlays) stay out of the library.

- **itch.io:** Create an API key on itch.io's API keys page, then paste it at Jeton's hidden
  prompt. The bundled butler keeps the key in its database in Jeton's itch.io state folder and
  lists the games you own; tools, assets, books, and browser-only games are left out. Downloads
  go to `~/Games/Jeton/itch/<game>`, preferring a Linux build. Native Linux games start directly;
  Windows builds run with umu-launcher. `F5` also checks installed itch.io games for updates.

`JETON_LEGENDARY`, `JETON_NILE`, `JETON_GOGDL`, and `JETON_BUTLER` can point to compatible helper
executables.
`JETON_PROTON` can set the fallback Proton (a full Proton directory path) when none is chosen in Jeton.

## Game sizes

Like a store page, the details of a game you have not installed show its **Download** and the
**Disk space** it needs, so you know before pressing `i`. Jeton asks the store helper in the
background once a game stays selected for a moment, one game at a time, and keeps the answer in
`${XDG_STATE_HOME:-$HOME/.local/state}/jeton/sizes.json` for a week. The details show `…` while
the store answers and `unknown` when it cannot; `F5` asks again.

- **Epic:** Legendary's manifest of the Windows build. For the few games with optional parts
  (Fortnite, Cyberpunk 2077), Jeton installs only the required ones, so the install can be smaller.
- **Amazon Luna:** Nile's total of the build's files. Amazon sends them uncompressed, so the
  download and the disk space are the same.
- **GOG:** gogdl's size of the Windows build in English, without DLCs, as Jeton installs it.
- **itch.io:** the size itch.io lists for the build Jeton would pick. It is the download only;
  itch.io does not list the unpacked size.

Installed games show their size **On disk**: Epic, Amazon and itch.io games as their store
recorded it, and GOG games measured from their folder. Custom games show no size.

## Custom games

Games from no store, such as a private-server client unpacked into a folder, can join the
library like Steam's non-Steam games or Heroic's sideloaded games. In **Library**, press `a` to
add one: give a **Title** and the **Executable** (a full path; `~` is your home folder), and
optionally **Arguments**, the working **Folder** (the executable's folder when empty) and an
**Image** file (PNG, JPEG or WebP) shown as its cover. Jeton checks the paths before saving.

A `.exe`, `.bat` or `.msi` file, or another Windows program, runs through umu-launcher with the
Proton chosen for it, in its own prefix under
`${XDG_STATE_HOME:-$HOME/.local/state}/jeton/custom/prefixes/<id>`. The id comes from the title
when the game is added and never changes, and a new game never takes the id of a prefix still on
disk. A Linux program, or a script that starts with `#!`, runs directly. Launch settings (`o`),
the start-up progress and the log `logs/custom-<id>.log` work as for store games.

Custom games appear under the **Custom** store chip (`s`). With a custom game selected, `e` edits
it and `u` removes it from the library after asking; removing never deletes the game folder or its
prefix. The list is kept in `${XDG_STATE_HOME:-$HOME/.local/state}/jeton/custom.json`, written
whole to a temporary file and renamed over the old one. Entries Jeton cannot read are kept as
they are; if the file itself is not valid JSON, Jeton shows why and changes nothing.

## Downloads

Installs and updates wait in a queue in the **Downloads** tab (`2`) and download one at a time,
as in Steam. Each one shows a progress bar with its percentage, the size downloaded of the
total, the current speed, the time left and its state: queued, downloading, installing, paused,
failed or done. Downloads run in a detached worker, so they keep going while you browse, play
other games or refresh the library, and after you close Jeton; a download that was interrupted
(for example by a restart) carries on when Jeton opens again.

In **Downloads**, `↑` `↓` select a download, `p` (or Space) pauses or resumes it, `c` cancels it
after asking, `Shift+↑` `Shift+↓` move it in the queue and `x` clears finished ones. Pausing
stops the store helper; resuming starts it again, and it skips what it already downloaded:
Legendary and gogdl keep a resume file, Nile checks the files already on disk, and butler goes
on from its staging folder. Cancelling a new install deletes its partial game folder. Cancelling
an update keeps the installed game files, and the update can start again later.

Only actions on the same game wait for its download: a game that is downloading, or whose
download is paused part way, cannot start, and a game cannot be updated or uninstalled while it
runs or sits in the queue. Every other game stays playable.

In **Settings**, `d` sets a download speed limit (no limit, or 512 KiB/s up to 100 MiB/s), like
Steam's bandwidth limit, so online games stay responsive. It applies to the running download
within a second. butler uses its own throttle. Legendary and gogdl have none, so Jeton loads a
small Python module into them that holds back their socket reads at the limit; it is accurate
to the second, with at most one second of data arriving at full speed. Nile is a frozen build
that cannot load it, so Jeton freezes Nile while it runs ahead of the limit: its average speed
holds, but it downloads in bursts.

New installs go to `~/Games/Jeton/<Store>/<Game>`. When another game already uses that
folder name, a number is added (`Celeste 2`). Jeton 0.8 put GOG games in
`~/Games/Jeton/GOG/<product id>/<folder>` and Amazon games in `~/Games/Jeton/Luna/<product id>`;
Jeton moves those to named folders when it starts, with a rename on the same file system, and
only when the game is not downloading and no running program uses its folder. To see or run the
move yourself:

```sh
jeton migrate-installs --dry-run
jeton migrate-installs
```

## Playing

Windows games run through umu-launcher with a separate prefix per game under
`${XDG_STATE_HOME:-$HOME/.local/state}/jeton/<store>/prefixes/`. Jeton asks the umu database for
the game's umu ID on its first launch so umu can apply its Proton fixes, and remembers the answer.
Each launch writes the store helper and game output to
`${XDG_STATE_HOME:-$HOME/.local/state}/jeton/logs/<store>-<id>.log`, replacing the previous run.
Epic sign-in codes in the log are masked after the game exits. When a launch fails, the status
line shows the reason Jeton recognised and the log path. While a game starts, the status line shows
a spinner, the elapsed time and the current step read from that log (downloading Proton, updating
and verifying the Steam runtime, logging in, installing game fixes), then switches to a running
state. Before a Windows game starts, Jeton runs Proton once without a display so GE-Proton's
protonfixes installs the game's winetricks fixes quietly, instead of showing its own wait window.

## Proton and launch options

Windows games start with the Proton build chosen in Jeton, as in Steam's Compatibility settings.
Jeton lists umu's own latest GE-Proton (the default), the builds in
`~/.local/share/Steam/compatibilitytools.d` (where umu keeps the GE-Proton it downloads) and
Steam's `Proton*` installs. In **Settings**, `c` cycles the default build. In **Library**, `o` opens
a game's launch settings: `←` `→` picks its own build (or the default), and the options field takes
Steam's launch options. Both are saved in `${XDG_STATE_HOME:-$HOME/.local/state}/jeton/settings.json`
and shown in the game's details.

```
PROTON_ENABLE_WAYLAND=1 gamemoderun %command% -skipintro
```

Variables come first, then wrapper programs, then `%command%` where the game goes, then game
arguments. Without `%command%`, the whole text is added to the game's arguments. The text is split
like a shell would split words (quotes and backslashes), but nothing is expanded or run through a
shell, so `$HOME` stays literal. Native Linux games ignore the Proton build and take the options.
GOG and Amazon games start through their helpers, which accept variables and wrappers but not game
arguments, and native GOG games accept variables only.

## Controls

Use `1`–`3` or `Tab` to switch views, arrows or Page Up/Down to browse, `/` to filter by text,
`v` to toggle **Installed** / **All games**, `s` (or the store chips above the list) to limit the library to one store (remembered between runs), and
`Enter` to toggle details, `o` for a game's launch settings, `a` to add a custom game and, on a
custom game, `e` to edit it and `u` to remove it. `h` hides the selected game from the library
and `H` toggles the hidden games (listed in help only), where `h` brings a game back; Jeton keeps
the list in `settings.json`. The Downloads keys are listed under
[Downloads](#downloads). `Esc` closes overlays or clears the filter. `?` or `F1` opens help;
`q` quits. Click tabs, game rows, and the bottom action bar, or scroll over the library.
Run `jeton --demo` for the fictional library, with one game from each store and a custom game, shown above; demo mode does not access
the real store profile.

The desktop entry opens Jeton in Kitty as `local.jeton.Games`. To build an Arch package from a
committed tree:

```sh
mkdir -p dist
git archive --prefix=jeton-0.13.0/ -o packaging/arch/jeton-0.13.0.tar.gz HEAD
PKGDEST="$PWD/dist" mise exec -- makepkg -D packaging/arch -Cfd
```

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).

Corresponding upstream source and build scripts for the bundled helpers: [Legendary
0.21.1](https://github.com/legendary-gl/legendary/tree/0.21.1), [Nile
1.2.0](https://github.com/imLinguin/nile/tree/v1.2.0), [gogdl
1.3.0](https://github.com/Heroic-Games-Launcher/heroic-gogdl/tree/v1.3.0), and [butler
15.32.0](https://github.com/itchio/butler/tree/v15.32.0).

## Credits

Thanks to these open source projects:

- [Rossignol](https://git.disroot.org/souzaricardo/rossignol) (GPL-3.0-or-later):
  terminal layout and interaction patterns.
- [Noctalia](https://github.com/noctalia-dev/noctalia-shell) (MIT): desktop palette and design.
- [ratatui](https://github.com/ratatui/ratatui) (MIT): terminal widgets and layout.
- [ratatui-image](https://github.com/ratatui/ratatui-image) (MIT): native Kitty image widgets.
- [Simple Icons 11.15.0](https://github.com/simple-icons/simple-icons/tree/11.15.0) (CC0-1.0):
  store marks rasterized onto matching transparent canvases. Brand marks identify their services.
- [Legendary](https://github.com/Heroic-Games-Launcher/legendary) (GPL-3.0-or-later):
  Epic account, library, installs and launch arguments.
- [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) (GPL-3.0-or-later):
  Proton runtime for games outside Steam.
- [Nile](https://github.com/imLinguin/nile) (GPL-3.0): Amazon Games backend.
- [Heroic](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher) (GPL-3.0):
  reference for the Galaxy library, its install records and itch.io integration.
- [gogdl](https://github.com/Heroic-Games-Launcher/heroic-gogdl) (GPL-3.0): GOG downloads and launch.
- [butler](https://github.com/itchio/butler) (MIT): itch.io account, library, downloads and
  launch targets.
- [umu-database](https://github.com/Open-Wine-Components/umu-database) (GPL-3.0): game IDs that
  select umu's Proton fixes.
