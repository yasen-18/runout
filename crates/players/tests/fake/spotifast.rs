//! Pretends to be `spotifast.exe` for the tests.
//!
//! The file next to the exe with the extension `mode` says how `now-playing` behaves, so a test
//! can change it while things are running. Every call is logged to the `calls` file.
//! Started with `serve`, it only stays alive, like the real app's window process.

use std::fs::OpenOptions;
use std::io::Write;
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TRACK: &str = "\tGlass Harbour\tThe Invented\tNowhere\t61500\t203000\t65\toff\toff";
const EXTRAS: &str = "\thttps://example.invalid/a.jpg\tno\tDesk";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["serve"] {
        // Long enough for any test; short enough not to linger if a test dies.
        sleep(Duration::from_secs(20));
        return;
    }
    let exe = std::env::current_exe().expect("own path");
    let mode = std::fs::read_to_string(exe.with_extension("mode")).unwrap_or_default();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["now-playing", "--raw"] => {}
        ["play-pause"] => {
            log("play-pause");
            let other = if mode == "playing" {
                "paused"
            } else {
                "playing"
            };
            std::fs::write(exe.with_extension("mode"), other).expect("write mode");
            return;
        }
        [word @ ("next" | "previous")] => return log(word),
        ["seek-to", seconds] => {
            // Words in the log have no spaces.
            log(&format!("seek-to:{seconds}"));
            let position = seconds.parse::<u64>().expect("whole seconds") * 1000;
            std::fs::write(exe.with_extension("position"), position.to_string()).expect("write");
            return;
        }
        _ => std::process::exit(64),
    }
    log("start");
    // Where it was last told to go, if it was.
    let position = std::fs::read_to_string(exe.with_extension("position"));
    let track = position.map_or(TRACK.into(), |position| TRACK.replace("61500", &position));
    match mode.trim() {
        "playing" => print(&format!("playing{track}{EXTRAS}\n")),
        "paused" => print(&format!("paused{track}{EXTRAS}\n")),
        // Whatever the `tsv` file next to the exe says, for trying the app by hand.
        "file" => write(&std::fs::read(exe.with_extension("tsv")).unwrap_or_default()),
        "stopped" => print("stopped\n"),
        "nine" => print(&format!("playing{TRACK}\n")),
        "fourteen" => print(&format!("playing{TRACK}{EXTRAS}\tnew\tnewer\n")),
        "unicode" => {
            print("playing\tСтъклен 港 🎧\tИзмислени\tÑowhere\t1\t2\t3\toff\toff\t\tyes\tБюро\n")
        }
        "slow" => {
            sleep(Duration::from_millis(700));
            print(&format!("playing{TRACK}{EXTRAS}\n"));
        }
        "hanging" => sleep(Duration::from_secs(15)),
        "garbage" => print("<html>not a player</html>\n"),
        "bytes" => write(&[0xff, 0xfe, 0x00, 0x09, 0xc3]),
        "flood" => write(&vec![b'a'; 1024 * 1024]),
        _ => std::process::exit(1),
    }
    log("end");
}

fn print(text: &str) {
    write(text.as_bytes());
}

fn write(bytes: &[u8]) {
    // The reader is allowed to hang up early.
    let _ = std::io::stdout().write_all(bytes);
}

fn log(what: &str) {
    let exe = std::env::current_exe().expect("own path");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(exe.with_extension("calls"))
        .expect("open log");
    writeln!(file, "{what} {}", now.as_millis()).expect("write log");
}
