//! Persistent, per-model version histories. Writes run in immediate SQLite transactions.
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{sync::Mutex, task::spawn_blocking};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("expected a JSON object")]
    NotObject,
    #[error("model type, key and database path must be nonempty")]
    InvalidKey,
    #[error("no such version in this history")]
    NotFound,
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
}

type Result<T> = std::result::Result<T, Error>;
type Fields = Map<String, Value>;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Strategy {
    #[default]
    Diff,
    Snapshot,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Policy {
    /// Zero preserves all revisions.
    #[serde(skip)]
    pub keep: usize,
    #[serde(skip)]
    pub strategy: Strategy,
    /// Empty tracks all fields. Exclusions always take precedence.
    pub only: BTreeSet<String>,
    pub except: BTreeSet<String>,
}

impl Policy {
    fn tracks(&self, name: &str) -> bool {
        (self.only.is_empty() || self.only.contains(name)) && !self.except.contains(name)
    }
}

/// An absent key differs from an explicit JSON null.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Change {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Version {
    pub id: i64,
    /// Unix seconds, with id as tie breaker.
    pub created_at: i64,
    pub actor: Option<String>,
    pub attributes: Fields,
    #[serde(skip)]
    policy: Policy,
}

impl Version {
    pub fn diff(&self, newer: &Self) -> BTreeMap<String, Change> {
        self.attributes
            .keys()
            .chain(newer.attributes.keys())
            .filter(|key| self.attributes.get(*key) != newer.attributes.get(*key))
            .map(|key| {
                (
                    key.clone(),
                    Change {
                        old: self.attributes.get(key).cloned(),
                        new: newer.attributes.get(key).cloned(),
                    },
                )
            })
            .collect()
    }
}

/// The first retained entry is always self-contained.
#[derive(Serialize, Deserialize)]
enum Entry {
    Snapshot(Fields),
    Diff { set: Fields, remove: Vec<String> },
}

impl Entry {
    fn between(previous: &Fields, current: &Fields) -> Self {
        Self::Diff {
            set: current
                .iter()
                .filter(|(k, v)| previous.get(*k) != Some(*v))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            remove: previous
                .keys()
                .filter(|k| !current.contains_key(*k))
                .cloned()
                .collect(),
        }
    }

    fn apply(self, state: &mut Fields) {
        match self {
            Self::Snapshot(fields) => *state = fields,
            Self::Diff { set, remove } => {
                for key in remove {
                    state.remove(&key);
                }
                state.extend(set);
            }
        }
    }
}

#[derive(Clone)]
pub struct VersionStore {
    db: Arc<Mutex<Connection>>,
    policy: Policy,
}

impl VersionStore {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_owned();
        if path.as_os_str().is_empty() {
            return Err(Error::InvalidKey);
        }
        let db = spawn_blocking(move || -> Result<_> {
            let db = Connection::open(path)?;
            db.busy_timeout(Duration::from_secs(5))?;
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS overtrue_versions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                model TEXT NOT NULL, model_key TEXT NOT NULL, actor TEXT,
                created_at INTEGER NOT NULL DEFAULT (unixepoch()), entry TEXT NOT NULL, policy TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS overtrue_version_history
            ON overtrue_versions(model, model_key, id);",
            )?;
            Ok(db)
        })
        .await??;
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
            policy: Policy::default(),
        })
    }

    pub fn with_policy(mut self, policy: Policy) -> Self {
        self.policy = policy;
        self
    }

    pub fn history(&self, model: impl Into<String>, id: impl ToString) -> History {
        History {
            store: self.clone(),
            model: model.into(),
            key: id.to_string(),
        }
    }
}

#[derive(Clone)]
pub struct History {
    store: VersionStore,
    model: String,
    key: String,
}

impl History {
    async fn run<T: Send + 'static>(
        &self,
        op: impl FnOnce(&Self, &mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        if self.model.trim().is_empty() || self.key.trim().is_empty() {
            return Err(Error::InvalidKey);
        }
        let this = self.clone();
        let mut db = self.store.db.clone().lock_owned().await;
        spawn_blocking(move || op(&this, &mut db)).await?
    }

