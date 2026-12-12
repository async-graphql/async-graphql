//! Dynamic-schema error completion through the public execution API.
//!
//! Root failure cases adapt the behavior of
//! `testReturnsNoDataIfNonNullableFieldFails`
//! and `testReturnsPartialDataIfNullableFieldFails` in nuwave/lighthouse
//! tests/Integration/ErrorTest.php, v6.72.5, commit
//! 574cdcfe20331cb8bb8c3a82288a3d78f9656561. Aliases and extensions are Rust
//! regression additions; async-graphql retains its `data: null` envelope.
//!
//! Adapted portions: MIT License, Copyright (c) 2018 Christopher Moore.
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

#![cfg(feature = "dynamic-schema")]

use async_graphql::{
    Error, ErrorExtensions, PathSegment, Value,
    dynamic::{Field, FieldFuture, FieldValue, Object, Schema, TypeRef},
    value,
};

#[tokio::test]
async fn non_null_root_error_preserves_alias_and_extensions() {
    let query = Object::new("Query")
        .field(Field::new(
            "success",
            TypeRef::named_nn(TypeRef::INT),
            |_| FieldFuture::Value(Some(FieldValue::value(1))),
        ))
        .field(Field::new(
            "failure",
            TypeRef::named_nn(TypeRef::STRING),
            |_| {
                FieldFuture::new(async {
                    Err::<Option<FieldValue>, _>(Error::new("fail").extend_with(|_, extensions| {
                        extensions.set("code", "RESOLVER_FAILED");
                    }))
                })
            },
        ));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();

    let response = schema.execute("{ success visibleFailure: failure }").await;

    assert_eq!(response.data, Value::Null, "{response:?}");
    assert_eq!(response.errors.len(), 1);
    let error = &response.errors[0];
    assert_eq!(error.message, "fail");
    assert_eq!(
        error.path,
        vec![PathSegment::Field("visibleFailure".into())]
    );
    assert_eq!(error.locations.len(), 1);
    assert_eq!(
        error.extensions.as_ref().unwrap().get("code"),
        Some(&value!("RESOLVER_FAILED"))
    );
}

#[tokio::test]
async fn nullable_root_error_retains_successful_sibling() {
    let query = Object::new("Query")
        .field(Field::new(
            "success",
            TypeRef::named_nn(TypeRef::INT),
            |_| FieldFuture::Value(Some(FieldValue::value(1))),
        ))
        .field(Field::new(
            "failure",
            TypeRef::named(TypeRef::STRING),
            |_| FieldFuture::new(async { Err::<Option<FieldValue>, _>(Error::new("fail")) }),
        ));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();

    let response = schema.execute("{ success visibleFailure: failure }").await;

    assert_eq!(
        response.data,
        value!({"success": 1, "visibleFailure": null})
    );
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.errors[0].message, "fail");
    assert_eq!(
        response.errors[0].path,
        vec![PathSegment::Field("visibleFailure".into())]
    );
}

#[tokio::test]
async fn nested_error_stops_at_nullable_parent_and_retains_leaf_path() {
    for (parent_type, expected) in [
        (
            TypeRef::named("Parent"),
            value!({"success": 1, "visibleParent": null}),
        ),
        (TypeRef::named_nn("Parent"), Value::Null),
    ] {
        let parent = Object::new("Parent")
            .field(Field::new(
                "success",
                TypeRef::named_nn(TypeRef::INT),
                |_| FieldFuture::Value(Some(FieldValue::value(2))),
            ))
            .field(Field::new(
                "failure",
                TypeRef::named_nn(TypeRef::STRING),
                |_| {
                    FieldFuture::new(async {
                        Err::<Option<FieldValue>, _>(Error::new("nested fail"))
                    })
                },
            ));
        let query = Object::new("Query")
            .field(Field::new(
                "success",
                TypeRef::named_nn(TypeRef::INT),
                |_| FieldFuture::Value(Some(FieldValue::value(1))),
            ))
            .field(Field::new("parent", parent_type, |_| {
                FieldFuture::Value(Some(FieldValue::owned_any(())))
            }));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .register(parent)
            .finish()
            .unwrap();

        let response = schema
            .execute("{ success visibleParent: parent { success visibleFailure: failure } }")
            .await;

        assert_eq!(response.data, expected);
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].message, "nested fail");
        assert_eq!(
            response.errors[0].path,
            vec![
                PathSegment::Field("visibleParent".into()),
                PathSegment::Field("visibleFailure".into()),
            ]
        );
    }
}

