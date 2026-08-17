# Serialization value inventory

This inventory describes the value mappings in `exemel::serialization`.
In the tables, "Both" means input and output through elements and events.
Element input requires the `dom` feature.
It accepts either document store or a navigator that the caller supplies.
Parsing helpers such as `FromXmlElement::from_xml` require one of the two stores.
They use compact storage when `readonly-dom` is the only store that is enabled.

Element output requires `readwrite-dom`.
Event mapping is always available.
Neither mapping requires `std`, and all implementations use `alloc`.

The tests are in `crates/exemel/tests/serialization/`.
Each name in the Tests column identifies a test that covers the listed representation.
The shared test helper `all` is in `tests/serialization/support/mod.rs`.
It exercises event input, event output, element input, direct string output, and document construction.
It compares each decoded value with the original value.

## Mapping resource limits

`Limits` controls memory use and repeated decoding work.
Untagged enums try each candidate until one matches.
The default allows 4096 candidate trials and one million captured or replayed events per mapping.
`with_variant_trials` and `with_replay_events` change these limits.
Nested values and buffered retries share the counters.
A resource-limit error stops retries immediately.
Enum errors retain at most four candidate failures and summarize nested enum failures.

Public-event adapters and event encoders limit their name tables.
The defaults allow 65,536 distinct strings and 1 MiB of string data, excluding predefined names.
`with_name_entries` and `with_name_bytes` change these limits.
The limits apply before the table copies each new string.
Record streams start fresh tables between records.
Other sessions keep bounded tables until the session ends.
Previously returned values keep their own names after a record boundary.

Typed input requires resolved namespaces, expanded entities, and disabled error recovery.
DOM loading, byte-chunk loading, seeds, and byte projections reject incompatible reader options with `Error::Parse(UnsupportedFeature)`.
`Projection::bytes` returns a `Result` so it can report this error before reading input.
An unprefixed `xmlns` attribute is a namespace declaration, not a mapped attribute.
Mapping derives and captured attribute output reject that attribute name.
An element named `xmlns` remains legal.

## Binary values

| Type | Support | XML representation | Additional requirements | Tests |
|---|---|---|---|---|
| `Binary<Vec<u8>>`, `Base64<Vec<u8>>` | Both | Padded RFC 4648 base64 text | None | `known_fixtures_and_arrays_round_trip`, `strict_binary_lexical_forms_and_zero_depth_output`, `binary_budgets_apply_to_decoded_and_encoded_values` |
| `Binary<[u8; N]>`, `Base64<[u8; N]>` | Both | Base64 text with exactly `N` decoded bytes | Any const length, including zero | Same binary tests |
| `Hex<Vec<u8>>`, `Hex<[u8; N]>` | Both | Hexadecimal text, two digits per byte | Arrays require exactly `N` bytes | Same binary tests |
| `Binary<Box<[u8]>>`, `Hex<Box<[u8]>>` | Both | Base64 or hexadecimal bytes | Owned boxed byte storage | Same binary tests |
| `Binary<T>`, `Hex<T>` with `T: AsRef<[u8]>` | Output | Base64 or hexadecimal bytes | Includes borrowed byte slices without a copy | Same binary tests |
| `Binary<String>`, `BinaryString` | Both | Base64 of the UTF-8 bytes | Input rejects invalid UTF-8 | `known_fixtures_and_arrays_round_trip` |
| `Hex<String>` | Both | Hexadecimal UTF-8 bytes | Input rejects invalid UTF-8 | `c_strings_are_never_lossy` |
| `Vec<u8>`, `[u8; N]` without an adapter | Both | Numeric `item` elements | No implicit binary encoding | `known_fixtures_and_arrays_round_trip` |

Base64 input rejects whitespace, missing padding, excess padding, and nonzero unused bits.
Hexadecimal input accepts either letter case.
It rejects whitespace, prefixes, odd lengths, and invalid digits.
Hexadecimal output uses lowercase letters.
Empty text represents zero bytes.
An array length mismatch is an error.

