//! Reads Postgres through `psql`, one row at a time.
//!
//! `psql` runs as a separate process, so the app itself needs no Postgres client library. It also reaches a database
//! inside a container that publishes no port, like the live one. `COPY ... TO STDOUT` sends rows as they are read, so
//! neither `psql` nor this program ever holds a whole table.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::ops::Range;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};

use crate::error::{Error, Result};

const OPTIONS: &str =
    "-c default_transaction_read_only=on -c datestyle=ISO -c statement_timeout=600000";
const PSQL: &str =
    "psql --no-psqlrc --quiet --no-align --tuples-only --no-password --set=ON_ERROR_STOP=1";
/// Printed after the last row. Rows never contain it: `COPY` writes a backslash inside a value as two.
const END: &str = "\\!end";

/// Where the Postgres database is.
#[derive(Clone, Debug, Default)]
pub struct Source {
    /// A Docker container that runs Postgres. Without it, `psql` runs here and uses the usual `PG...` variables.
    pub container: Option<String>,
    /// Without it, the container's `POSTGRES_DB`, or the default of `psql`.
    pub database: Option<String>,
}

/// A read-only transaction. Everything read through it comes from the same moment.
pub struct Postgres {
    psql: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr: ChildStderr,
    line: String,
    row: Row,
    reading: bool,
}

impl Postgres {
    pub fn connect(source: &Source) -> Result<Self> {
        let mut command = match &source.container {
            Some(container) => {
                let mut command = Command::new("docker");
                command.args(["exec", "-i", "-e", "PGCLIENTENCODING=UTF8", "-e"]);
                command.arg(format!("PGOPTIONS={OPTIONS}"));
                command.args([container.as_str(), "sh", "-c"]);
                command.arg(format!(
                    r#"exec {PSQL} -U "$POSTGRES_USER" -d "${{1:-$POSTGRES_DB}}""#
                ));
                command.arg("sh");
                command.args(&source.database);
                command
            }
            None => {
                let mut words = PSQL.split(' ');
                let mut command = Command::new(words.next().unwrap_or_default());
                command.args(words);
                command
                    .env("PGCLIENTENCODING", "UTF8")
                    .env("PGOPTIONS", OPTIONS);
                if let Some(database) = &source.database {
                    command.args(["-d", database]);
                }
                command
            }
        };
        let mut psql = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| Error::from(error).at(command.get_program().display()))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (psql.stdin.take(), psql.stdout.take(), psql.stderr.take())
        else {
            return Err("cannot talk to psql".into());
        };
        let mut postgres = Self {
            psql,
            stdin: Some(stdin),
            stdout: BufReader::with_capacity(64 * 1024, stdout),
            stderr,
            line: String::new(),
            row: Row::default(),
            reading: false,
        };
        postgres.send("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;\n")?;
        Ok(postgres)
    }

    /// Starts a query. Its rows are read with `next_row`, to the end, before the next query starts.
    pub fn query(&mut self, sql: &str) -> Result<()> {
        if self.reading {
            return Err("the previous query was not read to the end".into());
        }
        self.send(&format!("COPY ({sql}) TO STDOUT;\n\\echo '\\{END}'\n"))?;
        self.reading = true;
        Ok(())
    }

    /// The next row, which stays available through `row`, or `None` after the last one.
    pub fn next_row(&mut self) -> Result<Option<&Row>> {
        if !self.reading {
            return Ok(None);
        }
        self.line.clear();
        self.stdout.read_line(&mut self.line)?;
        let Some(line) = self.line.strip_suffix('\n') else {
            return Err(self.failure()); // psql stopped before the end of the rows
        };
        if line == END {
            self.reading = false;
            return Ok(None);
        }
        self.row.parse(line)?;
        Ok(Some(&self.row))
    }

    pub fn row(&self) -> &Row {
        &self.row
    }

    fn send(&mut self, text: &str) -> Result<()> {
        let sent = match &mut self.stdin {
            Some(stdin) => stdin
                .write_all(text.as_bytes())
                .and_then(|()| stdin.flush()),
            None => Err(io::ErrorKind::BrokenPipe.into()),
        };
        sent.map_err(|_| self.failure())
    }

    /// Why `psql` stopped.
    fn failure(&mut self) -> Error {
        self.stdin = None;
        let mut message = Vec::new();
        let _ = self.stderr.read_to_end(&mut message);
        match String::from_utf8_lossy(&message).trim() {
            "" => "psql stopped without a message".into(),
            message => format!("psql: {message}").into(),
        }
    }
}