#[tokio::test]
async fn list_error_bubbles_by_item_and_list_nullability() {
    for (list_type, expected) in [
        (
            TypeRef::named_list("Entry"),
            value!({"success": 1, "visibleEntries": [{"visibleValue": "ok"}, null]}),
        ),
        (
            TypeRef::named_list_nn("Entry"),
            value!({"success": 1, "visibleEntries": [{"visibleValue": "ok"}, null]}),
        ),
        (
            TypeRef::named_nn_list("Entry"),
            value!({"success": 1, "visibleEntries": null}),
        ),
        (TypeRef::named_nn_list_nn("Entry"), Value::Null),
    ] {
        let entry = Object::new("Entry").field(Field::new(
            "value",
            TypeRef::named_nn(TypeRef::STRING),
            |ctx| {
                FieldFuture::new(async move {
                    if *ctx.parent_value.try_downcast_ref::<bool>()? {
                        Err(Error::new("item fail").extend_with(|_, extensions| {
                            extensions.set("code", "ITEM_FAILED");
                        }))
                    } else {
                        Ok(Some(FieldValue::value("ok")))
                    }
                })
            },
        ));
        let query = Object::new("Query")
            .field(Field::new(
                "success",
                TypeRef::named_nn(TypeRef::INT),
                |_| FieldFuture::Value(Some(FieldValue::value(1))),
            ))
            .field(Field::new("entries", list_type, |_| {
                FieldFuture::Value(Some(FieldValue::list([
                    FieldValue::owned_any(false),
                    FieldValue::owned_any(true),
                ])))
            }));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .register(entry)
            .finish()
            .unwrap();

        let response = schema
            .execute("{ success visibleEntries: entries { visibleValue: value } }")
            .await;

        assert_eq!(response.data, expected, "{response:?}");
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].message, "item fail");
        assert_eq!(
            response.errors[0].path,
            vec![
                PathSegment::Field("visibleEntries".into()),
                PathSegment::Index(1),
                PathSegment::Field("visibleValue".into()),
            ]
        );
        assert_eq!(
            response.errors[0].extensions.as_ref().unwrap().get("code"),
            Some(&value!("ITEM_FAILED"))
        );
    }
}

#[tokio::test]
async fn explicit_null_list_item_respects_non_null_type() {
    for (list_type, expected, error_count) in [
        (
            TypeRef::named_list(TypeRef::STRING),
            value!({"success": 1, "values": ["ok", null]}),
            0,
        ),
        (
            TypeRef::named_nn_list(TypeRef::STRING),
            value!({"success": 1, "values": null}),
            1,
        ),
        (TypeRef::named_nn_list_nn(TypeRef::STRING), Value::Null, 1),
    ] {
        let query = Object::new("Query")
            .field(Field::new(
                "success",
                TypeRef::named_nn(TypeRef::INT),
                |_| FieldFuture::Value(Some(FieldValue::value(1))),
            ))
            .field(Field::new("values", list_type, |_| {
                FieldFuture::Value(Some(FieldValue::list([
                    FieldValue::value("ok"),
                    FieldValue::NULL,
                ])))
            }));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .finish()
            .unwrap();

        let response = schema.execute("{ success values }").await;

        assert_eq!(response.data, expected, "{response:?}");
        assert_eq!(response.errors.len(), error_count);
        if error_count != 0 {
            assert_eq!(
                response.errors[0].path,
                vec![PathSegment::Field("values".into()), PathSegment::Index(1),]
            );
        }
    }
}

