import ael
import ael.impl
import ael.ref

ael.State(ref.component("guide"), "guide_store") {
    form = "store"
    persistence = "memory"
    access = "owner_only"
    concurrency = "single_owner"
    title = "Sorted Non-Overlapping EPG Store"
    statement = "Stores TV services and per-service Programme vectors sorted by start_at with zero overlaps for O(log N) window lookups."
    preserves = [ref.invariant("non_overlapping_sorted_programs")]
}

impl.Bind(ref.component("guide").state("guide_store")) {
    code = [impl.symbol("Guide", file="crates/marin-guide/src/lib.rs")]
}

ael.Invariant("non_overlapping_sorted_programs") {
    category = "consistency"
    scope = [ref.component("guide")]
    title = "Sorted Non-Overlapping Service Schedules"
    statement = "Each service's programmes remain sorted by start_at with no overlaps, keeping now_next and window binary searches exact across EIT updates."
}

impl.Bind(ref.invariant("non_overlapping_sorted_programs")) {
    verified_by = [
        impl.symbol("created_programme_replaces_those_it_overlaps")
        impl.symbol("window_over_a_large_generated_schedule_matches_a_linear_scan")
        impl.symbol("applying_events_twice_is_the_same_as_once")
    ]
}

ael.Operation(ref.component("guide"), "apply_events") {
    title = "Apply Mirakurun EIT Events"
    statement = "Applies create, update, and remove programme events in place, removing overlapping programmes and propagating shared events."
    writes = [ref.component("guide").state("guide_store")]
    preserves = [ref.invariant("non_overlapping_sorted_programs")]
}

impl.Bind(ref.component("guide").operation("apply_events")) {
    code = [impl.symbol("Guide::new", file="crates/marin-guide/src/lib.rs"), impl.symbol("Guide::apply", file="crates/marin-guide/src/lib.rs")]
    verified_by = [impl.symbol("renamed_main_programme_reaches_its_shared_copy")]
}

ael.Operation(ref.component("guide"), "query_schedule") {
    title = "Query Now/Next, Window, and Search"
    statement = "Binary-searches now/next programmes and visible time windows, and searches across bands, genres, and presets."
    reads = [ref.component("guide").state("guide_store")]
    effects = { forbids = ["io", "blocking"] }
    preserves = [ref.invariant("non_overlapping_sorted_programs")]
}

impl.Bind(ref.component("guide").operation("query_schedule")) {
    code = [
        impl.symbol("Guide::now_next", file="crates/marin-guide/src/lib.rs")
        impl.symbol("Guide::window", file="crates/marin-guide/src/lib.rs")
        impl.symbol("Guide::search", file="crates/marin-guide/src/lib.rs")
    ]
    verified_by = [
        impl.symbol("now_next_across_a_programme_boundary")
        impl.symbol("search_steps_through_matches_by_start_then_service_and_wraps")
    ]
}
