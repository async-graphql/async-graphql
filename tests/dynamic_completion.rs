#![cfg(feature = "dynamic-schema")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use async_graphql::{
    Error, ErrorExtensions, PathSegment, Pos, Value,
    dynamic::{
        Field, FieldFuture, FieldValue, Interface, InterfaceField, Object, Schema, TypeRef, Union,
    },
    value,
};

#[tokio::test]
async fn reported_non_null_failure_does_not_add_a_second_completion_error() {
    let query = Object::new("Query").field(Field::new(
        "failure",
        TypeRef::named_nn(TypeRef::STRING),
        |ctx| {
            let mut error = Error::new("reported failure")
                .extend_with(|_, extensions| {
                    extensions.set("code", "RESOLVER_FAILED");
                })
                .into_server_error(Pos { line: 1, column: 3 });
            error.path = vec![PathSegment::Field("visibleFailure".into())];
            ctx.add_error(error);
            FieldFuture::Value(Some(FieldValue::NULL))
        },
    ));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();

    let response = schema.execute("{ visibleFailure: failure }").await;

    assert_eq!(response.data, Value::Null, "{response:?}");
    // GraphQL September 2025, section 6.4.4: an already reported execution
    // error must not produce another error when its null result propagates.
    assert_eq!(response.errors.len(), 1, "{response:?}");
    assert_eq!(response.errors[0].message, "reported failure");
    assert_eq!(
        response.errors[0].path,
        vec![PathSegment::Field("visibleFailure".into())]
    );
    assert_eq!(
        response.errors[0].locations,
        vec![Pos { line: 1, column: 3 }]
    );
    assert_eq!(
        response.errors[0].extensions.as_ref().unwrap().get("code"),
        Some(&value!("RESOLVER_FAILED"))
    );
}

