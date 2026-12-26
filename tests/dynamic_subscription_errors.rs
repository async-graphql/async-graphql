#![cfg(feature = "dynamic-schema")]

//! Native subscription event-error regressions, not PHP test ports.

use async_graphql::{
    Error, ErrorExtensions, PathSegment,
    dynamic::{
        Field, FieldFuture, FieldValue, Object, Schema, Subscription, SubscriptionField,
        SubscriptionFieldFuture, TypeRef,
    },
    value,
};
use futures_util::{StreamExt, stream};

fn query() -> Object {
    Object::new("Query").field(Field::new(
        "ready",
        TypeRef::named_nn(TypeRef::BOOLEAN),
        |_| FieldFuture::Value(Some(FieldValue::value(true))),
    ))
}

#[derive(Clone)]
struct Subscriber(&'static str);

// Use the existing resolver error boundary; no per-value error API is required.
fn entry() -> Object {
    Object::new("Entry").field(Field::new(
        "value",
        TypeRef::named_nn(TypeRef::INT),
        |ctx| {
            FieldFuture::new(async move {
                match *ctx.parent_value.try_downcast_ref::<Option<i32>>()? {
                    Some(value) => Ok(Some(FieldValue::value(value))),
                    None => Err(item_error()),
                }
            })
        },
    ))
}

fn item_error() -> Error {
    Error::new("Cannot serialize item").extend_with(|_, extensions| {
        extensions.set("code", "SERIALIZATION_FAILED");
    })
}

#[tokio::test]
async fn nullable_child_error_is_reported_and_following_event_is_clean() {
    let event = Object::new("Event")
        .field(Field::new(
            "value",
            TypeRef::named(TypeRef::STRING),
            |ctx| {
                FieldFuture::new(async move {
                    if *ctx.parent_value.try_downcast_ref::<u8>()? == 1 {
                        return Err(Error::new("Child failed").extend_with(|_, extensions| {
                            extensions.set("code", "CHILD_FAILED");
                        }));
                    }
                    Ok(Some(FieldValue::value("clean")))
                })
            },
        ))
        .field(Field::new(
            "stable",
            TypeRef::named_nn(TypeRef::STRING),
            |_| FieldFuture::Value(Some(FieldValue::value("retained"))),
        ));
    let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
        "changed",
        TypeRef::named_nn("Event"),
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
        .register(query())
        .register(event)
        .register(subscription)
        .finish()
        .unwrap();
    let responses = schema
        .execute_stream("subscription { visible: changed { value stable } }")
        .collect::<Vec<_>>()
        .await;
    assert_eq!(
        responses[0].data,
        value!({"visible": {"value": null, "stable": "retained"}})
    );
    assert_eq!(responses[0].errors.len(), 1);
    assert_eq!(responses[0].errors[0].message, "Child failed");
    assert_eq!(
        responses[0].errors[0].path,
        vec![
            PathSegment::Field("visible".into()),
            PathSegment::Field("value".into())
        ]
    );
    assert_eq!(
        responses[0].errors[0]
            .extensions
            .as_ref()
            .unwrap()
            .get("code"),
        Some(&value!("CHILD_FAILED"))
    );
    assert_eq!(
        responses.len(),
        2,
        "recoverable event errors must not terminate later events"
    );
    assert_eq!(
        responses[1].data,
        value!({"visible": {"value": "clean", "stable": "retained"}})
    );
    assert!(
        responses[1].errors.is_empty(),
        "a clean event inherited an earlier error: {:?}",
        responses[1]
    );
}

#[tokio::test]
async fn nullable_subscription_list_item_retains_data_and_indexed_error() {
    let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
        "values",
        TypeRef::named_list("Entry"),
        |_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter([Ok(FieldValue::list([
                    FieldValue::owned_any(Some(42_i32)),
                    FieldValue::owned_any(None::<i32>),
                    FieldValue::owned_any(Some(7_i32)),
                ]))]))
            })
        },
    ));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query())
        .register(entry())
        .register(subscription)
        .finish()
        .unwrap();
    let response = schema
        .execute_stream("subscription { visible: values { value } }")
        .next()
        .await
        .unwrap();
    assert_eq!(
        response.data,
        value!({"visible": [{"value": 42}, null, {"value": 7}]})
    );
    assert_eq!(
        response.errors.len(),
        1,
        "native completion discarded an item error: {response:?}"
    );
    let error = &response.errors[0];
    assert_eq!(error.message, "Cannot serialize item");
    assert_eq!(
        error.path,
        vec![
            PathSegment::Field("visible".into()),
            PathSegment::Index(1),
            PathSegment::Field("value".into())
        ]
    );
    assert_eq!(
        error.extensions.as_ref().unwrap().get("code"),
        Some(&value!("SERIALIZATION_FAILED"))
    );
    assert_eq!(error.locations.len(), 1);
}

