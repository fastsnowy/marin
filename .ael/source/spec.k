import ael
import ael.impl
import ael.ref

ael.State(ref.component("source"), "range_chunk_cache") {
    form = "cache"
    persistence = "memory"
    access = "owner_only"
    concurrency = "mutex"
    invalidation = "Fixed-capacity ChunkCache retains recently fetched HTTP Range chunks for the opened remote file."
    title = "HTTP Range Chunk Cache"
    statement = "Caches fixed-size HTTP Range chunks for recorded TS files so FFmpeg seeks reuse already-fetched segments."
}

impl.Bind(ref.component("source").state("range_chunk_cache")) {
    code = [impl.symbol("HttpRangeReader"), impl.symbol("ChunkCache")]
}

ael.Invariant("http_range_server_guard") {
    category = "safety"
    scope = [ref.component("source")]
    title = "Reject Servers Without Byte-Range Support"
    statement = "HttpRangeReader::open verifies total file length and rejects servers lacking HTTP Range support before returning a reader."
}

impl.Bind(ref.invariant("http_range_server_guard")) {
    verified_by = [
        impl.symbol("range_reader_rejects_servers_without_range_support")
        impl.symbol("range_reader_reads_through_a_chunk_cache")
        impl.symbol("range_reader_is_shared_across_threads")
    ]
}

ael.Operation(ref.component("source"), "fetch_live_stream") {
    interface = ref.interface("mirakurun_http_api")
    title = "Fetch Mirakurun Guide and TS Stream"
    statement = "Queries Mirakurun services/programs/events and opens a decoded MPEG-TS byte stream with tuner priority."
    effects = ["io"]
    errors = {
        Connect = "Mirakurun host unreachable or connection timed out after 5 s."
        Status = "Non-2xx HTTP status such as unknown service ID."
        Decode = "Unexpected JSON payload shape."
    }
}

impl.Bind(ref.component("source").operation("fetch_live_stream")) {
    code = [
        impl.symbol("Client::services", file="crates/marin-source/src/lib.rs")
        impl.symbol("Client::programs", file="crates/marin-source/src/lib.rs")
        impl.symbol("Client::stream", file="crates/marin-source/src/lib.rs")
    ]
    verified_by = [
        impl.symbol("services_parse_with_channels_and_consistent_ids")
        impl.symbol("stream_is_aligned_ts_at_real_time_rate")
        impl.symbol("unknown_service_is_a_status_error")
    ]
}

ael.Operation(ref.component("source"), "manage_reservations") {
    interface = ref.interface("recorder_http_api")
    title = "List, Reserve, and Cancel Timers"
    statement = "Reads recorded programmes and timer reservations and creates or cancels reservations on EPGStation v2 or KonomiTV."
    effects = ["io"]
    preserves = [ref.invariant("http_range_server_guard")]
}

impl.Bind(ref.component("source").operation("manage_reservations")) {
    code = [
        impl.symbol("RecorderClient::recorded", file="crates/marin-source/src/recorder.rs")
        impl.symbol("RecorderClient::add_reserve", file="crates/marin-source/src/recorder.rs")
        impl.symbol("RecorderClient::delete_reserve", file="crates/marin-source/src/recorder.rs")
        impl.symbol("HttpRangeReader::open", file="crates/marin-source/src/range_stream.rs")
    ]
    verified_by = [
        impl.symbol("epgstation_reserves_add_and_delete")
        impl.symbol("konomitv_reservation")
        impl.symbol("epgstation_recorded_prefers_the_ts_file")
    ]
}
