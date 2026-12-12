# Equivalent schema rebuilds and validation proofs

`ValidationCache::new(storage).with_schema_identity("structural-extensions-v1")`
opts into process-local successful-proof reuse across equivalent schema builds.
The identity versions the application's complete structural extension/rule
contract. Extensions in `validation_structure` must be deterministic under it;
change the identity when their configuration or behavior changes. Do not use
SDL alone as this identity. Keep request-dependent extension checks in the
normal validation/execution hooks, which still run for every request.

The engine additionally compares exact owned inputs consumed by its structural
rule visitors: root names, all registry types/kinds (including introspection),
field/argument/input names and types/defaults, enum and possible-type membership,
interface relationships, and directive definitions/locations/repeatability.
It also checks typed parsed-document equality, validation mode and cost/depth
configuration. No hash, cached `ValidationResult`, serialized proof, or Strict to
Fast fallback is authority. Without the explicit identity, instance/clone-only
reuse remains the default. Cross-process reuse is not supported.

Argument/default scalar predicates and cost callbacks always run against the
current registry and variables. Operation selection, coercion and resolver
authorization still run. A failed structural/argument/default/cost check never
inserts a proof. Later execution failures do not turn this into response caching.

`validation_cache::equivalent_rebuilt_schemas_reuse_successful_proofs` adapts
nuwave/lighthouse v6.72.5, commit
`574cdcfe20331cb8bb8c3a82288a3d78f9656561`,
`tests/Integration/ValidationCachingTest.php::testSameSchemaAndSameQueryHaveSameKeys`.
The identical regression failed with two structural passes instead of one on
each separately tested 7.2.1/8.x line before the implementation, then passed.
Additional controls reject changed schema/configuration/extension revisions,
refuse invalid-document proof insertion and rerun newly captured mutable scalar
predicates. Original PHP runtime is not claimed; MIT attribution stays in tests.
