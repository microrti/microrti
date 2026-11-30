//! The joined federates as the coordination state machines know them.
//!
//! The component keeps its own small table (handle, name, type) so that it stays self-contained: the
//! federation feeds it through the lifecycle hooks of [`super::Coordination`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::snapshot::SavedFederate;
use crate::handles::FederateHandle;

/// Name and type of a joined federate (4.11).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Member {
    /// Federate name, unique among the joined federates.
    pub(crate) name: String,
    /// Federate type: federates of one type can restore each other's saved state (4.1.2).
    pub(crate) federate_type: String,
}

/// Joined federates plus the handles of the federates that were joined once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Roster {
    joined: BTreeMap<FederateHandle, Member>,
    /// Handles that designated a federate of this federation execution and no longer do. They are valid
    /// designators in a synchronization set (4.14) although the registration then fails.
    former: BTreeSet<FederateHandle>,
}

impl Roster {
    /// Adds a joined federate. Returns false (and only refreshes name and type) when the handle is
    /// already joined.
    pub(crate) fn join(&mut self, handle: FederateHandle, name: &str, federate_type: &str) -> bool {
        self.former.remove(&handle);
        let member = Member { name: name.to_owned(), federate_type: federate_type.to_owned() };
        self.joined.insert(handle, member).is_none()
    }

    /// Removes a federate; `None` when it was not joined.
    pub(crate) fn leave(&mut self, handle: FederateHandle) -> Option<Member> {
        let member = self.joined.remove(&handle)?;
        self.former.insert(handle);
        Some(member)
    }

    /// Is the handle the one of a joined federate?
    pub(crate) fn is_joined(&self, handle: FederateHandle) -> bool {
        self.joined.contains_key(&handle)
    }

    /// Does or did the handle designate a federate of this federation execution?
    pub(crate) fn is_known(&self, handle: FederateHandle) -> bool {
        self.joined.contains_key(&handle) || self.former.contains(&handle)
    }

    /// Name and type of a joined federate.
    pub(crate) fn get(&self, handle: FederateHandle) -> Option<&Member> {
        self.joined.get(&handle)
    }

    /// Handles of the joined federates in ascending order.
    pub(crate) fn handles(&self) -> impl Iterator<Item = FederateHandle> + '_ {
        self.joined.keys().copied()
    }

    /// The joined federates in ascending handle order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (FederateHandle, &Member)> + '_ {
        self.joined.iter().map(|(handle, member)| (*handle, member))
    }

    /// Number of joined federates.
    pub(crate) fn len(&self) -> usize {
        self.joined.len()
    }

    /// True when no federate is joined.
    pub(crate) fn is_empty(&self) -> bool {
        self.joined.is_empty()
    }

    /// Handles that designated a federate once and no longer do.
    pub(crate) fn former(&self) -> &BTreeSet<FederateHandle> {
        &self.former
    }

    /// The joined federates as they are recorded in a snapshot.
    pub(crate) fn census(&self) -> Vec<SavedFederate> {
        self.iter()
            .map(|(handle, member)| SavedFederate {
                handle,
                name: member.name.clone(),
                federate_type: member.federate_type.clone(),
            })
            .collect()
    }

    /// Federation restore: the joined federates become the saved ones. The handles in use before the
    /// restore stay known as former handles, together with the former handles recorded at save time.
    pub(crate) fn replace(&mut self, census: &[SavedFederate], saved_former: &BTreeSet<FederateHandle>) {
        self.former.extend(self.joined.keys().copied());
        self.former.extend(saved_former.iter().copied());
        self.joined = census
            .iter()
            .map(|saved| {
                let member = Member { name: saved.name.clone(), federate_type: saved.federate_type.clone() };
                (saved.handle, member)
            })
            .collect();
        for handle in self.joined.keys() {
            self.former.remove(handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: FederateHandle = FederateHandle(1);
    const B: FederateHandle = FederateHandle(2);
    const C: FederateHandle = FederateHandle(3);

    #[test]
    fn join_and_leave_keep_the_former_handles() {
        let mut roster = Roster::default();
        assert!(roster.is_empty());
        assert!(roster.join(A, "a", "T"));
        assert!(roster.join(B, "b", "U"));
        assert!(!roster.join(B, "b2", "U"), "a second join of the same handle is not a new member");
        assert_eq!(roster.get(B).map(|m| m.name.as_str()), Some("b2"));
        assert_eq!(roster.len(), 2);
        assert_eq!(roster.handles().collect::<Vec<_>>(), [A, B]);

        assert_eq!(roster.leave(A).map(|m| m.federate_type), Some("T".to_owned()));
        assert_eq!(roster.leave(A), None);
        assert!(!roster.is_joined(A));
        assert!(roster.is_known(A));
        assert!(!roster.is_known(C));
        assert_eq!(roster.former().iter().copied().collect::<Vec<_>>(), [A]);

        assert!(roster.join(A, "again", "T"), "a handle given out again is joined, not former");
        assert!(roster.former().is_empty());
    }

    #[test]
    fn census_lists_the_joined_federates_in_handle_order() {
        let mut roster = Roster::default();
        roster.join(B, "b", "U");
        roster.join(A, "a", "T");
        let census = roster.census();
        assert_eq!(census.len(), 2);
        assert_eq!(
            (census[0].handle, census[0].name.as_str(), census[0].federate_type.as_str()),
            (A, "a", "T")
        );
        assert_eq!(
            (census[1].handle, census[1].name.as_str(), census[1].federate_type.as_str()),
            (B, "b", "U")
        );
    }

    #[test]
    fn replace_installs_the_saved_federates() {
        let mut roster = Roster::default();
        roster.join(B, "b", "U");
        roster.join(C, "c", "T");
        let census = vec![
            SavedFederate { handle: A, name: "saved-a".into(), federate_type: "T".into() },
            SavedFederate { handle: B, name: "saved-b".into(), federate_type: "U".into() },
        ];
        let saved_former = BTreeSet::from([FederateHandle(9), A]);
        roster.replace(&census, &saved_former);
        assert_eq!(roster.handles().collect::<Vec<_>>(), [A, B]);
        assert_eq!(roster.get(A).map(|m| m.name.as_str()), Some("saved-a"));
        assert_eq!(roster.get(B).map(|m| m.name.as_str()), Some("saved-b"));
        assert!(roster.is_known(C), "the handle used before the restore stays a valid designator");
        assert!(roster.is_known(FederateHandle(9)));
        assert_eq!(roster.former().iter().copied().collect::<Vec<_>>(), [C, FederateHandle(9)]);
    }
}
