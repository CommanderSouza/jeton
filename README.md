# Jeton

Jeton is a Linux terminal game launcher in the Noctalia family, built with Rust and ratatui. Its
name is French for an arcade token, shown on the pixel-art launcher icon. It follows Rossignol's
layout and inherits Kitty's Noctalia ANSI palette.

![Jeton demo library](docs/screenshot.png)

## Preview

Jeton 0.1.0 opens a fictional library for trying the layout, filtering, keyboard shortcuts, and
mouse navigation. It does not connect to accounts or install, update, or launch games yet.

```sh
mise exec -- cargo run --locked
```

Use `1`–`3` or `Tab` to switch views, arrows or Page Up/Down to browse, `/` to filter by title or
store, and `Enter` to toggle details. `Esc` closes overlays or clears the filter. `?` or `F1`
opens help; `q` quits. Click tabs, game rows, and the bottom action bar, or scroll over the library.

The desktop entry opens Jeton in Kitty as `local.jeton.Games`. To build an Arch package from a
committed tree:

```sh
mkdir -p dist
git archive --prefix=jeton-0.1.0/ -o packaging/arch/jeton-0.1.0.tar.gz HEAD
PKGDEST="$PWD/dist" mise exec -- makepkg -D packaging/arch -Cfd
```

## Store integrations

The first integration milestone is Epic through Legendary and itch.io through butlerd, followed
by GOG through gogdl and Amazon Games through Nile. GE-Proton through umu is planned for Windows
games, alongside direct launch for native Linux games.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).

## Credits

Thanks to these open source projects:

- [Rossignol](https://git.disroot.org/souzaricardo/rossignol) (GPL-3.0-or-later):
  terminal layout and interaction patterns.
- [Noctalia](https://github.com/noctalia-dev/noctalia-shell) (MIT): desktop palette and design.
- [ratatui](https://github.com/ratatui/ratatui) (MIT): terminal widgets and layout.
