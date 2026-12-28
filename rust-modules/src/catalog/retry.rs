//! **What a server's reachability retry is made of**: the backoff ladder, the wait every store keeps
//! on it ([`Retry`]) and the advisory request to re-discover a server's endpoint.
//!
//! The ladder and the request began in the data layer (`pms::backoff_secs`, `stores::EndpointRefresh`), but the plaintext
//! grant's upgrade retry ([`super::grant::UpgradeRetry`]) steps the same ladder and answers with the
//! same request set, so a plex module could not name either one without naming upward. They live
//! here now and `pms` / `stores` re-export them: the data layer's own spelling is unchanged.

use super::{network, ServerId, MAX_SERVERS};

/// The backoff ladder's ends. A TV parked on a sleeping server must keep trying — that IS the
/// feature — without ever becoming a request loop, so the wait doubles from `MIN` to a `MAX`
/// that still recovers within half a minute of the server coming back.
pub(crate) const RETRY_MIN_S: f32 = 2.0;
pub(crate) const RETRY_MAX_S: f32 = 30.0;

/// Wait before attempt `fails + 1`: 2s, 4s, 8s, 16s, then 30s forever. Pure — host-tested.
pub(crate) fn backoff_secs(fails: u32) -> f32 {
    super::account::backoff(fails.saturating_sub(1),
        std::time::Duration::from_secs_f32(RETRY_MIN_S),
        std::time::Duration::from_secs_f32(RETRY_MAX_S)).as_secs_f32()
}

/// The wait before something that failed is tried again: how often it has failed in a row, and how
/// much of [`backoff_secs`]' wait is left.
///
/// It counts the time of the frames that pump its owner, not their number: a frame is not a unit of
/// time on a television that draws thirty of them a second. When the television gets its network back
/// the wait is over, however long it still was, and the ladder starts again ([`network::returns`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Retry { fails: u32, left_us: u32, returns: u32 }

impl Retry {
    /// Nothing has failed: what this holds back is asked at once.
    pub(crate) const READY: Self = Self { fails: 0, left_us: 0, returns: 0 };

    /// The attempt failed, or could not start.
    pub(crate) fn failed(&mut self) {
        let returns = network::returns();
        if self.returns != returns { *self = Self { returns, ..Self::READY }; }
        self.fails = self.fails.saturating_add(1);
        self.left_us = (backoff_secs(self.fails) * 1_000_000.0) as u32;
    }
    /// The attempt was answered: the next failure starts the ladder again. A wait is not cut short:
    /// what has to be asked at once is set to [`Self::READY`].
    pub(crate) fn answered(&mut self) { self.fails = 0; }
    pub(crate) fn tick(&mut self, dt_us: u32) { self.left_us = self.left_us.saturating_sub(dt_us); }
    pub(crate) fn waiting(&self) -> bool { self.left_us > 0 && self.returns == network::returns() }
    /// Failures in a row.
    pub(crate) fn fails(&self) -> u32 { self.fails }

    /// As it is right after the `fails`-th failure in a row.
    #[cfg(test)]
    pub(crate) fn after(fails: u32) -> Self {
        let mut retry = Self::READY;
        for _ in 0..fails { retry.failed(); }
        retry
    }
}

/// One frame of a pump that a test drives by hand.
#[cfg(test)]
pub(crate) const FRAME_US: u32 = 16_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EndpointRefresh { pub sid: ServerId }

/// Advisory requests in first-observation order. Invalid IDs are rejected, never remapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) struct EndpointRefreshSet {
    ids: [ServerId; MAX_SERVERS],
    len: usize,
}

impl Default for EndpointRefreshSet {
    fn default() -> Self { Self { ids: [ServerId::UNSET; MAX_SERVERS], len: 0 } }
}

