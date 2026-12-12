//! Adapts enabled/disabled, successful-result-only and query/schema isolation
//! semantics from nuwave/lighthouse
//! tests/Integration/ValidationCachingTest.php, v6.72.5, commit
//! 574cdcfe20331cb8bb8c3a82288a3d78f9656561. Variable, mutable-predicate,
//! parsed-document and configuration cases are engine-specific additions, not
//! claims about the original PHP suite.
//!
//! MIT License. Copyright (c) 2018 Christopher Moore.
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to
//! deal in the Software without restriction, including without limitation the
//! rights to use, copy, modify, merge, publish, distribute, sublicense, and/or
//! sell copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in
//! all copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
//! FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS
//! IN THE SOFTWARE.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use async_graphql::{
    Context, EmptyMutation, EmptySubscription, Object, Schema, ServerError, ValidationCache,
    ValidationCacheEntry, ValidationCacheStorage, ValidationResult,
    extensions::{
        Extension, ExtensionContext, ExtensionFactory, NextValidation, NextValidationStructure,
    },
    value,
};

#[derive(Default)]
struct Store {
    entries: Mutex<HashMap<String, ValidationCacheEntry>>,
    writes: AtomicUsize,
}

struct SharedStore(Arc<Store>);

#[async_trait::async_trait]
impl ValidationCacheStorage for SharedStore {
    async fn get(&self, key: &str) -> Option<ValidationCacheEntry> {
        self.0.entries.lock().unwrap().get(key).cloned()
    }
    async fn insert(&self, key: String, entry: ValidationCacheEntry) {
        self.0.entries.lock().unwrap().insert(key, entry);
        self.0.writes.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Clone)]
struct CachedValidation {
    cache: ValidationCache,
    structural_checks: Arc<AtomicUsize>,
}
impl ExtensionFactory for CachedValidation {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }
}
#[async_trait::async_trait]
impl Extension for CachedValidation {
    async fn validation(
        &self,
        ctx: &ExtensionContext<'_>,
        next: NextValidation<'_>,
    ) -> Result<ValidationResult, Vec<ServerError>> {
        next.run_with_cache(ctx, self.cache.clone()).await
    }
    async fn validation_structure(
        &self,
        ctx: &ExtensionContext<'_>,
        next: NextValidationStructure<'_>,
    ) -> Result<(), Vec<ServerError>> {
        self.structural_checks.fetch_add(1, Ordering::SeqCst);
        next.run(ctx).await
    }
}

struct Query;
#[Object]
impl Query {
    async fn echo(&self, n: i32) -> i32 {
        n
    }
    #[graphql(complexity = "n as usize")]
    async fn cost(&self, n: i32) -> i32 {
        n
    }
    async fn contextual(&self, ctx: &Context<'_>) -> bool {
        ctx.data_opt::<bool>().copied().unwrap_or(false)
    }
}

fn setup() -> (Arc<Store>, Arc<AtomicUsize>, CachedValidation) {
    let store = Arc::new(Store::default());
    let checks = Arc::new(AtomicUsize::new(0));
    let extension = CachedValidation {
        cache: ValidationCache::new(SharedStore(store.clone())),
        structural_checks: checks.clone(),
    };
    (store, checks, extension)
}

