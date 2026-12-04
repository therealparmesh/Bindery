use crate::{Result, flag, pop_value};
use calibre_catalogue::export::Options;
use std::{collections::BTreeSet, path::PathBuf};
pub const HELP: &str = "\
Usage: calibredb export [options] ids

Export selected books, cover images, OPF metadata and additional files.
Use comma-separated IDs or ranges, for example 1,4-7 (4 through 6).

  --all                    Export every book
  --to-dir FOLDER          Destination (default: current directory)
  --template TEMPLATE      Default: {author_sort}/{title}/{title} - {authors}
  --single-dir             Use just the last component of the template
  --formats FORMATS        Comma-separated formats, or all (default)
  --dont-update-metadata   Preserve the original book bytes
  --dont-write-opf         Omit the OPF metadata file
  --dont-save-cover        Omit the cover file
  --dont-save-extra-files  Omit additional files
  --dont-asciiize          Keep Unicode filenames
  --to-lowercase           Lowercase filenames
  --replace-whitespace     Replace whitespace with underscores
  --timefmt FORMAT         Date formatting (default: %b, %Y)
  --progress               Show how many books have been exported
";
pub struct Command {
    pub options: Options,
    pub out: PathBuf,
    pub all: bool,
    selections: Vec<String>,
    progress: bool,
}
impl Command {
    pub fn parse(mut args: Vec<String>) -> Result<Self> {
        let defaults = Options::default();
        let options = Options {
            template: pop_value(&mut args, &["--template"])?.unwrap_or(defaults.template),
            formats: pop_value(&mut args, &["--formats"])?.unwrap_or(defaults.formats),
            timefmt: pop_value(&mut args, &["--timefmt"])?.unwrap_or(defaults.timefmt),
            single_dir: flag(&mut args, &["--single-dir"]),
            asciiize: !flag(&mut args, &["--dont-asciiize"]),
            lowercase: flag(&mut args, &["--to-lowercase"]),
            underscores: flag(&mut args, &["--replace-whitespace"]),
            update: !flag(&mut args, &["--dont-update-metadata"]),
            cover: !flag(&mut args, &["--dont-save-cover"]),
            opf: !flag(&mut args, &["--dont-write-opf"]),
            extra_files: !flag(&mut args, &["--dont-save-extra-files"]),
        };
        let directory = pop_value(&mut args, &["--to-dir"])?.unwrap_or_else(|| ".".into());
        let out = if let Some(tail) = directory.strip_prefix("~/") {
            dirs::home_dir().ok_or("No home directory")?.join(tail)
        } else {
            PathBuf::from(directory)
        };
        let all = flag(&mut args, &["--all"]);
        let progress = flag(&mut args, &["--progress"]);
        if args.iter().any(|v| v.starts_with('-')) {
            return Err("Unknown export option".into());
        }
        if args.is_empty() && !all {
            return Err("You must specify some ids or the --all option".into());
        }
        Ok(Self {
            options,
            out,
            all,
            progress,
            selections: args,
        })
    }
    pub fn ids(&self, available: impl IntoIterator<Item = i64>) -> Result<Vec<i64>> {
        if self.all {
            return Ok(available.into_iter().collect());
        }
        let available: BTreeSet<_> = available.into_iter().collect();
        let mut ids = BTreeSet::new();
        for entry in self.selections.iter().flat_map(|v| v.split(',')) {
            if let Some((from, to)) = entry.split_once('-') {
                let from: i64 = from.trim().parse()?;
                let to: i64 = to.trim().parse()?;
                if from >= to {
                    continue;
                }
                let mut expected = from;
                for &id in available.range(from..to) {
                    if expected != id {
                        return Err(format!("Unknown book {expected}").into());
                    }
                    ids.insert(id);
                    expected = id + 1;
                }
                if expected != to {
                    return Err(format!("Unknown book {expected}").into());
                }
            } else {
                let id = entry.trim().parse()?;
                if !available.contains(&id) {
                    return Err(format!("Unknown book {id}").into());
                }
                ids.insert(id);
            }
        }
        Ok(ids.into_iter().collect())
    }
    pub fn progress(&self, done: usize, total: usize) {
        if self.progress {
            println!("{:.1}% [{done}/{total}]", 100. * done as f64 / total as f64);
        }
    }
}
