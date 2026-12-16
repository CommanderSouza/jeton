# Jeton

Jeton is a Linux terminal game launcher in the Noctalia family, built with Rust and ratatui. Its
name is French for an arcade token, shown on the pixel-art launcher icon. It follows Rossignol's
layout and inherits Kitty's Noctalia ANSI palette.

![Jeton demo library](docs/screenshot.png)

## Epic Games

Jeton uses `legendary` for Epic and `umu-run` for Windows games. On Arch/CachyOS, the optional
packages are `legendary` (AUR) and `umu-launcher`. Jeton keeps its own Legendary profile under
`${XDG_STATE_HOME:-$HOME/.local/state}/jeton/epic/` and never reads Heroic's profile. Installs
go under `~/Games/Jeton/Epic`; each game has a separate Wine prefix.

```sh
mise exec -- cargo run --locked
```

In **Settings** (`3`), select **Epic sign in** (`l`) and follow Legendary's browser login
instructions in the terminal. The Epic card shows your account, saved sign-in on restart, and
**Connected** after a successful refresh. Use `F5` to sync again.
Select a game and press `i` to install or update, `p` to play, or `u` to uninstall. Legendary
shows its own prompts and transfer progress in the terminal; Jeton does not auto-confirm them.
Uninstall leaves the per-game Wine prefix in place.

Game details show Epic's description, developer, release information, build, and installed size
when available. Jeton fetches cover art on selection from Epic's CDNs, then reuses the original
image from `${XDG_CACHE_HOME:-$HOME/.cache}/jeton/covers/` on later runs. The cache is limited
to 512 MiB and evicts least recently used covers first.

Cover art and the transparent store logos use Kitty's graphics protocol. In other terminals or
when no Kitty client is attached, Jeton keeps the text view. Images also work inside tmux when
its client is Kitty. The Kitty desktop entry opens outside tmux.

## Amazon Luna and GOG

Select a store card in **Settings** to sign in, or use `e` for Epic, `a` for Amazon Luna and `g`
for GOG. `F5` refreshes signed-in stores. Games from all connected stores appear in one library.

- **Amazon Luna:** Nile handles browser sign-in, owned Amazon PC games, updates and launch
  arguments. This does not include Luna cloud streaming. Use `nile` on `PATH` or set `JETON_NILE`;
  the AUR package is `nile-git`. Downloads go to `~/Games/Jeton/Luna`.
- **GOG:** LGOGDownloader 3.21+ handles browser sign-in, the library and Galaxy Windows builds.
  `gogdl` handles game launch through umu. Install `lgogdownloader` and `heroic-gogdl` from the
  AUR, or set `JETON_LGOGDOWNLOADER` and `JETON_GOGDL` to their executables.
  GOG games go to `~/Games/Jeton/GOG`. Press `i` on an installed GOG game to apply the latest
  build; Jeton does not query each GOG title for updates during a library refresh.

Each backend uses a separate Jeton profile. Jeton asks before downloading or deleting Amazon and
GOG games. The game-specific Proton prefixes are retained on uninstall.
On CachyOS, Jeton can use Heroic's packaged Legendary, Nile and gogdl binaries when the
standalone commands are absent. LGOGDownloader must be installed separately.

`JETON_LEGENDARY` can point to a compatible Legendary binary; `JETON_PROTON` can override
the default `GE-Proton` with a full Proton directory path.

## Controls

Use `1`–`3` or `Tab` to switch views, arrows or Page Up/Down to browse, `/` to filter, and
`Enter` to toggle details. `Esc` closes overlays or clears the filter. `?` or `F1` opens help;
`q` quits. Click tabs, game rows, and the bottom action bar, or scroll over the library.
Run `jeton --demo` for the fictional four-store library shown above; demo mode does not access
the real store profile.

The desktop entry opens Jeton in Kitty as `local.jeton.Games`. To build an Arch package from a
committed tree:

```sh
mkdir -p dist
git archive --prefix=jeton-0.5.0/ -o packaging/arch/jeton-0.5.0.tar.gz HEAD
PKGDEST="$PWD/dist" mise exec -- makepkg -D packaging/arch -Cfd
```

## Store integrations

itch.io through butlerd is planned. Existing Heroic installs and cloud saves are not imported yet.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).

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
- [LGOGDownloader](https://github.com/Sude-/lgogdownloader) (WTFPL): GOG library and Galaxy builds.
- [gogdl](https://github.com/Heroic-Games-Launcher/heroic-gogdl) (GPL-3.0): GOG launch helper.