// ValidationCachingTest::testSameSchemaAndSameQueryHaveSameKeys rebuilds the
// application container. The explicit revision also owns structural extensions.
#[tokio::test]
async fn equivalent_rebuilt_schemas_reuse_successful_proofs() {
    let (store, checks, mut extension) = setup();
    extension.cache = extension
        .cache
        .with_schema_identity("rules-and-extensions-v1");
    for _ in 0..2 {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .extension(extension.clone())
            .finish();
        assert_eq!(
            schema
                .execute("{ echo(n: 1) }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({"echo": 1})
        );
    }
    assert_eq!(checks.load(Ordering::SeqCst), 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn rebuilt_proofs_reject_schema_configuration_and_extension_changes() {
    let (store, checks, mut extension) = setup();
    extension.cache = extension.cache.with_schema_identity("extensions-v1");
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(extension.clone())
        .finish();
    assert!(schema.execute("{ echo(n: 1) }").await.errors.is_empty());
    drop(schema);
    let restricted = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(extension.clone())
        .limit_depth(0)
        .finish();
    assert_eq!(
        restricted.execute("{ echo(n: 1) }").await.errors[0].message,
        "Query is nested too deep."
    );
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
    struct Other;
    #[Object(name = "Query")]
    impl Other {
        async fn other(&self) -> bool {
            true
        }
    }
    let changed = Schema::build(Other, EmptyMutation, EmptySubscription)
        .extension(extension.clone())
        .finish();
    for _ in 0..2 {
        assert!(!changed.execute("{ echo(n: 1) }").await.errors.is_empty());
    }
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
    extension.cache = extension.cache.with_schema_identity("extensions-v2");
    let rebuilt = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(extension)
        .finish();
    assert!(rebuilt.execute("{ echo(n: 1) }").await.errors.is_empty());
    assert_eq!(checks.load(Ordering::SeqCst), 5);
    assert_eq!(store.writes.load(Ordering::SeqCst), 2);
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn rebuilt_proofs_rerun_new_mutable_scalar_predicates() {
    use std::sync::atomic::AtomicBool;

    use async_graphql::dynamic::{
        Field, FieldFuture, FieldValue, InputValue, Object, Scalar, Schema as DynamicSchema,
        TypeRef,
    };
    let (store, checks, mut extension) = setup();
    extension.cache = extension.cache.with_schema_identity("extensions-v1");
    let allowed = Arc::new(AtomicBool::new(true));
    for enabled in [true, false] {
        allowed.store(enabled, Ordering::SeqCst);
        let gate = allowed.clone();
        let schema = DynamicSchema::build("Query", None, None)
            .register(
                Object::new("Query").field(
                    Field::new("echo", TypeRef::named_nn(TypeRef::INT), |_| {
                        FieldFuture::Value(Some(FieldValue::value(1)))
                    })
                    .argument(InputValue::new("n", TypeRef::named("Mutable"))),
                ),
            )
            .register(Scalar::new("Mutable").input_validator(move |_| gate.load(Ordering::SeqCst)))
            .extension(extension.clone())
            .finish()
            .unwrap();
        let response = schema.execute("{ echo(n: 1) }").await;
        assert_eq!(response.errors.is_empty(), enabled, "{response:?}");
    }
    assert_eq!(checks.load(Ordering::SeqCst), 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn warm_hit_reuses_actual_structural_validation_only() {
    let (store, checks, extension) = setup();
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(extension)
        .finish();
    for _ in 0..2 {
        assert_eq!(
            schema
                .execute("{ echo(n: 1) }")
                .await
                .into_result()
                .unwrap()
                .data,
            value!({"echo": 1})
        );
    }
    assert_eq!(checks.load(Ordering::SeqCst), 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn warm_hit_rechecks_variable_values_and_operation_selection() {
    let (store, checks, extension) = setup();
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(extension)
        .finish();
    let document = "query A($n: Int!) { echo(n: $n) } query B { echo(n: 2) }";
    let request = |name: &str, vars: serde_json::Value| {
        async_graphql::Request::new(document)
            .operation_name(name)
            .variables(async_graphql::Variables::from_json(vars))
    };
    assert_eq!(
        schema
            .execute(request("A", serde_json::json!({"n": 1})))
            .await
            .into_result()
            .unwrap()
            .data,
        value!({"echo": 1})
    );
    assert_eq!(
        schema
            .execute(request("A", serde_json::json!({"n": 3})))
            .await
            .into_result()
            .unwrap()
            .data,
        value!({"echo": 3})
    );
    let invalid = schema
        .execute(request("A", serde_json::json!({"n": "bad"})))
        .await;
    assert!(
        invalid
            .errors
            .iter()
            .any(|e| e.message.contains("Invalid value for argument")),
        "{invalid:?}"
    );
    let missing = schema.execute(request("A", serde_json::json!({}))).await;
    assert!(!missing.errors.is_empty(), "{missing:?}");
    let unknown = schema
        .execute(request("Missing", serde_json::json!({"n": 1})))
        .await;
    assert!(
        unknown
            .errors
            .iter()
            .any(|e| e.message.contains("Unknown operation named")),
        "{unknown:?}"
    );
    assert_eq!(checks.load(Ordering::SeqCst), 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn warm_hit_recomputes_variable_dependent_complexity() {
    let (store, checks, extension) = setup();
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(extension)
        .extension(async_graphql::extensions::Analyzer)
        .limit_complexity(5)
        .finish();
    for n in [1, 2, 10] {
        let response = schema
            .execute(
                async_graphql::Request::new("query($n: Int!) { cost(n: $n) }").variables(
                    async_graphql::Variables::from_json(serde_json::json!({"n": n})),
                ),
            )
            .await;
        if n <= 5 {
            assert_eq!(
                response.extensions.get("analyzer"),
                Some(&value!({"complexity": n, "depth": 1}))
            );
            assert_eq!(response.into_result().unwrap().data, value!({"cost": n}));
        } else {
            assert_eq!(response.errors[0].message, "Query is too complex.");
        }
    }
    assert_eq!(checks.load(Ordering::SeqCst), 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn invalid_documents_and_invalid_literals_are_not_cached() {
    for document in ["{ missing }", "{ echo(n: true) }"] {
        let (store, checks, extension) = setup();
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .extension(extension)
            .finish();
        for _ in 0..2 {
            assert!(!schema.execute(document).await.errors.is_empty());
        }
        assert_eq!(checks.load(Ordering::SeqCst), 2);
        assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn query_and_actual_parsed_document_identity_are_isolated() {
    let (store, checks, extension) = setup();
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(extension)
        .finish();
    for query in ["{ echo(n: 1) }", "{ echo(n: 2) }"] {
        assert!(schema.execute(query).await.errors.is_empty());
    }
    let mut altered = async_graphql::Request::new("{ echo(n: 1) }");
    altered.set_parsed_query(async_graphql::parser::parse_query("{ missing }").unwrap());
    assert!(!schema.execute(altered).await.errors.is_empty());
    assert_eq!(checks.load(Ordering::SeqCst), 3);
    assert_eq!(store.writes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn schema_instances_and_validation_configurations_are_isolated() {
    let (store, checks, extension) = setup();
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(extension.clone())
        .finish();
    assert!(schema.execute("{ echo(n: 1) }").await.errors.is_empty());
    let restricted = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(extension.clone())
        .limit_depth(0)
        .finish();
    let response = restricted.execute("{ echo(n: 1) }").await;
    assert_eq!(response.errors[0].message, "Query is nested too deep.");
    struct Other;
    #[Object]
    impl Other {
        async fn other(&self) -> bool {
            true
        }
    }
    let changed = Schema::build(Other, EmptyMutation, EmptySubscription)
        .extension(extension)
        .finish();
    assert!(!changed.execute("{ echo(n: 1) }").await.errors.is_empty());
    assert_eq!(checks.load(Ordering::SeqCst), 3);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn disabled_cache_and_response_data_are_not_cached() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish();
    assert_eq!(
        schema
            .execute(async_graphql::Request::new("{ contextual }").data(false))
            .await
            .into_result()
            .unwrap()
            .data,
        value!({"contextual": false})
    );
    assert_eq!(
        schema
            .execute(async_graphql::Request::new("{ contextual }").data(true))
            .await
            .into_result()
            .unwrap()
            .data,
        value!({"contextual": true})
    );
    let (store, checks, extension) = setup();
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(extension)
        .finish();
    for flag in [false, true] {
        assert_eq!(
            schema
                .execute(async_graphql::Request::new("{ contextual }").data(flag))
                .await
                .into_result()
                .unwrap()
                .data,
            value!({"contextual": flag})
        );
    }
    assert_eq!(checks.load(Ordering::SeqCst), 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn warm_dynamic_hit_rechecks_mutable_literal_and_default_scalar_predicates() {
    use std::sync::atomic::AtomicBool;

    use async_graphql::dynamic::{
        Field, FieldFuture, FieldValue, InputValue, Object, Scalar, Schema as DynamicSchema,
        TypeRef,
    };
    let (store, checks, extension) = setup();
    let allowed = Arc::new(AtomicBool::new(true));
    let gate = allowed.clone();
    let scalar = Scalar::new("Mutable").input_validator(move |_| gate.load(Ordering::SeqCst));
    let query = Object::new("Query").field(
        Field::new("echo", TypeRef::named_nn(TypeRef::INT), |_| {
            FieldFuture::Value(Some(FieldValue::value(1)))
        })
        .argument(InputValue::new("n", TypeRef::named("Mutable"))),
    );
    let schema = DynamicSchema::build("Query", None, None)
        .register(query)
        .register(scalar)
        .extension(extension)
        .finish()
        .unwrap();
    for document in ["{ echo(n: 1) }", "query($n: Mutable = 1) { echo(n: $n) }"] {
        allowed.store(true, Ordering::SeqCst);
        assert!(schema.execute(document).await.errors.is_empty());
        allowed.store(false, Ordering::SeqCst);
        let response = schema.execute(document).await;
        assert!(!response.errors.is_empty(), "{response:?}");
    }
    assert_eq!(checks.load(Ordering::SeqCst), 2);
    assert_eq!(store.writes.load(Ordering::SeqCst), 2);
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn parsed_literal_kinds_cannot_collide_through_lossy_json_serialization() {
    use async_graphql::{
        dynamic::{
            Field, FieldFuture, FieldValue, InputValue, Object, Scalar, Schema as DynamicSchema,
            TypeRef,
        },
        parser::types::{DocumentOperations, Selection},
    };
    let (store, checks, extension) = setup();
    let query = Object::new("Query").field(
        Field::new("echo", TypeRef::named_nn(TypeRef::INT), |_| {
            FieldFuture::Value(Some(FieldValue::value(1)))
        })
        .argument(InputValue::new("n", TypeRef::named("Any"))),
    );
    let schema = DynamicSchema::build("Query", None, None)
        .register(query)
        .register(Scalar::new("Any"))
        .extension(extension)
        .finish()
        .unwrap();
    let source = "{ echo(n: X) }";
    let mut document = async_graphql::parser::parse_query(source).unwrap();
    assert!(schema.execute(source).await.errors.is_empty());
    let DocumentOperations::Single(operation) = &mut document.operations else {
        panic!("single operation")
    };
    let Selection::Field(field) = &mut operation.node.selection_set.node.items[0].node else {
        panic!("field")
    };
    field.node.arguments[0].1.node = async_graphql_value::Value::String("X".into());
    let mut request = async_graphql::Request::new(source);
    request.set_parsed_query(document);
    assert!(schema.execute(request).await.errors.is_empty());
    assert_eq!(checks.load(Ordering::SeqCst), 2);
    assert_eq!(store.writes.load(Ordering::SeqCst), 2);
}
