import ael
import ael.impl
import ael.ref

# ==============================================================================
# State & Invariants
# ==============================================================================

ael.State(ref.component("buffer"), "ring_file") {
    form = "log"
    persistence = "disk"
    access = "owner_only"
    concurrency = "single_owner"
    consistency = "monotonic logical offsets guarded by end/oldest SeqCst atomics"
    title = "Positional Ring Buffer File"
    statement = "Stores TS packets at offset % capacity with monotonic logical offsets, an atomic end/oldest pair, and a mutex-guarded StreamIndex."
    preserves = [ref.invariant("no_torn_reads"), ref.invariant("scratch_auto_cleanup")]
}

impl.Bind(ref.component("buffer").state("ring_file")) {
    code = [impl.symbol("Shared", file="crates/marin-buffer/src/lib.rs"), impl.symbol("RingBuffer")]
}

ael.Invariant("no_torn_reads") {
    category = "safety"
    scope = [ref.component("buffer")]
    title = "Overwritten Reads Never Return Torn Bytes"
    statement = "Readers read below atomic end and re-check atomic oldest afterward, failing with ReadError::Overwritten if the writer lapped them."
    description = "Writer raises oldest before overwriting physical sectors and raises end only after pwrite completes, both with SeqCst ordering."
}

impl.Bind(ref.invariant("no_torn_reads")) {
    verified_by = [
        impl.symbol("concurrent_readers_never_see_overwritten_bytes")
        impl.symbol("reading_overwritten_data_is_an_error")
        impl.symbol("a_lapped_following_stream_resumes_at_the_oldest_keyframe")
    ]
}

ael.Invariant("scratch_auto_cleanup") {
    category = "safety"
    scope = [ref.component("buffer")]
    title = "Automatic Scratch File Cleanup"
    statement = "Ring buffer scratch files are unlinked on creation on Unix or opened delete-on-close on Windows so crashes leave no orphaned files."
}

impl.Bind(ref.invariant("scratch_auto_cleanup")) {
    verified_by = [impl.symbol("wraps_and_keeps_the_last_capacity_bytes")]
}

ael.Decision("positional_io_ring_buffer") {
    title = "Positional I/O Disk Ring Buffer"
    statement = "Share one scratch file across one writer and concurrent readers via pread/pwrite and SeqCst logical-offset bounds."
    rationale = "Positional I/O avoids shared file-cursor races while letting playback, capture, and recording read independent offsets concurrently."
    governs = [ref.component("buffer"), ref.component("buffer").state("ring_file")]
    rejected_alternatives = {
        shared_seek_cursor = "Seeking a single File descriptor across reader threads races cursor positions and corrupts reads."
    }
}

# ==============================================================================
# Operations
# ==============================================================================

ael.Operation(ref.component("buffer"), "create_buffer") {
    title = "Create Scratch Ring Buffer"
    statement = "Allocates a fixed-capacity scratch TS file sized to capacity_packets * 188 bytes and removes its directory entry on Unix."
    writes = [ref.component("buffer").state("ring_file")]
    effects = ["io"]
    post = ["Returns the unique non-Clone Writer and a Send+Sync RingBuffer handle; optionally seeds PAT/PMT PSI packets."]
    preserves = [ref.invariant("scratch_auto_cleanup")]
}

impl.Bind(ref.component("buffer").operation("create_buffer")) {
    code = [impl.symbol("create"), impl.symbol("create_with_psi")]
}

ael.Operation(ref.component("buffer"), "append_bytes") {
    title = "Append TS Chunk to Ring Buffer"
    statement = "Advances oldest before overwriting wrapped space, writes bytes with pwrite, updates StreamIndex, and raises end."
    writes = [ref.component("buffer").state("ring_file")]
    effects = ["io"]
    pre = ["Only the single owning Writer calls append(&mut self)."]
    post = ["New logical bytes are readable below end and indexed by PTS/keyframe before followers wake on the condvar."]
    preserves = [ref.invariant("no_torn_reads")]
}

impl.Bind(ref.component("buffer").operation("append_bytes")) {
    code = [impl.symbol("Writer::append", file="crates/marin-buffer/src/lib.rs")]
    verified_by = [
        impl.symbol("a_chunk_larger_than_the_buffer_keeps_its_tail")
        impl.symbol("index_follows_the_buffer_and_a_keyframe_can_be_replayed")
    ]
}

ael.Operation(ref.component("buffer"), "read_slice") {
    title = "Read Bounded Slice or Follow Stream"
    statement = "Reads intact bytes from a RingBuffer offset and returns ReadError::Overwritten if the writer lapped the reader."
    reads = [ref.component("buffer").state("ring_file")]
    effects = ["io", "blocking"]
    post = ["TsStream prepends cached PAT/PMT on mid-stream opens and resumes at the oldest keyframe if lapped while following."]
    errors = {
        Overwritten = "Reader position fell behind oldest before or during pread."
        NotWritten = "Requested position exceeds end on a bounded Reader."
    }
    preserves = [ref.invariant("no_torn_reads")]
}

impl.Bind(ref.component("buffer").operation("read_slice")) {
    code = [
        impl.symbol("Reader::read", file="crates/marin-buffer/src/lib.rs")
        impl.symbol("TsStream::read", file="crates/marin-buffer/src/lib.rs")
    ]
    verified_by = [
        impl.symbol("a_following_stream_waits_for_the_writer_and_ends_when_it_drops")
        impl.symbol("a_stream_opened_mid_stream_starts_with_the_latest_pat_and_pmt")
    ]
}
