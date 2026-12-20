//! The `session-query` capability (gh #5): the session archive seam the
//! `tool` world's `lca:host/session-archive` import answers through.
//!
//! Split out of `mod.rs` for gate 11's ceiling. The grant check and every
//! guest-visible bound live here, at the trust boundary: the source answers
//! what an honest host has, this module decides how much of it a guest may
//! have. An ungranted call is a recorded refusal (FR-PERM-3), never data.

use super::*;

impl Capabilities {
    /// Install the session-archive source (gh #5): the host's view over the
    /// session store of the workspace's project.
    pub fn set_session_archive_source(&self, source: Arc<dyn SessionArchiveSource>) {
        *lock(&self.session_archive) = Some(source);
    }

    /// The installed session-archive source, when the host has one.
    fn session_archive_source(&self) -> Option<Arc<dyn SessionArchiveSource>> {
        lock(&self.session_archive).clone()
    }

    /// Whether the manifest granted the session-query capability (gh #5).
    pub fn session_query_granted(&self) -> bool {
        self.grants.session_query
    }

    /// `lca:host/session-archive.list-sessions` (gh #5).
    ///
    /// No error channel in the WIT shape, so an ungranted or sourceless call
    /// records the refusal and answers an empty list - the same rule
    /// `session_control_info` follows. Never data without the grant.
    pub fn session_archive_list(&self, limit: u32) -> Vec<ArchiveSession> {
        if !self.grants.session_query {
            self.record(
                "session-query",
                "list-sessions",
                "the manifest does not declare the session-query capability",
            );
            return Vec::new();
        }
        let limit = limit.min(MAX_ARCHIVE_LIST) as usize;
        if limit == 0 {
            return Vec::new();
        }
        let Some(source) = self.session_archive_source() else {
            self.record(
                "session-query",
                "list-sessions",
                "no session archive is attached to this host",
            );
            return Vec::new();
        };
        let mut rows = source.list(limit);
        rows.truncate(limit);
        for row in &mut rows {
            row.title = single_line(&row.title, MAX_ARCHIVE_TITLE_CHARS);
        }
        rows
    }

    /// `lca:host/session-archive.read-session` (gh #5).
    ///
    /// The answer is held to the same text, turn and total-feed caps as
    /// `session-turns` ([`MAX_TURNS`], [`MAX_TURN_TEXT`], [`MAX_FEED_TEXT`]):
    /// one bound for both session-reading surfaces, applied by the engine.
    pub fn session_archive_read(
        &self,
        session_id: &str,
        max_turns: u32,
    ) -> Result<Vec<TurnMessage>, CapabilityError> {
        if !self.grants.session_query {
            return Err(self.undeclared("session-query"));
        }
        let Some(source) = self.session_archive_source() else {
            return Err(self.refused(
                "session-query",
                "read-session",
                CapabilityError::Io("no session archive is attached to this host".to_string()),
            ));
        };
        let max_turns = max_turns.min(MAX_TURNS) as usize;
        if max_turns == 0 {
            return Ok(Vec::new());
        }
        let turns = source
            .read_turns(session_id, max_turns)
            .map_err(|err| self.refused("session-query", "read-session", err))?;
        Ok(bound_turn_feed(turns, max_turns))
    }

    /// `lca:host/session-archive.search-sessions` (gh #5).
    pub fn session_archive_search(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ArchiveHit>, CapabilityError> {
        if !self.grants.session_query {
            return Err(self.undeclared("session-query"));
        }
        let Some(source) = self.session_archive_source() else {
            return Err(self.refused(
                "session-query",
                "search-sessions",
                CapabilityError::Io("no session archive is attached to this host".to_string()),
            ));
        };
        if query.trim().is_empty() {
            return Err(self.refused(
                "session-query",
                "search-sessions",
                CapabilityError::Invalid("a search query is required".to_string()),
            ));
        }
        let chars = query.chars().count();
        if chars > MAX_ARCHIVE_QUERY_CHARS {
            return Err(self.refused(
                "session-query",
                "search-sessions",
                CapabilityError::Invalid(format!(
                    "the search query is {chars} characters; the cap is {MAX_ARCHIVE_QUERY_CHARS}"
                )),
            ));
        }
        let limit = limit.min(MAX_ARCHIVE_HITS) as usize;
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut hits = source
            .search(query, limit)
            .map_err(|err| self.refused("session-query", "search-sessions", err))?;
        hits.truncate(limit);
        for hit in &mut hits {
            hit.snippet = single_line(&hit.snippet, MAX_ARCHIVE_SNIPPET_CHARS);
        }
        Ok(hits)
    }
}

/// Hold a guest-visible preview to one line and `cap` characters (gh #5).
///
/// Control characters (newlines, tabs, escapes) collapse to single spaces and
/// the text is cut on a character boundary with an ellipsis that counts toward
/// the cap. The engine applies this again to whatever a source answers, so the
/// ceiling is the host's promise rather than the source's.
pub(crate) fn single_line(text: &str, cap: usize) -> String {
    let mut collapsed = String::new();
    let mut last_space = false;
    for ch in text.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !last_space && !collapsed.is_empty() {
                collapsed.push(' ');
                last_space = true;
            }
        } else {
            collapsed.push(ch);
            last_space = false;
        }
    }
    let trimmed = collapsed.trim_end();
    if trimmed.chars().count() <= cap {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(cap.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The shared turn-feed clamp (gh #354, gh #5): the tail `max_turns` turns of
/// a source's answer, flattened, with each message's text clamped head-and-tail
/// to [`MAX_TURN_TEXT`] and whole turns kept from the newest end inside
/// [`MAX_FEED_TEXT`].
///
/// One body for `session-turns` and `session-archive.read-session`, so the two
/// reading surfaces cannot disagree about what fits.
pub(crate) fn bound_turn_feed(
    mut turns: Vec<Vec<TurnMessage>>,
    max_turns: usize,
) -> Vec<TurnMessage> {
    let keep_from = turns.len().saturating_sub(max_turns);
    turns.drain(..keep_from);
    let turns: Vec<Vec<TurnMessage>> = turns
        .into_iter()
        .map(|turn| {
            turn.into_iter()
                .map(|mut message| {
                    message.text = clamp_turn_text(&message.text, MAX_TURN_TEXT);
                    message
                })
                .collect()
        })
        .collect();
    // Spend the byte budget from the newest end and keep **whole** turns, so
    // the answer never opens with a tool result whose question was cut away.
    let mut kept: Vec<Vec<TurnMessage>> = Vec::new();
    let mut total = 0usize;
    for mut turn in turns.into_iter().rev() {
        let size: usize = turn.iter().map(|message| message.text.len()).sum();
        if total + size > MAX_FEED_TEXT {
            if kept.is_empty() {
                // The newest turn alone is over budget: keep the newest
                // messages of it that fit, so the feed still ends where the
                // conversation did rather than returning nothing.
                let mut partial: Vec<TurnMessage> = Vec::new();
                let mut part = 0usize;
                for message in turn.drain(..).rev() {
                    if !partial.is_empty() && part + message.text.len() > MAX_FEED_TEXT {
                        break;
                    }
                    part += message.text.len();
                    partial.push(message);
                }
                partial.reverse();
                kept.push(partial);
            }
            break;
        }
        total += size;
        kept.push(turn);
    }
    kept.reverse();
    kept.into_iter().flatten().collect()
}
