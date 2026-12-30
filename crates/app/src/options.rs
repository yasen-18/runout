//! The command line.

use std::path::PathBuf;

pub const HELP: &str = "\
runout                 show what is playing on the desktop until told to stop
                       started again, it opens the settings of the running one
runout --quit          stop the running one

  --seconds N          stop after N seconds
  --stats              print processor use, memory and frames each second
  --draw-when-covered  keep drawing while windows hide the desktop, for measuring
  --spotifast PATH     use this spotifast.exe
  --at-sign-in         never open a window, used when Windows starts it

For tests:
  --settings PATH      use this settings file, and keep the log beside it
  --instance NAME      do not count as the usual copy
  --no-room            only the icon and the settings window, nothing on the desktop
  --open               open the settings window
  --picture PATH       draw the settings window with invented music into a PNG file
  --scale PERCENT      the picture's scale";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub quit: bool,
    pub help: bool,
    pub seconds: Option<u32>,
    pub stats: bool,
    pub draw_when_covered: bool,
    pub spotifast: Option<PathBuf>,
    pub at_sign_in: bool,
    pub settings: Option<PathBuf>,
    pub instance: Option<String>,
    pub no_room: bool,
    pub open: bool,
    pub picture: Option<PathBuf>,
    pub scale: Option<u32>,
}

impl Options {
    /// Whether this is how the user starts the program. Measuring and tests must not open a window
    /// of the copy that is running.
    pub fn is_plain(&self) -> bool {
        let plain = Self {
            instance: self.instance.clone(),
            ..Self::default()
        };
        *self == plain
    }
}

pub fn parse(mut words: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    while let Some(word) = words.next() {
        let mut value = || words.next().ok_or(format!("{word} needs a value"));
        match word.as_str() {
            "--quit" => options.quit = true,
            "--help" | "-h" => options.help = true,
            "--stats" => options.stats = true,
            "--draw-when-covered" => options.draw_when_covered = true,
            "--at-sign-in" => options.at_sign_in = true,
            "--no-room" => options.no_room = true,
            "--open" => options.open = true,
            "--settings" => options.settings = Some(value()?.into()),
            "--instance" => options.instance = Some(value()?),
            "--picture" => options.picture = Some(value()?.into()),
            "--scale" => options.scale = Some(whole_number(&word, &value()?)?),
            "--spotifast" => options.spotifast = Some(value()?.into()),
            "--seconds" => options.seconds = Some(whole_number(&word, &value()?)?),
            _ => return Err(format!("unknown option {word}\n\n{HELP}")),
        }
    }
    Ok(options)
}

fn whole_number(option: &str, value: &str) -> Result<u32, String> {
    let number = value.parse().ok().filter(|number| *number > 0);
    number.ok_or(format!("{option} needs a whole number above 0"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Result<Options, String> {
        parse(line.split_whitespace().map(String::from))
    }

    #[test]
    fn reads_every_option() {
        assert_eq!(parsed(""), Ok(Options::default()));
        assert_eq!(
            parsed("--seconds 14 --stats --draw-when-covered --spotifast C:\\a.exe"),
            Ok(Options {
                seconds: Some(14),
                stats: true,
                draw_when_covered: true,
                spotifast: Some("C:\\a.exe".into()),
                ..Options::default()
            })
        );
        assert_eq!(
            parsed("--settings s.json --instance T --no-room --open --picture p.png --scale 150"),
            Ok(Options {
                settings: Some("s.json".into()),
                instance: Some("T".into()),
                no_room: true,
                open: true,
                picture: Some("p.png".into()),
                scale: Some(150),
                ..Options::default()
            })
        );
        assert!(parsed("--quit").is_ok_and(|options| options.quit));
    }

    #[test]
    fn only_a_plain_start_opens_the_running_copys_window() {
        let is_plain = |line| parsed(line).is_ok_and(|options| options.is_plain());
        assert!(is_plain("") && is_plain("--instance T"));
        for line in [
            "--at-sign-in",
            "--seconds 5",
            "--stats",
            "--settings s.json",
        ] {
            assert!(!is_plain(line), "{line}");
        }
    }

    #[test]
    fn mistakes_are_named() {
        for line in [
            "--seconds",
            "--seconds x",
            "--seconds 0",
            "--seconds -1",
            "--scale 0",
            "--sec 3",
            "3",
        ] {
            assert!(parsed(line).is_err(), "{line}");
        }
    }
}