`Limits::binary_bytes` limits the decoded bytes on input and the original bytes on output.
The default is 16 MiB for each binary value.
The decoder computes the decoded length before it allocates the byte buffer.
`Limits::scalar_bytes` also limits the encoded text.
A Rust string can contain characters that XML text forbids, such as NUL.
For such a string, use `BinaryString` or `Hex<String>`.

## Ownership and mutable containers

| Type | Support | XML representation | Additional requirements | Tests |
|---|---|---|---|---|
| `Box<T>` | Both | The representation of `T` | None | `built_in_scalars_and_unit_support_all_four_directions` |
| `Rc<T>` | Both | The representation of `T` | Owned event input requires `T: 'static`. Borrowed input has no such requirement | `shared_pointers_delegate_and_weak_input_retains_owner`, `recursive_rc_and_arc_states_are_finite` |
| `Arc<T>` | Both | The representation of `T` | `target_has_atomic = "ptr"`. Owned event input requires `T: 'static` | Same pointer tests |
| `Cow<'_, str>` | Output | XML string text | Borrows the current string for output. Owned input uses `String`. The borrowed input traits also accept `Cow<'_, str>` | `borrowed_output_does_not_require_static_storage` |
| `WeakRc<T>` | Both | The representation of `T` | Explicit adapter for `rc::Weak<T>` | `shared_pointers_delegate_and_weak_input_retains_owner` |
| `WeakArc<T>` | Both | The representation of `T` | `target_has_atomic = "ptr"`. Explicit adapter for `sync::Weak<T>` | Same weak-pointer test |
| `Snapshot<Cell<T>>` | Both | The representation of `T` | `T: Copy` | `cell_snapshot_borrow_failures_and_buffers` |
| `Snapshot<RefCell<T>>` | Both | The representation of `T` | Failed shared borrows return errors | Same cell test |
| `Snapshot<Mutex<T>>`, `Snapshot<RwLock<T>>` | Both | The representation of `T` | `std`. Unavailable or poisoned locks return errors | `lock_and_atomic_snapshots` |
| `Snapshot<AtomicBool>`, `Snapshot<AtomicI8>`, `Snapshot<AtomicU8>` | Both | Boolean or integer text | `target_has_atomic = "8"` | `atomic_snapshots_use_values_not_addresses` |
| `Snapshot<AtomicI16>`, `Snapshot<AtomicU16>` | Both | Integer text | `target_has_atomic = "16"` | Same atomic test |
| `Snapshot<AtomicI32>`, `Snapshot<AtomicU32>` | Both | Integer text | `target_has_atomic = "32"` | Same atomic test |
| `Snapshot<AtomicI64>`, `Snapshot<AtomicU64>` | Both | Integer text | `target_has_atomic = "64"` | Same atomic test |
| `Snapshot<AtomicIsize>`, `Snapshot<AtomicUsize>` | Both | Integer text | `target_has_atomic = "ptr"` | Same atomic test |

`Box`, `Rc`, and `Arc` create event states and sources only when they are needed.
Thus recursive Rust types have finite mapping state.
The lifetime-aware input traits also delegate through `Box`, `Rc`, and `Arc`.
These mappings keep only text borrows from the source and create recursive event states lazily.
`borrowed_pointer_input_keeps_the_source_lifetime` covers these borrowed pointer mappings.

A field of a borrowed result can have a shorter lifetime than its source.
The bound is `'de: 'a`, not `T: 'de`.
The borrowed event factory chooses a separate lifetime for its state.
Three tests in `tests/serialization/ownership.rs` cover these shorter lifetimes.
They test events, document elements, and recursive derived types.

The depth limit stops excessive XML nesting.
Shared pointers encode values, not pointer identity.
Ordinary tree mapping does not preserve cycles.

