#![cfg(feature = "dynamic-schema")]

//! Additional native engine prerequisite, not a PHP test port.
//! Keep this acceptance regression active: nullable subscription events must
//! not descend into object children or manufacture non-null child errors. Root
//! fragment selection must execute the same real subscription field as a direct
//! selection.
use async_graphql::{
    Value,
    dynamic::{
        Field, FieldFuture, FieldValue, Object, Schema, Subscription, SubscriptionField,
        SubscriptionFieldFuture, TypeRef,
    },
};
use futures_util::{StreamExt, stream};

#[tokio::test]
async fn native_nullable_object_subscription_event_completes_as_null() {
    let query = Object::new("Query").field(Field::new("foo", TypeRef::named("String"), |_| {
        FieldFuture::new(async { Ok(Some(FieldValue::NULL)) })
    }));
    let post = Object::new("Post").field(Field::new("title", TypeRef::named_nn("String"), |_| {
        FieldFuture::new(async { Ok(None::<FieldValue<'static>>) })
    }));
    let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
        "changed",
        TypeRef::named("Post"),
        |_| SubscriptionFieldFuture::new(async { Ok(stream::iter([Ok(FieldValue::NULL)])) }),
    ));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query)
        .register(post)
        .register(subscription)
        .finish()
        .unwrap();
    let response = schema
        .execute_stream("subscription { visible: changed { title } }")
        .next()
        .await
        .unwrap();
    assert!(
        response.errors.is_empty(),
        "native engine descended into a null subscription object: {:?}",
        response.errors
    );
    assert_eq!(
        response.data,
        async_graphql::value!({"visible":Value::Null})
    );
}

#[tokio::test]
async fn native_subscription_root_fragments_deliver_selected_event() {
    let query = Object::new("Query").field(Field::new("foo", TypeRef::named("String"), |_| {
        FieldFuture::new(async { Ok(Some(FieldValue::NULL)) })
    }));
    let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
        "changed",
        TypeRef::named_nn("String"),
        |_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter([Ok(FieldValue::value("received"))]))
            })
        },
    ));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query)
        .register(subscription)
        .finish()
        .unwrap();
    for document in [
        "subscription { visible: changed }",
        "subscription { ...Selected } fragment Selected on Subscription { visible: changed }",
        "subscription { ... on Subscription { visible: changed } }",
    ] {
        let response = schema.execute_stream(document).next().await;
        assert!(
            response.is_some(),
            "native engine ignored root selection: {document}"
        );
        let response = response.unwrap();
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        assert_eq!(response.data, async_graphql::value!({"visible":"received"}));
    }
}

#[tokio::test]
async fn nullable_root_object_completion_error_keeps_alias_and_following_event() {
    use async_graphql::{Error, ErrorExtensions, PathSegment, value};

    let query = Object::new("Query").field(Field::new(
        "ready",
        TypeRef::named_nn(TypeRef::BOOLEAN),
        |_| FieldFuture::Value(Some(FieldValue::value(true))),
    ));
    let post = Object::new("Post").field(Field::new(
        "title",
        TypeRef::named_nn(TypeRef::STRING),
        |ctx| {
            FieldFuture::new(async move {
                if *ctx.parent_value.try_downcast_ref::<u8>()? == 1 {
                    return Err(Error::new("Title failed").extend_with(|_, extensions| {
                        extensions.set("code", "TITLE_FAILED");
                    }));
                }
                Ok(Some(FieldValue::value("clean")))
            })
        },
    ));
    let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
        "changed",
        TypeRef::named("Post"),
        |_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter([
                    Ok(FieldValue::owned_any(1_u8)),
                    Ok(FieldValue::owned_any(2_u8)),
                ]))
            })
        },
    ));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query)
        .register(post)
        .register(subscription)
        .finish()
        .unwrap();
    let responses = schema
        .execute_stream("subscription { visible: changed { title } }")
        .collect::<Vec<_>>()
        .await;

    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0].data, value!({"visible": null}));
    assert_eq!(responses[0].errors.len(), 1);
    let error = &responses[0].errors[0];
    assert_eq!(error.message, "Title failed");
    assert_eq!(
        error.path,
        vec![
            PathSegment::Field("visible".into()),
            PathSegment::Field("title".into())
        ]
    );
    assert_eq!(error.locations.len(), 1);
    assert_eq!(error.locations[0].line, 1);
    assert_eq!(error.locations[0].column, 35);
    assert_eq!(
        error.extensions.as_ref().unwrap().get("code"),
        Some(&value!("TITLE_FAILED"))
    );
    assert_eq!(responses[1].data, value!({"visible": {"title": "clean"}}));
    assert!(responses[1].errors.is_empty(), "{:?}", responses[1]);
}