#[tokio::test]
async fn entity_resolver_error_preserves_alias_and_extensions() {
    let user = Object::new("User")
        .field(Field::new("id", TypeRef::named_nn(TypeRef::ID), |_| {
            FieldFuture::Value(Some(FieldValue::value("1")))
        }))
        .key("id");
    let query = Object::new("Query").field(Field::new(
        "success",
        TypeRef::named_nn(TypeRef::INT),
        |_| FieldFuture::Value(Some(FieldValue::value(1))),
    ));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .register(user)
        .entity_resolver(|_| {
            FieldFuture::new(async {
                Err::<Option<FieldValue>, _>(Error::new("entity fail").extend_with(
                    |_, extensions| {
                        extensions.set("code", "ENTITY_FAILED");
                    },
                ))
            })
        })
        .finish()
        .unwrap();

    let response = schema.execute(r#"{ success visibleEntities: _entities(representations: [{__typename: "User", id: "1"}]) { ... on User { id } } }"#).await;

    assert_eq!(response.data, Value::Null);
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.errors[0].message, "entity fail");
    assert_eq!(
        response.errors[0].path,
        vec![PathSegment::Field("visibleEntities".into())]
    );
    assert_eq!(
        response.errors[0].extensions.as_ref().unwrap().get("code"),
        Some(&value!("ENTITY_FAILED"))
    );
}

#[tokio::test]
async fn nested_list_error_retains_all_indices_at_nullable_boundary() {
    for (list_type, expected) in [
        (
            TypeRef::List(Box::new(TypeRef::named_nn_list("Entry"))),
            value!({"success": 1, "matrix": [null]}),
        ),
        (
            TypeRef::List(Box::new(TypeRef::named_nn_list_nn("Entry"))),
            value!({"success": 1, "matrix": null}),
        ),
        (
            TypeRef::NonNull(Box::new(TypeRef::List(Box::new(
                TypeRef::named_nn_list_nn("Entry"),
            )))),
            Value::Null,
        ),
    ] {
        let entry = Object::new("Entry").field(Field::new(
            "value",
            TypeRef::named_nn(TypeRef::STRING),
            |ctx| {
                FieldFuture::new(async move {
                    if *ctx.parent_value.try_downcast_ref::<bool>()? {
                        Err(Error::new("nested item fail"))
                    } else {
                        Ok(Some(FieldValue::value("ok")))
                    }
                })
            },
        ));
        let query = Object::new("Query")
            .field(Field::new(
                "success",
                TypeRef::named_nn(TypeRef::INT),
                |_| FieldFuture::Value(Some(FieldValue::value(1))),
            ))
            .field(Field::new("entries", list_type, |_| {
                FieldFuture::Value(Some(FieldValue::list([FieldValue::list([
                    FieldValue::owned_any(false),
                    FieldValue::owned_any(true),
                ])])))
            }));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .register(entry)
            .finish()
            .unwrap();

        let response = schema
            .execute("{ success matrix: entries { leaf: value } }")
            .await;

        assert_eq!(response.data, expected, "{response:?}");
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].message, "nested item fail");
        assert_eq!(
            response.errors[0].path,
            vec![
                PathSegment::Field("matrix".into()),
                PathSegment::Index(0),
                PathSegment::Index(1),
                PathSegment::Field("leaf".into()),
            ]
        );
    }
}

#[tokio::test]
async fn mutation_error_uses_declared_nullability() {
    for (field_type, expected) in [
        (
            TypeRef::named(TypeRef::STRING),
            value!({"success": 1, "visibleFailure": null}),
        ),
        (TypeRef::named_nn(TypeRef::STRING), Value::Null),
    ] {
        let query = Object::new("Query").field(Field::new(
            "value",
            TypeRef::named_nn(TypeRef::INT),
            |_| FieldFuture::Value(Some(FieldValue::value(0))),
        ));
        let mutation = Object::new("Mutation")
            .field(Field::new(
                "success",
                TypeRef::named_nn(TypeRef::INT),
                |_| FieldFuture::Value(Some(FieldValue::value(1))),
            ))
            .field(Field::new("failure", field_type, |_| {
                FieldFuture::new(async {
                    Err::<Option<FieldValue>, _>(Error::new("mutation fail"))
                })
            }));
        let schema = Schema::build("Query", Some("Mutation"), None)
            .register(query)
            .register(mutation)
            .finish()
            .unwrap();

        let response = schema
            .execute("mutation { success visibleFailure: failure }")
            .await;

        assert_eq!(response.data, expected);
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].message, "mutation fail");
        assert_eq!(
            response.errors[0].path,
            vec![PathSegment::Field("visibleFailure".into())]
        );
    }
}
