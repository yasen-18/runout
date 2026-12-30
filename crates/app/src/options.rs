//! The command line.

use std::path::PathBuf;

pub const HELP: &str = "\
runout                 show what is playing on the desktop until told to stop
runout --quit          stop the running one

  --seconds N          stop after N seconds
  --stats              print processor use, memory and frames each second
  --draw-when-covered  keep drawing while windows hide the desktop, for measuring
  --spotifast PATH     use this spotifast.exe";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub quit: bool,
    pub help: bool,
    pub seconds: Option<u32>,
    pub stats: bool,
    pub draw_when_covered: bool,
    pub spotifast: Option<PathBuf>,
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
            "--spotifast" => options.spotifast = Some(value()?.into()),
            "--seconds" => {
                let seconds = value()?.parse().ok().filter(|seconds| *seconds > 0);
                options.seconds = Some(seconds.ok_or("--seconds needs a whole number above 0")?);
            }
            _ => return Err(format!("unknown option {word}\n\n{HELP}")),
        }
    }
    Ok(options)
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
        assert!(parsed("--quit").is_ok_and(|options| options.quit));
    }

    #[test]
    fn mistakes_are_named() {
        for line in [
            "--seconds",
            "--seconds x",
            "--seconds 0",
            "--seconds -1",
            "--sec 3",
            "3",
        ] {
            assert!(parsed(line).is_err(), "{line}");
        }
    }
}
