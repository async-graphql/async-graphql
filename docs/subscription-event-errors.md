# Dynamic subscription event errors

Dynamic subscription completion retains nullable child and list-item failures in
that event's response. Native completion assigns the actual alias/field/index
path, preserves safe error extensions and locations, and applies declared
nullability. A nullable item failure can therefore produce both partial data
such as `{"visible":[42,null,7]}` and its single indexed error.

Each event has its own completion-error accumulator. Immutable operation metadata,
request/session data and uploads remain shared; neither another root stream in
the same operation nor a concurrent request can drain this event's errors. The
accumulator is drained once into the response before the execution extension
receives it. No new public API is required.

A completed event containing errors does not terminate subsequent source events;
a following clean event has no inherited errors. Source-stream/resolver errors
remain terminal through the existing source error path. Static subscription and
query behavior are unchanged.

## Public regression evidence

`tests/dynamic_subscription_errors.rs` exercises real dynamic `execute_stream`
and extension APIs. These are engine-specific additions, not PHP test ports.

- `nullable_subscription_list_item_retains_data_and_indexed_error`: behavioral
  red returned the expected partial data but zero errors; identical test passed
  after event-local accumulation and response collection.
- `nullable_child_error_is_reported_and_following_event_is_clean`: next vertical
  red retained the first child error but delivered only one of two source events;
  identical test passed after removing termination on completion-response errors.
- Controls cover a clean list event after a failure, concurrent request context
  isolation, terminal source errors, and deterministically interleaved root
  streams. The interleaving extension holds an already-completed failing root
  while another root emits, detecting unsafe operation-wide error draining.

The same six-test file was run on the unfixed current-upstream adaptation: five
behavioral failures for missing errors, with the terminal-source control passing.
The identical file passed after applying the same correction. Later formatting
was followed by regression runs. Test-helper compilation diagnostics during
control construction are not behavioral red evidence.

The compatibility branch remains version 7.2.1; the upstream draft targets
8.0.0-rc.5. Consumers must pin `async-graphql`, `async-graphql-parser`,
`async-graphql-value` and `async-graphql-derive` to the same repository revision.
Neither branch is a crates.io release or upstream approval.
