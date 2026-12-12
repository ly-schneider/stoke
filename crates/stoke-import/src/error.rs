#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("Spark wurde auf diesem Mac nicht gefunden.")]
    NotFound,

    #[error("Die Spark-Daten konnten nicht gelesen werden: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("{0}")]
    Store(#[from] stoke_core::Error),
}
