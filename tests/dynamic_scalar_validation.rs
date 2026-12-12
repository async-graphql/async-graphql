#![cfg(feature = "dynamic-schema")]

use async_graphql::{
    Value,
    dynamic::{Field, FieldFuture, FieldValue, InputValue, Object, Scalar, Schema, TypeRef},
    value,
};

// This compatibility bridge deliberately uses the old public shared-validator
// API on the unfixed engine. The additive inherent methods take precedence once
// added, keeping the exact test/expectations executable across the red/green
// pair.
#[allow(dead_code)]
trait DirectionalValidation {
    fn input_validator(self, validator: impl Fn(&Value) -> bool + Send + Sync + 'static) -> Self;
    fn output_validator(self, validator: impl Fn(&Value) -> bool + Send + Sync + 'static) -> Self;
}
impl DirectionalValidation for Scalar {
    fn input_validator(self, validator: impl Fn(&Value) -> bool + Send + Sync + 'static) -> Self {
        self.validator(validator)
    }
    fn output_validator(self, validator: impl Fn(&Value) -> bool + Send + Sync + 'static) -> Self {
        self.validator(validator)
    }
}

#[tokio::test]
async fn asymmetric_scalar_accepts_string_input_and_integer_output() {
    let scalar = Scalar::new("Asymmetric")
        .input_validator(|value| matches!(value, Value::String(_)))
        .output_validator(|value| matches!(value, Value::Number(_)));
    let query = Object::new("Query").field(
        Field::new("convert", TypeRef::named_nn("Asymmetric"), |ctx| {
            FieldFuture::new(async move {
                assert_eq!(ctx.args.try_get("input")?.string()?, "7");
                Ok(Some(FieldValue::value(7)))
            })
        })
        .argument(InputValue::new("input", TypeRef::named_nn("Asymmetric"))),
    );
    let schema = Schema::build("Query", None, None)
        .register(query)
        .register(scalar)
        .finish()
        .unwrap();

    let response = schema.execute(r#"{ convert(input: "7") }"#).await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(response.data, value!({"convert": 7}));
}

fn scalar_schema(scalar: Scalar, output: Value) -> Schema {
    let query = Object::new("Query").field(
        Field::new("convert", TypeRef::named_nn("Asymmetric"), move |_| {
            FieldFuture::Value(Some(FieldValue::value(output.clone())))
        })
        .argument(InputValue::new("input", TypeRef::named_nn("Asymmetric"))),
    );
    Schema::build("Query", None, None)
        .register(query)
        .register(scalar)
        .finish()
        .unwrap()
}

#[tokio::test]
async fn shared_validator_still_applies_to_both_directions() {
    let schema = scalar_schema(
        Scalar::new("Asymmetric").validator(|v| matches!(v, Value::String(_))),
        value!("out"),
    );
    assert!(
        schema
            .execute(r#"{ convert(input: "in") }"#)
            .await
            .errors
            .is_empty()
    );
    assert!(
        !schema
            .execute("{ convert(input: 1) }")
            .await
            .errors
            .is_empty()
    );
    let schema = scalar_schema(
        Scalar::new("Asymmetric").validator(|v| matches!(v, Value::String(_))),
        value!(1),
    );
    let response = schema.execute(r#"{ convert(input: "in") }"#).await;
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.data, Value::Null);
}

#[tokio::test]
async fn directional_hooks_override_only_their_direction_regardless_of_builder_order() {
    let schema = scalar_schema(
        Scalar::new("Asymmetric")
            .output_validator(|v| matches!(v, Value::Number(_)))
            .validator(|v| matches!(v, Value::String(_))),
        value!(1),
    );
    assert!(
        schema
            .execute(r#"{ convert(input: "in") }"#)
            .await
            .errors
            .is_empty()
    );
    assert!(
        !schema
            .execute("{ convert(input: 1) }")
            .await
            .errors
            .is_empty()
    );
    let schema = scalar_schema(
        Scalar::new("Asymmetric")
            .input_validator(|v| matches!(v, Value::Number(_)))
            .validator(|v| matches!(v, Value::String(_))),
        value!("out"),
    );
    assert!(
        schema
            .execute("{ convert(input: 1) }")
            .await
            .errors
            .is_empty()
    );
    assert!(
        !schema
            .execute(r#"{ convert(input: "in") }"#)
            .await
            .errors
            .is_empty()
    );
}

#[tokio::test]
async fn input_hook_checks_literals_variables_and_defaults_while_output_hook_rejects_bad_output() {
    let schema = scalar_schema(
        Scalar::new("Asymmetric")
            .input_validator(|v| matches!(v, Value::String(_)))
            .output_validator(|v| matches!(v, Value::Number(_))),
        value!(7),
    );
    for input in [value!("7"), value!(7)] {
        let valid = matches!(input, Value::String(_));
        let response = schema
            .execute(
                async_graphql::Request::new("query($v: Asymmetric!) { convert(input: $v) }")
                    .variables(async_graphql::Variables::from_json(
                        serde_json::json!({"v": input.into_json().unwrap()}),
                    )),
            )
            .await;
        assert_eq!(response.errors.is_empty(), valid);
    }
    assert!(
        schema
            .execute(r#"query($v: Asymmetric! = "7") { convert(input: $v) }"#)
            .await
            .errors
            .is_empty()
    );
    assert!(
        !schema
            .execute("query($v: Asymmetric! = 7) { convert(input: $v) }")
            .await
            .errors
            .is_empty()
    );
    let schema = scalar_schema(
        Scalar::new("Asymmetric")
            .input_validator(|v| matches!(v, Value::String(_)))
            .output_validator(|v| matches!(v, Value::Number(_))),
        value!("bad output"),
    );
    assert!(
        !schema
            .execute(r#"{ convert(input: "7") }"#)
            .await
            .errors
            .is_empty()
    );
}
