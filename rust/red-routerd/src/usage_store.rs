//! Storage sessions for the accounting transaction boundary.
use crate::storage::Database;
use reddb_client::{
    redwire::{ConnectOptions, RedWireClient},
    Value, ValueOut,
};
use sqlx::{Any, Row as _};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const TIMEOUT: Duration = Duration::from_secs(5);
type Socket = Arc<tokio::sync::Mutex<Option<RedWireClient>>>;
pub(crate) const QUARANTINE: &str = "usage exceeds reservation; reconciliation required";

pub struct RemoteDatabase {
    control: tokio::sync::Mutex<Option<RedWireClient>>,
    options: ConnectOptions,
    permits: Arc<Semaphore>,
    idle: Mutex<Vec<Socket>>,
}

impl RemoteDatabase {
    pub(crate) fn new(options: ConnectOptions, client: RedWireClient) -> Self {
        Self {
            control: tokio::sync::Mutex::new(Some(client)),
            options,
            permits: Arc::new(Semaphore::new(5)),
            idle: Mutex::new(Vec::new()),
        }
    }
    pub async fn lock(&self) -> tokio::sync::MutexGuard<'_, Option<RedWireClient>> {
        self.control.lock().await
    }
    /// Open a fresh control socket only for a new operation. Never replay an
    /// unacknowledged statement. The caller owns the socket until it receives
    /// a complete frame, so cancellation cannot hand a partial reply to the
    /// next operation. The lock serializes reconnects with explicit shutdown.
    pub(crate) async fn checkout_control(
        &self,
    ) -> Result<
        (
            tokio::sync::MutexGuard<'_, Option<RedWireClient>>,
            RedWireClient,
        ),
        &'static str,
    > {
        let mut slot = self.control.lock().await;
        if self.permits.is_closed() {
            return Err("database connection is closed");
        }
        let connection = match slot.take() {
            Some(connection) => connection,
            None => tokio::time::timeout(TIMEOUT, RedWireClient::connect(self.options.clone()))
                .await
                .map_err(|_| "database connection timed out")?
                .map_err(|_| "cannot reconnect to selected database")?,
        };
        Ok((slot, connection))
    }

    pub(crate) fn close_usage(&self) {
        self.permits.close();
        self.idle.lock().expect("usage pool mutex").clear();
    }
    async fn acquire(self: &Arc<Self>) -> Result<RemoteSession, &'static str> {
        let permit = tokio::time::timeout(TIMEOUT, self.permits.clone().acquire_owned())
            .await
            .map_err(|_| "usage database busy")?
            .map_err(|_| "usage database closed")?;
        let idle = self.idle.lock().expect("usage pool mutex").pop();
        let client = match idle {
            Some(client) => client,
            None => Arc::new(tokio::sync::Mutex::new(Some(
                tokio::time::timeout(TIMEOUT, RedWireClient::connect(self.options.clone()))
                    .await
                    .map_err(|_| "usage connection timed out")?
                    .map_err(|_| "usage connection failed")?,
            ))),
        };
        Ok(RemoteSession {
            pool: self.clone(),
            _permit: permit,
            socket: client,
            lock: None,
            unlocked_transaction: false,
            healthy: true,
        })
    }
}

pub(crate) struct RemoteSession {
    pool: Arc<RemoteDatabase>,
    _permit: OwnedSemaphorePermit,
    socket: Socket,
    lock: Option<i64>,
    unlocked_transaction: bool,
    healthy: bool,
}

