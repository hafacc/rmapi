//! the hosts, cache size, retries and name a client is made with

use std::borrow::Cow;

/// the default cache size, enough for a large account's indexes and metadata
const DEFAULT_MAX_CACHE_CHARS: usize = 8 * 1024 * 1024;

/// the hosts, cache size, retries and name of a client
#[derive(Debug, Clone)]
pub struct ClientOptions {
    /// the token-issuing host (default: [`AUTH_HOST`](Self::AUTH_HOST))
    pub auth_host: Cow<'static, str>,
    /// the blob and root-index host (default: [`RAW_HOST`](Self::RAW_HOST))
    pub raw_host: Cow<'static, str>,
    /// the ingestion host (default: [`UPLOAD_HOST`](Self::UPLOAD_HOST))
    pub upload_host: Cow<'static, str>,
    /// the most characters of text the cache holds (default: 8388608)
    pub max_cache_chars: usize,
    /// how many times a client retries an edit after a lost race (default: 10)
    pub max_generation_retries: u32,
    /// how many times one request renews a refused session before it fails, 0 for never
    /// (default: 1)
    pub max_session_renewals: u32,
    /// the name its page-editing id and default device id come from, unique per program on a
    /// machine (default: empty, which registers under a random device id each time)
    ///
    /// Two copies of one program running at once under one name share both ids; give the
    /// second another name, or a [`RegisterOptions::device_id`](crate::RegisterOptions::device_id).
    pub name: Cow<'static, str>,
}

impl ClientOptions {
    /// the default host that issues device and session tokens
    pub const AUTH_HOST: &str = "https://webapp-prod.cloud.remarkable.engineering";
    /// the default host of the blob store and the root pointer
    pub const RAW_HOST: &str = "https://eu.tectonic.remarkable.com";
    /// the default host of the ingestion endpoint
    pub const UPLOAD_HOST: &str = "https://internal.cloud.remarkable.com";
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            auth_host: Cow::Borrowed(Self::AUTH_HOST),
            raw_host: Cow::Borrowed(Self::RAW_HOST),
            upload_host: Cow::Borrowed(Self::UPLOAD_HOST),
            max_cache_chars: DEFAULT_MAX_CACHE_CHARS,
            max_generation_retries: 10,
            max_session_renewals: 1,
            name: Cow::Borrowed(""),
        }
    }
}
