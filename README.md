# Skwd wallpaper for Mochi

A [Mochi](https://github.com/DavidutzDev/mochi) plugin for
[skwd-wall](https://github.com/liixini/skwd-wall). It reads skwd-walld through
`skwd-helm`, so wallpapers applied from anywhere (the picker, a playlist, a
schedule) show up here.

- **Control center card.** The focused screen's wallpaper, its name, and
  buttons for back, random, forward, pause, mute, favourite and the picker.
  Clicking the card opens the page.
- **Wallpapers page.** The library as pictures, with Recent, Favourites,
  All, Scenes, Videos and Images filters and a search box. A click applies,
  a right click toggles the favourite, and the wallpaper showing has an outline.
- **Launcher.** Type `wp ` and a name. With nothing after it, the recent
  wallpapers and the favourites come first.
- **Island.** A short notice with the picture and the name when a screen
  gets a new wallpaper.

Workshop wallpapers rated Mature or Questionable are pixelated on the page
until hovered (`mature = "blur"`). `"hide"` leaves them out and `"show"`
shows them as they are. The rating comes from each wallpaper's
`project.json`, and many uploads are rated Everyone whatever they show.

## Actions

`mochi ipc skwd <action>`, for keybinds:

| Action | |
|---|---|
| `random [we\|video\|static\|any] [favourites]` | A random wallpaper |
| `back`, `forward` `[output]` | Through the history |
| `next`, `prev` `[output]` | Through the playlist |
| `toggle`, `pause`, `resume` | Freeze animated wallpapers |
| `toggle-mute`, `mute`, `unmute`, `volume <0-100>` `[output]` | Wallpaper sound |
| `favourite [key]` | Toggle the favourite, the one showing by default |
| `apply <key> [output]` | A wallpaper by its key from `skwd-helm list` |
| `picker` | Open or close skwd-wall's picker |
| `status` | What each screen shows |

```lua
hl.bind("SUPER + ALT + W", hl.dsp.exec_cmd("mochi ipc skwd random"))
```

## Theme from the wallpaper

With `theme = true`, each new wallpaper's picture is copied to `theme_file`
and Mochi reloads. Point `theme.toml` at it to take the colors:

```toml
preset = "wallpaper"
wallpaper = "~/.cache/mochi/skwd-wallpaper.webp"
```

## Install

```toml
# ~/.config/mochi/plugins.toml
[plugins.skwd]
source = "path:plugins/skwd"
```

```sh
mochi plugins install skwd
```

Then add `"skwd"` to `modules`. See `settings.toml` for the options.
