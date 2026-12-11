#![cfg(feature = "dynamic-schema")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use async_graphql::{
    Error, ErrorExtensions, PathSegment, Value,
    dynamic::{Field, FieldFuture, FieldValue, Object, Scalar, Schema, TypeRef},
    value,
};

// Before the additive API exists this bridge reproduces a fallible eager
// list conversion returning Err through ?. The inherent FieldValue::error
// takes precedence after the fix; into_item then retains it as a list item.
// The public execution test and assertions stay identical across red/green.
#[allow(dead_code)]
trait DeferredError<'a> {
    fn error(error: impl Into<Error>) -> Result<FieldValue<'a>, Error>;
}
impl<'a> DeferredError<'a> for FieldValue<'a> {
    fn error(error: impl Into<Error>) -> Result<FieldValue<'a>, Error> {
        Err(error.into())
    }
}
trait IntoItem<'a> {
    fn into_item(self) -> Result<FieldValue<'a>, Error>;
}
impl<'a> IntoItem<'a> for FieldValue<'a> {
    fn into_item(self) -> Result<FieldValue<'a>, Error> {
        Ok(self)
    }
}
impl<'a> IntoItem<'a> for Result<FieldValue<'a>, Error> {
    fn into_item(self) -> Result<FieldValue<'a>, Error> {
        self
    }
}

