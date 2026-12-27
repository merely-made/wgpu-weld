#[cfg(feature = "cef-runtime")]
use std::collections::HashMap;
use std::sync::Mutex;

pub type AuthId = u32;

#[derive(Default)]
pub(crate) struct AuthChallenges {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    next_id: AuthId,
    enabled: bool,
    #[cfg(feature = "cef-runtime")]
    pending: HashMap<AuthId, cef::AuthCallback>,
}

impl AuthChallenges {
    pub(crate) fn set_enabled(&self, enabled: bool) {
        crate::callback_lock(&self.inner).enabled = enabled;
    }

    pub(crate) fn is_enabled(&self) -> bool {
        crate::callback_lock(&self.inner).enabled
    }

    pub(crate) fn next_id(&self) -> AuthId {
        let mut inner = crate::callback_lock(&self.inner);
        inner.next_id = inner.next_id.wrapping_add(1);
        inner.next_id
    }

    #[cfg(feature = "cef-runtime")]
    pub(crate) fn hold(&self, id: AuthId, callback: cef::AuthCallback) {
        crate::callback_lock(&self.inner)
            .pending
            .insert(id, callback);
    }

    #[cfg(feature = "cef-runtime")]
    pub(crate) fn take(&self, id: AuthId) -> Option<cef::AuthCallback> {
        crate::callback_lock(&self.inner).pending.remove(&id)
    }

    #[allow(dead_code)]
    pub(crate) fn outstanding(&self) -> usize {
        #[cfg(feature = "cef-runtime")]
        {
            return crate::callback_lock(&self.inner).pending.len();
        }
        #[cfg(not(feature = "cef-runtime"))]
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answering_is_off_until_the_host_asks_for_it() {
        let a = AuthChallenges::default();
        assert!(
            !a.is_enabled(),
            "a host that never wired auth up must not be left holding requests open"
        );
        a.set_enabled(true);
        assert!(a.is_enabled());
    }

    #[test]
    fn ids_are_unique_per_challenge() {
        let a = AuthChallenges::default();
        let ids: Vec<_> = (0..4).map(|_| a.next_id()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "ids repeated: {ids:?}");
    }

    #[test]
    fn zero_is_never_handed_out() {
        let a = AuthChallenges::default();
        assert_ne!(a.next_id(), 0);
    }

    #[test]
    fn nothing_is_outstanding_before_a_challenge() {
        assert_eq!(AuthChallenges::default().outstanding(), 0);
    }
}
