# Validation reuse and dynamic output completion

These additive APIs support integrations that compile dynamic schemas, retain
parsed requests, and provide asymmetric scalar codecs. They do not implement an
application codec, storage policy, authorization system, or response cache.

## Contracts

- `Request::has_parsed_query(&self) -> bool` observes AST presence without parsing,
  mutation, or checking that the AST matches the query text. Successful lazy
  parsing and `set_parsed_query` establish presence; failed parsing does not.
- Dynamic `Scalar::input_validator` and `Scalar::output_validator` override only
  their own direction. Existing `validator` remains the shared fallback,
  independent of builder call order. Predicates validate; they do not transform
  values. Captured predicates are not assumed pure.
- `FieldValue::error(error: impl Into<Error>)` retains an already-produced,
  client-safe failure until native completion. Lists can contain successes and
  failures without failing the entire resolver eagerly with `?`. Completion
  assigns the actual alias/index path and applies declared nullability once;
  error messages, extensions, and sources are preserved. Return error values
  directly, not wrapped with `with_type`.
- Dynamic field occurrences are grouped by response key before resolution and
  completion. Applicable fragments contribute their combined child selection;
  prepared directives and runtime type applicability remain authoritative.
  Distinct aliases remain independent. Successful empty objects are `{}`, not
  absent values. Original non-null leaf errors propagate without duplication.
- Subscription roots use the same field collector. An explicit null event is
  null output, not the query resolver object-placeholder convention. For a
  payload-free object event that should resolve children, use
  `FieldValue::owned_any(())`. Query object placeholders are unchanged.
  Completion errors belong to one event response; nullable child/item errors
  retain their native paths/extensions without leaking across events or root
  streams. Completion-response errors do not terminate later events; source
  errors remain terminal. See [event-error evidence](subscription-event-errors.md).

## Opt-in structural validation cache

An existing extension's `validation` hook may call
`next.run_with_cache(ctx, cache).await`. `ValidationCache::new(storage)` wraps an
application implementation of `ValidationCacheStorage`; the engine provides no
unbounded default store. Storage owns capacity, TTL, eviction, failure policy,
and query-key privacy. Keys contain query text and may include sensitive literals.

```text
validation hook
  -> verify opaque proof identity
  -> miss: existing structural rules + validation_structure extension chain
  -> every request: argument/default predicates + cache control + complexity/depth
  -> normal operation selection, input coercion, and execution
```

The implementation reuses the existing rule visitors. It neither switches Strict
to Fast mode nor returns a fabricated/cached `ValidationResult`. Recursive-depth,
directive/alias guards and request-dependent checks still execute normally.
Invalid structural documents and failed argument/default/cost checks are not
inserted. Later operation/coercion/execution errors are not cached, even if a
valid structural proof has already been retained.

Proofs are opaque, non-serializable, process-local entries bound to the same
immutable schema instance (or its clones), validation configuration, and typed
parsed-document equality. Typed equality preserves enum/string/variable literal
identity instead of relying on lossy AST JSON. Parser source-position equality
remains unchanged; errors and locations are never retained as validation results.

By default a rebuilt schema misses. Explicit `with_schema_identity` permits
safe equivalent rebuild reuse under a versioned structural-extension contract
plus engine-owned typed registry comparison; SDL alone is not authority.
See [rebuild contracts and proof](validation-rebuilds.md). Entries cannot be
transported to another process; this is not distributed warm-cache parity.
Mutable scalar/default predicates and cost callbacks still run on warm hits.
Opted-in cold validation reports structural failures before request-dependent
rules; ordinary uncached validation behavior is unchanged. As with existing
validation hooks, extensions are trusted and should forward to `next` unless
deliberately customizing validation.

## Public test provenance