#[tokio::test]
async fn non_null_root_object_completion_error_nullifies_only_failed_event() {
    use async_graphql::{Error, ErrorExtensions, PathSegment, value};

    let query = Object::new("Query").field(Field::new(
        "ready",
        TypeRef::named_nn(TypeRef::BOOLEAN),
        |_| FieldFuture::Value(Some(FieldValue::value(true))),
    ));
    let post = Object::new("Post").field(Field::new(
        "title",
        TypeRef::named_nn(TypeRef::STRING),
        |ctx| {
            FieldFuture::new(async move {
                if *ctx.parent_value.try_downcast_ref::<u8>()? == 1 {
                    return Err(Error::new("Title failed").extend_with(|_, extensions| {
                        extensions.set("code", "TITLE_FAILED");
                    }));
                }
                Ok(Some(FieldValue::value("clean")))
            })
        },
    ));
    let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
        "changed",
        TypeRef::named_nn("Post"),
        |_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter([
                    Ok(FieldValue::owned_any(1_u8)),
                    Ok(FieldValue::owned_any(2_u8)),
                ]))
            })
        },
    ));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query)
        .register(post)
        .register(subscription)
        .finish()
        .unwrap();
    let responses = schema
        .execute_stream("subscription { visible: changed { title } }")
        .collect::<Vec<_>>()
        .await;

    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0].data, Value::Null);
    assert_eq!(responses[0].errors.len(), 1);
    let error = &responses[0].errors[0];
    assert_eq!(error.message, "Title failed");
    assert_eq!(
        error.path,
        vec![
            PathSegment::Field("visible".into()),
            PathSegment::Field("title".into())
        ]
    );
    assert_eq!(error.locations.len(), 1);
    assert_eq!(error.locations[0].line, 1);
    assert_eq!(error.locations[0].column, 35);
    assert_eq!(
        error.extensions.as_ref().unwrap().get("code"),
        Some(&value!("TITLE_FAILED"))
    );
    assert_eq!(responses[1].data, value!({"visible": {"title": "clean"}}));
    assert!(responses[1].errors.is_empty(), "{:?}", responses[1]);
}

#[tokio::test]
async fn nullable_root_non_null_item_list_error_keeps_index_and_following_event() {
    use async_graphql::{Error, ErrorExtensions, PathSegment, value};

    let query = Object::new("Query").field(Field::new(
        "ready",
        TypeRef::named_nn(TypeRef::BOOLEAN),
        |_| FieldFuture::Value(Some(FieldValue::value(true))),
    ));
    let entry = Object::new("Entry").field(Field::new(
        "value",
        TypeRef::named_nn(TypeRef::INT),
        |ctx| {
            FieldFuture::new(async move {
                match *ctx.parent_value.try_downcast_ref::<Option<i32>>()? {
                    Some(value) => Ok(Some(FieldValue::value(value))),
                    None => Err(Error::new("Entry failed").extend_with(|_, extensions| {
                        extensions.set("code", "ITEM_FAILED");
                    })),
                }
            })
        },
    ));
    let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
        "changed",
        TypeRef::named_nn_list("Entry"),
        |_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter([
                    Ok(FieldValue::list([
                        FieldValue::owned_any(Some(42_i32)),
                        FieldValue::owned_any(None::<i32>),
                        FieldValue::owned_any(Some(7_i32)),
                    ])),
                    Ok(FieldValue::list([FieldValue::owned_any(Some(9_i32))])),
                ]))
            })
        },
    ));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query)
        .register(entry)
        .register(subscription)
        .finish()
        .unwrap();
    let responses = schema
        .execute_stream("subscription { visible: changed { value } }")
        .collect::<Vec<_>>()
        .await;

    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0].data, value!({"visible": null}));
    assert_eq!(responses[0].errors.len(), 1);
    let error = &responses[0].errors[0];
    assert_eq!(error.message, "Entry failed");
    assert_eq!(
        error.path,
        vec![
            PathSegment::Field("visible".into()),
            PathSegment::Index(1),
            PathSegment::Field("value".into())
        ]
    );
    assert_eq!(error.locations.len(), 1);
    assert_eq!(error.locations[0].line, 1);
    assert_eq!(error.locations[0].column, 35);
    assert_eq!(
        error.extensions.as_ref().unwrap().get("code"),
        Some(&value!("ITEM_FAILED"))
    );
    assert_eq!(responses[1].data, value!({"visible": [{"value": 9}]}));
    assert!(responses[1].errors.is_empty(), "{:?}", responses[1]);
}