A weak adapter returns an error when its pointer has expired.
On input, a weak adapter keeps a strong owner of the decoded value.
`retained_owner` returns that owner, and `into_parts` returns both handles.
Thus the adapter never returns a weak pointer that has no live owner.

On input, `Snapshot` constructs the container from the decoded value.
Output reads the container one time for each operation.
It uses `try_lock` and `try_read`, so a lock that is not available causes an error and not a block.
Atomic loads use `SeqCst`.
The mapping does not encode lock state, reference counts, or memory addresses.
Raw pointers, `AtomicPtr`, and `UnsafeCell` have no value mappings.

Event output for `Snapshot` and weak adapters stores a bounded event snapshot before it emits the value.
The snapshot counts event storage and payload bytes against `Limits::buffered_bytes`.
Borrows and lock guards end when the snapshot is complete.
Element output holds the borrow or guard while it writes the value directly.

## Standard-library values

| Type | Support | XML representation | Additional requirements | Tests |
|---|---|---|---|---|
| `NonZeroU8`, `NonZeroU16`, `NonZeroU32`, `NonZeroU64`, `NonZeroU128`, `NonZeroUsize` | Both | Rust decimal integer text | Zero and out-of-range values fail | `values_and_socket_metadata_round_trip_losslessly` |
| `NonZeroI8`, `NonZeroI16`, `NonZeroI32`, `NonZeroI64`, `NonZeroI128`, `NonZeroIsize` | Both | Rust signed decimal integer text | Zero and out-of-range values fail | Same standard-value test |
| `Range<T>` | Both | Ordered `item` children: start, end | The mapping traits for `T` | Same standard-value test |
| `RangeInclusive<T>` | Both | Ordered `item` children: start, end | `T: PartialOrd`. Rejects an exhausted state that the endpoints cannot represent | Same standard-value test |
| `RangeFrom<T>` | Both | One `item`: start | The mapping traits for `T` | Same standard-value test |
| `RangeTo<T>`, `RangeToInclusive<T>` | Both | One `item`: end | The Rust destination type sets inclusion | Same standard-value test |
| `RangeFull` | Both | Empty element | None | Same standard-value test |
| `Bound<T>` | Both | Two `item` children: numeric tag, optional value | `0` = unbounded, `1` = included, `2` = excluded. Rejects mismatched tags and payloads | Same standard-value test |
| `PhantomData<T>` | Both | Empty element | No mapping bounds on `T` | Same standard-value test |
| `BinaryHeap<T>` | Both | Repeated `item` children | Input requires `T: Ord`. Output keeps heap iteration order | Same standard-value test |
| `Duration` | Both | Two `item` children: whole seconds (`u64`), nanoseconds (`u32`) | Nanoseconds must be below one billion | Same standard-value test |
| `SystemTime` | Both | Two `item` children: before-epoch flag, `Duration` from `UNIX_EPOCH` | `std`. Rejects values outside the platform range | `paths_os_strings_and_times_round_trip_losslessly` |
| `InstantOffset` | Both | Two `item` children: before-origin flag, `Duration` | `std`. Explicit adapter for `Instant` with an origin that the caller selects | Same platform test |
| `IpAddr`, `Ipv4Addr`, `Ipv6Addr` | Both | Rust address text | Available through `core::net`, without `std` | `values_and_socket_metadata_round_trip_losslessly` |
| `SocketAddrV4` | Both | Rust `address:port` text | No `std` requirement | Same standard-value test |
| `SocketAddrV6` | Both | Four `item` children: IPv6 address, port, flow information, scope ID | No `std` requirement | Same standard-value test |
| `SocketAddr` | Both | Four `item` children: IP address, port, flow information, scope ID | IPv4 requires zero flow information and scope ID | Same standard-value test |
| `CString` | Both | UTF-8 XML text without the terminating NUL | Rejects invalid UTF-8, interior NUL, and XML-forbidden characters | `c_strings_are_never_lossy` |
| `CStr` | Output | Same text representation as `CString` | Input uses owned `CString` | Same C-string test |
| `PathBuf`, `OsString` | Both | UTF-8 XML text | `std`. Non-UTF-8 data and XML-forbidden characters fail | `paths_os_strings_and_times_round_trip_losslessly` |
| `Path`, `OsStr` | Output | Same text representation as their owned types | `std`. Input uses `PathBuf` or `OsString` | Same platform test |
| `PlatformBytes<CString>` | Both | Base64 bytes without the terminating NUL | Input rejects interior NUL | `c_strings_are_never_lossy` |
| `PlatformBytes<OsString>`, `PlatformBytes<PathBuf>` on Unix | Both | Base64 of the original OS bytes | `std` and `cfg(unix)` | `paths_os_strings_and_times_round_trip_losslessly` |
| `PlatformBytes<OsString>`, `PlatformBytes<PathBuf>` on Windows | Both | Base64 of little-endian UTF-16 code units | `std` and `cfg(windows)`. Input requires complete pairs | Same platform test, Windows-only branch |

