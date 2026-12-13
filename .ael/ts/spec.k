import ael
import ael.impl
import ael.ref

ael.State(ref.component("ts"), "stream_index") {
    form = "model"
    persistence = "memory"
    access = "owner_only"
    concurrency = "single_owner"
    title = "Monotonic Elapsed PTS Index"
    statement = "Maps video keyframes and frames to logical byte offsets, monotonic elapsed ticks across PTS jumps, and ARIB TOT time anchors."
    preserves = [ref.invariant("logical_offset_alignment"), ref.invariant("arib_tot_jst")]
}

impl.Bind(ref.component("ts").state("stream_index")) {
    code = [impl.symbol("StreamIndex"), impl.symbol("TsParser")]
}

ael.Invariant("logical_offset_alignment") {
    category = "safety"
    scope = [ref.component("ts")]
    title = "Parser Offsets Match Buffer Logical Offsets"
    statement = "TsParser emits logical byte offsets independent of chunk boundaries, and StreamIndex.elapsed runs monotonically across 33-bit wraps and jump-backs."
}

impl.Bind(ref.invariant("logical_offset_alignment")) {
    verified_by = [
        impl.symbol("chunked_feeding_gives_identical_events")
        impl.symbol("elapsed_runs_on_across_a_jump_back")
        impl.symbol("locate_takes_the_occurrence_read_before_the_offset")
    ]
}

ael.Invariant("arib_tot_jst") {
    category = "consistency"
    scope = [ref.component("ts")]
    title = "ARIB TOT MJD/BCD Broadcast Time"
    statement = "Decodes ARIB TDT/TOT MJD and BCD timestamps in JST and retains the anchor needed to date buffered frames."
}

impl.Bind(ref.invariant("arib_tot_jst")) {
    verified_by = [
        impl.symbol("decodes_the_arib_example_time")
        impl.symbol("broadcast_time_crosses_the_pts_wrap")
        impl.symbol("drop_before_keeps_the_anchor_that_still_dates_retained_frames")
    ]
}

ael.Operation(ref.component("ts"), "feed_packets") {
    title = "Feed Chunked TS Bytes"
    statement = "Resynchronizes on 0x47 sync bytes across arbitrary chunks and emits PAT, PMT, PES, and TOT TsEvents."
    writes = [ref.component("ts").state("stream_index")]
    preserves = [ref.invariant("logical_offset_alignment"), ref.invariant("arib_tot_jst")]
}

impl.Bind(ref.component("ts").operation("feed_packets")) {
    code = [impl.symbol("TsParser::feed", file="crates/marin-ts/src/parser.rs"), impl.symbol("StreamIndex::push", file="crates/marin-ts/src/index.rs")]
    verified_by = [impl.symbol("resyncs_after_junk_between_packets")]
}

ael.Operation(ref.component("ts"), "locate_keyframe") {
    title = "Locate Keyframe or PTS Occurrence"
    statement = "Finds the keyframe at or before a target elapsed tick or locates the PTS occurrence nearest before a read bound."
    reads = [ref.component("ts").state("stream_index")]
    preserves = [ref.invariant("logical_offset_alignment")]
}

impl.Bind(ref.component("ts").operation("locate_keyframe")) {
    code = [
        impl.symbol("StreamIndex::locate", file="crates/marin-ts/src/index.rs")
        impl.symbol("StreamIndex::keyframe_at_or_before_elapsed", file="crates/marin-ts/src/index.rs")
    ]
    verified_by = [impl.symbol("seek_to_the_middle_opens_on_the_keyframe_before_it")]
}
