//! An error in a nullable field makes only that field `null`. A non-null error bubbles up to the
//! nearest nullable parent. Both executors, derive and dynamic, follow this.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use async_graphql::{dynamic as dy, *};

struct Inner;

#[Object]
impl Inner {
    async fn ok(&self) -> String {
        "fine".into()
    }

    async fn boom(&self) -> Result<String> {
        Err("non-null boom".into())
    }

    async fn soft(&self) -> Result<Option<String>> {
        Err("nullable boom".into())
    }

    #[graphql(guard = "Deny")]
    async fn secret(&self) -> Option<i32> {
        Some(2)
    }
}

struct Deny;

#[cfg_attr(feature = "boxed-trait", async_trait::async_trait)]
impl Guard for Deny {
    async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
        Err("denied".into())
    }
}

struct Query;

#[Object]
impl Query {
    async fn a(&self) -> Option<Inner> {
        Some(Inner)
    }

    async fn b(&self) -> Inner {
        Inner
    }
}

struct Mutations {
    calls: Arc<AtomicUsize>,
}

#[Object]
impl Mutations {
    async fn fail(&self) -> Result<Option<i32>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err("nullable mutation boom".into())
    }

    async fn charge(&self) -> i32 {
        self.calls.fetch_add(1, Ordering::SeqCst);
        7
    }
}

fn field_path(error: &ServerError) -> Vec<&str> {
    error
        .path
        .iter()
        .filter_map(|segment| match segment {
            PathSegment::Field(name) => Some(name.as_str()),
            PathSegment::Index(_) => None,
        })
        .collect()
}

#[tokio::test]
async fn derive_field_errors_stop_at_the_nearest_nullable_field() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);

    let resp = schema.execute("{ a { ok soft } }").await;
    assert_eq!(resp.data, value!({ "a": { "ok": "fine", "soft": null } }));
    assert_eq!(field_path(&resp.errors[0]), ["a", "soft"]);

    let resp = schema.execute("{ a { ok boom } }").await;
    assert_eq!(resp.data, value!({ "a": null }));
    assert_eq!(field_path(&resp.errors[0]), ["a", "boom"]);

    let resp = schema.execute("{ b { ok boom } }").await;
    assert_eq!(resp.data, Value::Null);
    assert_eq!(field_path(&resp.errors[0]), ["b", "boom"]);

    let resp = schema.execute("{ a { ok secret } }").await;
    assert_eq!(resp.data, value!({ "a": { "ok": "fine", "secret": null } }));
    assert_eq!(resp.errors[0].message, "denied");
    assert_eq!(field_path(&resp.errors[0]), ["a", "secret"]);
}

fn dynamic_schema() -> dy::Schema {
    let inner = dy::Object::new("Inner")
        .field(dy::Field::new(
            "ok",
            dy::TypeRef::named_nn(dy::TypeRef::STRING),
            |_| dy::FieldFuture::new(async { Ok(Some(Value::from("fine"))) }),
        ))
        .field(dy::Field::new(
            "boom",
            dy::TypeRef::named_nn(dy::TypeRef::STRING),
            |_| {
                dy::FieldFuture::new(async { Err::<Option<Value>, _>(Error::new("non-null boom")) })
            },
        ))
        .field(dy::Field::new(
            "soft",
            dy::TypeRef::named(dy::TypeRef::STRING),
            |_| {
                dy::FieldFuture::new(async { Err::<Option<Value>, _>(Error::new("nullable boom")) })
            },
        ));
    let object_field = |name: &str, ty: dy::TypeRef| {
        dy::Field::new(name, ty, |_| {
            dy::FieldFuture::new(async {
                Ok(Some(dy::FieldValue::value(Value::Object(
                    Default::default(),
                ))))
            })
        })
    };
    let query = dy::Object::new("Query")
        .field(object_field("a", dy::TypeRef::named("Inner")))
        .field(object_field("b", dy::TypeRef::named_nn("Inner")));
    dy::Schema::build("Query", None, None)
        .register(inner)
        .register(query)
        .finish()
        .unwrap()
}

#[tokio::test]
async fn dynamic_field_errors_stop_at_the_nearest_nullable_field() {
    let schema = dynamic_schema();

    let resp = schema.execute("{ a { ok soft } }").await;
    assert_eq!(resp.data, value!({ "a": { "ok": "fine", "soft": null } }));
    assert_eq!(field_path(&resp.errors[0]), ["a", "soft"]);

    let resp = schema.execute("{ a { ok boom } }").await;
    assert_eq!(resp.data, value!({ "a": null }));
    assert_eq!(field_path(&resp.errors[0]), ["a", "boom"]);

    let resp = schema.execute("{ b { ok boom } }").await;
    assert_eq!(resp.data, Value::Null);
    assert_eq!(field_path(&resp.errors[0]), ["b", "boom"]);
}

#[tokio::test]
async fn derive_mutation_error_in_nullable_field_runs_the_next_mutation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(
        Query,
        Mutations {
            calls: calls.clone(),
        },
        EmptySubscription,
    );

    let resp = schema.execute("mutation { a: fail b: charge }").await;
    assert_eq!(resp.data, value!({ "a": null, "b": 7 }));
    assert_eq!(field_path(&resp.errors[0]), ["a"]);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