Single text values use their Rust `FromStr` and `Display` forms, unless the table gives a different representation.
The nonzero numeric types and the network addresses do not trim whitespace.
Compound values use tuples, so their input requires the exact number of ordered items.
Their event output produces one event at a time and keeps no event buffer.
`native_compounds_need_no_event_buffer` and `native_times_need_no_event_buffer` cover input and output with `buffered_bytes(0)`.
`compound_event_output_is_lazy_and_limits_precede_sources` makes sure that output reaches each field only after it applies the entry limit.

All representations keep the listed data, including IPv6 flow information and scope IDs.

An `Instant` has no portable epoch.
Construct `InstantOffset::new(value, origin)` before output.
After input, call `resolve(origin)` with the same origin to get the original instant.
The mapper never reads a clock while it encodes or decodes.

`PlatformBytes` keeps non-UTF-8 data without replacement characters.
Unix OS bytes and Windows UTF-16 bytes are different formats.
Decode them on the same platform family.
On Windows, the mapping keeps unpaired surrogate code units.
The Windows test branch requires a Windows test host.

## Output order

| Type | Support | Ordering rule | Additional requirements | Tests |
|---|---|---|---|---|
| Ordinary maps and sets | Both | Native collection iteration order | No additional ordering bounds | `collection_output_does_not_require_input_ordering_or_hashing_bounds`, `hash_collections_support_custom_hashers_and_native_order`, `sorted_adapters_are_opt_in_and_budgeted` |
| `SortedMap<M>` | Both | Ascending Rust key order on output | `M` is a supported map, and its keys implement `Ord` | `sorted_adapters_are_opt_in_and_budgeted` |
| `SortedSet<S>` | Both | Ascending Rust value order on output | `S` is a supported sequence or set, and its values implement `Ord` | Same sorting test |

Sorting is explicit.
It does not change the ordinary map or set implementations.
`SortedMap` keeps the `entry` representation with `key` and `value` children.
Input delegates to the underlying collection, including its duplicate policy.
For repeatable output, `Ord` must agree with key equality.

Sorted output stores one reference for each set value or one pair of references for each map entry.
Before it keeps the next reference, it applies the `collection_entries` limit and the `buffered_bytes` limit.
Sorting takes O(n log n) comparisons and does not clone values.
It does not canonicalize XML, sort struct fields, or change attribute rules.
Struct output keeps the declaration order for content and prepares attributes before content.

In this inventory, only `Snapshot<T>`, `WeakRc<T>`, and `WeakArc<T>` keep event snapshots.
`SortedMap<M>` and `SortedSet<S>` keep references for sorting, not XML events.
These five adapters explicitly select buffering and enforce `Limits::buffered_bytes`.
Ordinary native values do not require that budget, unless they contain an explicitly buffered adapter.
