use super::inventory::{Change, Inventory};
use gpui::DisplayId;

fn display(id: &u32) -> Option<DisplayId> {
    Some(DisplayId::new(*id as u64))
}

#[test]
fn barrier_cannot_hide_partial_or_unsupported_output() {
    let mut inventory = Inventory::new();
    let empty = inventory.snapshot(display).unwrap();
    assert!(empty.outputs.is_empty());
    inventory.bind(41, 4, Some(13));
    assert!(!empty.revision.is_current());
    inventory.change(&13, Change::Name("DP-1"));
    assert!(inventory.snapshot(display).is_err());
    inventory.change(&13, Change::Done);
    let settled = inventory.snapshot(display).unwrap();
    assert_eq!(settled.outputs[0].name, "DP-1");
    inventory.bind(42, 1, None);
    assert!(!settled.revision.is_current());
    assert!(inventory.snapshot(display).is_err());
    let unsupported = inventory.revision();
    inventory.remove(42);
    assert!(!unsupported.is_current());
    assert!(inventory.snapshot(display).is_ok());
}

#[test]
fn stale_handle_cannot_select_same_name_and_protocol_id_again() {
    let mut inventory = Inventory::new();
    inventory.bind(41, 4, Some(13));
    inventory.change(&13, Change::Name("DP-1"));
    inventory.change(&13, Change::Done);
    let old = inventory
        .snapshot(display)
        .unwrap()
        .outputs
        .remove(0)
        .target;
    inventory.remove(41);
    inventory.bind(41, 4, Some(13));
    inventory.change(&13, Change::Name("DP-1"));
    inventory.change(&13, Change::Done);
    let new = inventory
        .snapshot(display)
        .unwrap()
        .outputs
        .remove(0)
        .target;
    assert_ne!(old, new);
    assert_eq!(inventory.resolve(&old, display), None);
    assert_eq!(inventory.resolve(&new, display), display(&13));
}

#[test]
fn partial_reconfiguration_and_ambiguous_names_refuse_exact_mapping() {
    let mut inventory = Inventory::new();
    inventory.bind(41, 4, Some(13));
    inventory.change(&13, Change::Name("DP-1"));
    inventory.change(&13, Change::Done);
    let settled = inventory.snapshot(display).unwrap();
    inventory.change(&13, Change::Property);
    assert!(!settled.revision.is_current());
    assert!(
        inventory
            .resolve(&settled.outputs[0].target, display)
            .is_none()
    );
    inventory.change(&13, Change::Done);
    assert_eq!(
        inventory.resolve(&settled.outputs[0].target, display),
        display(&13)
    );
    inventory.bind(42, 4, Some(17));
    inventory.change(&17, Change::Done);
    assert!(inventory.snapshot(display).is_err());
    inventory.change(&17, Change::Name("DP-1"));
    inventory.change(&17, Change::Done);
    assert!(inventory.snapshot(display).is_err());
    assert_eq!(inventory.resolve(&settled.outputs[0].target, display), None);
    inventory.remove(42);
    assert!(inventory.snapshot(|_| None).is_err());
}

#[test]
fn late_bind_gets_one_retry_and_one_terminal_result() {
    use super::{Completion, Slot, Sync};
    let now = std::time::Instant::now();
    let mut slot = Slot::default();
    let mut receiver = slot.begin(now).unwrap();
    assert!(matches!(
        slot.done(now, true, Sync { follow_up: false }),
        Completion::Retry
    ));
    assert!(slot.begin(now).is_none());
    let Completion::Reply(tx, false) = slot.done(now, true, Sync { follow_up: true }) else {
        panic!("unbounded retry")
    };
    tx.send(Err(anyhow::anyhow!("still incomplete"))).unwrap();
    assert!(receiver.try_recv().unwrap().unwrap().is_err());
}

#[test]
fn canceled_and_timed_out_requests_do_not_release_wire_slot_early() {
    use super::{Completion, Slot, Sync, TIMEOUT};
    let now = std::time::Instant::now();
    let mut slot = Slot::default();
    drop(slot.begin(now).unwrap());
    assert!(slot.begin(now + TIMEOUT).is_none());
    assert!(matches!(
        slot.done(now + TIMEOUT, true, Sync { follow_up: false }),
        Completion::Ignore
    ));
    let mut fresh = slot.begin(now + TIMEOUT).unwrap();
    assert!(fresh.try_recv().unwrap().is_none());
    let Completion::Reply(_, true) =
        slot.done(now + TIMEOUT + TIMEOUT, true, Sync { follow_up: false })
    else {
        panic!("expired callback must not retry or succeed")
    };
    assert!(slot.begin(now + TIMEOUT + TIMEOUT).is_some());
}

#[test]
fn complete_sibling_and_non_v4_output_are_never_a_partial_success() {
    let mut inventory = Inventory::new();
    inventory.bind(41, 4, Some(13));
    inventory.change(&13, Change::Name("DP-1"));
    inventory.change(&13, Change::Done);
    inventory.bind(42, 3, Some(14));
    inventory.change(&14, Change::Done);
    assert!(inventory.snapshot(display).is_err());
    inventory.remove(42);
    inventory.bind(42, 4, Some(14));
    inventory.change(&14, Change::Name("DP-2"));
    inventory.change(&14, Change::Done);
    let snapshot = inventory.snapshot(display).unwrap();
    assert_eq!(snapshot.outputs.len(), 2);
    let first = &snapshot.outputs[0].target;
    let second = &snapshot.outputs[1].target;
    assert_ne!(first, second);
    assert_eq!(inventory.resolve(second, display), display(&14));
    let retired = inventory.remove(41);
    // Like registry dispatch: release the retired owner after leaving the state
    // borrow, before callbacks; removal revokes the token even if its row survives.
    drop(retired);
    assert!(!first.is_live());
    assert!(second.is_live());
    assert!(!snapshot.revision.is_current());
    assert_eq!(inventory.resolve(first, display), None);
}