// A request can be cancelled while a frame is in flight. Finish that frame before issuing
// cleanup on its connection. A lost acknowledgement always discards the socket.
async fn wire_query(
    socket: &Socket,
    sql: &str,
    params: &[Value],
) -> Result<reddb_client::QueryResult, &'static str> {
    let mut guard = socket.clone().lock_owned().await;
    let sql = sql.to_owned();
    let params = params.to_vec();
    tokio::spawn(async move {
        let client = guard.as_mut().ok_or("usage connection lost")?;
        match tokio::time::timeout(TIMEOUT, client.query_envelope_json(&sql, &params)).await {
            Ok(Ok(reply)) => Ok(crate::storage::decode_redwire_rows(reply)),
            Ok(Err(error)) if error.code == reddb_client::ErrorCode::Engine => {
                #[cfg(test)]
                eprintln!("RedWire accounting query failed: {sql} ({error})");
                Err("usage database query failed")
            }
            _ => {
                *guard = None;
                Err("usage connection lost")
            }
        }
    })
    .await
    .map_err(|_| "usage connection task failed")?
}

fn lock_result(reply: reddb_client::QueryResult) -> Result<bool, &'static str> {
    match reply
        .rows
        .first()
        .and_then(|row| row.iter().find(|(name, _)| name == "owned"))
    {
        Some((_, ValueOut::Bool(owned))) => Ok(*owned),
        _ => Err("invalid usage lock response"),
    }
}

impl Drop for RemoteSession {
    fn drop(&mut self) {
        if self.lock.is_some() || self.unlocked_transaction {
            let key = self.lock;
            let socket = self.socket.clone();
            tokio::spawn(async move {
                let _ = wire_query(&socket, "ROLLBACK", &[]).await;
                if let Some(key) = key {
                    let _ = wire_query(
                        &socket,
                        "SELECT pg_advisory_unlock($1) AS owned",
                        &[Value::Int(key)],
                    )
                    .await;
                }
            });
        } else if self.healthy && !self.pool.permits.is_closed() {
            self.pool
                .idle
                .lock()
                .expect("usage pool mutex")
                .push(self.socket.clone());
        }
    }
}
impl RemoteSession {
    async fn query(
        &mut self,
        sql: &str,
        params: &[Value],
    ) -> Result<reddb_client::QueryResult, &'static str> {
        self.healthy = false;
        let result = wire_query(&self.socket, sql, params).await?;
        self.healthy = true;
        Ok(result)
    }
    async fn begin(&mut self, scope: &str) -> Result<(), &'static str> {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(b"redrouter/usage/v1/");
        hash.update(scope.as_bytes());
        let hash = hash.finalize();
        // A stable 48-bit key fits RedWire's exact JSON integer range. A hash collision
        // only serializes two scopes; the actual tenant and key predicates stay intact.
        let key = i64::from_be_bytes([0, 0, hash[0], hash[1], hash[2], hash[3], hash[4], hash[5]]);
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        let mut delay = Duration::from_millis(2);
        loop {
            self.lock = Some(key);
            let result = self
                .query(
                    "SELECT pg_try_advisory_lock($1) AS owned",
                    &[Value::Int(key)],
                )
                .await?;
            if lock_result(result)? {
                break;
            }
            self.lock = None;
            if tokio::time::Instant::now() >= deadline {
                return Err("usage accounting scope busy");
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_millis(50));
        }
        self.query("BEGIN", &[]).await?;
        Ok(())
    }
    async fn finish(mut self, commit: bool) -> Result<(), &'static str> {
        self.query(if commit { "COMMIT" } else { "ROLLBACK" }, &[])
            .await?;
        if let Some(key) = self.lock {
            let reply = self
                .query("SELECT pg_advisory_unlock($1) AS owned", &[Value::Int(key)])
                .await?;
            if !lock_result(reply)? {
                return Err("usage lock lost");
            }
            self.lock = None;
        }
        self.unlocked_transaction = false;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    Sqlite,
    Postgres,
    Red,
}
impl Dialect {
    pub(crate) fn of(db: &Database) -> Result<Self, &'static str> {
        match db {
            Database::Sql(pool) if pool.connect_options().database_url.scheme() == "sqlite" => {
                Ok(Self::Sqlite)
            }
            Database::Sql(_) => Ok(Self::Postgres),
            Database::Remote(_) => Ok(Self::Red),
            #[cfg(feature = "reddb-embedded")]
            _ => Err("native usage storage unavailable"),
        }
    }
    pub(crate) fn sum(self, expression: &str) -> String {
        match self {
            Self::Red => format!("SUM({expression})"),
            _ => format!("CAST(COALESCE(SUM({expression}),0) AS BIGINT)"),
        }
    }
    pub(crate) fn json(self, param: &str) -> String {
        match self {
            Self::Red => format!("JSON_PARSE({param})"),
            Self::Postgres => format!("CAST(CAST({param} AS TEXT) AS JSONB)"),
            Self::Sqlite => param.to_owned(),
        }
    }
    pub(crate) fn json_column(self, name: &str) -> String {
        if self == Self::Postgres {
            format!("CAST({name} AS TEXT) AS {name}")
        } else {
            name.to_owned()
        }
    }
    pub(crate) fn day_bucket(self) -> &'static str {
        if self == Self::Red {
            "utc_day"
        } else {
            "CAST(created_at_unix_ms / 86400000 AS TEXT)"
        }
    }
    pub(crate) fn read_day(self, row: &UsageRow) -> Result<i64, &'static str> {
        if self == Self::Red {
            row.get("bucket")
        } else {
            row.get::<String>("bucket")?
                .parse()
                .map_err(|_| "invalid usage day")
        }
    }
    pub(crate) fn token_sums(self, with_reasoning: bool) -> String {
        let mut result = format!(
            "{} AS sum_input,{} AS sum_output",
            self.sum("tokens_input"),
            self.sum("tokens_output")
        );
        if with_reasoning {
            result.push_str(&format!(
                ",{} AS sum_reasoning",
                self.sum("tokens_reasoning")
            ));
        }
        result
    }
}

