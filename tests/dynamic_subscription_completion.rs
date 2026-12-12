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