impl Drop for Postgres {
    /// Lets `psql` finish. Killing `docker exec` instead could leave it running inside the container.
    fn drop(&mut self) {
        self.stdin = None;
        let _ = io::copy(&mut self.stdout, &mut io::sink());
        let _ = self.psql.wait();
    }
}

/// One row as text. The buffers are reused for every row.
#[derive(Debug, Default)]
pub struct Row {
    text: String,
    cells: Vec<Option<Range<usize>>>,
}

impl Row {
    /// The value in a column, or `None` for NULL.
    pub fn get(&self, column: usize) -> Result<Option<&str>> {
        match self.cells.get(column) {
            Some(Some(range)) => Ok(self.text.get(range.clone())),
            Some(None) => Ok(None),
            None => Err("a row has fewer values than expected".into()),
        }
    }

    /// The value in a column that is never NULL.
    pub fn text(&self, column: usize) -> Result<&str> {
        self.get(column)?.ok_or_else(|| "unexpected NULL".into())
    }

    /// Reads the text format of `COPY`: tabs between values, `\N` for NULL, and escaped special characters.
    fn parse(&mut self, line: &str) -> Result<()> {
        self.text.clear();
        self.cells.clear();
        for value in line.split('\t') {
            if value == "\\N" {
                self.cells.push(None);
                continue;
            }
            let start = self.text.len();
            let mut parts = value.split('\\');
            self.text.push_str(parts.next().unwrap_or_default());
            while let Some(part) = parts.next() {
                let mut rest = part.chars();
                match rest.next() {
                    Some('b') => self.text.push('\u{8}'),
                    Some('f') => self.text.push('\u{c}'),
                    Some('n') => self.text.push('\n'),
                    Some('r') => self.text.push('\r'),
                    Some('t') => self.text.push('\t'),
                    Some('v') => self.text.push('\u{b}'),
                    // Two backslashes: the part between them is empty, and the next part is normal text.
                    None => {
                        self.text.push('\\');
                        rest = parts.next().ok_or("unreadable text from COPY")?.chars();
                    }
                    Some(_) => return Err("unreadable text from COPY".into()),
                }
                self.text.push_str(rest.as_str());
            }
            self.cells.push(Some(start..self.text.len()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Vec<Option<String>>> {
        let mut row = Row::default();
        row.parse(line)?;
        (0..row.cells.len())
            .map(|column| Ok(row.get(column)?.map(str::to_owned)))
            .collect()
    }

    #[test]
    fn reads_the_copy_format() {
        let row =
            parse("plain\t\\N\t\t\\\\N\ta\\tb\\nc\\rd\\be\\ff\\vg\tC:\\\\new\\\\\\\\\\n\té漢😀")
                .unwrap();
        let expected = [
            Some("plain"),
            None,
            Some(""),
            Some("\\N"),
            Some("a\tb\nc\rd\u{8}e\u{c}f\u{b}g"),
            Some("C:\\new\\\\\n"),
            Some("é漢😀"),
        ];
        assert_eq!(row, expected.map(|value| value.map(str::to_owned)));
        assert_eq!(parse("").unwrap(), [Some(String::new())]);
        for broken in ["\\x41", "\\.", "end\\"] {
            assert!(parse(broken).is_err(), "{broken}");
        }
    }

    #[test]
    fn a_missing_container_is_an_error() {
        let source = Source {
            container: Some("no-such-container".into()),
            database: None,
        };
        let result = Postgres::connect(&source).and_then(|mut postgres| {
            postgres.query("SELECT 1")?;
            postgres.next_row().map(|_| ())
        });
        assert!(result.is_err());
    }
}
