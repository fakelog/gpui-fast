use std::{collections::BTreeMap, sync::Arc};

enum Evidence {
    Pending,
    Labels(Arc<str>, Arc<str>),
    Invalid,
}

/// Keys are live registry global names; the object's native identity additionally
/// distinguishes re-bindings whose global names or object IDs have been recycled.
pub(super) struct Bindings<P>(BTreeMap<u32, Option<(P, Evidence)>>);

impl<P: PartialEq> Bindings<P> {
    pub(super) fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub(super) fn add(&mut self, name: u32, bind: impl FnOnce() -> Option<P>) -> Option<P> {
        use std::collections::btree_map::Entry;
        match self.0.entry(name) {
            Entry::Vacant(v) => {
                v.insert(bind().map(|p| (p, Evidence::Pending)));
                None
            }
            // Two advertisements for one live name are inconsistent.
            Entry::Occupied(mut o) => o.insert(None).map(|(p, _)| p),
        }
    }

    pub(super) fn remove(&mut self, name: u32) -> Option<Option<P>> {
        self.0.remove(&name).map(|b| b.map(|(p, _)| p))
    }

    pub(super) fn identity(&mut self, name: u32, proxy: &P, i: String, s: String) -> bool {
        let Some(Some((current, evidence))) = self.0.get_mut(&name) else {
            return false;
        };
        if proxy != current || matches!(evidence, Evidence::Invalid) {
            return false;
        }
        *evidence = if matches!(evidence, Evidence::Pending) && !i.is_empty() && !s.is_empty() {
            Evidence::Labels(i.into(), s.into())
        } else {
            // The protocol promises *one* event, even if a second tuple matches.
            Evidence::Invalid
        };
        true
    }

    pub(super) fn labels(&self) -> Option<(Arc<str>, Arc<str>)> {
        if self.0.len() != 1 {
            return None;
        }
        match self.0.values().next()? {
            Some((_, Evidence::Labels(i, s))) => Some((i.clone(), s.clone())),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Bindings;

    #[test]
    fn only_a_single_live_unambiguous_binding_can_supply_labels() {
        let mut b = Bindings::new();
        assert_eq!(b.labels(), None);
        b.add(7, || Some(1));
        assert_eq!(b.labels(), None);
        assert!(b.identity(7, &1, "i".into(), "s".into()));
        assert_eq!(b.labels().unwrap().0.as_ref(), "i");
        b.add(8, || Some(2));
        assert_eq!(b.labels(), None);
        assert!(b.identity(8, &2, "other".into(), "s".into()));
        assert_eq!(b.labels(), None);
        assert_eq!(b.remove(7), Some(Some(1)));
        assert_eq!(b.labels().unwrap().0.as_ref(), "other");
        b.remove(8);
        b.add(8, || Some(3));
        assert!(!b.identity(8, &2, "stale".into(), "s".into()));
        assert_eq!(b.labels(), None);
        assert!(b.identity(8, &3, "new".into(), "s".into()));
    }

    #[test]
    fn empty_or_repeated_identity_withdraws_until_a_new_binding() {
        for first in ["", "a"] {
            let mut b = Bindings::new();
            b.add(2, || Some(10));
            b.identity(2, &10, first.into(), "seat".into());
            assert_eq!(b.labels().is_some(), !first.is_empty());
            b.identity(2, &10, "a".into(), "seat".into());
            assert_eq!(b.labels(), None);
            assert!(!b.identity(2, &10, "b".into(), "seat".into()));
            assert_eq!(
                b.add(2, || panic!("duplicate global must not bind again")),
                Some(10)
            );
            assert_eq!(b.labels(), None);
        }
    }
}
