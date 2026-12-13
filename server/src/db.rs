//! A database for resources, with oxmysql's surface (`MySQL.query`, `.await`, `exports.oxmysql`, mysql-async's
//! `MySQL.Async` / `MySQL.Sync`): ESX- and QBCore-style resources keep their players, money and items in SQL.
//! VI:MP's is SQLite, in one file beside server.cfg (`vimp_sql`, default `vimp.sqlite3`), so a server needs no
//! database server. SQL that only MySQL speaks (ENGINE=, some functions) does not run here; most queries do.
//!
//! One thread owns the connection; resources hand it jobs (`submit`) and the runtime takes the answers each tick
//! (`poll`), so a slow query never holds the server's tick. Limits: a job runs at most `timeout` (then it is
//! interrupted), returns at most MAX_ROWS rows, a resource has at most MAX_PENDING jobs waiting, and ATTACH (which
//! could make or open files anywhere) is refused. Parameters: `?` in order, and `@name`, `:name`, `$name` by name.
//!
//! The design (a worker thread, limits, ATTACH refused) comes from SixM's database for resources; written for VI:MP.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rusqlite::hooks::{AuthAction, Authorization};
use rusqlite::types::ValueRef;
use rusqlite::Connection;

/// The most rows one job returns (past it the job fails: page your query).
pub const MAX_ROWS: usize = 10_000;
/// The most jobs one resource may have waiting.
pub const MAX_PENDING: usize = 64;
/// The longest a job may run.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

/// What a job wants back (oxmysql's functions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Rows (a SELECT), or { affectedRows, insertId } for anything else.
    Query,
    /// The first row, or nil.
    Single,
    /// The first column of the first row, or nil.
    Scalar,
    /// The new row's id.
    Insert,
    /// Rows changed.
    Update,
    /// Rows; a single row as it is; a single value as it is (oxmysql's prepare).
    Prepare,
    /// Several statements, all or none (true / false).
    Transaction,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        Some(match s {
            "query" | "execute" | "fetchAll" => Mode::Query,
            "single" => Mode::Single,
            "scalar" | "fetchScalar" => Mode::Scalar,
            "insert" => Mode::Insert,
            "update" => Mode::Update,
            "prepare" => Mode::Prepare,
            "transaction" => Mode::Transaction,
            _ => return None,
        })
    }
}

/// One statement and its parameters: in order (`?`), and by name (with or without its `@`/`:`/`$`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stmt {
    pub sql: String,
    pub list: Vec<Value>,
    pub named: Vec<(String, Value)>,
}

pub type Row = Vec<(String, Value)>;

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Rows(Vec<Row>),
    /// A statement that returns no rows: rows changed, and the last row id.
    Changed { affected: u64, insert_id: i64 },
    Row(Option<Row>),
    Scalar(Value),
    Insert(i64),
    Affected(u64),
    Done(bool),
}

struct Job {
    id: u64,
    resource: String,
    mode: Mode,
    stmts: Vec<Stmt>,
}

/// The answers waiting: (job id, resource, outcome or error).
pub type Answer = (u64, String, Result<Outcome, String>);

pub struct Db {
    path: PathBuf,
    tx: Option<mpsc::Sender<Job>>,
    rx: Option<mpsc::Receiver<Answer>>,
    next: u64,
    pending: HashMap<String, usize>,
    pub timeout: Duration,
}