    // Read revisions in one statement so a concurrent prune cannot split a chain.
    fn load(&self, db: &Connection) -> Result<Vec<Version>> {
        let mut query = db.prepare(
            "SELECT id, created_at, actor, entry, policy FROM overtrue_versions
            WHERE model=?1 AND model_key=?2 ORDER BY id",
        )?;
        let mut rows = query.query(params![self.model, self.key])?;
        let mut fields = Fields::new();
        let mut versions = Vec::new();
        while let Some(row) = rows.next()? {
            let entry: Entry = serde_json::from_str(&row.get::<_, String>(3)?)?;
            entry.apply(&mut fields);
            versions.push(Version {
                id: row.get(0)?,
                created_at: row.get(1)?,
                actor: row.get(2)?,
                attributes: fields.clone(),
                policy: serde_json::from_str(&row.get::<_, String>(4)?)?,
            });
        }
        Ok(versions)
    }

    pub async fn versions(&self) -> Result<Vec<Version>> {
        let mut versions = self.run(|h, db| h.load(db)).await?;
        for version in &mut versions {
            version
                .attributes
                .retain(|key, _| self.store.policy.tracks(key));
        }
        Ok(versions)
    }

    pub async fn get(&self, id: i64) -> Result<Version> {
        self.versions()
            .await?
            .into_iter()
            .find(|v| v.id == id)
            .ok_or(Error::NotFound)
    }

    pub async fn latest(&self) -> Result<Option<Version>> {
        Ok(self.versions().await?.pop())
    }

    pub async fn version_at(&self, unix_seconds: i64) -> Result<Option<Version>> {
        Ok(self
            .versions()
            .await?
            .into_iter()
            .filter(|v| v.created_at <= unix_seconds)
            .max_by_key(|v| (v.created_at, v.id)))
    }

    /// Pass the full current model, not a partial update. Unchanged writes return None.
    pub async fn record(
        &self,
        model: impl Serialize,
        actor: Option<&str>,
    ) -> Result<Option<Version>> {
        let Value::Object(mut current) = serde_json::to_value(model)? else {
            return Err(Error::NotObject);
        };
        current.retain(|k, _| self.store.policy.tracks(k));
        let actor = actor.map(str::to_owned);
        self.run(move |h, db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let versions = h.load(&tx)?;
            let policy = &h.store.policy;
            let entry = match versions.last() {
                Some(last)
                    if last.attributes == current
                        && last.policy.only == policy.only
                        && last.policy.except == policy.except =>
                {
                    return Ok(None);
                }
                Some(last) if policy.strategy == Strategy::Diff && policy.keep != 1 => {
                    Entry::between(&last.attributes, &current)
                }
                _ => Entry::Snapshot(current.clone()),
            };
            let (id, created_at) = tx.query_row(
                "INSERT INTO overtrue_versions (model, model_key, actor, entry, policy)
                 VALUES (?1,?2,?3,?4,?5) RETURNING id,created_at",
                params![
                    h.model,
                    h.key,
                    actor,
                    serde_json::to_string(&entry)?,
                    serde_json::to_string(policy)?
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if policy.keep > 0 && versions.len() >= policy.keep {
                // Rebase the oldest survivor before deleting the entries it depended on.
                let first = if policy.keep == 1 {
                    id
                } else {
                    let base = &versions[versions.len() + 1 - policy.keep];
                    tx.execute(
                        "UPDATE overtrue_versions SET entry=?1 WHERE id=?2",
                        params![
                            serde_json::to_string(&Entry::Snapshot(base.attributes.clone()))?,
                            base.id
                        ],
                    )?;
                    base.id
                };
                tx.execute(
                    "DELETE FROM overtrue_versions WHERE model=?1 AND model_key=?2 AND id<?3",
                    params![h.model, h.key, first],
                )?;
            }
            tx.commit()?;
            Ok(Some(Version {
                id,
                created_at,
                actor,
                attributes: current,
                policy: policy.clone(),
            }))
        })
        .await
    }

    /// Build a restored value without writing to the application's model table.
    pub async fn revert(&self, id: i64, current: impl Serialize) -> Result<Value> {
        let Value::Object(mut fields) = serde_json::to_value(current)? else {
            return Err(Error::NotObject);
        };
        let target = self.get(id).await?;
        fields.retain(|k, _| !self.store.policy.tracks(k) || !target.policy.tracks(k));
        fields.extend(target.attributes);
        Ok(Value::Object(fields))
    }

    pub async fn clear(&self) -> Result<usize> {
        self.run(|h, db| {
            Ok(db.execute(
                "DELETE FROM overtrue_versions WHERE model=?1 AND model_key=?2",
                params![h.model, h.key],
            )?)
        })
        .await
    }
}