#[tokio::test]
async fn list_item_error_does_not_leak_into_following_event() {
    let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
        "values",
        TypeRef::named_list("Entry"),
        |_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter([
                    Ok(FieldValue::list([
                        FieldValue::owned_any(Some(42_i32)),
                        FieldValue::owned_any(None::<i32>),
                        FieldValue::owned_any(Some(7_i32)),
                    ])),
                    Ok(FieldValue::list([
                        FieldValue::owned_any(Some(8_i32)),
                        FieldValue::owned_any(Some(9_i32)),
                    ])),
                ]))
            })
        },
    ));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query())
        .register(entry())
        .register(subscription)
        .finish()
        .unwrap();
    let responses = schema
        .execute_stream("subscription { visible: values { value } }")
        .collect::<Vec<_>>()
        .await;
    assert_eq!(responses.len(), 2);
    assert_eq!(
        responses[0].data,
        value!({"visible": [{"value": 42}, null, {"value": 7}]})
    );
    assert_eq!(responses[0].errors.len(), 1);
    assert_eq!(
        responses[0].errors[0].path,
        vec![
            PathSegment::Field("visible".into()),
            PathSegment::Index(1),
            PathSegment::Field("value".into())
        ]
    );
    assert_eq!(
        responses[1].data,
        value!({"visible": [{"value": 8}, {"value": 9}]})
    );
    assert!(responses[1].errors.is_empty(), "{:?}", responses[1]);
}

#[tokio::test]
async fn concurrent_subscription_requests_keep_context_and_errors_isolated() {
    let event = Object::new("Event").field(Field::new(
        "value",
        TypeRef::named(TypeRef::STRING),
        |ctx| {
            FieldFuture::new(async move {
                let subscriber = ctx.data::<Subscriber>()?.0;
                if subscriber == "broken" {
                    return Err(item_error());
                }
                Ok(Some(FieldValue::value(subscriber)))
            })
        },
    ));
    let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
        "changed",
        TypeRef::named_nn("Event"),
        |_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter([Ok(FieldValue::owned_any(()))]))
            })
        },
    ));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query())
        .register(event)
        .register(subscription)
        .finish()
        .unwrap();
    let request = || async_graphql::Request::new("subscription { visible: changed { value } }");
    let (broken, clean) = futures_util::join!(
        schema
            .execute_stream(request().data(Subscriber("broken")))
            .collect::<Vec<_>>(),
        schema
            .execute_stream(request().data(Subscriber("clean")))
            .collect::<Vec<_>>()
    );
    assert_eq!(broken.len(), 1);
    assert_eq!(clean.len(), 1);
    assert_eq!(broken[0].data, value!({"visible": {"value": null}}));
    assert_eq!(broken[0].errors.len(), 1);
    assert_eq!(
        broken[0].errors[0].path,
        vec![
            PathSegment::Field("visible".into()),
            PathSegment::Field("value".into())
        ]
    );
    assert_eq!(clean[0].data, value!({"visible": {"value": "clean"}}));
    assert!(clean[0].errors.is_empty(), "{:?}", clean[0]);
}