pub(crate) enum Session {
    Sql {
        db: sqlx::pool::PoolConnection<Any>,
        dialect: Dialect,
    },
    Transaction {
        db: sqlx::Transaction<'static, Any>,
        dialect: Dialect,
    },
    Red(RemoteSession),
}

impl Session {
    pub(crate) async fn read(database: &Database) -> Result<Self, &'static str> {
        let dialect = Dialect::of(database)?;
        match database {
            Database::Sql(pool) => Ok(Self::Sql {
                db: pool
                    .acquire()
                    .await
                    .map_err(|_| "usage database unavailable")?,
                dialect,
            }),
            Database::Remote(pool) => Ok(Self::Red(pool.acquire().await?)),
            #[cfg(feature = "reddb-embedded")]
            _ => Err("native usage storage unavailable"),
        }
    }
    pub(crate) fn dialect(&self) -> Dialect {
        match self {
            Self::Sql { dialect, .. } | Self::Transaction { dialect, .. } => *dialect,
            Self::Red(_) => Dialect::Red,
        }
    }
    pub(crate) async fn begin(database: &Database, scope: &str) -> Result<Self, &'static str> {
        Self::begin_transaction(database, Some(scope), false).await
    }

    // Only use without a scope when the repository needs atomic writes or
    // read consistency and can enforce ownership in its SQL statements.
    pub(crate) async fn begin_unlocked(database: &Database) -> Result<Self, &'static str> {
        Self::begin_transaction(database, None, false).await
    }

    pub(crate) async fn snapshot(database: &Database) -> Result<Self, &'static str> {
        Self::begin_transaction(database, None, true).await
    }

    async fn begin_transaction(
        database: &Database,
        scope: Option<&str>,
        snapshot: bool,
    ) -> Result<Self, &'static str> {
        let dialect = Dialect::of(database)?;
        match database {
            Database::Sql(pool) => {
                let begin = match (dialect, snapshot) {
                    (Dialect::Sqlite, false) => "BEGIN IMMEDIATE",
                    (Dialect::Postgres, true) => "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY",
                    _ => "BEGIN",
                };
                let mut db = pool
                    .begin_with(begin)
                    .await
                    .map_err(|_| "cannot begin usage transaction")?;
                if let (Dialect::Postgres, Some(scope)) = (dialect, scope) {
                    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 73635))")
                        .bind(scope)
                        .execute(&mut *db)
                        .await
                        .map_err(|_| "cannot lock usage scope")?;
                }
                Ok(Self::Transaction { db, dialect })
            }
            Database::Remote(pool) => {
                let mut red = pool.acquire().await?;
                if let Some(scope) = scope {
                    red.begin(scope).await?;
                } else {
                    red.unlocked_transaction = true;
                    red.query("BEGIN", &[]).await?;
                }
                Ok(Self::Red(red))
            }
            #[cfg(feature = "reddb-embedded")]
            _ => Err("native usage storage unavailable"),
        }
    }
    pub(crate) async fn finish(self, commit: bool) -> Result<(), &'static str> {
        match self {
            Self::Transaction { db, .. } => if commit {
                db.commit().await
            } else {
                db.rollback().await
            }
            .map_err(|_| "cannot finish usage transaction"),
            Self::Red(red) => red.finish(commit).await,
            Self::Sql { .. } => Err("missing usage transaction"),
        }
    }
}

