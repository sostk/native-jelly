//! Per-application consent resources. The owner supplies both sides of every logical transition;
//! this adapter only performs persistence/publication side effects (telemetry's own, in
//! `telemetry::transition`) or records fixture effects.

use crate::telemetry::consent::Consent;

enum Resources {
    Live,
    #[cfg(test)]
    Fixture(FixtureResources),
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct FixtureResources {
    pub transitions: Vec<(Consent, Consent)>,
    pub forgotten: Vec<Consent>,
}

pub(crate) struct ConsentAdapter {
    resources: Resources,
}

impl ConsentAdapter {
    pub(crate) fn live() -> Self {
        Self {
            resources: Resources::Live,
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture() -> Self {
        Self {
            resources: Resources::Fixture(FixtureResources::default()),
        }
    }

    /// Commit an already-decided transition. In particular, the live resource path receives the
    /// owner's previous value instead of consulting the process-global publication as a second
    /// logical authority.
    pub(crate) fn commit(&mut self, previous: &Consent, next: &Consent) {
        match &mut self.resources {
            Resources::Live => crate::telemetry::transition::commit(previous, next),
            #[cfg(test)]
            Resources::Fixture(resources) => {
                resources.transitions.push((previous.clone(), next.clone()));
            }
        }
    }

    /// End the prior account's tenure over telemetry. The prior state is explicit for the owner
    /// boundary and for fixture evidence; live erasure remains prospective.
    pub(crate) fn forget(&mut self, prior: &Consent) {
        match &mut self.resources {
            Resources::Live => crate::telemetry::transition::forget(prior),
            #[cfg(test)]
            Resources::Fixture(resources) => resources.forgotten.push(prior.clone()),
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture_resources(&self) -> &FixtureResources {
        match &self.resources {
            Resources::Fixture(resources) => resources,
            Resources::Live => panic!("live ConsentAdapter has no fixture resources"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ConsentAdapter;
    use crate::telemetry::consent::{self, Consent};

    fn decision(id: &str) -> Consent {
        Consent {
            asked_version: consent::POLICY_VERSION,
            errors: true,
            usage: false,
            install_id: None,
            errors_id: Some(id.into()),
            ..Default::default()
        }
    }

    #[test]
    fn fixture_records_committed_transitions_in_order() {
        let first = decision("first");
        let second = decision("second");
        let third = decision("third");
        let mut adapter = ConsentAdapter::fixture();

        adapter.commit(&first, &second);
        adapter.commit(&second, &third);

        assert_eq!(
            adapter.fixture_resources().transitions,
            vec![(first, second.clone()), (second, third)]
        );
        assert!(adapter.fixture_resources().forgotten.is_empty());
    }

    #[test]
    fn fixture_records_forgotten_prior_state() {
        let prior = decision("prior");
        let mut adapter = ConsentAdapter::fixture();

        adapter.forget(&prior);

        assert_eq!(adapter.fixture_resources().forgotten, vec![prior]);
        assert!(adapter.fixture_resources().transitions.is_empty());
    }

    #[test]
    fn fixture_neither_reads_nor_publishes_the_global_snapshot() {
        let _serial = nj_base::testlock::serial();
        let published_before = consent::current();
        let revision_before = consent::revision();
        let previous = decision("owned");
        let next = Consent::default();
        let mut adapter = ConsentAdapter::fixture();

        adapter.commit(&previous, &next);
        adapter.forget(&next);

        assert_eq!(consent::current(), published_before);
        assert_eq!(consent::revision(), revision_before);
    }

    #[test]
    fn fixture_does_not_write_the_consent_file() {
        struct Redirect(std::path::PathBuf);
        impl Drop for Redirect {
            fn drop(&mut self) {
                crate::telemetry::redirect_for_test(None);
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let _serial = nj_base::testlock::serial();
        let dir = std::env::temp_dir().join(format!(
            "nativejelly-consent-adapter-fixture-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _redirect = Redirect(dir.clone());
        let file = dir.join("telemetry.json");
        crate::telemetry::redirect_for_test(Some(file.clone()));
        let previous = decision("owned");
        let next = Consent::default();
        let mut adapter = ConsentAdapter::fixture();

        adapter.commit(&previous, &next);
        adapter.forget(&next);

        assert!(!file.exists());
    }

    /// Copilot review on PR #105, finding 6. `transition::commit`/`transition::forget` call
    /// `telemetry::persistence::record`/`forget` — a genuine storage-helper round trip on the
    /// television — and must not run that call on the caller's own thread, since the caller here
    /// is the frame loop's message dispatch (`app::bridge::AppRig::deliver`). `release/v0.6`'s
    /// equivalent (`telemetry::mod.rs::record_with_receipt`/`forget_with_receipt`) submitted the
    /// same work to `nj_base::storage_worker` for exactly this reason; this test pins the live
    /// adapter to the same off-thread contract.
    #[test]
    fn commit_live_persists_off_the_calling_thread() {
        struct Redirect(std::path::PathBuf);
        impl Drop for Redirect {
            fn drop(&mut self) {
                crate::telemetry::redirect_for_test(None);
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let _serial = nj_base::testlock::serial();
        let dir = std::env::temp_dir().join(format!(
            "nativejelly-consent-adapter-live-thread-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _redirect = Redirect(dir.clone());
        let file = dir.join("telemetry.json");
        crate::telemetry::redirect_for_test(Some(file));

        let caller_thread = std::thread::current().id();
        let previous = decision("owned");
        let next = Consent::default();
        let mut adapter = ConsentAdapter::live();

        adapter.commit(&previous, &next);
        nj_base::storage_worker::drain_for_test();
        assert_ne!(
            crate::telemetry::persistence::last_call_thread(),
            Some(caller_thread),
            "transition::commit must persist off the frame thread, not inline"
        );

        adapter.forget(&next);
        nj_base::storage_worker::drain_for_test();
        assert_ne!(
            crate::telemetry::persistence::last_call_thread(),
            Some(caller_thread),
            "transition::forget must persist off the frame thread, not inline"
        );
    }

}
