# Runout

A record player for your Windows desktop. Runout replaces your wallpaper with a warm, realistic room where the record turns while your music plays, with the current album cover on the stand and on the label.

![The evening room: a lit lamp, a turntable, the current cover on a stand and a stack of played records](docs/images/evening.jpg)

## Scenes

| Daylight | Turntable |
|---|---|
| ![The same room in daylight, with sun through the blinds](docs/images/day.jpg) | ![A classic silver turntable seen from above](docs/images/turntable.jpg) |

Both rooms come in three views: wide, middle and close.

| Middle | Close |
|---|---|
| ![The evening room, middle view](docs/images/mid.jpg) | ![The daylight room, close view](docs/images/close.jpg) |

You can also hide the background, so the record player stands in front of your own wallpaper:

![The record player without the room, in front of a plain wallpaper](docs/images/no-background.jpg)

The covers in these pictures are made up.

## What it does

- Turns the record only while music plays, and keeps it turning between songs.
- Shows the cover, title and artist of the current song.
- In the rooms, stacks up to five earlier covers on the desk, each one once. The stack starts empty and is forgotten when you close Runout.
- Slowly shifts the light while the record turns.
- Respects Windows settings: Energy Saver keeps the light still, and turning off animation effects keeps the record still too.
- Can show your own photo in the frame on the wall, in the wide and middle views.
- Sits behind your desktop icons.
- Stops drawing while windows cover the whole desktop.
- Lives in the tray, next to the clock. The installed version can start with Windows.

![The settings window](docs/images/settings.png)

## Players

Runout picks the player by itself, or you can choose one in the settings:

- **Spotifast**, a desktop music player, read through its `now-playing` command. You don't need it if you use another player.
- **Windows media**: other apps that tell Windows what they are playing. Web browsers are left out, so that videos don't take over the record. Music played in a browser tab does not show up.

It needs no account, login or API key.

## Privacy

No telemetry. Runout goes online only to fetch a cover, and only when the player gives a web address instead of the picture.

## Performance

Measured on a Ryzen 5 7535HS with Radeon 660M graphics, at 1920x1200:

| | Processor (all cores = 100%) | Memory |
|---|---|---|
| Playing | 0.9% | 278 MB |
| Paused | 0.01% | 212 MB |
| Desktop covered | 0.01% | 132 MB |

The paused and covered numbers are from an earlier build. Memory can rise to about 570 MB for a moment while you switch rooms.

## Build and install

There is no ready-made download yet, so you build it yourself. You need Windows 11, an up-to-date [Rust](https://rustup.rs) (1.88 or later, run `rustup update` if unsure) with the Visual Studio C++ build tools, and about 4 GB of free space. The rooms are already rendered and included, so you don't need Blender.

```powershell
cargo run --release -p runout
```

The terminal stays busy while Runout runs. Quit it from the tray icon, or from a second terminal in the same folder:

```powershell
.\target\release\runout.exe --quit
```

To make an installer, build Runout and then compile the script with [Inno Setup 6](https://jrsoftware.org/isinfo.php):

```powershell
cargo build --release -p runout
& "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe" installer\runout.iss
```

If Inno Setup is installed for all users, its folder is `C:\Program Files (x86)\Inno Setup 6` instead. The installer lands in `dist\Runout-Setup.exe`. It installs for you only, needs no administrator, and takes about 300 MB. After that, search for Runout in the Start menu.

## How it is made

| Folder | What is in it |
|---|---|
| `crates/app` | The app itself: settings window, tray icon, covers |
| `crates/desktop` | The window behind the desktop icons |
| `crates/players` | Reads Spotifast and Windows media sessions |
| `crates/scene` | Draws the rooms, using `wgpu` on DirectX 12 |
| `crates/snow` | Prototype of the snow, not in the app yet |
| `art` | Python scripts that build and render the rooms in Blender |
| `assets` | The rendered rooms, with their [file formats](assets/FORMATS.md) |

Each light in a room is rendered separately, and Runout mixes them live. That is how the light can change and fall on any cover.

To run the tests:

```powershell
cargo test --release
```

## Not finished yet

- Snow that settles on the taskbar and window tops
- Synced lyrics
- Choosing which monitors to use. Runout now draws on all of them, but this has only been tested with one.
- Pausing while the PC is locked or the screen is off

## Credits

Inspired by [Vinyl for Mac](https://www.vinylformac.com/). Runout is a separate project and is not connected to it. All models, textures and artwork here are original.
