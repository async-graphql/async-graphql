#![cfg(feature = "dynamic-schema")]

//! Engine-specific subscription controls, not PHP test ports.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use async_graphql::{PathSegment, Request, Value, Variables, dynamic::*, value};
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

#[tokio::test]
async fn grouped_root_fragments_complete_combined_selection_once_with_directives() {
    let calls = Arc::new(AtomicUsize::new(0));
    let opens = calls.clone();
    let post = Object::new("Post")
        .field(Field::new(
            "first",
            TypeRef::named_nn(TypeRef::INT),
            |ctx| {
                FieldFuture::new(async move {
                    Ok(Some(FieldValue::value(
                        *ctx.parent_value.try_downcast_ref::<i64>()?,
                    )))
                })
            },
        ))
        .field(Field::new(
            "second",
            TypeRef::named_nn(TypeRef::STRING),
            |ctx| {
                FieldFuture::new(
                    async move { Ok(Some(FieldValue::value(ctx.data::<Subscriber>()?.0))) },
                )
            },
        ))
        .field(Field::new(
            "excluded",
            TypeRef::named_nn(TypeRef::STRING),
            |_| panic!("skipped root fragment must not contribute its child selection"),
        ));
    let subscription = Subscription::new("Subscription").field(
        SubscriptionField::new("changed", TypeRef::named_nn("Post"), move |ctx| {
            opens.fetch_add(1, Ordering::SeqCst);
            SubscriptionFieldFuture::new(async move {
                let start = ctx.args.try_get("start")?.i64()?;
                Ok(stream::iter([Ok(FieldValue::owned_any(start))]))
            })
        })
        .argument(InputValue::new("start", TypeRef::named_nn(TypeRef::INT))),
    );
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query())
        .register(post)
        .register(subscription)
        .finish()
        .unwrap();
    for more in [false, true] {
        let request = Request::new(r#"
            subscription Changes($more: Boolean!, $start: Int!) {
                visible: changed(start: $start) { first }
                ...Root
                ...Root
                ...Excluded @skip(if: true)
            }
            fragment Root on Subscription {
                ... on Subscription { visible: changed(start: $start) { second @include(if: $more) } }
            }
            fragment Excluded on Subscription { visible: changed(start: $start) { excluded } }
        "#).variables(Variables::from_json(serde_json::json!({"more": more, "start": 7}))).data(Subscriber("alice"));
        let responses = schema.execute_stream(request).collect::<Vec<_>>().await;
        assert_eq!(responses.len(), 1);
        assert!(responses[0].errors.is_empty(), "{:?}", responses[0]);
        assert_eq!(
            responses[0].data,
            if more {
                value!({"visible": {"first": 7, "second": "alice"}})
            } else {
                value!({"visible": {"first": 7}})
            }
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn null_events_skip_children_and_later_events_keep_request_context() {
    let calls = Arc::new(AtomicUsize::new(0));
    let child_calls = calls.clone();
    let post = Object::new("Post").field(Field::new(
        "title",
        TypeRef::named_nn(TypeRef::STRING),
        move |ctx| {
            child_calls.fetch_add(1, Ordering::SeqCst);
            FieldFuture::new(async move {
                let payload = ctx.parent_value.try_downcast_ref::<i32>()?;
                let subscriber = ctx.data::<Subscriber>()?;
                Ok(Some(FieldValue::value(format!(
                    "{}:{payload}",
                    subscriber.0
                ))))
            })
        },
    ));
    let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
        "changed",
        TypeRef::named("Post"),
        |ctx| {
            SubscriptionFieldFuture::new(async move {
                assert_eq!(ctx.data::<Subscriber>()?.0, "alice");
                Ok(stream::iter([
                    Ok(FieldValue::NULL),
                    Ok(FieldValue::owned_any(1_i32)),
                    Ok(FieldValue::NULL),
                    Ok(FieldValue::owned_any(2_i32)),
                ]))
            })
        },
    ));
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(query())
        .register(post)
        .register(subscription)
        .finish()
        .unwrap();
    let request =
        Request::new("subscription { visible: changed { title } }").data(Subscriber("alice"));
    let responses = schema.execute_stream(request).collect::<Vec<_>>().await;
    assert_eq!(responses.len(), 4);
    for response in &responses {
        assert!(response.errors.is_empty(), "{response:?}");
    }
    assert_eq!(
        responses
            .iter()
            .map(|response| response.data.clone())
            .collect::<Vec<_>>(),
        vec![
            value!({"visible": null}),
            value!({"visible": {"title": "alice:1"}}),
            value!({"visible": null}),
            value!({"visible": {"title": "alice:2"}}),
        ]
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn explicit_null_event_respects_object_scalar_and_list_nullability() {
    for (name, selection) in [
        ("Post", " { title }"),
        (TypeRef::STRING, ""),
        ("[String]", ""),
    ] {
        for non_null in [false, true] {
            let ty = match (name, non_null) {
                ("[String]", false) => TypeRef::named_list(TypeRef::STRING),
                ("[String]", true) => TypeRef::named_list_nn(TypeRef::STRING),
                (_, false) => TypeRef::named(name),
                (_, true) => TypeRef::named_nn(name),
            };
            let post = Object::new("Post").field(Field::new(
                "title",
                TypeRef::named_nn(TypeRef::STRING),
                |_| panic!("null event must not resolve object children"),
            ));
            let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
                "changed",
                ty,
                |_| {
                    SubscriptionFieldFuture::new(async { Ok(stream::iter([Ok(FieldValue::NULL)])) })
                },
            ));
            let schema = Schema::build("Query", None, Some("Subscription"))
                .register(query())
                .register(post)
                .register(subscription)
                .finish()
                .unwrap();
            let responses = schema
                .execute_stream(format!("subscription {{ visible: changed{selection} }}"))
                .collect::<Vec<_>>()
                .await;
            assert_eq!(responses.len(), 1);
            let response = &responses[0];
            if non_null {
                assert_eq!(response.data, Value::Null);
                assert_eq!(response.errors.len(), 1);
                assert_eq!(
                    response.errors[0].path,
                    vec![PathSegment::Field("visible".into())]
                );
                assert_eq!(
                    response.errors[0].message,
                    "internal: non-null types require a return value"
                );
            } else {
                assert_eq!(response.data, value!({"visible": null}));
                assert!(response.errors.is_empty(), "{response:?}");
            }
        }
    }
}
