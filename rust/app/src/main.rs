use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use app::config::{self, Config};
use app::db::{self, Database, Pool};
use app::error::Result;
use app::import::{self, Source};
use app::model::{balance, holding, period, transfer};
use jiff::civil::Date;

const USAGE: &str = "\
Usage:
  app serve [FILE]                                      run the web server on this SQLite file, which is made if needed
  app health                                            ask the web server on this machine whether it works
  app backup OUT [FILE]                                 copy the database into the new file OUT, also while the app runs
  app import [--container NAME] [--database NAME] FILE   copy Postgres into a new SQLite file, then compare every value
  app check  [--container NAME] [--database NAME] FILE   compare an existing SQLite file with Postgres
  app holdings [--today DATE] FILE                       calculate the securities of all accounts, and count what changed
  app balances [--today DATE] FILE                       the same for the balances, which depend on the holdings
  app transfers FILE                                     find transactions that are transfers between accounts

The web server reads its settings from the environment, see README.md. Without FILE it uses DATABASE_PATH.
With - as OUT, the backup goes to the standard output, because the container has no program that could remove a file.

Postgres is only read. With --container, it is read inside that Docker container.
Otherwise psql runs here and uses PGHOST, PGUSER, PGPASSWORD and so on.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = if args == ["health"] {
        Config::from_env().and_then(|config| app::web::check_health(config.port))
    } else if let [command, out, file @ ..] = args.as_slice()
        && command == "backup"
        && file.len() <= 1
        && (out == "-" || !out.starts_with('-'))
        && let Some(file) = file
            .first()
            .map(PathBuf::from)
            .or_else(config::database_path)
    {
        backup(&file, out)
    } else if let [command, file] = args.as_slice()
        && command == "transfers"
        && !file.starts_with('-')
    {
        find_transfers(Path::new(file))
    } else if let Some((command, today, file)) = parse_calculation(args.iter().cloned()) {
        calculate(&command, &file, today)
    } else if let Some((command, source, file)) = parse(args.iter().cloned()) {
        run(&command, &source, &file)
    } else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: &str, source: &Source, file: &Path) -> Result<bool> {
    let report = match command {
        "serve" => {
            app::web::serve(file, Config::from_env()?)?;
            return Ok(true);
        }
        "import" => import::import(source, file)?,
        _ => import::check(source, file)?,
    };
    write!(io::stdout(), "{report}")?;
    if command == "import" && !report.passed() {
        eprintln!("The new file is kept as {}.unfinished", file.display());
    }
    Ok(report.passed())
}

fn calculate(command: &str, file: &Path, today: Date) -> Result<bool> {
    let db = Pool::new(Database::open(file)?);
    if command == "holdings" {
        writeln!(io::stdout(), "{}", holding::update_all(&db, today)?)?;
    } else {
        writeln!(io::stdout(), "{}", balance::update_all(&db, today)?)?;
    }
    Ok(true)
}

fn backup(file: &Path, out: &str) -> Result<bool> {
    if out != "-" {
        db::backup(file, Path::new(out))?;
        return Ok(true);
    }
    let name = format!(
        "backup-{}.sqlite3",
        app::auth::to_hex(&app::auth::random::<8>()?)
    );
    let path = std::env::temp_dir().join(name);
    db::backup(file, &path)?;
    // Without a name already, so that it is gone whatever happens to this program.
    let copy = File::open(&path);
    std::fs::remove_file(&path)?;
    io::copy(&mut copy?, &mut io::stdout())?;
    io::stdout().flush()?;
    Ok(true)
}

fn find_transfers(file: &Path) -> Result<bool> {
    let db = Pool::new(Database::open(file)?);
    let found = transfer::match_everywhere(&db)?;
    writeln!(io::stdout(), "{found} new transfers")?;
    Ok(true)
}

fn parse_calculation(mut args: impl Iterator<Item = String>) -> Option<(String, Date, PathBuf)> {
    let command = args
        .next()
        .filter(|command| matches!(command.as_str(), "holdings" | "balances"))?;
    let mut today = period::today(None);
    let mut file = args.next()?;
    if file == "--today" {
        today = args.next()?.parse().ok()?;
        file = args.next()?;
    }
    (args.next().is_none() && !file.starts_with('-')).then(|| (command, today, PathBuf::from(file)))
}

fn parse(mut args: impl Iterator<Item = String>) -> Option<(String, Source, PathBuf)> {
    let command = args
        .next()
        .filter(|command| matches!(command.as_str(), "serve" | "import" | "check"))?;
    let mut source = Source::default();
    let mut file = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            _ if command == "serve" && (file.is_some() || arg.starts_with('-')) => return None,
            "--container" => source.container = Some(args.next()?),
            "--database" => source.database = Some(args.next()?),
            option if option.starts_with('-') => return None,
            _ if file.is_none() => file = Some(PathBuf::from(arg)),
            _ => return None,
        }
    }
    if command == "serve" {
        file = file.or_else(config::database_path);
    }
    Some((command, source, file?))
}