#[tokio::test]
async fn duplicate_object_field_completes_once_before_nullable_bubbling() {
    for query in [
        "{ parent { good } ...Failure } fragment Failure on Query { parent { bad } }",
        "{ ...Failure parent { good } } fragment Failure on Query { parent { bad } }",
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let parent_calls = calls.clone();
        let parent = Object::new("Parent")
            .field(Field::new(
                "good",
                TypeRef::named_nn(TypeRef::STRING),
                |_| FieldFuture::Value(Some(FieldValue::value("ok"))),
            ))
            .field(Field::new(
                "bad",
                TypeRef::named_nn(TypeRef::STRING),
                |_| {
                    FieldFuture::new(async {
                        Err::<Option<FieldValue>, _>(Error::new("bad").extend_with(
                            |_, extensions| {
                                extensions.set("code", "CHILD_FAILED");
                            },
                        ))
                    })
                },
            ));
        let query_type =
            Object::new("Query").field(Field::new("parent", TypeRef::named("Parent"), move |_| {
                parent_calls.fetch_add(1, Ordering::SeqCst);
                FieldFuture::Value(Some(FieldValue::NULL))
            }));
        let schema = Schema::build("Query", None, None)
            .register(query_type)
            .register(parent)
            .finish()
            .unwrap();

        let response = schema.execute(query).await;

        assert_eq!(response.data, value!({"parent": null}), "{response:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].message, "bad");
        assert_eq!(
            response.errors[0].path,
            vec![
                PathSegment::Field("parent".into()),
                PathSegment::Field("bad".into())
            ]
        );
        assert_eq!(
            response.errors[0].extensions.as_ref().unwrap().get("code"),
            Some(&value!("CHILD_FAILED"))
        );
    }
}

#[tokio::test]
async fn empty_non_null_object_is_not_a_missing_resolver_value() {
    let parent = Object::new("Parent").field(Field::new(
        "good",
        TypeRef::named_nn(TypeRef::STRING),
        |_| FieldFuture::Value(Some(FieldValue::value("ok"))),
    ));
    let query =
        Object::new("Query").field(Field::new("parent", TypeRef::named_nn("Parent"), |_| {
            FieldFuture::Value(Some(FieldValue::NULL))
        }));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .register(parent)
        .finish()
        .unwrap();

    let response = schema.execute("{ parent { good @skip(if: true) } }").await;

    assert!(response.errors.is_empty(), "{response:?}");
    assert_eq!(response.data, value!({"parent": {}}));
}

#[tokio::test]
async fn duplicate_list_field_completes_combined_item_selection_once() {
    for query in [
        "{ parents { good } ...Failure } fragment Failure on Query { parents { bad } }",
        "{ ...Failure parents { good } } fragment Failure on Query { parents { bad } }",
    ] {
        for (ty, expected) in [
            (TypeRef::named_list("Parent"), value!({"parents": [null]})),
            (TypeRef::named_nn_list("Parent"), value!({"parents": null})),
            (TypeRef::named_nn_list_nn("Parent"), Value::Null),
        ] {
            let calls = Arc::new(AtomicUsize::new(0));
            let parent_calls = calls.clone();
            let parent = Object::new("Parent")
                .field(Field::new(
                    "good",
                    TypeRef::named_nn(TypeRef::STRING),
                    |_| FieldFuture::Value(Some(FieldValue::value("ok"))),
                ))
                .field(Field::new(
                    "bad",
                    TypeRef::named_nn(TypeRef::STRING),
                    |_| {
                        FieldFuture::new(async {
                            Err::<Option<FieldValue>, _>(Error::new("list child failed"))
                        })
                    },
                ));
            let query_type = Object::new("Query").field(Field::new("parents", ty, move |_| {
                parent_calls.fetch_add(1, Ordering::SeqCst);
                FieldFuture::Value(Some(FieldValue::list([FieldValue::NULL])))
            }));
            let schema = Schema::build("Query", None, None)
                .register(query_type)
                .register(parent)
                .finish()
                .unwrap();

            let response = schema.execute(query).await;

            assert_eq!(response.data, expected, "{response:?}");
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert_eq!(response.errors.len(), 1);
            assert_eq!(response.errors[0].message, "list child failed");
            assert_eq!(
                response.errors[0].path,
                vec![
                    PathSegment::Field("parents".into()),
                    PathSegment::Index(0),
                    PathSegment::Field("bad".into())
                ]
            );
        }
    }
}

#[tokio::test]
async fn repeated_nullable_failure_runs_once_per_response_key_not_per_field_name() {
    for (query, expected, expected_paths) in [
        (
            "{ failed ...Again failed } fragment Again on Query { failed }",
            value!({"failed": null}),
            vec!["failed"],
        ),
        (
            "{ first: failed second: failed ...Again } fragment Again on Query { first: failed }",
            value!({"first": null, "second": null}),
            vec!["first", "second"],
        ),
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let resolver_calls = calls.clone();
        let query_type = Object::new("Query").field(Field::new(
            "failed",
            TypeRef::named(TypeRef::STRING),
            move |_| {
                resolver_calls.fetch_add(1, Ordering::SeqCst);
                FieldFuture::new(async {
                    Err::<Option<FieldValue>, _>(Error::new("original failure"))
                })
            },
        ));
        let schema = Schema::build("Query", None, None)
            .register(query_type)
            .finish()
            .unwrap();

        let response = schema.execute(query).await;

        assert_eq!(response.data, expected);
        assert_eq!(calls.load(Ordering::SeqCst), expected_paths.len());
        assert_eq!(response.errors.len(), expected_paths.len());
        let mut paths = response
            .errors
            .iter()
            .map(|error| {
                assert_eq!(error.message, "original failure");
                assert_eq!(error.path.len(), 1);
                let PathSegment::Field(name) = &error.path[0] else {
                    panic!("field path")
                };
                name.as_str()
            })
            .collect::<Vec<_>>();
        paths.sort();
        assert_eq!(paths, expected_paths);
    }
}

#[tokio::test]
async fn grouping_uses_runtime_fragment_applicability_and_prepared_directives() {
    let good_calls = Arc::new(AtomicUsize::new(0));
    let bad_calls = Arc::new(AtomicUsize::new(0));
    let good_count = good_calls.clone();
    let bad_count = bad_calls.clone();
    let parent = Object::new("Parent")
        .field(Field::new(
            "good",
            TypeRef::named_nn(TypeRef::STRING),
            move |_| {
                good_count.fetch_add(1, Ordering::SeqCst);
                FieldFuture::Value(Some(FieldValue::value("ok")))
            },
        ))
        .field(Field::new(
            "bad",
            TypeRef::named_nn(TypeRef::STRING),
            move |_| {
                bad_count.fetch_add(1, Ordering::SeqCst);
                FieldFuture::new(async {
                    Err::<Option<FieldValue>, _>(Error::new("included failure"))
                })
            },
        ));
    let other = Object::new("Other").field(Field::new(
        "bad",
        TypeRef::named_nn(TypeRef::STRING),
        |_| panic!("nonmatching runtime type must not execute"),
    ));
    let result = Union::new("Result")
        .possible_type("Parent")
        .possible_type("Other");
    let query_type =
        Object::new("Query").field(Field::new("node", TypeRef::named_nn("Result"), |_| {
            FieldFuture::Value(Some(FieldValue::NULL.with_type("Parent")))
        }));
    let schema = Schema::build("Query", None, None)
        .register(query_type)
        .register(parent)
        .register(other)
        .register(result)
        .finish()
        .unwrap();
    let query = "query($skip: Boolean!, $include: Boolean!) { node { ...Good ...Good ...Skipped @skip(if: $skip) ... on Other { same: bad } ... on Parent { same: good @include(if: $include) } ... on Result { kind: __typename } } } fragment Good on Parent { same: good } fragment Skipped on Parent { boom: bad }";

    let response = schema
        .execute(
            async_graphql::Request::new(query).variables(async_graphql::Variables::from_json(
                serde_json::json!({"skip": true, "include": false}),
            )),
        )
        .await;
    assert!(response.errors.is_empty(), "{response:?}");
    assert_eq!(
        response.data,
        value!({"node": {"same": "ok", "kind": "Parent"}})
    );
    assert_eq!(good_calls.load(Ordering::SeqCst), 1);
    assert_eq!(bad_calls.load(Ordering::SeqCst), 0);

    let response = schema
        .execute(
            async_graphql::Request::new(query).variables(async_graphql::Variables::from_json(
                serde_json::json!({"skip": false, "include": true}),
            )),
        )
        .await;
    assert_eq!(response.data, Value::Null);
    assert_eq!(response.errors.len(), 1);
    assert_eq!(
        response.errors[0].path,
        vec![
            PathSegment::Field("node".into()),
            PathSegment::Field("boom".into())
        ]
    );
    assert_eq!(good_calls.load(Ordering::SeqCst), 2);
    assert_eq!(bad_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn empty_objects_and_non_null_list_items_preserve_placeholders_but_not_absent_values() {
    let parent = Object::new("Parent").field(Field::new(
        "good",
        TypeRef::named_nn(TypeRef::STRING),
        |_| FieldFuture::Value(Some(FieldValue::value("ok"))),
    ));
    let query_type = Object::new("Query")
        .field(Field::new("parent", TypeRef::named_nn("Parent"), |_| {
            FieldFuture::Value(Some(FieldValue::NULL))
        }))
        .field(Field::new(
            "nullableParent",
            TypeRef::named("Parent"),
            |_| FieldFuture::Value(Some(FieldValue::NULL)),
        ))
        .field(Field::new(
            "parents",
            TypeRef::named_nn_list_nn("Parent"),
            |_| FieldFuture::Value(Some(FieldValue::list([FieldValue::NULL, FieldValue::NULL]))),
        ))
        .field(Field::new("missing", TypeRef::named_nn("Parent"), |_| {
            FieldFuture::Value(None)
        }))
        .field(Field::new("maybeMissing", TypeRef::named("Parent"), |_| {
            FieldFuture::Value(None)
        }))
        .field(Field::new(
            "nullScalar",
            TypeRef::named_nn(TypeRef::STRING),
            |_| FieldFuture::Value(Some(FieldValue::NULL)),
        ));
    let schema = Schema::build("Query", None, None)
        .register(query_type)
        .register(parent)
        .finish()
        .unwrap();

    let response = schema.execute("{ parent { good @skip(if: true) } nullableParent { good @include(if: false) } parents { good @skip(if: true) } }").await;
    assert!(response.errors.is_empty(), "{response:?}");
    assert_eq!(
        response.data,
        value!({"parent": {}, "nullableParent": {}, "parents": [{}, {}]})
    );
    let response = schema.execute("{ parent @skip(if: true) { good } }").await;
    assert!(response.errors.is_empty());
    assert_eq!(response.data, value!({}));
    let response = schema
        .execute("{ parent { good } maybeMissing { good } }")
        .await;
    assert!(response.errors.is_empty());
    assert_eq!(
        response.data,
        value!({"parent": {"good": "ok"}, "maybeMissing": null})
    );
    for (query, name) in [
        ("{ missing { good @skip(if: true) } }", "missing"),
        ("{ nullScalar }", "nullScalar"),
    ] {
        let response = schema.execute(query).await;
        assert_eq!(response.data, Value::Null);
        assert_eq!(response.errors.len(), 1);
        assert_eq!(
            response.errors[0].path,
            vec![PathSegment::Field(name.into())]
        );
    }
}

#[tokio::test]
async fn nonmatching_union_and_interface_fragments_complete_as_empty_objects() {
    let parent = Object::new("Parent").implement("Node").field(Field::new(
        "good",
        TypeRef::named_nn(TypeRef::STRING),
        |_| FieldFuture::Value(Some(FieldValue::value("ok"))),
    ));
    let other = Object::new("Other").implement("Node").field(Field::new(
        "good",
        TypeRef::named_nn(TypeRef::STRING),
        |_| panic!("nonmatching type"),
    ));
    let node = Interface::new("Node").field(InterfaceField::new(
        "good",
        TypeRef::named_nn(TypeRef::STRING),
    ));
    let result = Union::new("Result")
        .possible_type("Parent")
        .possible_type("Other");
    let query_type = Object::new("Query")
        .field(Field::new("node", TypeRef::named_nn("Result"), |_| {
            FieldFuture::Value(Some(FieldValue::NULL.with_type("Parent")))
        }))
        .field(Field::new("nullableNode", TypeRef::named("Result"), |_| {
            FieldFuture::Value(Some(FieldValue::NULL.with_type("Parent")))
        }))
        .field(Field::new(
            "nodes",
            TypeRef::named_nn_list_nn("Result"),
            |_| {
                FieldFuture::Value(Some(FieldValue::list([
                    FieldValue::NULL.with_type("Parent"),
                    FieldValue::NULL.with_type("Parent"),
                ])))
            },
        ))
        .field(Field::new("interface", TypeRef::named_nn("Node"), |_| {
            FieldFuture::Value(Some(FieldValue::NULL.with_type("Parent")))
        }));
    let schema = Schema::build("Query", None, None)
        .register(query_type)
        .register(parent)
        .register(other)
        .register(node)
        .register(result)
        .finish()
        .unwrap();

    let response = schema.execute("{ node { ... on Other { good } } nullableNode { ...OtherOnly } nodes { ... on Other { good } } interface { ...OtherOnly } } fragment OtherOnly on Other { good }").await;
    assert!(response.errors.is_empty(), "{response:?}");
    assert_eq!(
        response.data,
        value!({"node": {}, "nullableNode": {}, "nodes": [{}, {}], "interface": {}})
    );
}
