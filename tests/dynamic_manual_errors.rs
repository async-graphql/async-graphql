#![cfg(feature = "dynamic-schema")]

use std::sync::Arc;

use async_graphql::{
    Error, ErrorExtensions, PathSegment, Pos, ServerResult, Value,
    dynamic::{
        Field, FieldFuture, FieldValue, Object, Schema, Subscription, SubscriptionField,
        SubscriptionFieldFuture, TypeRef,
    },
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo},
    value,
};
use futures_util::{StreamExt, stream};

#[tokio::test]
async fn manually_reported_subscription_failure_stays_event_local() {
    for (ty, expected) in [
        (TypeRef::named("Post"), value!({"visible": null})),
        (TypeRef::named_nn("Post"), Value::Null),
    ] {
        let query = Object::new("Query").field(Field::new(
            "ready",
            TypeRef::named_nn(TypeRef::BOOLEAN),
            |_| FieldFuture::Value(Some(FieldValue::value(true))),
        ));
        let post = Object::new("Post").field(Field::new(
            "failure",
            TypeRef::named_nn(TypeRef::STRING),
            |ctx| {
                FieldFuture::new(async move {
                    if *ctx.parent_value.try_downcast_ref::<bool>()? {
                        let mut error = Error::new("manual event failure")
                            .extend_with(|_, extensions| extensions.set("code", "MANUAL_EVENT"))
                            .into_server_error(Pos {
                                line: 1,
                                column: 35,
                            });
                        error.path = vec![
                            PathSegment::Field("visible".into()),
                            PathSegment::Field("leaf".into()),
                        ];
                        ctx.add_error(error);
                        Ok(Some(FieldValue::NULL))
                    } else {
                        Ok(Some(FieldValue::value("clean")))
                    }
                })
            },
        ));
        let subscription =
            Subscription::new("Subscription").field(SubscriptionField::new("changed", ty, |_| {
                SubscriptionFieldFuture::new(async {
                    Ok(stream::iter([
                        Ok(FieldValue::owned_any(true)),
                        Ok(FieldValue::owned_any(false)),
                    ]))
                })
            }));
        let schema = Schema::build("Query", None, Some("Subscription"))
            .register(query)
            .register(post)
            .register(subscription)
            .finish()
            .unwrap();
        let responses = schema
            .execute_stream("subscription { visible: changed { leaf: failure } }")
            .collect::<Vec<_>>()
            .await;
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0].data, expected);
        assert_eq!(responses[0].errors.len(), 1, "{responses:?}");
        let error = &responses[0].errors[0];
        assert_eq!(error.message, "manual event failure");
        assert_eq!(
            error.path,
            vec![
                PathSegment::Field("visible".into()),
                PathSegment::Field("leaf".into())
            ]
        );
        assert_eq!(
            error.locations,
            vec![Pos {
                line: 1,
                column: 35
            }]
        );
        assert_eq!(
            error.extensions.as_ref().unwrap().get("code"),
            Some(&value!("MANUAL_EVENT"))
        );
        assert_eq!(responses[1].data, value!({"visible": {"leaf": "clean"}}));
        assert!(responses[1].errors.is_empty());
    }
}

#[tokio::test]
async fn explicit_manual_reports_keep_multiplicity_and_unrelated_paths() {
    let query = Object::new("Query").field(Field::new(
        "ready",
        TypeRef::named_nn(TypeRef::BOOLEAN),
        |_| FieldFuture::Value(Some(FieldValue::value(true))),
    ));
    // Mutation roots execute serially, so the unrelated report is definitely
    // queued before the non-null failure; no scheduling assumption is needed.
    let mutation = Object::new("Mutation")
        .field(Field::new(
            "other",
            TypeRef::named_nn(TypeRef::STRING),
            |ctx| {
                let mut error = Error::new("unrelated report").into_server_error(Pos {
                    line: 1,
                    column: 12,
                });
                error.path = vec![PathSegment::Field("visibleOther".into())];
                ctx.add_error(error);
                FieldFuture::Value(Some(FieldValue::value("still present")))
            },
        ))
        .field(Field::new(
            "failure",
            TypeRef::named_nn(TypeRef::STRING),
            |ctx| {
                for _ in 0..2 {
                    let mut error = Error::new("manual report").into_server_error(Pos {
                        line: 1,
                        column: 32,
                    });
                    error.path = vec![PathSegment::Field("visibleFailure".into())];
                    ctx.add_error(error);
                }
                FieldFuture::Value(Some(FieldValue::NULL))
            },
        ));
    let schema = Schema::build("Query", Some("Mutation"), None)
        .register(query)
        .register(mutation)
        .finish()
        .unwrap();

    let response = schema
        .execute("mutation { visibleOther: other visibleFailure: failure }")
        .await;

    assert_eq!(response.data, Value::Null);
    assert_eq!(response.errors.len(), 3, "{response:?}");
    assert_eq!(
        response
            .errors
            .iter()
            .filter(|error| error.message == "manual report")
            .count(),
        2
    );
    let unrelated = response
        .errors
        .iter()
        .find(|error| error.message == "unrelated report")
        .unwrap();
    assert_eq!(
        unrelated.path,
        vec![PathSegment::Field("visibleOther".into())]
    );
}

