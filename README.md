# Mochi wallpaper plugin

Needs [skwd-wall](https://github.com/liixini/skwd-wall).

A [Mochi](https://github.com/DavidutzDev/mochi) plugin for skwd-wall. It
reads skwd-walld through `skwd-helm`, so wallpapers applied from anywhere
(the picker, a playlist, a schedule) show up here.

- **Control center card.** The focused screen's wallpaper, its name, and
  buttons for back, random, forward, pause, mute, favourite and the picker.
  Clicking the card opens the page.
- **Wallpapers page.** The library as pictures, with Recent, Favourites,
  All, Scenes, Videos and Images filters and a search box. A click applies,
  a right click toggles the favourite, and the wallpaper showing has an outline.
  With two screens or more, a map next to the search box shows the screens
  where the compositor puts them, each with its wallpaper, for any number
  of screens and any layout. Click a screen and a click on a wallpaper, or
  Random, applies to that screen only. Click it again, or All screens, to
  apply to every screen.
- **Launcher.** Type `wp ` and a name. With nothing after it, the recent
  wallpapers and the favourites come first.
- **Island.** A short notice with the picture and the name when a screen
  gets a new wallpaper.

Workshop wallpapers rated Mature or Questionable are pixelated on the page
until hovered (`mature = "blur"`). `"hide"` leaves them out and `"show"`
shows them as they are. The rating comes from each wallpaper's
`project.json`, and many uploads are rated Everyone whatever they show.

## Install

1. Install skwd-wall and start `skwd-walld`. On Arch, from the AUR:
   `yay -S skwd-wall-v2-bin`, then `systemctl --user enable --now skwd-walld`.
   `skwd-helm list` should print your wallpapers.
2. List the plugin in `~/.config/mochi/plugins.toml`:

   ```toml
   [plugins.skwd]
   source = "git:github.com/Xonex5/mochi-wallpaper-plugin:main"
   ```

3. `mochi plugins install skwd` builds it (it needs Rust).
4. Add `"skwd"` to `modules`. The settings panel keeps its own copy of
   `modules` in `~/.config/mochi/changes.toml`, so add it there when that file
   has one. Then run `mochi reload`.

See `settings.toml` for the options.

## Spotify music player scenes

Wallpaper Engine scenes that show the song playing, like
[Rolling Loud [Music Player For Spotify]](https://steamcommunity.com/sharedfiles/filedetails/?id=2964987686),
don't fully work with skwd-wall 1.0.0-beta.29. The `spotify/` folder fixes
them with a patch to skwd-wall's renderer, `skwd-wall-vk` from
[skwd-paper](https://github.com/liixini/skwd-paper):

- **Album cover.** The renderer blocks network sockets, so it can't download
  Spotify's cover and the scene shows an empty square. The patched renderer
  reads covers from `~/.cache/skwd-paper/media-art`, and `skwd-media-art`, a
  small user service, downloads each new cover there with `playerctl` and
  `curl`. The colors taken from the cover then work too. It only fetches
  covers of the players in `SKWD_MEDIA_PLAYERS`, over https, from public
  host names, without following redirects, since a player's cover URL can
  point anywhere, a server on your network included.
- **Shader errors.** Some effects failed to compile and were left out:
  `pow()` between a float and a vector, and swizzles like `.zw` on a value
  the fragment shader declares smaller than the vertex shader does. The
  patch fixes the shader translator.
- **Player priority.** The renderer showed the first player that was
  playing, so a YouTube video in the browser took over the scene. With
  `SKWD_MEDIA_PLAYERS=spotifast,spotify`, the first of those players that is
  open wins, playing or paused. Other players show only when none of them
  is open.

To install it, you need `git`, Rust, `vulkan-headers`, `nasm`, `playerctl`
and `curl`:

```sh
./spotify/install.sh
```

The script clones skwd-paper at `v1.0.0-beta.29`, applies
`spotify/skwd-paper.patch`, builds `skwd-wall-vk` and installs it in
`~/.local/lib/skwd-paper-local`. It then installs and starts
`skwd-media-art.service`, adds a drop-in to `skwd-walld.service` that points
`SKWD_WALL_PAPER_VK` at the new renderer and sets `SKWD_MEDIA_PLAYERS`, and
restarts skwd-walld. Set `SKWD_MEDIA_PLAYERS` before running it to pick other
players, with the names after `org.mpris.MediaPlayer2.` in
`playerctl --list-all`.

Run it again after each skwd-paper-bin update. To undo it, delete
`~/.config/systemd/user/skwd-walld.service.d/local-renderer.conf`, run
`systemctl --user disable --now skwd-media-art` and restart skwd-walld.

## Actions

`mochi ipc skwd <action>`, for keybinds:

| Action | |
|---|---|
| `random [we\|video\|static\|any] [favourites] [output]` | A random wallpaper |
| `back`, `forward` `[output]` | Through the history |
| `next`, `prev` `[output]` | Through the playlist |
| `toggle`, `pause`, `resume` | Freeze animated wallpapers |
| `toggle-mute`, `mute`, `unmute`, `volume <0-100>` `[output]` | Wallpaper sound |
| `favourite [key]` | Toggle the favourite, the one showing by default |
| `apply <key> [output]` | A wallpaper by its key from `skwd-helm list` |
| `picker` | Open or close skwd-wall's picker |
| `refresh` | Read the library, the ratings and the screens again |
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

## License

MIT. `spotify/skwd-paper.patch` changes skwd-paper, which is MIT too.
