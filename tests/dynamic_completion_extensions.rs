#![cfg(feature = "dynamic-schema")]

use std::sync::Arc;

use async_graphql::{
    Error, ErrorExtensions, PathSegment, Pos, QueryPathSegment, ServerResult, Value,
    dynamic::{
        Field, FieldFuture, FieldValue, Object, Schema, Subscription, SubscriptionField,
        SubscriptionFieldFuture, TypeRef,
    },
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo},
    value,
};
use futures_util::{StreamExt, stream};

struct RejectBadEvent;

impl ExtensionFactory for RejectBadEvent {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

#[async_trait::async_trait]
impl Extension for RejectBadEvent {
    async fn resolve(
        &self,
        ctx: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        let subscription_root = info.parent_type == "Subscription";
        let value = next.run(ctx, info).await?;
        if subscription_root && value == Some(value!("bad")) {
            return Err(Error::new("event rejected")
                .extend_with(|_, extensions| extensions.set("code", "EVENT_REJECTED"))
                .into_server_error(Pos {
                    line: 1,
                    column: 16,
                }));
        }
        Ok(value)
    }
}

#[tokio::test]
async fn subscription_extension_rejection_keeps_alias_and_next_event() {
    for (ty, expected) in [
        (TypeRef::named(TypeRef::STRING), value!({"visible": null})),
        (TypeRef::named_nn(TypeRef::STRING), Value::Null),
    ] {
        let query = Object::new("Query").field(Field::new(
            "ready",
            TypeRef::named_nn(TypeRef::BOOLEAN),
            |_| FieldFuture::Value(Some(FieldValue::value(true))),
        ));
        let subscription =
            Subscription::new("Subscription").field(SubscriptionField::new("changed", ty, |_| {
                SubscriptionFieldFuture::new(async {
                    Ok(stream::iter([
                        Ok(FieldValue::value("bad")),
                        Ok(FieldValue::value("clean")),
                    ]))
                })
            }));
        let schema = Schema::build("Query", None, Some("Subscription"))
            .register(query)
            .register(subscription)
            .extension(RejectBadEvent)
            .finish()
            .unwrap();

        let responses = schema
            .execute_stream("subscription { visible: changed }")
            .collect::<Vec<_>>()
            .await;

        assert_eq!(responses.len(), 2, "{responses:?}");
        assert_eq!(responses[0].data, expected);
        assert_eq!(responses[0].errors.len(), 1);
        let error = &responses[0].errors[0];
        assert_eq!(error.message, "event rejected");
        assert_eq!(error.path, vec![PathSegment::Field("visible".into())]);
        assert_eq!(
            error.locations,
            vec![Pos {
                line: 1,
                column: 16
            }]
        );
        assert_eq!(
            error.extensions.as_ref().unwrap().get("code"),
            Some(&value!("EVENT_REJECTED"))
        );
        assert_eq!(responses[1].data, value!({"visible": "clean"}));
        assert!(responses[1].errors.is_empty(), "{responses:?}");
    }
}

struct RejectSecondItem;

impl ExtensionFactory for RejectSecondItem {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

#[async_trait::async_trait]
impl Extension for RejectSecondItem {
    async fn resolve(
        &self,
        ctx: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        if matches!(info.path_node.segment, QueryPathSegment::Index(1)) {
            return Err(Error::new("item rejected")
                .extend_with(|_, extensions| extensions.set("code", "ITEM_REJECTED"))
                .into_server_error(Pos { line: 1, column: 3 }));
        }
        next.run(ctx, info).await
    }
}

#[tokio::test]
async fn recovering_extension_preserves_manually_reported_error() {
    struct RecoverCompletion;

    impl ExtensionFactory for RecoverCompletion {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Self)
        }
    }

    #[async_trait::async_trait]
    impl Extension for RecoverCompletion {
        async fn resolve(
            &self,
            ctx: &ExtensionContext<'_>,
            info: ResolveInfo<'_>,
            next: NextResolve<'_>,
        ) -> ServerResult<Option<Value>> {
            match next.run(ctx, info).await {
                Ok(value) => Ok(value),
                // Recover the propagated failure, not the resolver's separate manual report.
                Err(_) => Ok(Some(value!("recovered"))),
            }
        }
    }

    let mut original = Error::new("reported failure")
        .extend_with(|_, extensions| {
            extensions.set("code", "RESOLVER_FAILED");
            extensions.set("detail", "original metadata");
        })
        .into_server_error(Pos { line: 1, column: 3 });
    original.path = vec![PathSegment::Field("visibleFailure".into())];
    let reported = original.clone();
    let query = Object::new("Query").field(Field::new(
        "failure",
        TypeRef::named_nn(TypeRef::STRING),
        move |ctx| {
            ctx.add_error(reported.clone());
            FieldFuture::Value(Some(FieldValue::NULL))
        },
    ));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .extension(RecoverCompletion)
        .finish()
        .unwrap();

    let response = schema.execute("{ visibleFailure: failure }").await;

    assert_eq!(
        response.data,
        value!({"visibleFailure": "recovered"}),
        "{response:?}"
    );
    assert_eq!(response.errors, vec![original], "{response:?}");
}

#[tokio::test]
async fn extension_rejection_of_non_null_list_item_keeps_its_index() {
    let query = Object::new("Query").field(Field::new(
        "items",
        TypeRef::named_nn_list(TypeRef::STRING),
        |_| {
            FieldFuture::Value(Some(FieldValue::list([
                FieldValue::value("first"),
                FieldValue::value("second"),
            ])))
        },
    ));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .extension(RejectSecondItem)
        .finish()
        .unwrap();

    let response = schema.execute("{ visibleItems: items }").await;

    assert_eq!(
        response.data,
        value!({"visibleItems": null}),
        "{response:?}"
    );
    assert_eq!(response.errors.len(), 1, "{response:?}");
    assert_eq!(response.errors[0].message, "item rejected");
    assert_eq!(
        response.errors[0].path,
        vec![
            PathSegment::Field("visibleItems".into()),
            PathSegment::Index(1)
        ]
    );
    assert_eq!(
        response.errors[0].extensions.as_ref().unwrap().get("code"),
        Some(&value!("ITEM_REJECTED"))
    );
}