impl Db {
    /// A database in `path` (":memory:" for one that lasts until the server stops). Nothing is opened until the
    /// first job.
    pub fn new(path: PathBuf) -> Db {
        Db { path, tx: None, rx: None, next: 0, pending: HashMap::new(), timeout: DEFAULT_TIMEOUT }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Hands a job to the database thread (started the first time). Its id, or why it was refused.
    pub fn submit(&mut self, resource: &str, mode: Mode, stmts: Vec<Stmt>) -> Result<u64, String> {
        if stmts.is_empty() || stmts.iter().any(|s| s.sql.trim().is_empty()) {
            return Err("an empty query".into());
        }
        let waiting = self.pending.entry(resource.to_string()).or_default();
        if *waiting >= MAX_PENDING {
            return Err(format!("{resource} has {MAX_PENDING} queries waiting already"));
        }
        if self.tx.is_none() {
            let (jtx, jrx) = mpsc::channel::<Job>();
            let (atx, arx) = mpsc::channel::<Answer>();
            let (path, timeout) = (self.path.clone(), self.timeout);
            std::thread::Builder::new()
                .name("vimp-db".into())
                .spawn(move || worker(path, timeout, jrx, atx))
                .map_err(|e| e.to_string())?;
            self.tx = Some(jtx);
            self.rx = Some(arx);
        }
        self.next += 1;
        let id = self.next;
        self.tx.as_ref().unwrap().send(Job { id, resource: resource.to_string(), mode, stmts }).map_err(|_| "the database thread stopped".to_string())?;
        *self.pending.get_mut(resource).unwrap() += 1;
        Ok(id)
    }

    /// The answers that came since the last call.
    pub fn poll(&mut self) -> Vec<Answer> {
        let Some(rx) = &self.rx else { return Vec::new() };
        let got: Vec<Answer> = rx.try_iter().collect();
        for (_, res, _) in &got {
            if let Some(n) = self.pending.get_mut(res) {
                *n = n.saturating_sub(1);
            }
        }
        got
    }

    /// Waits for every job to be answered, at most `limit` (tests, and the server quitting).
    pub fn wait(&mut self, limit: Duration) -> Vec<Answer> {
        let until = Instant::now() + limit;
        let mut all = Vec::new();
        while self.pending.values().any(|&n| n > 0) && Instant::now() < until {
            all.extend(self.poll());
            std::thread::sleep(Duration::from_millis(2));
        }
        all
    }
}

fn open(path: &PathBuf, timeout: Duration) -> Result<Connection, String> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut c = if path.as_os_str() == ":memory:" { Connection::open_in_memory() } else { Connection::open(path) }
        .map_err(|e| format!("cannot open the database {}: {e}", path.display()))?;
    let _ = c.busy_timeout(timeout);
    let _ = c.pragma_update(None, "journal_mode", "WAL");
    let _ = c.pragma_update(None, "foreign_keys", "ON");
    // ATTACH would open or make a database file anywhere the server may write.
    c.authorizer(Some(|ctx: rusqlite::hooks::AuthContext<'_>| match ctx.action {
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .map_err(|e| e.to_string())?;
    Ok(c)
}

fn worker(path: PathBuf, timeout: Duration, jobs: mpsc::Receiver<Job>, answers: mpsc::Sender<Answer>) {
    let mut conn: Option<Connection> = None;
    while let Ok(job) = jobs.recv() {
        let result = (|| {
            if conn.is_none() {
                conn = Some(open(&path, timeout)?);
            }
            let c = conn.as_mut().unwrap();
            let deadline = Instant::now() + timeout;
            let _ = c.progress_handler(1000, Some(move || Instant::now() > deadline));
            let r = run(c, job.mode, &job.stmts);
            let _ = c.progress_handler(1000, None::<fn() -> bool>);
            // A transaction a statement left open would hold every later job: rolled back.
            if !c.is_autocommit() {
                let _ = c.execute_batch("ROLLBACK");
            }
            r.map_err(|e| if Instant::now() > deadline { format!("the query ran over {} ms: interrupted", timeout.as_millis()) } else { e })
        })();
        if answers.send((job.id, job.resource, result)).is_err() {
            return;
        }
    }
}

fn bind(stmt: &mut rusqlite::Statement<'_>, s: &Stmt) -> Result<(), String> {
    let mut next = s.list.iter();
    for i in 1..=stmt.parameter_count() {
        let v = match stmt.parameter_name(i) {
            Some(name) => {
                let bare = name.trim_start_matches(['@', ':', '$']);
                s.named
                    .iter()
                    .find(|(k, _)| k == name || k.trim_start_matches(['@', ':', '$']) == bare)
                    .map(|(_, v)| v)
                    .or_else(|| next.next())
                    .cloned()
                    .unwrap_or(Value::Null)
            }
            None => next.next().cloned().unwrap_or(Value::Null),
        };
        let r = match v {
            Value::Null => stmt.raw_bind_parameter(i, rusqlite::types::Null),
            Value::Int(x) => stmt.raw_bind_parameter(i, x),
            Value::Real(x) => stmt.raw_bind_parameter(i, x),
            Value::Text(x) => stmt.raw_bind_parameter(i, x),
            Value::Blob(x) => stmt.raw_bind_parameter(i, x),
        };
        r.map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn value_of(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::Int(i),
        ValueRef::Real(r) => Value::Real(r),
        ValueRef::Text(t) => Value::Text(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Value::Blob(b.to_vec()),
    }
}

/// Runs one statement: its rows (when it has columns) or what it changed.
fn one(c: &Connection, s: &Stmt) -> Result<Outcome, String> {
    let mut stmt = c.prepare(&s.sql).map_err(|e| e.to_string())?;
    bind(&mut stmt, s)?;
    if stmt.column_count() == 0 {
        let affected = stmt.raw_execute().map_err(|e| e.to_string())? as u64;
        return Ok(Outcome::Changed { affected, insert_id: c.last_insert_rowid() });
    }
    let names: Vec<String> = stmt.column_names().map(|n| n.to_string()).collect();
    let mut rows = Vec::new();
    let mut q = stmt.raw_query();
    while let Some(r) = q.next().map_err(|e| e.to_string())? {
        if rows.len() >= MAX_ROWS {
            return Err(format!("more than {MAX_ROWS} rows: add a LIMIT"));
        }
        let mut row = Vec::with_capacity(names.len());
        for (i, n) in names.iter().enumerate() {
            row.push((n.clone(), value_of(r.get_ref(i).map_err(|e| e.to_string())?)));
        }
        rows.push(row);
    }
    Ok(Outcome::Rows(rows))
}

fn run(c: &Connection, mode: Mode, stmts: &[Stmt]) -> Result<Outcome, String> {
    if mode == Mode::Transaction {
        c.execute_batch("BEGIN").map_err(|e| e.to_string())?;
        for s in stmts {
            if let Err(e) = one(c, s) {
                let _ = c.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        c.execute_batch("COMMIT").map_err(|e| e.to_string())?;
        return Ok(Outcome::Done(true));
    }
    let out = one(c, &stmts[0])?;
    Ok(match (mode, out) {
        (Mode::Query, o) => o,
        (Mode::Single, Outcome::Rows(r)) => Outcome::Row(r.into_iter().next()),
        (Mode::Scalar, Outcome::Rows(r)) => Outcome::Scalar(r.into_iter().next().and_then(|row| row.into_iter().next()).map_or(Value::Null, |c| c.1)),
        (Mode::Insert, Outcome::Changed { insert_id, .. }) => Outcome::Insert(insert_id),
        (Mode::Update, Outcome::Changed { affected, .. }) => Outcome::Affected(affected),
        (Mode::Prepare, Outcome::Rows(mut r)) if r.len() == 1 && r[0].len() == 1 => Outcome::Scalar(r.remove(0).remove(0).1),
        (Mode::Prepare, Outcome::Rows(mut r)) if r.len() == 1 => Outcome::Row(Some(r.remove(0))),
        (_, o) => o,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(sql: &str, list: Vec<Value>) -> Stmt {
        Stmt { sql: sql.into(), list, named: Vec::new() }
    }

    fn ask(db: &mut Db, mode: Mode, stmts: Vec<Stmt>) -> Result<Outcome, String> {
        let id = db.submit("res", mode, stmts)?;
        db.wait(Duration::from_secs(10)).into_iter().find(|a| a.0 == id).map(|a| a.2).expect("answered")
    }

    #[test]
    fn queries_inserts_updates_and_parameters_as_oxmysql_gives_them() {
        let mut db = Db::new(":memory:".into());
        ask(&mut db, Mode::Query, vec![st("CREATE TABLE users (id INTEGER PRIMARY KEY, identifier TEXT, money INTEGER)", vec![])]).unwrap();
        let id = ask(&mut db, Mode::Insert, vec![st("INSERT INTO users (identifier, money) VALUES (?, ?)", vec![Value::Text("license:aa".into()), Value::Int(500)])]);
        assert_eq!(id, Ok(Outcome::Insert(1)));
        let named = Stmt { sql: "INSERT INTO users (identifier, money) VALUES (@id, :money)".into(), list: vec![], named: vec![("id".into(), Value::Text("license:bb".into())), ("@money".into(), Value::Int(7))] };
        assert_eq!(ask(&mut db, Mode::Insert, vec![named]), Ok(Outcome::Insert(2)));
        assert_eq!(ask(&mut db, Mode::Update, vec![st("UPDATE users SET money = money + 1", vec![])]), Ok(Outcome::Affected(2)));
        assert_eq!(
            ask(&mut db, Mode::Scalar, vec![st("SELECT money FROM users WHERE identifier = ?", vec![Value::Text("license:bb".into())])]),
            Ok(Outcome::Scalar(Value::Int(8)))
        );
        let row = ask(&mut db, Mode::Single, vec![st("SELECT identifier, money FROM users WHERE id = 1", vec![])]).unwrap();
        assert_eq!(row, Outcome::Row(Some(vec![("identifier".into(), Value::Text("license:aa".into())), ("money".into(), Value::Int(501))])));
        let Outcome::Rows(rows) = ask(&mut db, Mode::Query, vec![st("SELECT * FROM users ORDER BY id", vec![])]).unwrap() else { panic!() };
        assert_eq!(rows.len(), 2);
        assert_eq!(ask(&mut db, Mode::Single, vec![st("SELECT * FROM users WHERE id = 99", vec![])]), Ok(Outcome::Row(None)));
        assert_eq!(ask(&mut db, Mode::Prepare, vec![st("SELECT money FROM users WHERE id = 2", vec![])]), Ok(Outcome::Scalar(Value::Int(8))));
        assert!(matches!(ask(&mut db, Mode::Query, vec![st("DELETE FROM users WHERE id = 2", vec![])]), Ok(Outcome::Changed { affected: 1, .. })));
    }

    #[test]
    fn a_transaction_is_all_or_nothing() {
        let mut db = Db::new(":memory:".into());
        ask(&mut db, Mode::Query, vec![st("CREATE TABLE t (v INTEGER NOT NULL)", vec![])]).unwrap();
        let bad = vec![st("INSERT INTO t VALUES (1)", vec![]), st("INSERT INTO t VALUES (NULL)", vec![])];
        assert!(ask(&mut db, Mode::Transaction, bad).is_err());
        assert_eq!(ask(&mut db, Mode::Scalar, vec![st("SELECT COUNT(*) FROM t", vec![])]), Ok(Outcome::Scalar(Value::Int(0))));
        let good = vec![st("INSERT INTO t VALUES (?)", vec![Value::Int(1)]), st("INSERT INTO t VALUES (?)", vec![Value::Int(2)])];
        assert_eq!(ask(&mut db, Mode::Transaction, good), Ok(Outcome::Done(true)));
        assert_eq!(ask(&mut db, Mode::Scalar, vec![st("SELECT SUM(v) FROM t", vec![])]), Ok(Outcome::Scalar(Value::Int(3))));
        // A BEGIN left open by a resource does not hold the next job.
        ask(&mut db, Mode::Query, vec![st("BEGIN", vec![])]).unwrap();
        assert_eq!(ask(&mut db, Mode::Query, vec![st("INSERT INTO t VALUES (9)", vec![])]).map(|_| ()), Ok(()));
    }

    #[test]
    fn runaway_queries_attach_and_floods_are_refused() {
        let mut db = Db::new(":memory:".into());
        db.timeout = Duration::from_millis(200);
        let forever = st("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT COUNT(*) FROM c", vec![]);
        let e = ask(&mut db, Mode::Scalar, vec![forever]).unwrap_err();
        assert!(e.contains("interrupted"), "{e}");
        let e = ask(&mut db, Mode::Query, vec![st("ATTACH DATABASE '/tmp/x.db' AS x", vec![])]).unwrap_err();
        assert!(e.to_lowercase().contains("not authorized"), "{e}");
        let many = st("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c LIMIT 20000) SELECT x FROM c", vec![]);
        assert!(ask(&mut db, Mode::Query, vec![many]).unwrap_err().contains("rows"));
        // Too many waiting from one resource.
        let mut ids = 0;
        for _ in 0..MAX_PENDING + 5 {
            if db.submit("greedy", Mode::Scalar, vec![st("SELECT 1", vec![])]).is_ok() {
                ids += 1;
            }
        }
        assert!(ids <= MAX_PENDING);
        db.wait(Duration::from_secs(10));
        assert!(db.submit("greedy", Mode::Scalar, vec![st("SELECT 1", vec![])]).is_ok(), "free again once answered");
        assert!(db.submit("r", Mode::Query, vec![st("  ", vec![])]).is_err());
    }

    #[test]
    fn the_file_keeps_its_data() {
        let dir = std::env::temp_dir().join(format!("vimp-db-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("vimp.sqlite3");
        let mut db = Db::new(path.clone());
        ask(&mut db, Mode::Query, vec![st("CREATE TABLE k (v TEXT)", vec![])]).unwrap();
        ask(&mut db, Mode::Insert, vec![st("INSERT INTO k VALUES ('kept')", vec![])]).unwrap();
        drop(db);
        let mut again = Db::new(path);
        assert_eq!(ask(&mut again, Mode::Scalar, vec![st("SELECT v FROM k", vec![])]), Ok(Outcome::Scalar(Value::Text("kept".into()))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
