use core::cell::Cell;

use crate::forwarding_alloc::{AllocPolicy, ForwardingAllocator};
use exemel::dom::{NodeAccessError, NodeHandle, NodeProvider};

std::thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static FAIL_NEXT: Cell<bool> = const { Cell::new(false) };
    static MAX_REQUEST: Cell<usize> = const { Cell::new(0) };
}

struct CheckedPolicy;

impl AllocPolicy for CheckedPolicy {
    fn reject(&self, size: usize) -> bool {
        if ACTIVE.try_with(Cell::get).unwrap_or(false) {
            MAX_REQUEST.with(|maximum| maximum.set(maximum.get().max(size)));
            FAIL_NEXT.with(|fail| fail.replace(false))
        } else {
            false
        }
    }
}

#[global_allocator]
static ALLOCATOR: ForwardingAllocator<CheckedPolicy> = ForwardingAllocator(CheckedPolicy);

fn observe<T>(fail: bool, run: impl FnOnce() -> T) -> (T, usize) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ACTIVE.with(|active| active.set(false));
            FAIL_NEXT.with(|fail| fail.set(false));
        }
    }
    assert!(!ACTIVE.with(|active| active.replace(true)));
    let _reset = Reset;
    FAIL_NEXT.with(|next| next.set(fail));
    MAX_REQUEST.with(|maximum| maximum.set(0));
    let result = run();
    let maximum = MAX_REQUEST.with(Cell::get);
    (result, maximum)
}

#[test]
fn external_id_search_returns_the_exact_allocation_failure_without_unwinding() {
    let provider =
        crate::tiny_document::TinyDocument::parse_provider("<r><left><nested/></left><right/></r>");
    let root = provider.root_handle();
    let (result, _) = observe(true, || provider.element_by_id_in(root, "missing"));
    assert_eq!(
        result,
        Err(NodeAccessError::CapacityExceeded {
            resource: "external source ID traversal",
        })
    );
}

#[test]
fn external_id_search_reserves_only_the_pending_sibling_slots_it_needs() {
    let xml = format!("<r>{}{}</r>", "<n>".repeat(64), "</n><right/>".repeat(64));
    let provider = crate::tiny_document::TinyDocument::parse_provider(&xml);
    let root = provider.root_handle();
    let (result, maximum) = observe(false, || provider.element_by_id_in(root, "missing"));
    assert_eq!(result, Ok(None));
    assert!(maximum > 0);
    assert!(
        maximum <= 64 * size_of::<NodeHandle>(),
        "largest reservation was {maximum} bytes"
    );
}
