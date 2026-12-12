use std::time::Duration;

/// Tuning of the engine. The defaults suit four to five ordinary IMAP accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineConfig {
    /// How often every folder is synced.
    pub poll_interval: Duration,
    /// How often the inbox is synced when the server has no IDLE.
    pub inbox_poll_interval: Duration,
    /// IDLE is renewed after this long without any server response.
    pub idle_timeout: Duration,
    /// How often the folder list is reread.
    pub folder_list_interval: Duration,
    /// Newest messages of the inbox fetched before anything else on a first sync.
    pub first_window: usize,
    /// Newest messages of other folders fetched before back-filling starts.
    pub folder_window: usize,
    /// Messages per FETCH while back-filling.
    pub batch_size: usize,
    /// Without CONDSTORE, flags of this many newest messages are rechecked per sync.
    pub flag_window: usize,
    /// Bodies prefetched per pass between other work.
    pub prefetch_per_pass: usize,
    /// Only mail younger than this is prefetched; older bodies load on demand.
    pub prefetch_max_age: Duration,
    /// Messages up to this size are fetched whole; larger ones only their text parts.
    pub full_fetch_max: u32,
    /// Upper bound of the reconnect backoff.
    pub max_backoff: Duration,
    /// Retry interval after an authentication failure (to avoid locking the account).
    pub auth_retry: Duration,
    /// The on-demand fetch connection is closed after this long unused.
    pub fetch_idle_close: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            poll_interval: Duration::from_secs(5 * 60),
            inbox_poll_interval: Duration::from_secs(60),
            idle_timeout: Duration::from_secs(5 * 60),
            folder_list_interval: Duration::from_secs(30 * 60),
            first_window: 100,
            folder_window: 50,
            batch_size: 100,
            flag_window: 500,
            prefetch_per_pass: 20,
            prefetch_max_age: Duration::from_secs(14 * 24 * 60 * 60),
            full_fetch_max: 1024 * 1024,
            max_backoff: Duration::from_secs(5 * 60),
            auth_retry: Duration::from_secs(30 * 60),
            fetch_idle_close: Duration::from_secs(5 * 60),
        }
    }
}