// Expand the transaction boundary at its call site. A higher-ranked async
// callback makes unrelated request futures fail Send inference on Rust 1.100.
macro_rules! transaction {
    ($database:expr, $scope:expr, async |$connection:ident| $body:block $(,)?) => {
        $crate::usage_store::transaction!(@run $crate::usage_store::Session::begin($database, $scope), $connection, $body)
    };
    ($database:expr, async |$connection:ident| $body:block $(,)?) => {
        $crate::usage_store::transaction!(@run $crate::usage_store::Session::begin_unlocked($database), $connection, $body)
    };
    (@run $begin:expr, $connection:ident, $body:block) => {
        async {
            let mut session = $begin.await?;
            let result = {
                let $connection = &mut session;
                async { $body }.await
            };
            let commit = result.is_ok()
                || result.as_ref().err().copied() == Some($crate::usage_store::QUARANTINE);
            session.finish(commit).await?;
            result
        }
    };
}
pub(crate) use transaction;

pub(crate) enum Param {
    Text(Option<String>),
    Bytes(Vec<u8>),
    Int(Option<i64>),
    Float(Option<f64>),
}
impl From<Option<String>> for Param {
    fn from(value: Option<String>) -> Self {
        Self::Text(value)
    }
}
impl From<&[u8]> for Param {
    fn from(value: &[u8]) -> Self {
        Self::Bytes(value.to_vec())
    }
}
impl From<String> for Param {
    fn from(v: String) -> Self {
        Self::Text(Some(v))
    }
}
impl From<&str> for Param {
    fn from(v: &str) -> Self {
        v.to_owned().into()
    }
}
impl From<&String> for Param {
    fn from(v: &String) -> Self {
        v.as_str().into()
    }
}
impl From<Option<&str>> for Param {
    fn from(v: Option<&str>) -> Self {
        Self::Text(v.map(str::to_owned))
    }
}
impl From<i64> for Param {
    fn from(v: i64) -> Self {
        Self::Int(Some(v))
    }
}
impl From<Option<i64>> for Param {
    fn from(v: Option<i64>) -> Self {
        Self::Int(v)
    }
}

impl From<f64> for Param {
    fn from(value: f64) -> Self {
        Self::Float(Some(value))
    }
}

impl From<Option<f64>> for Param {
    fn from(value: Option<f64>) -> Self {
        Self::Float(value)
    }
}

/// RedDB reserves these envelope names and SQL keywords. This mapping is opt-in for the
/// dashboard tables shared with SQLx. Values are always bound separately.
fn dashboard_field(name: &str) -> &str {
    match name {
        "created_at" => "rr_created_at",
        "updated_at" => "rr_updated_at",
        "kind" => "rr_kind",
        "options" => "rr_options",
        "schema" => "rr_schema",
        "key" => "rr_key",
        "mode" => "rr_mode",
        "metadata" => "rr_metadata",
        _ => name,
    }
}