#[tokio::test]
async fn manual_reports_bubble_once_through_nullable_objects_and_list_items() {
    for is_list in [false, true] {
        let mut path = vec![PathSegment::Field("visible".into())];
        if is_list {
            path.push(PathSegment::Index(0));
        }
        path.push(PathSegment::Field("leaf".into()));
        let reported_path = path.clone();
        let parent = Object::new("Parent").field(Field::new(
            "failure",
            TypeRef::named_nn(TypeRef::STRING),
            move |ctx| {
                let mut error = Error::new("manual child failure")
                    .extend_with(|_, extensions| extensions.set("code", "CHILD_FAILED"))
                    .into_server_error(Pos {
                        line: 1,
                        column: 21,
                    });
                error.path = reported_path.clone();
                ctx.add_error(error);
                FieldFuture::Value(Some(FieldValue::NULL))
            },
        ));
        let ty = if is_list {
            TypeRef::named_list("Parent")
        } else {
            TypeRef::named("Parent")
        };
        let query = Object::new("Query").field(Field::new("parent", ty, move |_| {
            FieldFuture::Value(Some(if is_list {
                FieldValue::list([FieldValue::NULL])
            } else {
                FieldValue::NULL
            }))
        }));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .register(parent)
            .finish()
            .unwrap();
        let response = schema
            .execute("{ visible: parent { leaf: failure } }")
            .await;
        let expected = if is_list {
            value!({"visible": [null]})
        } else {
            value!({"visible": null})
        };
        assert_eq!(response.data, expected);
        assert_eq!(response.errors.len(), 1, "{response:?}");
        assert_eq!(response.errors[0].message, "manual child failure");
        assert_eq!(response.errors[0].path, path);
        assert_eq!(
            response.errors[0].extensions.as_ref().unwrap().get("code"),
            Some(&value!("CHILD_FAILED"))
        );
    }
}

struct RewriteFailure;

impl ExtensionFactory for RewriteFailure {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

#[async_trait::async_trait]
impl Extension for RewriteFailure {
    async fn resolve(
        &self,
        ctx: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        next.run(ctx, info).await.map_err(|mut error| {
            error.message = "rewritten failure".into();
            error
        })
    }
}

#[tokio::test]
async fn rewritten_completion_error_is_not_suppressed_with_its_manual_report() {
    let query = Object::new("Query").field(Field::new(
        "failure",
        TypeRef::named_nn(TypeRef::STRING),
        |ctx| {
            let mut error =
                Error::new("original failure").into_server_error(Pos { line: 1, column: 3 });
            error.path = vec![PathSegment::Field("visibleFailure".into())];
            ctx.add_error(error);
            FieldFuture::Value(Some(FieldValue::NULL))
        },
    ));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .extension(RewriteFailure)
        .finish()
        .unwrap();
    let response = schema.execute("{ visibleFailure: failure }").await;
    assert_eq!(response.data, Value::Null);
    assert_eq!(response.errors.len(), 2, "{response:?}");
    for message in ["original failure", "rewritten failure"] {
        let error = response
            .errors
            .iter()
            .find(|error| error.message == message)
            .unwrap();
        assert_eq!(
            error.path,
            vec![PathSegment::Field("visibleFailure".into())]
        );
        assert_eq!(error.locations, vec![Pos { line: 1, column: 3 }]);
    }
}

struct ReplaceFailure;

impl ExtensionFactory for ReplaceFailure {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

#[async_trait::async_trait]
impl Extension for ReplaceFailure {
    async fn resolve(
        &self,
        ctx: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        // An extension may replace a propagated failure, but cannot withdraw
        // the resolver's independently queued report.
        next.run(ctx, info).await.map_err(|_| {
            Error::new("replacement failure")
                .extend_with(|_, extensions| extensions.set("code", "REPLACED"))
                .into_server_error(Pos { line: 1, column: 3 })
        })
    }
}

#[tokio::test]
async fn replacement_extension_preserves_original_and_replacement_reports() {
    let query = Object::new("Query").field(Field::new(
        "failure",
        TypeRef::named_nn(TypeRef::STRING),
        |ctx| {
            let mut error = Error::new("original failure")
                .extend_with(|_, extensions| extensions.set("code", "ORIGINAL"))
                .into_server_error(Pos { line: 1, column: 3 });
            error.path = vec![PathSegment::Field("visibleFailure".into())];
            ctx.add_error(error);
            FieldFuture::Value(Some(FieldValue::NULL))
        },
    ));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .extension(ReplaceFailure)
        .finish()
        .unwrap();

    let response = schema.execute("{ visibleFailure: failure }").await;

    assert_eq!(response.data, Value::Null);
    assert_eq!(response.errors.len(), 2, "{response:?}");
    for (message, code) in [
        ("original failure", "ORIGINAL"),
        ("replacement failure", "REPLACED"),
    ] {
        let error = response
            .errors
            .iter()
            .find(|error| error.message == message)
            .unwrap();
        assert_eq!(
            error.path,
            vec![PathSegment::Field("visibleFailure".into())]
        );
        assert_eq!(error.locations, vec![Pos { line: 1, column: 3 }]);
        assert_eq!(
            error.extensions.as_ref().unwrap().get("code"),
            Some(&value!(code))
        );
    }
}
