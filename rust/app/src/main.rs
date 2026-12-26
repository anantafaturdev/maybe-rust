use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use app::config::{self, Config};
use app::db::{Database, Pool};
use app::error::Result;
use app::import::{self, Source};
use app::model::{balance, period};
use jiff::civil::Date;

const USAGE: &str = "\
Usage:
  app serve [FILE]                                      run the web server on this SQLite file, which is made if needed
  app health                                            ask the web server on this machine whether it works
  app import [--container NAME] [--database NAME] FILE   copy Postgres into a new SQLite file, then compare every value
  app check  [--container NAME] [--database NAME] FILE   compare an existing SQLite file with Postgres
  app balances [--today DATE] FILE                       calculate the balances of all accounts, and count what changed

The web server reads its settings from the environment, see README.md. Without FILE it uses DATABASE_PATH.

Postgres is only read. With --container, it is read inside that Docker container.
Otherwise psql runs here and uses PGHOST, PGUSER, PGPASSWORD and so on.
";

fn main() -> ExitCode {
    let result = if std::env::args().skip(1).eq(["health"]) {
        Config::from_env().and_then(|config| app::web::check_health(config.port))
    } else if let Some((today, file)) = parse_balances(std::env::args().skip(1)) {
        calculate(&file, today)
    } else if let Some((command, source, file)) = parse(std::env::args().skip(1)) {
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

fn calculate(file: &Path, today: Date) -> Result<bool> {
    let db = Pool::new(Database::open(file)?);
    let changes = balance::update_all(&db, today, false)?;
    writeln!(io::stdout(), "{changes}")?;
    Ok(true)
}

fn parse_balances(mut args: impl Iterator<Item = String>) -> Option<(Date, PathBuf)> {
    args.next().filter(|command| command == "balances")?;
    let mut today = period::today(None);
    let mut file = args.next()?;
    if file == "--today" {
        today = args.next()?.parse().ok()?;
        file = args.next()?;
    }
    (args.next().is_none() && !file.starts_with('-')).then(|| (today, PathBuf::from(file)))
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
