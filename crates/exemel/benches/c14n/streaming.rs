prepared_benchmark!(
    CANON_STREAM_EVENTS,
    register_canon_stream_events,
    C14N_GROUP,
    "stream_events",
    gungraun_config = benchmarks::heap_config(),
    [
        records1000_inclusive(canon_event_inputs::CanonEventInputs::new(1000, "events-records-inclusive")),
        records1000_exclusive(canon_event_inputs::CanonEventInputs::new(1000, "events-records-exclusive")),
        deep128_inclusive(canon_event_inputs::CanonEventInputs::new(128, "events-deep-inclusive")),
        deep128_exclusive(canon_event_inputs::CanonEventInputs::new(128, "events-deep-exclusive")),
    ],
    fn stream_events(input: &canon_event_inputs::CanonEventInputs) -> canon_event_inputs::DrainStats {
        black_box(black_box(input).drain())
    }
);