impl EndpointRefreshSet {
    pub(crate) fn insert(&mut self, request: EndpointRefresh) -> bool {
        if request.sid.raw() as usize >= MAX_SERVERS
            || self.ids[..self.len].contains(&request.sid) { return false; }
        self.ids[self.len] = request.sid;
        self.len += 1;
        true
    }
    pub(crate) fn merge(&mut self, other: Self) {
        for request in other.iter() { self.insert(request); }
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = EndpointRefresh> + '_ {
        self.ids[..self.len].iter().map(|&sid| EndpointRefresh { sid })
    }
    pub(crate) fn emit<H: EndpointRefreshHost>(self, fx: &mut nj_machine::machine::Effects<'_, H>) {
        for request in self.iter() { fx.push(nj_machine::machine::Fx::App(H::endpoint_refresh(request))); }
    }
}

/// A host that can turn one [`EndpointRefresh`] into its own effect, which is what
/// [`EndpointRefreshSet::emit`] needs of it. The app's `AppHost` implements it; `stores` re-exports
/// it as `StoreEffectHost`, the name its machines are written against.
pub(crate) trait EndpointRefreshHost: nj_machine::machine::Host {
    fn endpoint_refresh(request: EndpointRefresh) -> Self::Fx;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_sets_preserve_first_observation_order_and_capacity() {
        let request = |id| EndpointRefresh { sid: ServerId::from_raw(id) };
        let mut first = EndpointRefreshSet::default();
        assert_eq!(first.iter().count(), 0);
        assert!(!first.insert(request(u16::MAX)));
        assert!(!first.insert(request(MAX_SERVERS as u16)));
        first.insert(request(3)); first.insert(request(1)); first.insert(request(3));
        let mut second = EndpointRefreshSet::default();
        second.insert(request(1)); second.insert(request(2)); second.insert(request(0));
        first.merge(second);
        assert_eq!(first.iter().map(|r| r.sid.raw()).collect::<Vec<_>>(), [3, 1, 2, 0]);
        for id in 0..MAX_SERVERS { first.insert(request(id as u16)); }
        assert_eq!(first.iter().count(), MAX_SERVERS);
        assert!(first.iter().count() <= nj_machine::machine::MAX_EMIT_PER_STEP as usize);
        first.merge(first);
        assert_eq!(first.iter().count(), MAX_SERVERS);
    }

    #[test]
    fn the_backoff_doubles_then_holds_at_the_ceiling() {
        assert_eq!(
            backoff_secs(1),
            RETRY_MIN_S,
            "the first retry is the shortest wait"
        );
        assert_eq!(backoff_secs(2), 4.0);
        assert_eq!(backoff_secs(3), 8.0);
        assert_eq!(backoff_secs(4), 16.0);
        assert_eq!(backoff_secs(5), RETRY_MAX_S, "32s is past the ceiling");
        assert_eq!(
            backoff_secs(99),
            RETRY_MAX_S,
            "and it never grows past it (nor overflows)"
        );
    }

    #[test]
    fn a_wait_is_the_same_time_at_any_frame_rate_and_grows_until_an_answer() {
        let waited_ms = |retry: &mut Retry, frame_us: u32| {
            let mut us = 0;
            while retry.waiting() { retry.tick(frame_us); us += frame_us; }
            us / 1_000
        };
        for frame_us in [10_000, 20_000, 40_000] {
            let mut retry = Retry::READY;
            assert!(!retry.waiting(), "nothing has failed yet");
            let waits = [(); 6].map(|_| { retry.failed(); waited_ms(&mut retry, frame_us) });
            assert_eq!(waits, [2_000, 4_000, 8_000, 16_000, 30_000, 30_000], "{frame_us} us a frame");
            retry.answered();
            retry.failed();
            assert_eq!(waited_ms(&mut retry, frame_us), 2_000, "an answer starts the ladder again");
        }
    }

    #[test]
    fn a_wait_is_over_when_the_network_is_back() {
        let mut retry = Retry::after(5);
        assert!(retry.waiting());
        network::reconnected();
        assert!(!retry.waiting(), "asked at once");
        assert_eq!(retry.fails(), 5, "which is no answer yet");
        retry.failed();
        assert_eq!(retry, Retry::after(1), "and the ladder starts again");
        assert!(retry.waiting());
    }
}