#[tokio::test]
async fn interleaved_root_streams_cannot_drain_each_others_errors() {
    use std::{sync::Arc, time::Duration};

    use tokio::sync::Notify;

    #[derive(Clone, Default)]
    struct Coordination {
        error_recorded: Arc<Notify>,
        release_broken: Arc<Notify>,
    }
    let coordination = Coordination::default();
    use async_graphql::extensions::{
        Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo,
    };

    struct HoldCompletedRoot;

    impl ExtensionFactory for HoldCompletedRoot {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Self)
        }
    }

    #[async_trait::async_trait]
    impl Extension for HoldCompletedRoot {
        async fn resolve(
            &self,
            ctx: &ExtensionContext<'_>,
            info: ResolveInfo<'_>,
            next: NextResolve<'_>,
        ) -> async_graphql::ServerResult<Option<async_graphql::Value>> {
            let hold = info.name == "broken";
            let result = next.run(ctx, info).await;
            if hold {
                // Child completion has recorded its nullable error before signaling.
                let coordination = ctx.data::<Coordination>().unwrap();
                coordination.error_recorded.notify_one();
                coordination.release_broken.notified().await;
            }
            result
        }
    }

    let broken =
        Object::new("Broken").field(Field::new("bad", TypeRef::named(TypeRef::STRING), |_| {
            FieldFuture::new(async { Err::<Option<FieldValue<'_>>, _>(item_error()) })
        }));
    let clean = Object::new("Clean").field(Field::new(
        "value",
        TypeRef::named_nn(TypeRef::STRING),
        |ctx| {
            FieldFuture::new(async move {
                ctx.data::<Coordination>()?.error_recorded.notified().await;
                Ok(Some(FieldValue::value("clean")))
            })
        },
    ));
    let subscription = Subscription::new("Subscription")
        .field(SubscriptionField::new(
            "broken",
            TypeRef::named_nn("Broken"),
            |_| {
                SubscriptionFieldFuture::new(async {
                    Ok(stream::iter([Ok(FieldValue::owned_any(()))]))
                })
            },
        ))
        .field(SubscriptionField::new(
            "clean",
            TypeRef::named_nn("Clean"),
            |_| {
                SubscriptionFieldFuture::new(async {
                    Ok(stream::iter([Ok(FieldValue::owned_any(()))]))
                })
            },
        ));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query())
        .register(broken)
        .register(clean)
        .register(subscription)
        .extension(HoldCompletedRoot)
        .finish()
        .unwrap();
    let request = async_graphql::Request::new(
        "subscription { failed: broken { bad } healthy: clean { value } }",
    )
    .data(coordination.clone());
    let mut responses = schema.execute_stream(request);
    let first = tokio::time::timeout(Duration::from_secs(5), responses.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.data, value!({"healthy": {"value": "clean"}}));
    assert!(
        first.errors.is_empty(),
        "clean root stole another event's error: {first:?}"
    );
    coordination.release_broken.notify_one();
    let second = tokio::time::timeout(Duration::from_secs(5), responses.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.data, value!({"failed": {"bad": null}}));
    assert_eq!(second.errors.len(), 1);
    assert_eq!(
        second.errors[0].path,
        vec![
            PathSegment::Field("failed".into()),
            PathSegment::Field("bad".into())
        ]
    );
    assert_eq!(
        second.errors[0].extensions.as_ref().unwrap().get("code"),
        Some(&value!("SERIALIZATION_FAILED"))
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(5), responses.next())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn source_stream_error_remains_terminal() {
    let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
        "values",
        TypeRef::named(TypeRef::INT),
        |_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter([
                    Ok(FieldValue::value(1)),
                    Err(item_error()),
                    Ok(FieldValue::value(2)),
                ]))
            })
        },
    ));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query())
        .register(subscription)
        .finish()
        .unwrap();
    let responses = schema
        .execute_stream("subscription { visible: values }")
        .collect::<Vec<_>>()
        .await;
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0].data, value!({"visible": 1}));
    assert!(responses[0].errors.is_empty());
    assert_eq!(responses[1].data, value!(null));
    assert_eq!(responses[1].errors.len(), 1);
    assert_eq!(responses[1].errors[0].message, "Cannot serialize item");
    assert_eq!(
        responses[1].errors[0].path,
        vec![PathSegment::Field("visible".into())]
    );
}
