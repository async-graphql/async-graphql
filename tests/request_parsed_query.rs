use async_graphql::{Request, parser::parse_query};

#[test]
fn parsed_query_presence_observes_without_parsing_or_mutating() {
    let mut request = Request::new("{ value }");
    let before = serde_json::to_value(&request).unwrap();
    let immutable = &request;
    assert!(!immutable.has_parsed_query());
    assert!(!immutable.has_parsed_query());
    assert_eq!(serde_json::to_value(&request).unwrap(), before);
    assert!(request.parsed_query().is_ok());
    assert!(request.has_parsed_query());

    let deserialized: Request = serde_json::from_value(serde_json::json!({
        "query": "{ value }", "variables": {"n": 2}, "operationName": "Selected"
    }))
    .unwrap();
    assert!(!deserialized.has_parsed_query());
    assert_eq!(deserialized.operation_name.as_deref(), Some("Selected"));
    assert_eq!(
        deserialized.variables.get("n"),
        Some(&async_graphql::value!(2))
    );

    let document = parse_query("{ supplied }").unwrap();
    let mut supplied = Request::new("invalid source");
    assert!(!supplied.has_parsed_query());
    supplied.set_parsed_query(document.clone());
    assert!(supplied.has_parsed_query());
    assert_eq!(supplied.query, "invalid source");
    assert_eq!(supplied.parsed_query().unwrap(), &document);

    let mut invalid = Request::new("{");
    assert!(!invalid.has_parsed_query());
    assert_eq!(invalid.query, "{");
    assert!(invalid.parsed_query().is_err());
    assert!(!invalid.has_parsed_query());
    assert_eq!(invalid.query, "{");
}
