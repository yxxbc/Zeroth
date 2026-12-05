//! The thinking stream: the live reasoning buffer, the [`Reasoning`] cell it
//! settles into, and the provider's reasoning-token snap.
//! See `docs/ui/thinking-stream.md`.
//!
//! The chain-of-thought a reasoning model streams used to be counted and
//! thrown away. It is now kept while the phase runs — previewed in the strip,
//! never committed, because scrollback cannot be taken back — and collapsed at
//! the phase's end into one `Thought for {elapsed} · {n} tokens` line whose
//! full text expands in the Ctrl+O transcript.
//!
//! The feature's on/off gate lives entirely at the I/O boundary
//! (`ZEROTH_SHOW_THINKING`): with it off nothing ever calls
//! [`App::begin_reasoning`], so no buffer opens, [`App::push_thinking`] only
//! counts (exactly as before), and no cell is ever recorded.

use super::*;

/// The most bytes of one thought phase kept in memory (the live buffer and
/// the settled cell). A longer thought is displayed truncated; its token
/// count still reflects the whole stream.
impl App {
    /// Open a thinking phase ([`zeroth_kernel::stream::StreamEvent::ThinkingStart`]),
    /// so the strip previews the reasoning as it streams and the phase settles
    /// into a cell at its end.
    ///
    /// A no-op during a `/compact` turn: that turn is invisible by design
    /// (`docs/architecture/compact.md`), and its summarizer's thinking is not conversation.
    pub fn begin_reasoning(&mut self) {
        if self.turn.compact_buffer.is_some() {
            return;
        }
        self.reasoning = Some(String::new());
        self.reasoning_tokens = 0;
    }

    /// The chain-of-thought streamed so far in the open phase, or `None` when
    /// none is open — what the strip's live block previews. `Some("")` right
    /// after [`begin_reasoning`](App::begin_reasoning): the phase is real
    /// before its first delta, and the block should say so.
    #[must_use]
    pub fn reasoning(&self) -> Option<&str> {
        self.reasoning.as_deref()
    }

    /// Tokens streamed so far in the open thinking phase, or `0` when none is
    /// open.
    #[must_use]
    pub fn reasoning_tokens(&self) -> usize {
        if self.reasoning.is_some() {
            self.reasoning_tokens
        } else {
            0
        }
    }

    /// Close the open thinking phase, recording it as a [`Reasoning`] history
    /// item and returning it for the boundary to commit as the collapsed
    /// `Thought for …` cell. `secs` is the phase's wall-clock from the
    /// boundary's thinking clock (time never reaches the pure core except
    /// already computed — the [`set_status_times`](App::set_status_times)
    /// pattern).
    ///
    /// Returns `None` — recording nothing — when no phase was open, or when
    /// the phase produced no text: some providers open and close one without a
    /// single delta, and a `Thought for 0s` cell for that is noise.
    pub fn finish_reasoning(&mut self, secs: u64) -> Option<Reasoning> {
        let text = self.reasoning.take()?;
        if text.trim().is_empty() {
            self.reasoning_tokens = 0;
            return None;
        }
        let tokens = std::mem::take(&mut self.reasoning_tokens);
        let text = cap_reasoning_text(text);
        let reasoning = Reasoning {
            tokens,
            text,
            secs,
            timestamp: self.now_stamp(),
        };
        // Remember where it landed so this round's usage frame can snap its
        // estimate to the provider's own count.
        self.round_reasoning.push(self.conversation.history.len());
        self.conversation
            .history
            .push(HistoryItem::Reasoning(reasoning.clone()));
        Some(reasoning)
    }

    /// Drop an open thinking phase without recording it — the `/clear` wipe
    /// and the fresh-turn reset. The rounds' snap targets go with it.
    pub(super) fn drop_reasoning(&mut self) {
        self.reasoning = None;
        self.reasoning_tokens = 0;
        self.round_reasoning.clear();
    }

    /// Replace this round's reasoning cells' token estimates with the
    /// provider's own `completion_tokens_details.reasoning_tokens`, split over
    /// them by weight ([`distribute`]). Called from
    /// [`apply_usage`](App::apply_usage) — one usage frame ends one round, so
    /// the targets are cleared after.
    ///
    /// Defensive about its indices: a history mutation between the recording
    /// and the frame (a `/clear`, a backtrack) simply leaves nothing to snap.
    pub(super) fn snap_round_reasoning(&mut self, reasoning_tokens: u64) {
        let targets = std::mem::take(&mut self.round_reasoning);
        snap_reasoning_tokens(&mut self.conversation.history, &targets, reasoning_tokens);
    }
}

#[cfg(test)]
mod tests {
    use zeroth_model::types::distribute;

    #[test]
    fn one_phase_takes_the_whole_round() {
        assert_eq!(distribute(169, &[12]), [169]);
    }

    #[test]
    fn two_phases_split_by_weight_and_sum_exactly() {
        assert_eq!(distribute(40, &[10, 30]), [10, 30]);
        // A remainder that doesn't divide evenly lands on the last part, so
        // the parts still add up to the round's real count.
        let parts = distribute(10, &[1, 1, 1]);
        assert_eq!(parts.iter().sum::<usize>(), 10);
        assert_eq!(parts, [3, 3, 4]);
    }

    #[test]
    fn all_zero_weights_still_place_the_whole_count() {
        assert_eq!(distribute(7, &[0, 0]), [0, 7]);
    }

    #[test]
    fn no_phases_places_nothing() {
        assert!(distribute(7, &[]).is_empty());
    }
}
