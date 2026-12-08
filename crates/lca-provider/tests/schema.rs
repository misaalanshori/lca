//! Tool-argument schema validation (extension authoring guide: the host
//! validates a call's arguments against the schema the model saw before it
//! calls `execute`).

use lca_provider::validate_against_schema;
use serde_json::json;

/// The subset the project's tools declare: object/array/scalar types,
/// `required`, and nested `items`.
#[test]
fn required_and_typed_fields_are_enforced() {
    let schema = json!({
        "type": "object",
        "properties": {
            "path": {"type": "string"},
            "offset": {"type": "integer"},
            "edits": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "oldText": {"type": "string"},
                        "newText": {"type": "string"}
                    },
                    "required": ["oldText", "newText"]
                }
            }
        },
        "required": ["path"]
    });

    assert!(validate_against_schema(&schema, r#"{"path":"a"}"#).is_ok());
    assert!(
        validate_against_schema(&schema, r#"{"path":1}"#)
            .unwrap_err()
            .to_string()
            .contains("$.path: expected string, found integer")
    );
    assert!(
        validate_against_schema(&schema, "{}")
            .unwrap_err()
            .to_string()
            .contains("$.path is required")
    );
    assert!(validate_against_schema(&schema, r#"{"path":"a","offset":1.5}"#).is_err());
    assert!(
        validate_against_schema(&schema, r#"{"path":"a","edits":[{"oldText":"x"}]}"#)
            .unwrap_err()
            .to_string()
            .contains("$.edits[0].newText is required")
    );
    assert!(validate_against_schema(&schema, "not json").is_err());
}

/// An unknown type keyword is not a rejection: the validator covers the
/// vocabulary the project ships and leaves the rest alone.
#[test]
fn unknown_keywords_do_not_reject() {
    let schema = json!({"type": "object", "properties": {"x": {"type": "mystery"}}});
    assert!(validate_against_schema(&schema, r#"{"x":1}"#).is_ok());
    // A schema with no `type` at all constrains nothing.
    assert!(validate_against_schema(&json!({}), r#"{"anything":true}"#).is_ok());
}

// Verifies: gh #306 - a union `type` array validates every member, and an
// `enum` is a constraint in its own right.
#[test]
fn union_types_and_enums_are_both_enforced() {
    let nullable = json!({"type": ["string", "null"]});
    assert!(validate_against_schema(&nullable, r#""s""#).is_ok());
    assert!(validate_against_schema(&nullable, "null").is_ok());
    assert!(validate_against_schema(&nullable, "1").is_err());

    let enumerated = json!({"enum": ["project", "global"]});
    assert!(validate_against_schema(&enumerated, r#""global""#).is_ok());
    assert!(validate_against_schema(&enumerated, r#""other""#).is_err());
}

// Every mapped type name is reached by a row, in both directions: a deleted
// match arm falls through to the permissive `_ => true`, so an arm that no row
// exercises makes the validator accept a value the schema refuses (gh #620).
#[test]
fn every_mapped_type_name_accepts_its_own_and_refuses_another() {
    let cases: &[(&str, &str, &str)] = &[
        ("object", "{}", "1"),
        ("array", "[]", r#""s""#),
        ("string", r#""s""#, "1"),
        ("integer", "1", "1.5"),
        ("number", "1.5", r#""1""#),
        ("boolean", "true", "1"),
        ("null", "null", "0"),
    ];
    for (name, accepted, refused) in cases {
        let schema = json!({"type": name});
        assert!(
            validate_against_schema(&schema, accepted).is_ok(),
            "{name} accepts {accepted}"
        );
        assert!(
            validate_against_schema(&schema, refused).is_err(),
            "{name} refuses {refused}"
        );
    }
}

// A JSON number reaches serde as one of two representations, and only one of
// `is_i64()`/`is_u64()` is true for each edge: a negative integer is i64 only,
// and a value above `i64::MAX` is u64 only. A row that uses `1` alone sees both
// predicates agree and cannot tell the disjunction from a conjunction (gh #620).
#[test]
fn an_integer_is_recognized_in_both_wire_representations() {
    let schema = json!({"type": "integer"});
    for value in ["1", "-1", "18446744073709551615"] {
        assert!(
            validate_against_schema(&schema, value).is_ok(),
            "{value} is an integer"
        );
    }
}

// A refusal names the type the value actually had: a float is `number`, an
// integer is `integer` in either representation. The old suite only ever read
// `found` for an integer and never read it for a float, so replacing the
// integer guard with `true` changed no assertion (gh #620).
#[test]
fn a_refusal_names_a_float_as_number_and_an_integer_as_integer() {
    let string = json!({"type": "string"});
    let found = |value: &str| {
        validate_against_schema(&string, value)
            .expect_err("a string schema refuses a number")
            .to_string()
    };
    let float = found("1.5");
    assert!(float.contains("found number"), "{float}");
    for integer in ["1", "-1", "18446744073709551615"] {
        let message = found(integer);
        assert!(message.contains("found integer"), "{integer}: {message}");
    }
}
