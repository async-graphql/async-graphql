#![cfg(feature = "dynamic-schema")]

use async_graphql::{
    PathSegment, Value,
    dynamic::{Enum, EnumItem, Field, FieldFuture, FieldValue, Object, Scalar, Schema, TypeRef},
    value,
};

#[tokio::test]
async fn explicit_null_corrections_still_reject_non_null_and_invalid_values() {
    for (ty, returned, expected) in [
        (TypeRef::named_nn("State"), Value::Null, Value::Null),
        (TypeRef::named_nn("TextOnly"), Value::Null, Value::Null),
        (
            TypeRef::named_list_nn(TypeRef::STRING),
            Value::Null,
            Value::Null,
        ),
        (
            TypeRef::named("State"),
            value!("UNKNOWN"),
            value!({"visible": null}),
        ),
        (
            TypeRef::named("TextOnly"),
            value!(17),
            value!({"visible": null}),
        ),
        (
            TypeRef::named_list(TypeRef::STRING),
            value!(17),
            value!({"visible": null}),
        ),
    ] {
        let query = Object::new("Query").field(Field::new("field", ty, move |_| {
            FieldFuture::Value(Some(FieldValue::value(returned.clone())))
        }));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .register(Enum::new("State").item(EnumItem::new("READY")))
            .register(Scalar::new("TextOnly").validator(|value| matches!(value, Value::String(_))))
            .finish()
            .unwrap();
        let response = schema.execute("{ visible: field }").await;
        assert_eq!(response.data, expected, "{response:?}");
        assert_eq!(response.errors.len(), 1, "{response:?}");
        assert_eq!(
            response.errors[0].path,
            vec![PathSegment::Field("visible".into())]
        );
    }
}

#[tokio::test]
async fn nullable_nested_lists_accept_explicit_null_at_each_nullable_level() {
    let ty = TypeRef::List(Box::new(TypeRef::named_list(TypeRef::STRING)));
    let query = Object::new("Query")
        .field(Field::new("whole", ty.clone(), |_| {
            FieldFuture::Value(Some(FieldValue::NULL))
        }))
        .field(Field::new("rows", ty, |_| {
            FieldFuture::Value(Some(FieldValue::list([
                FieldValue::NULL,
                FieldValue::list([FieldValue::value("ok"), FieldValue::NULL]),
            ])))
        }));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();

    let response = schema.execute("{ whole rows }").await;

    assert_eq!(
        response.data,
        value!({"whole": null, "rows": [null, ["ok", null]]})
    );
    assert!(response.errors.is_empty(), "{response:?}");
}

#[tokio::test]
async fn nullable_scalar_null_bypasses_non_null_value_validator() {
    let query = Object::new("Query").field(Field::new("text", TypeRef::named("TextOnly"), |_| {
        FieldFuture::Value(Some(FieldValue::NULL))
    }));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .register(Scalar::new("TextOnly").validator(|value| matches!(value, Value::String(_))))
        .finish()
        .unwrap();

    let response = schema.execute("{ visibleText: text }").await;

    assert_eq!(response.data, value!({"visibleText": null}));
    assert!(response.errors.is_empty(), "{response:?}");
}

#[tokio::test]
async fn nullable_enum_accepts_explicit_null_without_coercion_error() {
    let query = Object::new("Query").field(Field::new("state", TypeRef::named("State"), |_| {
        FieldFuture::Value(Some(FieldValue::NULL))
    }));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .register(Enum::new("State").item(EnumItem::new("READY")))
        .finish()
        .unwrap();

    let response = schema.execute("{ visibleState: state }").await;

    assert_eq!(response.data, value!({"visibleState": null}));
    assert!(response.errors.is_empty(), "{response:?}");
}
