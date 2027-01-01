//! Pretends to be Spotify's app for the tests: a media session with invented music, a cover like
//! Spotify's, and buttons that work. Windows knows it by the name of its file, so a copy called
//! `Spotify.exe` counts as Spotify. Every button pressed is printed. Ends when its input does.

use std::cell::Cell;
use std::io::Read;

use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs,
    SystemMediaTransportControls, SystemMediaTransportControlsButton as Button,
    SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties as Timeline,
};
use windows::Storage::Streams::{
    DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference,
};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::WinRT::{
    ISystemMediaTransportControlsInterop, RO_INIT_SINGLETHREADED, RoInitialize,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, WINDOW_EX_STYLE,
    WM_APP, WM_QUIT, WS_OVERLAPPEDWINDOW,
};
use windows::core::{HSTRING, Ref, Result, factory, w};

const SONGS: [&str; 3] = ["Glass Harbour", "Second Tide", "Low Lantern"];
/// Where its time begins and ends, in seconds. Nothing says that it has to begin at zero.
const TIME: (i64, i64) = (5, 205);
/// What it is told to do comes as one of these: a button, or a second to go to.
const PRESSED: u32 = WM_APP;
const SOUGHT: u32 = WM_APP + 1;

fn main() -> Result<()> {
    // SAFETY: plain calls on a thread of our own with valid arguments. The window is never shown.
    let (window, thread) = unsafe {
        RoInitialize(RO_INIT_SINGLETHREADED)?;
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Runout test player"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            10,
            10,
            None,
            None,
            None,
            None,
        )?;
        (window, GetCurrentThreadId())
    };
    let interop = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
    // SAFETY: the window is ours and lives until the end.
    let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(window)? };
    controls.SetIsEnabled(true)?;
    controls.SetIsPlayEnabled(true)?;
    controls.SetIsPauseEnabled(true)?;
    controls.SetIsNextEnabled(true)?;
    controls.SetIsPreviousEnabled(true)?;
    let post = move |message, number| {
        // SAFETY: carries a number, and the thread exists as long as the program.
        let _ = unsafe { PostThreadMessageW(thread, message, WPARAM(number), LPARAM(0)) };
    };
    controls.ButtonPressed(&TypedEventHandler::new(
        move |_, pressed: Ref<'_, SystemMediaTransportControlsButtonPressedEventArgs>| {
            post(PRESSED, pressed.ok()?.Button()?.0 as usize);
            Ok(())
        },
    ))?;
    controls.PlaybackPositionChangeRequested(&TypedEventHandler::new(
        move |_, asked: Ref<'_, PlaybackPositionChangeRequestedEventArgs>| {
            let position = asked.ok()?.RequestedPlaybackPosition()?;
            post(SOUGHT, (position.Duration / TICKS) as usize);
            Ok(())
        },
    ))?;
    std::thread::spawn(move || {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        post(WM_QUIT, 0);
    });

    let song = Cell::new(0);
    show(&controls, SONGS[0], MediaPlaybackStatus::Playing)?;
    go_to(&controls, TIME.0)?;
    println!("ready");
    let mut message = MSG::default();
    // SAFETY: `message` is a valid out-parameter and filled before it is used.
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        if message.message == SOUGHT && message.hwnd.is_invalid() {
            println!("seek {}", message.wParam.0);
            go_to(&controls, message.wParam.0 as i64)?;
            continue;
        }
        if message.message != PRESSED || !message.hwnd.is_invalid() {
            // SAFETY: as above.
            unsafe { DispatchMessageW(&message) };
            continue;
        }
        let mut status = controls.PlaybackStatus()?;
        match Button(message.wParam.0 as i32) {
            Button::Play => {
                status = MediaPlaybackStatus::Playing;
                println!("play");
            }
            Button::Pause => {
                status = MediaPlaybackStatus::Paused;
                println!("pause");
            }
            Button::Next => {
                song.set((song.get() + 1) % SONGS.len());
                println!("next");
            }
            Button::Previous => {
                song.set((song.get() + SONGS.len() - 1) % SONGS.len());
                println!("previous");
            }
            _ => {}
        }
        show(&controls, SONGS[song.get()], status)?;
    }
    Ok(())
}

/// Windows counts time in steps of 100 ns.
const TICKS: i64 = 10_000_000;

fn go_to(controls: &SystemMediaTransportControls, second: i64) -> Result<()> {
    let at = |second| TimeSpan {
        Duration: second * TICKS,
    };
    let timeline = Timeline::new()?;
    timeline.SetStartTime(at(TIME.0))?;
    timeline.SetMinSeekTime(at(TIME.0))?;
    timeline.SetPosition(at(second))?;
    timeline.SetMaxSeekTime(at(TIME.1))?;
    timeline.SetEndTime(at(TIME.1))?;
    controls.UpdateTimelineProperties(&timeline)
}

fn show(
    controls: &SystemMediaTransportControls,
    title: &str,
    status: MediaPlaybackStatus,
) -> Result<()> {
    let display = controls.DisplayUpdater()?;
    display.SetType(MediaPlaybackType::Music)?;
    let music = display.MusicProperties()?;
    music.SetTitle(&HSTRING::from(title))?;
    music.SetArtist(&HSTRING::from("The Invented"))?;
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(&cover())?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    display.SetThumbnail(&RandomAccessStreamReference::CreateFromStream(&stream)?)?;
    display.Update()?;
    controls.SetPlaybackStatus(status)
}

/// A bitmap file: 300 x 300, clear, with a blue cover of 234 at the top and a green bar below.
fn cover() -> Vec<u8> {
    const SIDE: usize = 300;
    let mut file = b"BM".to_vec();
    let numbers = |file: &mut Vec<u8>, values: &[u32]| {
        file.extend(values.iter().flat_map(|value| value.to_le_bytes()));
    };
    let header = 14 + 108;
    numbers(
        &mut file,
        &[(header + SIDE * SIDE * 4) as u32, 0, header as u32],
    );
    // Version 4, as only that has room for how clear each pixel is.
    numbers(&mut file, &[108, SIDE as u32, SIDE as u32]);
    file.extend([1, 0, 32, 0]);
    numbers(&mut file, &[3, 0, 0, 0, 0, 0]);
    numbers(
        &mut file,
        &[0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000],
    );
    file.extend(b"BGRs");
    file.resize(header, 0);
    // The lowest row comes first.
    for y in (0..SIDE).rev() {
        for x in 0..SIDE {
            file.extend(match (x, y) {
                (33..267, 0..234) => [200, (x / 2) as u8, (y / 2) as u8, 255],
                (100..200, 255..275) => [96, 215, 30, 255],
                _ => [0; 4],
            });
        }
    }
    file
}