pub(crate) fn red_dashboard_sql(template: &str) -> String {
    // Templates use unquoted identifiers and single-quoted SQL literals.
    // Only map whole identifiers, including in indexes and predicates.
    let mut result = String::with_capacity(template.len());
    let mut start = 0;
    let mut quoted = false;
    for (pos, ch) in template.char_indices() {
        if ch == '\'' || (!quoted && !ch.is_ascii_alphanumeric() && ch != '_') {
            let part = &template[start..pos];
            result.push_str(if quoted { part } else { dashboard_field(part) });
            result.push(ch);
            start = pos + ch.len_utf8();
            if ch == '\'' {
                quoted = !quoted;
            }
        }
    }
    result.push_str(dashboard_field(&template[start..]));
    result
}

#[test]
fn red_dashboard_reserved_names_preserve_literals_and_parameters() {
    assert_eq!(
        red_dashboard_sql("SELECT created_at,updated_at,kind,created_at_unix_ms FROM jobs WHERE kind=$1 AND note='it''s created_at' ORDER BY updated_at"),
        "SELECT rr_created_at,rr_updated_at,rr_kind,created_at_unix_ms FROM jobs WHERE rr_kind=$1 AND note='it''s created_at' ORDER BY rr_updated_at"
    );
}

pub(crate) struct Query {
    dashboard: bool,
    sql: String,
    params: Vec<Param>,
}
impl Query {
    pub(crate) fn new(sql: impl Into<String>) -> Self {
        Self {
            dashboard: false,
            sql: sql.into(),
            params: Vec::new(),
        }
    }
    pub(crate) fn dashboard(sql: impl Into<String>) -> Self {
        Self {
            dashboard: true,
            ..Self::new(sql)
        }
    }
    pub(crate) fn push(&mut self, sql: &str) -> &mut Self {
        self.sql.push_str(sql);
        self
    }
    pub(crate) fn push_bind(&mut self, value: impl Into<Param>) -> &mut Self {
        self.params.push(value.into());
        self.sql.push_str(&format!("${}", self.params.len()));
        self
    }
    pub(crate) fn bind(mut self, value: impl Into<Param>) -> Self {
        self.params.push(value.into());
        self
    }
    async fn run(self, db: &mut Session, read: bool) -> Result<(u64, Vec<UsageRow>), &'static str> {
        if let Session::Red(red) = db {
            let params = self
                .params
                .into_iter()
                .map(|p| match p {
                    Param::Int(Some(v)) => Value::Int(v),
                    Param::Float(Some(v)) => Value::Float(v),
                    Param::Text(Some(v)) => Value::Text(v),
                    Param::Bytes(v) => Value::Bytes(v),
                    _ => Value::Null,
                })
                .collect::<Vec<_>>();
            let sql = if self.dashboard {
                red_dashboard_sql(&self.sql)
            } else {
                self.sql
            };
            let result = red.query(&sql, &params).await?;
            return Ok((
                result.affected,
                result
                    .rows
                    .into_iter()
                    .map(|row| UsageRow::Red(row, self.dashboard))
                    .collect(),
            ));
        }
        let sql_db: &mut sqlx::AnyConnection = match db {
            Session::Sql { db, .. } => db,
            Session::Transaction { db, .. } => db,
            Session::Red(_) => unreachable!(),
        };
        let mut query = sqlx::query(&self.sql);
        for param in self.params {
            query = match param {
                Param::Text(v) => query.bind(v),
                Param::Bytes(v) => query.bind(v),
                Param::Int(v) => query.bind(v),
                Param::Float(v) => query.bind(v),
            };
        }
        if read {
            Ok((
                0,
                query
                    .fetch_all(sql_db)
                    .await
                    .map_err(|err| {
                        #[cfg(test)]
                        eprintln!("accounting SQL read failed: {} ({err})", self.sql);
                        let _ = err;
                        "usage SQL read failed"
                    })?
                    .into_iter()
                    .map(UsageRow::Sql)
                    .collect(),
            ))
        } else {
            Ok((
                query
                    .execute(sql_db)
                    .await
                    .map_err(|err| {
                        #[cfg(test)]
                        eprintln!("accounting SQL write failed: {} ({err})", self.sql);
                        let _ = err;
                        "usage SQL write failed"
                    })?
                    .rows_affected(),
                Vec::new(),
            ))
        }
    }
    pub(crate) async fn execute(self, db: &mut Session) -> Result<u64, &'static str> {
        Ok(self.run(db, false).await?.0)
    }
    pub(crate) async fn fetch_all(self, db: &mut Session) -> Result<Vec<UsageRow>, &'static str> {
        Ok(self.run(db, true).await?.1)
    }
    pub(crate) async fn fetch_optional(
        self,
        db: &mut Session,
    ) -> Result<Option<UsageRow>, &'static str> {
        Ok(self.fetch_all(db).await?.into_iter().next())
    }
    pub(crate) async fn fetch_one(self, db: &mut Session) -> Result<UsageRow, &'static str> {
        self.fetch_optional(db).await?.ok_or("usage row missing")
    }
}

