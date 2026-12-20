//! `ReferentialDao.kt`: referential (v1 and v2) queries.

mod fetch;
#[cfg(test)]
mod fixtures;
mod query;
mod v1;
mod v2;

use crate::pool::Database;

pub struct ReferentialDao {
    db: Database,
}

impl ReferentialDao {
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}
