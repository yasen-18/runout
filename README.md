# Runout

A record player for your Windows desktop. Runout replaces your wallpaper with a warm, realistic room where the record turns while your music plays, with the current album cover on the stand and on the label.

![The evening room: a lit lamp, a turntable, the current cover on a stand and a stack of played records](docs/images/evening.jpg)

## Download

**[Download Runout-Setup.exe](https://github.com/yasen-18/runout/releases/latest/download/Runout-Setup.exe)** (about 420 MB, Windows 11, 64-bit)

1. Open the file. The installer is not signed, so Windows may say "Windows protected your PC". Choose **More info**, then **Run anyway**.
2. Play some music.
3. To change the room or anything else, click the record icon next to the clock, or search for Runout in the Start menu.

It installs for you only and needs no administrator. Remove it like any other app, under Settings > Apps.

## Scenes

| Daylight | Turntable |
|---|---|
| ![The same room in daylight, with sun through the blinds](docs/images/day.jpg) | ![A classic silver turntable seen from above](docs/images/turntable.jpg) |

Runout can switch between daylight and evening by itself, about when the sun rises and sets where you are. It works that out from your clock, time zone and Windows region, without going online. Choose **By time of day** in the settings. New installations start with it.

Both rooms come in three views: wide, middle and close.

| Middle | Close |
|---|---|
| ![The evening room, middle view](docs/images/mid.jpg) | ![The daylight room, close view](docs/images/close.jpg) |

You can also hide the background, so the record player stands in front of your own wallpaper:

![The record player without the room, in front of a plain wallpaper](docs/images/no-background.jpg)

The covers and lyrics in these pictures are made up.

## Controls

The things on the desktop work:

| Do this | And this happens |
|---|---|
| Drag the knob on the record player, or turn the mouse wheel over it | The volume of Windows changes. The knob also follows when you change the volume elsewhere. |
| Hold the record and spin it | You move through the song, forwards or back: one turn is 15 seconds. The time is shown below the title, unless you have switched the title off, and the music jumps there when you let go. |
| Click the record, or the start button of the silver turntable | Play or pause |
| Click the cover on the stand | Next song |
| Click the stack of covers | Previous song |
| Click the lamp in the evening room | Its light goes off or on |

Desktop icons come first: where an icon lies over one of these, you get the icon. You can switch all of this off in the settings, with **Click and turn things on the desktop**.

## Lyrics

Runout can show the words in big letters behind the record player, in time with the music:

![The daylight room with large, see-through lyrics behind the cover, the lamp and the record player](docs/images/lyrics-day.jpg)

They are off until you turn them on, in the settings or with a right-click on the tray icon. You can change:

- the text size, from a fifth to twice the usual
- how transparent it is
- how far it leans back or forward
- where it sits, left or right and up or down
- the colour: light, dark, or whichever suits the room
- whether the lines before and after are shown too
- the timing, up to three seconds earlier or later

The lyrics come from [LRCLIB](https://lrclib.net), a free collection that needs no account. If it has no timed lyrics for a song, nothing is shown. The same goes for instrumental versions and for songs without an artist's name.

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

- **Spotify**, its own app for Windows. Spotify in a browser does not show up.
- **Spotifast**, a desktop music player, read through its `now-playing` command. You don't need it if you use another player.
- **Windows media**: any app that tells Windows what it is playing, Spotify included. Web browsers are left out, so that videos don't take over the record. Music played in a browser tab does not show up.

Runout itself needs no account, login or API key.

## Privacy

No telemetry. Runout goes online for two things only:

- To fetch a cover, when the player gives a web address instead of the picture.
- To look up lyrics, if you turn them on. It then sends the song's title, artist, album and length to lrclib.net.

For the controls, Runout watches the mouse while the desktop can be seen. It only looks at whether the pointer is on one of the things in the room. Where the pointer goes is not saved, and nothing about it is sent. It does not watch while windows cover the desktop or while the controls are off.

Runout keeps a small log on your PC to help find problems, `%LOCALAPPDATA%\Runout\log.txt`. It also notes when you play, pause, skip or spin with the controls. It is never sent anywhere.

## Performance

Measured on a Ryzen 5 7535HS with Radeon 660M graphics, at 1920x1200:

| | Processor (all cores = 100%) | Memory |
|---|---|---|
| Playing | 1.5% | 229 MB |
| Paused | 0.01% | 212 MB |
| Desktop covered | 0.02% | 163 MB |

These are from version 0.3.0, a minute each, while the PC was in use. Version 0.2.2, measured at the same time as 0.3.0, needed as much, and 0.3.1 needs about the same while playing. Playing also takes about 15% of this small graphics chip. In earlier measurements, lyrics added about 0.2% to the processor, and memory rose to about 570 MB for a moment while switching rooms.

## Build it yourself

You need Windows 11, an up-to-date [Rust](https://rustup.rs) (1.90 or later, run `rustup update` if unsure) with the Visual Studio C++ build tools, and about 4 GB of free space. The rooms are already rendered and included, so you don't need Blender.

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

If Inno Setup is installed for all users, its folder is `C:\Program Files (x86)\Inno Setup 6` instead. The installer lands in `dist\Runout-Setup.exe`.

## How it is made

| Folder | What is in it |
|---|---|
| `crates/app` | The app itself: settings window, tray icon, covers, lyrics, volume |
| `crates/desktop` | The window behind the desktop icons, and the mouse on the desktop |
| `crates/players` | Reads and controls Spotify, Spotifast and Windows media sessions |
| `crates/scene` | Draws the rooms, using `wgpu` on DirectX 12 |
| `art` | Python scripts that build and render the rooms in Blender |
| `assets` | The rendered rooms, with their [file formats](assets/FORMATS.md) |

Each light in a room is rendered separately, and Runout mixes them live. That is how the light can change and fall on any cover.

To run the tests:

```powershell
cargo test --release
```

## Not finished yet

- Choosing which monitors to use. Runout now draws on all of them, but this has only been tested with one.
- Pausing while the PC is locked or the screen is off
- Spotify's own app has only been tested with a stand-in. Please [open an issue](https://github.com/yasen-18/runout/issues) if a cover or a control is wrong.

## Credits

Inspired by [Vinyl for Mac](https://www.vinylformac.com/). Runout is a separate project and is not connected to it. All models, textures and artwork here are original.