pub(crate) enum UsageRow {
    Sql(sqlx::any::AnyRow),
    Red(reddb_client::Row, bool),
}
pub(crate) trait Field: Sized + for<'r> sqlx::Decode<'r, Any> + sqlx::Type<Any> {
    fn decode_red(value: &ValueOut) -> Option<Self>;
}
impl Field for String {
    fn decode_red(v: &ValueOut) -> Option<Self> {
        if let ValueOut::String(s) = v {
            Some(s.clone())
        } else {
            None
        }
    }
}
impl Field for i64 {
    fn decode_red(v: &ValueOut) -> Option<Self> {
        if let ValueOut::Integer(n) = v {
            Some(*n)
        } else {
            None
        }
    }
}
impl Field for f64 {
    fn decode_red(value: &ValueOut) -> Option<Self> {
        match value {
            ValueOut::Float(value) => Some(*value),
            ValueOut::Integer(value) => Some(*value as f64),
            _ => None,
        }
    }
}
impl Field for Vec<u8> {
    fn decode_red(value: &ValueOut) -> Option<Self> {
        match value {
            ValueOut::String(bytes) => hex::decode(bytes).ok(),
            _ => None,
        }
    }
}
impl<T: Field> Field for Option<T> {
    fn decode_red(v: &ValueOut) -> Option<Self> {
        if matches!(v, ValueOut::Null) {
            Some(None)
        } else {
            T::decode_red(v).map(Some)
        }
    }
}
impl UsageRow {
    pub(crate) fn get<T: Field>(&self, name: &str) -> Result<T, &'static str> {
        match self {
            Self::Sql(r) => r.try_get(name).map_err(|_| "invalid usage column"),
            Self::Red(r, dashboard) => r
                .iter()
                .find(|(k, _)| {
                    k == if *dashboard {
                        dashboard_field(name)
                    } else {
                        name
                    }
                })
                .and_then(|(_, v)| T::decode_red(v))
                .ok_or("invalid usage column"),
        }
    }
    pub(crate) fn token_total(&self, with_reasoning: bool) -> Result<i64, &'static str> {
        let io = self
            .sum("sum_input")?
            .checked_add(self.sum("sum_output")?)
            .ok_or("usage counter overflow")?;
        if with_reasoning {
            io.checked_add(self.sum("sum_reasoning")?)
                .ok_or("usage counter overflow")
        } else {
            Ok(io)
        }
    }
    pub(crate) fn sum(&self, name: &str) -> Result<i64, &'static str> {
        Ok(self.get::<Option<i64>>(name)?.unwrap_or(0))
    }
}
