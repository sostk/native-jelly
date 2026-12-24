//! Hub operations (impl Client): search, and hiding an item from Continue Watching. The home and
//! library shelves and the Continue Watching deck are read through [`crate::jf::Jf`].
//!
//! **A hub does NOT always carry its items in `.metadata[]`**: people arrive in `.directory[]`.
//! See [`super::Hub::directory`].
use super::client::Client;
use super::models::MediaContainer;

impl Client {
    /// **Hide** an item from the Continue Watching deck, keeping its resume point. Returns whether
    /// the server accepted it.
    pub fn remove_from_continue_watching(&self, rating_key: &str) -> bool {
        self.jf().is_some_and(|j| j.remove_from_continue_watching(rating_key))
    }

    /// The search screen's query → `.hub[]`. `limit` 0 is the server's own default, `section_id`
    /// 0 the whole server.
    pub fn search(&self, query: &str, limit: i64, section_id: i64) -> Option<MediaContainer> {
        self.jf()?.search(query, limit, section_id)
    }
}