Behavioral oracle: [nuwave/lighthouse v6.72.5](https://github.com/nuwave/lighthouse/tree/574cdcfe20331cb8bb8c3a82288a3d78f9656561),
commit `574cdcfe20331cb8bb8c3a82288a3d78f9656561`. The PHP suite was read, not run.
Adapted portions retain Christopher Moore's 2018 MIT copyright and complete MIT
permission/warranty text in the Rust test files. Repository MIT/Apache licenses
are unchanged; the adapted PHP portions are not reattributed as Apache code.

| Public reference | Rust adaptation |
| --- | --- |
| `tests/Integration/ErrorTest.php::testReturnsNoDataIfNonNullableFieldFails` | `dynamic_error_propagation::non_null_root_error_preserves_alias_and_extensions` |
| Same file, `testReturnsPartialDataIfNullableFieldFails` | `dynamic_error_propagation::nullable_root_error_retains_successful_sibling` |
| `ValidationCachingTest.php::{testEnabled,testDisabled,testErrorsAreNotCached,testDifferentQueriesHasDifferentKeys,testDifferentSchemasHasDifferentKeys}` | `validation_cache` successful structural reuse, disabled path, invalid-document rejection, document/schema isolation |

Aliases, nested/list completion, grouping, empty objects, directional predicates,
mutable predicates, actual structural-stage counts, supplied-AST identity,
configuration isolation, Request presence, and subscription controls are
engine-specific additions. The PHP `testSameSchemaAndSameQueryHaveSameKeys`
rebuilds its container while retaining cache; explicit identity now covers the
equivalent process-local rebuild assertion. PHP's omitted root data envelope is not copied;
async-graphql retains its native `data: null` representation.

## Development red/green record

These are historical sequential development pairs against the published 7.2.1
base `86a19327ec14e20b702de79b5a761fb735ac2428` and successive local fix states,
not claims that every case still fails on current upstream. Each pair used
identical complete test-file bytes and the public execution/extension boundary.
The current-master adaptation reruns the resulting tests independently.

| Test | Observed red before its fix | Green |
| --- | --- | --- |
| `dynamic_error_propagation::non_null_root_error_preserves_alias_and_extensions` | Partial root data; missing alias path | Null root, original aliased error once |
| `dynamic_error_propagation::nullable_root_error_retains_successful_sibling` | Null root | Successful sibling plus null failed field |
| `dynamic_error_propagation::nested_error_stops_at_nullable_parent_and_retains_leaf_path` | Truncated parent-only path | Full original leaf path |
| `dynamic_error_propagation::list_error_bubbles_by_item_and_list_nullability` | Entire nullable-item list null | Native item/list nullability matrix |
| `dynamic_error_propagation::explicit_null_list_item_respects_non_null_type` | Non-null null item accepted | Native indexed error/bubbling |
| `dynamic_error_propagation::entity_resolver_error_preserves_alias_and_extensions` | Empty entity error path | Aliased entity path/extensions |
| `dynamic_completion::duplicate_object_field_completes_once_before_nullable_bubbling` | Another occurrence restored an object over bubbled null | Both fragment orders yield null, one original error |
| `dynamic_completion::empty_non_null_object_is_not_a_missing_resolver_value` | Empty successful object treated as non-null failure | Empty object without error |
| `dynamic_scalar_validation::asymmetric_scalar_accepts_string_input_and_integer_output` | Shared predicate rejected asymmetric input | Separate input/output predicates |
| `validation_cache::warm_hit_reuses_actual_structural_validation_only` | Structural stage executed twice | One structural stage; fresh request checks |
| `validation_cache::parsed_literal_kinds_cannot_collide_through_lossy_json_serialization` | Enum-to-string AST change reused proof | Distinct typed document revalidates |
| `dynamic_field_error::nullable_list_item_error_preserves_siblings_alias_index_and_extensions` | Eager `?` failed list and lost item index | Siblings retained, one indexed error |
| `dynamic_subscription_completion::native_nullable_object_subscription_event_completes_as_null` | Null object descended into non-null child | Aliased null event, no child error |
| `dynamic_subscription_completion::native_subscription_root_fragments_deliver_selected_event` | Named fragment yielded no event | Direct/named/inline selections deliver |
| `dynamic_subscription_errors::nullable_subscription_list_item_retains_data_and_indexed_error` | Partial data with zero errors | One original indexed error plus partial data |
| `dynamic_subscription_errors::nullable_child_error_is_reported_and_following_event_is_clean` | First error response terminated later events | Both events, no inherited errors |
| `request_parsed_query::parsed_query_presence_observes_without_parsing_or_mutating` | E0599: accessor absent (**compile-only API red**) | Presence-only contract passes |

Directional-scalar and per-item-error tests explicitly document test-local
compatibility traits: before the additive inherent API exists, they exercise the
old shared-validator/eager-`?` behavior. No executor internals are mocked. The
cache API's initial missing-symbol compile failure and an intermediate test-helper
compile error were scaffolding diagnostics, not behavioral red evidence. Later
boundary controls that passed immediately are not described as separate red-first
cycles. Formatting followed completed pairs and was followed by regression runs.

## Version and validation scope

The upstream adaptation targets `8.0.0-rc.5`, edition 2024, declared MSRV 1.89.0.
It preserves current upstream omitted-variable argument behavior and the existing
shared/static merge helper. A separately pinned 7.2.1 compatibility branch is not
a release and must not be confused with the current-master PR head.

Local checks use a pinned Windows GNU toolchain. Current root-library, focused
public integration, existing static/dynamic integration, parser library/recursion,
and doctest checks are recorded in the PR. Full upstream workspace/all-feature,
nightly-format, Wasm and MSRV claims require their corresponding CI results.
Strict discarded-result Clippy is compared against an isolated clean baseline
with identical flags and lock resolution; baseline failures are not suppressed.
Windows fixture line endings are checkout artifacts, not altered expectations.