fn serialized_items(calls: &AtomicUsize) -> Result<FieldValue<'static>, Error> {
    let items = [1, 2, 3]
        .into_iter()
        .map(|n| {
            calls.fetch_add(1, Ordering::SeqCst);
            if n == 2 {
                FieldValue::error(Error::new("Cannot serialize item").extend_with(
                    |_, extensions| {
                        extensions.set("code", "SERIALIZATION_FAILED");
                    },
                ))
                .into_item()
            } else {
                Ok(FieldValue::value(n))
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(FieldValue::list(items))
}

struct Probe {
    schema: Schema,
    resolver_calls: Arc<AtomicUsize>,
    serialization_calls: Arc<AtomicUsize>,
    output_checks: Arc<AtomicUsize>,
}

fn list_schema(list_type: TypeRef) -> Probe {
    let resolver_calls = Arc::new(AtomicUsize::new(0));
    let serialization_calls = Arc::new(AtomicUsize::new(0));
    let output_checks = Arc::new(AtomicUsize::new(0));
    let checks = output_checks.clone();
    let scalar = Scalar::new("Codec").output_validator(move |v| {
        checks.fetch_add(1, Ordering::SeqCst);
        matches!(v, Value::Number(_))
    });
    let resolve = resolver_calls.clone();
    let serialize = serialization_calls.clone();
    let query = Object::new("Query")
        .field(Field::new(
            "success",
            TypeRef::named_nn(TypeRef::INT),
            |_| FieldFuture::Value(Some(FieldValue::value(7))),
        ))
        .field(Field::new("values", list_type, move |_| {
            resolve.fetch_add(1, Ordering::SeqCst);
            let serialize = serialize.clone();
            FieldFuture::new(async move { Ok(Some(serialized_items(&serialize)?)) })
        }));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .register(scalar)
        .finish()
        .unwrap();
    Probe {
        schema,
        resolver_calls,
        serialization_calls,
        output_checks,
    }
}

#[tokio::test]
async fn nullable_list_item_error_preserves_siblings_alias_index_and_extensions() {
    let probe = list_schema(TypeRef::named_list("Codec"));

    let response = probe.schema.execute("{ success visibleValues: values ...Again } fragment Again on Query { visibleValues: values }").await;

    assert_eq!(
        response.data,
        value!({"success": 7, "visibleValues": [1, null, 3]}),
        "{response:?}"
    );
    assert_eq!(response.errors.len(), 1);
    let error = &response.errors[0];
    assert_eq!(error.message, "Cannot serialize item");
    assert_eq!(
        error.path,
        vec![
            PathSegment::Field("visibleValues".into()),
            PathSegment::Index(1)
        ]
    );
    assert_eq!(
        error.extensions.as_ref().unwrap().get("code"),
        Some(&value!("SERIALIZATION_FAILED"))
    );
    assert_eq!(error.locations.len(), 1);
    assert_eq!(probe.resolver_calls.load(Ordering::SeqCst), 1);
    assert_eq!(probe.serialization_calls.load(Ordering::SeqCst), 3);
    assert_eq!(probe.output_checks.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn non_null_item_error_nulls_nullable_list_without_duplicate_error() {
    let probe = list_schema(TypeRef::named_nn_list("Codec"));

    let response = probe
        .schema
        .execute("{ success visibleValues: values }")
        .await;

    assert_eq!(response.data, value!({"success": 7, "visibleValues": null}));
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.errors[0].message, "Cannot serialize item");
    assert_eq!(
        response.errors[0].path,
        vec![
            PathSegment::Field("visibleValues".into()),
            PathSegment::Index(1)
        ]
    );
    assert_eq!(
        response.errors[0].extensions.as_ref().unwrap().get("code"),
        Some(&value!("SERIALIZATION_FAILED"))
    );
    assert_eq!(probe.resolver_calls.load(Ordering::SeqCst), 1);
    assert_eq!(probe.serialization_calls.load(Ordering::SeqCst), 3);
    assert!(probe.output_checks.load(Ordering::SeqCst) <= 2);
}

#[tokio::test]
async fn non_null_item_and_list_error_bubbles_to_null_root_once() {
    let probe = list_schema(TypeRef::named_nn_list_nn("Codec"));

    let response = probe
        .schema
        .execute("{ success visibleValues: values }")
        .await;

    assert_eq!(response.data, Value::Null);
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.errors[0].message, "Cannot serialize item");
    assert_eq!(
        response.errors[0].path,
        vec![
            PathSegment::Field("visibleValues".into()),
            PathSegment::Index(1)
        ]
    );
    assert_eq!(
        response.errors[0].extensions.as_ref().unwrap().get("code"),
        Some(&value!("SERIALIZATION_FAILED"))
    );
    assert_eq!(probe.resolver_calls.load(Ordering::SeqCst), 1);
    assert_eq!(probe.serialization_calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn nested_list_error_keeps_parent_alias_and_every_index_with_one_conversion() {
    let resolver_calls = Arc::new(AtomicUsize::new(0));
    let serialization_calls = Arc::new(AtomicUsize::new(0));
    let resolve = resolver_calls.clone();
    let serialize = serialization_calls.clone();
    let matrix_type = TypeRef::NonNull(Box::new(TypeRef::List(Box::new(TypeRef::named_list(
        "Codec",
    )))));
    let parent = Object::new("Parent").field(Field::new("values", matrix_type, move |_| {
        resolve.fetch_add(1, Ordering::SeqCst);
        let serialize = serialize.clone();
        FieldFuture::new(async move {
            Ok(Some(FieldValue::list([
                serialized_items(&serialize)?,
                FieldValue::list([FieldValue::value(4)]),
            ])))
        })
    }));
    let query =
        Object::new("Query").field(Field::new("parent", TypeRef::named_nn("Parent"), |_| {
            FieldFuture::Value(Some(FieldValue::NULL))
        }));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .register(parent)
        .register(Scalar::new("Codec"))
        .finish()
        .unwrap();

    let response = schema.execute("{ outer: parent { matrix: values } ...Again } fragment Again on Query { outer: parent { matrix: values } }").await;

    assert_eq!(
        response.data,
        value!({"outer": {"matrix": [[1, null, 3], [4]]}}),
        "{response:?}"
    );
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.errors[0].message, "Cannot serialize item");
    assert_eq!(
        response.errors[0].path,
        vec![
            PathSegment::Field("outer".into()),
            PathSegment::Field("matrix".into()),
            PathSegment::Index(0),
            PathSegment::Index(1)
        ]
    );
    assert_eq!(
        response.errors[0].extensions.as_ref().unwrap().get("code"),
        Some(&value!("SERIALIZATION_FAILED"))
    );
    assert_eq!(resolver_calls.load(Ordering::SeqCst), 1);
    assert_eq!(serialization_calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn distinct_aliases_report_their_own_item_error_without_repeating_conversion() {
    let probe = list_schema(TypeRef::named_list("Codec"));

    let response = probe.schema.execute("{ a: values b: values }").await;

    assert_eq!(
        response.data,
        value!({"a": [1, null, 3], "b": [1, null, 3]})
    );
    assert_eq!(response.errors.len(), 2);
    let mut aliases = response
        .errors
        .iter()
        .map(|error| {
            assert_eq!(error.message, "Cannot serialize item");
            assert_eq!(error.path.len(), 2);
            assert_eq!(error.path[1], PathSegment::Index(1));
            assert_eq!(
                error.extensions.as_ref().unwrap().get("code"),
                Some(&value!("SERIALIZATION_FAILED"))
            );
            let PathSegment::Field(alias) = &error.path[0] else {
                panic!("field alias")
            };
            alias.as_str()
        })
        .collect::<Vec<_>>();
    aliases.sort();
    assert_eq!(aliases, vec!["a", "b"]);
    assert_eq!(probe.resolver_calls.load(Ordering::SeqCst), 2);
    assert_eq!(probe.serialization_calls.load(Ordering::SeqCst), 6);
    assert_eq!(probe.output_checks.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn whole_value_error_preserves_source_before_object_or_list_completion() {
    let original =
        Error::new_with_source("Whole value failed".to_owned()).extend_with(|_, extensions| {
            extensions.set("code", "WHOLE_VALUE_FAILED");
        });
    let source = original.source.clone().unwrap();
    let object_error = original.clone();
    let list_error = original;
    let parent = Object::new("Parent").field(Field::new(
        "child",
        TypeRef::named_nn(TypeRef::STRING),
        |_| panic!("an error value must not execute object children"),
    ));
    let query = Object::new("Query")
        .field(Field::new(
            "objectFailure",
            TypeRef::named("Parent"),
            move |_| FieldFuture::Value(Some(FieldValue::error(object_error.clone()))),
        ))
        .field(Field::new(
            "listFailure",
            TypeRef::named_list(TypeRef::INT),
            move |_| FieldFuture::Value(Some(FieldValue::error(list_error.clone()))),
        ));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .register(parent)
        .finish()
        .unwrap();

    let response = schema
        .execute("{ visibleObject: objectFailure { child } visibleList: listFailure }")
        .await;

    assert_eq!(
        response.data,
        value!({"visibleObject": null, "visibleList": null})
    );
    assert_eq!(response.errors.len(), 2);
    let mut aliases = response
        .errors
        .iter()
        .map(|error| {
            assert_eq!(error.message, "Whole value failed");
            assert_eq!(error.path.len(), 1);
            assert_eq!(error.locations.len(), 1);
            assert!(Arc::ptr_eq(error.source.as_ref().unwrap(), &source));
            assert_eq!(
                error.extensions.as_ref().unwrap().get("code"),
                Some(&value!("WHOLE_VALUE_FAILED"))
            );
            let PathSegment::Field(alias) = &error.path[0] else {
                panic!("field alias")
            };
            alias.as_str()
        })
        .collect::<Vec<_>>();
    aliases.sort();
    assert_eq!(aliases, vec!["visibleList", "visibleObject"]);
}
