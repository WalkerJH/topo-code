use schemars::Schema;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write};

const GENERATED_HEADER: &str = "\
// This file is auto-generated from Rust change-model types by `npm run contract:gen`.
// Do not edit it by hand; run `npm run contract:gen` after changing the Rust model.
//
// Contract conventions:
// - Optional fields use `field?: T` and are omitted (not sent as `null`) when absent on the wire.
// - String enums are represented as string literal unions.
// - Serde internally tagged enums are represented as discriminated unions on the tag field.

";

const KNOWN_KEYWORDS: &[&str] = &[
    "$ref",
    "$schema",
    "$id",
    "$defs",
    "definitions",
    "title",
    "description",
    "default",
    "examples",
    "deprecated",
    "readOnly",
    "writeOnly",
    "type",
    "properties",
    "required",
    "additionalProperties",
    "patternProperties",
    "propertyNames",
    "minProperties",
    "maxProperties",
    "items",
    "prefixItems",
    "additionalItems",
    "contains",
    "minItems",
    "maxItems",
    "uniqueItems",
    "enum",
    "const",
    "oneOf",
    "anyOf",
    "allOf",
    "not",
    "if",
    "then",
    "else",
    "format",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "pattern",
    "contentEncoding",
    "contentMediaType",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationError {
    pub path: String,
    pub message: String,
}

impl fmt::Display for GenerationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "change-model contract generation failed at {}: {}",
            self.path, self.message
        )
    }
}

impl std::error::Error for GenerationError {}

type GenResult<T> = Result<T, GenerationError>;

fn fail<T>(path: &str, message: impl Into<String>) -> GenResult<T> {
    Err(GenerationError {
        path: path.to_string(),
        message: message.into(),
    })
}

fn child_path(path: &str, segment: impl AsRef<str>) -> String {
    format!("{path}.{}", segment.as_ref())
}

fn spaces(n: usize) -> String {
    " ".repeat(n)
}

/// Generates the TypeScript contract for the change model from its schemars schema.
pub fn generate_typescript() -> GenResult<String> {
    let root = crate::SystemDelta::json_schema();
    generate_typescript_from_root(&root)
}

fn generate_typescript_from_root(root: &Schema) -> GenResult<String> {
    let obj = expect_object(root, "$root")?;
    let definitions = definitions(obj, "$root")?;
    Printer::new(definitions).generate(root, definitions)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchemaType {
    String,
    Integer,
    Number,
    Boolean,
    Null,
    Array,
    Object,
}

impl SchemaType {
    fn parse(name: &str, path: &str) -> GenResult<Self> {
        match name {
            "string" => Ok(Self::String),
            "integer" => Ok(Self::Integer),
            "number" => Ok(Self::Number),
            "boolean" => Ok(Self::Boolean),
            "null" => Ok(Self::Null),
            "array" => Ok(Self::Array),
            "object" => Ok(Self::Object),
            other => fail(path, format!("unsupported schema type '{other}'")),
        }
    }
}

struct Printer {
    definitions: BTreeSet<String>,
}

impl Printer {
    fn new(definitions: &Map<String, Value>) -> Self {
        Self {
            definitions: definitions.keys().cloned().collect(),
        }
    }

    fn generate(
        &self,
        root_schema: &Schema,
        definitions: &Map<String, Value>,
    ) -> GenResult<String> {
        let root = expect_object(root_schema, "$root")?;
        let mut out = String::from(GENERATED_HEADER);
        let root_name = root
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("SystemDelta");
        self.validate_identifier(root_name, "$root")?;

        out.push_str(&self.render_declaration(root_name, root_schema.as_value(), "$root")?);

        let mut definition_names: Vec<&String> = definitions.keys().collect();
        definition_names.sort();
        for name in definition_names {
            self.validate_identifier(name, &format!("#/definitions/{name}"))?;
            let path = format!("#/definitions/{name}");
            let schema = &definitions[name];
            out.push('\n');
            out.push_str(&self.render_declaration(name, schema, &path)?);
        }

        Ok(out)
    }

    fn validate_identifier(&self, name: &str, path: &str) -> GenResult<()> {
        let mut chars = name.chars();
        let Some(first) = chars.next() else {
            return fail(path, "empty definition name");
        };
        if !(first.is_ascii_alphabetic() || first == '_')
            || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return fail(path, format!("unsupported TypeScript identifier '{name}'"));
        }
        Ok(())
    }

    fn render_declaration(
        &self,
        name: &str,
        schema: &Value,
        path: &str,
    ) -> GenResult<String> {
        let schema_wrapper = value_as_schema(schema, path)?;
        let map = expect_object(&schema_wrapper, path)?;
        self.validate_known_keywords(map, path)?;

        if let Some(one_of) = map.get("oneOf") {
            self.reject_unsupported_outer_keywords(map, path)?;
            if map.contains_key("anyOf")
                || map.contains_key("allOf")
                || map.contains_key("not")
                || map.contains_key("if")
                || map.contains_key("then")
                || map.contains_key("else")
            {
                return fail(path, "unsupported mixed oneOf subschemas");
            }
            let union = self.render_tagged_one_of(one_of, path, 0)?;
            return Ok(format!("export type {name} ={union};\n"));
        }

        if self.is_plain_struct_schema(map, path)? {
            let props = self.object_properties(map, path, 2)?;
            let mut out = format!("export interface {name} {{\n");
            for (field, optional, ty) in props {
                let question = if optional { "?" } else { "" };
                writeln!(out, "  {field}{question}: {ty};").expect("writing to string");
            }
            out.push_str("}\n");
            return Ok(out);
        }

        let ty = self.render_type(&schema_wrapper, path, 0)?;
        Ok(format!("export type {name} = {ty};\n"))
    }

    fn is_plain_struct_schema(
        &self,
        map: &Map<String, Value>,
        path: &str,
    ) -> GenResult<bool> {
        if map.contains_key("$ref")
            || map.contains_key("enum")
            || map.contains_key("const")
            || map.contains_key("oneOf")
            || map.contains_key("anyOf")
            || map.contains_key("allOf")
            || map.contains_key("not")
        {
            return Ok(false);
        }
        let Some(Value::Object(properties)) = map.get("properties") else {
            return Ok(false);
        };
        if !properties.is_empty() {
            self.validate_struct_object(map, path)?;
            return Ok(true);
        }
        Ok(false)
    }

    fn render_type(&self, schema: &Schema, path: &str, indent: usize) -> GenResult<String> {
        let (ty, nullable) = self.render_type_parts(schema, path, indent)?;
        if nullable {
            Ok(format!("{ty} | null"))
        } else {
            Ok(ty)
        }
    }

    /// Optional fields on the change-model wire are omitted when `None`, not serialized as
    /// `null`. Schemars describes `Option<T>` as a nullable non-required property, so optional
    /// properties emit the non-null `T` type with `field?: T`.
    fn render_optional_property_type(
        &self,
        schema: &Schema,
        path: &str,
        indent: usize,
    ) -> GenResult<String> {
        let (ty, _nullable) = self.render_type_parts(schema, path, indent)?;
        Ok(ty)
    }

    fn render_type_parts(
        &self,
        schema: &Schema,
        path: &str,
        indent: usize,
    ) -> GenResult<(String, bool)> {
        let map = expect_object(schema, path)?;
        self.validate_known_keywords(map, path)?;

        if let Some(reference) = map.get("$ref") {
            if [
                "type",
                "enum",
                "const",
                "oneOf",
                "anyOf",
                "allOf",
                "not",
                "properties",
                "items",
                "additionalProperties",
                "required",
            ]
            .iter()
            .any(|key| map.contains_key(*key))
            {
                return fail(path, "unsupported $ref combined with other schema keywords");
            }
            let Some(reference) = reference.as_str() else {
                return fail(path, "unsupported non-string $ref");
            };
            let reference_name = self.resolve_ref(reference, path)?;
            return Ok((reference_name, false));
        }

        if map.contains_key("allOf")
            || map.contains_key("not")
            || map.contains_key("if")
            || map.contains_key("then")
            || map.contains_key("else")
        {
            return fail(path, "unsupported subschema keyword");
        }
        if map.contains_key("oneOf") && map.contains_key("anyOf") {
            return fail(path, "unsupported mixed oneOf/anyOf");
        }

        if let Some(any_of) = map.get("anyOf") {
            self.reject_unsupported_outer_keywords(map, path)?;
            let Some(any_of) = any_of.as_array() else {
                return fail(path, "anyOf must be an array");
            };
            if any_of.len() != 2 {
                return fail(
                    path,
                    "unsupported anyOf; only nullable T|null unions are supported",
                );
            }
            let is_null = [
                self.schema_is_only_null(&any_of[0], &format!("{path}.anyOf[0]"))?,
                self.schema_is_only_null(&any_of[1], &format!("{path}.anyOf[1]"))?,
            ];
            let other_idx = match is_null {
                [true, false] => 1,
                [false, true] => 0,
                _ => {
                    return fail(
                        path,
                        "unsupported anyOf; only nullable T|null unions are supported",
                    );
                }
            };
            let other_path = format!("{path}.anyOf[{other_idx}]");
            let other_schema = value_as_schema(&any_of[other_idx], &other_path)?;
            let (ty, _already_nullable) =
                self.render_type_parts(&other_schema, &other_path, indent)?;
            return Ok((ty, true));
        }

        if let Some(one_of) = map.get("oneOf") {
            self.reject_unsupported_outer_keywords(map, path)?;
            let union = self.render_tagged_one_of(one_of, path, indent)?;
            return Ok((union, false));
        }

        if let Some(values) = map.get("enum") {
            self.validate_no_structural_keywords(map, path)?;
            let Some(values) = values.as_array() else {
                return fail(path, "enum must be an array");
            };
            if values.is_empty() {
                return fail(path, "empty enum");
            }
            let mut variants = Vec::with_capacity(values.len());
            for (idx, value) in values.iter().enumerate() {
                let Value::String(value) = value else {
                    return fail(
                        &format!("{path}.enum[{idx}]"),
                        "only string enums are supported",
                    );
                };
                variants.push(ts_string_literal(value, &format!("{path}.enum[{idx}]"))?);
            }
            return Ok((variants.join(" | "), false));
        }

        if let Some(value) = map.get("const") {
            self.validate_no_structural_keywords(map, path)?;
            let Value::String(value) = value else {
                return fail(path, "only string const values are supported");
            };
            return Ok((ts_string_literal(value, path)?, false));
        }

        let (instance_type, nullable) = parse_instance_type(map, path)?;
        match instance_type {
            SchemaType::String => {
                self.validate_no_structural_keywords(map, path)?;
                if ["minLength", "maxLength", "pattern"]
                    .iter()
                    .any(|key| map.contains_key(*key))
                {
                    return fail(path, "unsupported string validation keywords");
                }
                Ok(("string".to_string(), nullable))
            }
            SchemaType::Integer | SchemaType::Number => {
                self.validate_no_structural_keywords(map, path)?;
                if map.contains_key("minLength")
                    || map.contains_key("maxLength")
                    || map.contains_key("pattern")
                {
                    return fail(path, "unexpected string validation keywords on number");
                }
                Ok(("number".to_string(), nullable))
            }
            SchemaType::Boolean => {
                self.validate_no_structural_keywords(map, path)?;
                if [
                    "minimum",
                    "maximum",
                    "exclusiveMinimum",
                    "exclusiveMaximum",
                    "multipleOf",
                    "minLength",
                    "maxLength",
                    "pattern",
                ]
                .iter()
                .any(|key| map.contains_key(*key))
                {
                    return fail(path, "unexpected validation keywords on boolean");
                }
                Ok(("boolean".to_string(), nullable))
            }
            SchemaType::Null => Ok(("null".to_string(), nullable)),
            SchemaType::Array => {
                let ty = self.render_array_type(map, path, indent)?;
                Ok((ty, nullable))
            }
            SchemaType::Object => {
                let ty = self.render_object_type(map, path, indent)?;
                Ok((ty, nullable))
            }
        }
    }

    fn validate_known_keywords(
        &self,
        map: &Map<String, Value>,
        path: &str,
    ) -> GenResult<()> {
        for key in map.keys() {
            if !KNOWN_KEYWORDS.contains(&key.as_str()) {
                return fail(path, format!("unsupported schema extension '{key}'"));
            }
        }
        Ok(())
    }

    fn validate_no_structural_keywords(
        &self,
        map: &Map<String, Value>,
        path: &str,
    ) -> GenResult<()> {
        if ["properties", "items", "additionalProperties"]
            .iter()
            .any(|key| map.contains_key(*key))
        {
            return fail(path, "unexpected validation keywords for primitive type");
        }
        Ok(())
    }

    fn reject_unsupported_outer_keywords(
        &self,
        map: &Map<String, Value>,
        path: &str,
    ) -> GenResult<()> {
        if [
            "type",
            "enum",
            "const",
            "properties",
            "items",
            "additionalProperties",
            "required",
            "format",
            "minimum",
            "maximum",
            "exclusiveMinimum",
            "exclusiveMaximum",
            "multipleOf",
            "minLength",
            "maxLength",
            "pattern",
        ]
        .iter()
        .any(|key| map.contains_key(*key))
        {
            return fail(path, "unsupported schema keywords alongside subschemas");
        }
        Ok(())
    }

    fn resolve_ref(&self, reference: &str, path: &str) -> GenResult<String> {
        let Some(name) = reference.strip_prefix("#/definitions/") else {
            return fail(path, format!("unsupported $ref '{reference}'"));
        };
        if name.is_empty() || name.contains('/') {
            return fail(path, format!("unsupported $ref '{reference}'"));
        }
        if !self.definitions.contains(name) {
            return fail(path, format!("$ref points to unknown definition '{name}'"));
        }
        Ok(name.to_string())
    }

    fn schema_is_only_null(&self, schema: &Value, path: &str) -> GenResult<bool> {
        let map = expect_object_value(schema, path)?;
        if [
            "$ref",
            "enum",
            "const",
            "oneOf",
            "anyOf",
            "allOf",
            "not",
            "properties",
            "items",
            "minimum",
            "maximum",
            "minLength",
            "maxLength",
            "pattern",
        ]
        .iter()
        .any(|key| map.contains_key(*key))
        {
            return Ok(false);
        }
        match map.get("type") {
            Some(Value::String(ty)) => Ok(ty == "null"),
            Some(Value::Array(types)) => {
                Ok(types.len() == 1 && types[0].as_str() == Some("null"))
            }
            _ => Ok(false),
        }
    }

    fn render_array_type(
        &self,
        map: &Map<String, Value>,
        path: &str,
        indent: usize,
    ) -> GenResult<String> {
        if ["properties", "additionalProperties", "minimum", "maximum", "minLength"]
            .iter()
            .any(|key| map.contains_key(*key))
        {
            return fail(path, "unexpected validation keywords on array schema");
        }
        if ["additionalItems", "contains", "uniqueItems", "prefixItems"]
            .iter()
            .any(|key| map.contains_key(*key))
        {
            return fail(path, "unsupported array validation keyword");
        }
        let Some(items) = map.get("items") else {
            return fail(path, "array schema is missing items");
        };
        match items {
            Value::Array(tuple_items) => {
                let len = tuple_items.len() as u64;
                let min_items = map.get("minItems").and_then(Value::as_u64);
                let max_items = map.get("maxItems").and_then(Value::as_u64);
                if min_items != Some(len) || max_items != Some(len) {
                    return fail(
                        path,
                        "only fixed-size tuples with matching minItems/maxItems are supported",
                    );
                }
                let mut rendered = Vec::with_capacity(tuple_items.len());
                for (idx, item) in tuple_items.iter().enumerate() {
                    let item_path = format!("{path}.items[{idx}]");
                    let schema = value_as_schema(item, &item_path)?;
                    rendered.push(self.render_type(&schema, &item_path, indent)?);
                }
                Ok(format!("[{}]", rendered.join(", ")))
            }
            item => {
                if map.contains_key("minItems") || map.contains_key("maxItems") {
                    return fail(path, "unsupported minItems/maxItems on homogeneous array");
                }
                let item_path = format!("{path}.items");
                let schema = value_as_schema(item, &item_path)?;
                let item_ty = self.render_type(&schema, &item_path, indent)?;
                if item_ty.contains(" | ") || item_ty.contains('\n') {
                    Ok(format!("Array<{item_ty}>"))
                } else {
                    Ok(format!("{item_ty}[]"))
                }
            }
        }
    }

    fn render_object_type(
        &self,
        map: &Map<String, Value>,
        path: &str,
        indent: usize,
    ) -> GenResult<String> {
        if ["items", "minimum", "maximum", "minLength"]
            .iter()
            .any(|key| map.contains_key(*key))
        {
            return fail(path, "unexpected validation keywords on object schema");
        }
        self.validate_object_keywords(map, path)?;

        let properties = object_map(map, "properties");
        let has_properties = properties.is_some_and(|properties| !properties.is_empty());
        if has_properties {
            if map.contains_key("additionalProperties") {
                return fail(
                    path,
                    "unsupported object with both properties and additionalProperties",
                );
            }
            self.validate_required_matches_properties(map, path)?;
            return self.render_inline_object(map, path, indent);
        }

        if let Some(additional) = map.get("additionalProperties") {
            if !required_properties(map, path)?.is_empty() {
                return fail(path, "unsupported map schema with required properties");
            }
            let value_path = format!("{path}.additionalProperties");
            let schema = value_as_schema(additional, &value_path)?;
            let value_ty = self.render_type(&schema, &value_path, indent)?;
            return Ok(format!("Record<string, {value_ty}>"));
        }

        fail(
            path,
            "unsupported object schema without properties or additionalProperties",
        )
    }

    fn validate_struct_object(
        &self,
        map: &Map<String, Value>,
        path: &str,
    ) -> GenResult<()> {
        if ["items", "minimum", "maximum", "minLength"]
            .iter()
            .any(|key| map.contains_key(*key))
        {
            return fail(path, "unexpected validation keywords on object schema");
        }
        let (ty, _) = parse_instance_type(map, path)?;
        if ty != SchemaType::Object {
            return fail(path, "unsupported object schema type");
        }
        self.validate_object_keywords(map, path)?;
        if map.contains_key("additionalProperties") {
            return fail(path, "unsupported additionalProperties on struct object");
        }
        self.validate_required_matches_properties(map, path)
    }

    fn validate_object_keywords(
        &self,
        map: &Map<String, Value>,
        path: &str,
    ) -> GenResult<()> {
        if ["patternProperties", "propertyNames", "minProperties", "maxProperties"]
            .iter()
            .any(|key| map.contains_key(*key))
        {
            return fail(path, "unsupported object validation keywords");
        }
        Ok(())
    }

    fn validate_required_matches_properties(
        &self,
        map: &Map<String, Value>,
        path: &str,
    ) -> GenResult<()> {
        let properties = object_map(map, "properties");
        for required in required_properties(map, path)? {
            if !properties.is_some_and(|props| props.contains_key(required)) {
                return fail(
                    path,
                    format!("required property '{required}' is not defined in properties"),
                );
            }
        }
        Ok(())
    }

    fn object_properties(
        &self,
        map: &Map<String, Value>,
        path: &str,
        indent: usize,
    ) -> GenResult<Vec<(String, bool, String)>> {
        self.validate_required_matches_properties(map, path)?;
        let properties = object_map(map, "properties")
            .cloned()
            .unwrap_or_default();
        let required: BTreeSet<&str> = required_properties(map, path)?.into_iter().collect();
        let mut properties: BTreeMap<String, Value> = properties.into_iter().collect();
        let mut out = Vec::with_capacity(properties.len());
        for (name, schema) in std::mem::take(&mut properties) {
            let prop_path = child_path(path, format!("properties.{name}"));
            let schema = value_as_schema(&schema, &prop_path)?;
            let required = required.contains(name.as_str());
            let ty = if required {
                self.render_type(&schema, &prop_path, indent)?
            } else {
                self.render_optional_property_type(&schema, &prop_path, indent)?
            };
            out.push((name, !required, ty));
        }
        Ok(out)
    }

    fn render_inline_object(
        &self,
        map: &Map<String, Value>,
        path: &str,
        close_indent: usize,
    ) -> GenResult<String> {
        let properties = self.object_properties(map, path, close_indent + 2)?;
        let mut out = String::from("{\n");
        for (field, optional, ty) in properties {
            let question = if optional { "?" } else { "" };
            writeln!(out, "{}{field}{question}: {ty};", spaces(close_indent + 2))
                .expect("writing to string");
        }
        write!(out, "{}}}", spaces(close_indent)).expect("writing to string");
        Ok(out)
    }

    fn render_tagged_one_of(
        &self,
        variants: &Value,
        path: &str,
        indent: usize,
    ) -> GenResult<String> {
        let Some(variants) = variants.as_array() else {
            return fail(path, "oneOf must be an array");
        };
        if variants.is_empty() {
            return fail(path, "empty oneOf");
        }

        let mut variant_objects = Vec::with_capacity(variants.len());
        let mut common_tag_candidates: Option<BTreeSet<String>> = None;
        let mut tag_values: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

        for (idx, variant) in variants.iter().enumerate() {
            let variant_path = format!("{path}.oneOf[{idx}]");
            let map = expect_object_value(variant, &variant_path)?;
            self.validate_known_keywords(map, &variant_path)?;
            if [
                "$ref",
                "enum",
                "const",
                "oneOf",
                "anyOf",
                "allOf",
                "not",
                "items",
                "minimum",
                "maximum",
                "minLength",
            ]
            .iter()
            .any(|key| map.contains_key(*key))
            {
                return fail(
                    &variant_path,
                    "tagged oneOf variants must be inline object schemas",
                );
            }
            let (ty, _) = parse_instance_type(map, &variant_path)?;
            if ty != SchemaType::Object {
                return fail(
                    &variant_path,
                    "tagged oneOf variants must be inline object schemas",
                );
            }
            self.validate_object_keywords(map, &variant_path)?;
            let Some(properties) = object_map(map, "properties") else {
                return fail(
                    &variant_path,
                    "tagged oneOf variants must be inline object schemas",
                );
            };
            if !properties.is_empty() && map.contains_key("additionalProperties") {
                return fail(
                    &variant_path,
                    "tagged oneOf variants cannot use additionalProperties",
                );
            }
            if properties.is_empty() {
                return fail(&variant_path, "tagged oneOf variants must have properties");
            }
            self.validate_required_matches_properties(map, &variant_path)?;

            let mut variant_candidates = BTreeSet::new();
            for (field, field_schema) in properties {
                if let Some(literal) = self.string_literal_value(field_schema) {
                    variant_candidates.insert(field.clone());
                    tag_values
                        .entry(field.clone())
                        .or_default()
                        .insert(literal);
                }
            }
            common_tag_candidates = match common_tag_candidates {
                None => Some(variant_candidates),
                Some(common) => Some(common.intersection(&variant_candidates).cloned().collect()),
            };

            variant_objects.push((variant_path, map));
        }

        let candidates = common_tag_candidates.unwrap_or_default();
        if candidates.len() != 1 {
            return fail(
                path,
                "unsupported oneOf; expected a single common string-literal tag property",
            );
        }
        let tag = candidates.iter().next().expect("candidate checked");
        if tag_values
            .get(tag)
            .is_none_or(|values| values.len() != variants.len())
        {
            return fail(
                path,
                format!("tagged oneOf discriminator '{tag}' does not have distinct literal values"),
            );
        }
        for (variant_path, map) in &variant_objects {
            if !required_properties(map, variant_path)?.iter().any(|name| *name == tag.as_str()) {
                return fail(
                    variant_path,
                    format!("tagged oneOf discriminator '{tag}' must be required"),
                );
            }
        }

        let mut union = String::new();
        for (variant_path, map) in &variant_objects {
            let inline = self.render_inline_object(map, variant_path, indent + 4)?;
            write!(union, "\n{}| {inline}", spaces(indent + 2)).expect("writing to string");
        }
        Ok(union)
    }

    fn string_literal_value(&self, schema: &Value) -> Option<String> {
        let Value::Object(map) = schema else {
            return None;
        };
        if [
            "$ref",
            "oneOf",
            "anyOf",
            "allOf",
            "not",
            "properties",
            "items",
            "minimum",
            "maximum",
            "minLength",
            "maxLength",
            "pattern",
        ]
        .iter()
        .any(|key| map.contains_key(*key))
        {
            return None;
        }
        let type_ok = match map.get("type") {
            None => true,
            Some(Value::String(ty)) => ty == "string",
            Some(Value::Array(types)) => types.iter().all(|ty| ty.as_str() == Some("string")),
            Some(_) => false,
        };
        if !type_ok {
            return None;
        }
        if let Some(Value::String(value)) = map.get("const") {
            return Some(value.clone());
        }
        if let Some(values) = map.get("enum")
            && let Some(values) = values.as_array()
            && values.len() == 1
            && let Some(Value::String(value)) = values.first()
        {
            return Some(value.clone());
        }
        None
    }
}

fn expect_object<'a>(schema: &'a Schema, path: &str) -> GenResult<&'a Map<String, Value>> {
    expect_object_value(schema.as_value(), path)
}

fn expect_object_value<'a>(value: &'a Value, path: &str) -> GenResult<&'a Map<String, Value>> {
    match value {
        Value::Object(map) => Ok(map),
        Value::Bool(_) => fail(path, "boolean schemas are not supported"),
        _ => fail(path, "schema must be an object or boolean"),
    }
}

fn value_as_schema(value: &Value, path: &str) -> GenResult<Schema> {
    match value {
        Value::Object(_) | Value::Bool(_) => Schema::try_from(value.clone())
            .map_err(|err| GenerationError {
                path: path.to_string(),
                message: format!("invalid schema: {err}"),
            }),
        _ => fail(path, "schema must be an object or boolean"),
    }
}

fn definitions<'a>(
    map: &'a Map<String, Value>,
    path: &str,
) -> GenResult<&'a Map<String, Value>> {
    match map.get("definitions").or_else(|| map.get("$defs")) {
        Some(Value::Object(defs)) => Ok(defs),
        Some(_) => fail(path, "definitions must be an object"),
        None => {
            static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
            Ok(EMPTY.get_or_init(Map::new))
        }
    }
}

fn object_map<'a>(
    map: &'a Map<String, Value>,
    key: &str,
) -> Option<&'a Map<String, Value>> {
    map.get(key).and_then(Value::as_object)
}

fn required_properties<'a>(
    map: &'a Map<String, Value>,
    path: &str,
) -> GenResult<Vec<&'a str>> {
    match map.get("required") {
        None => Ok(Vec::new()),
        Some(Value::Array(values)) => {
            let mut out = Vec::with_capacity(values.len());
            for (idx, value) in values.iter().enumerate() {
                let Some(name) = value.as_str() else {
                    return fail(
                        &format!("{path}.required[{idx}]"),
                        "required property names must be strings",
                    );
                };
                out.push(name);
            }
            Ok(out)
        }
        Some(_) => fail(path, "required must be an array"),
    }
}

fn parse_instance_type(
    map: &Map<String, Value>,
    path: &str,
) -> GenResult<(SchemaType, bool)> {
    match map.get("type") {
        None => fail(path, "missing schema type"),
        Some(Value::String(ty)) => Ok((SchemaType::parse(ty, path)?, false)),
        Some(Value::Array(types)) if !types.is_empty() => {
            let mut parsed = Vec::with_capacity(types.len());
            for (idx, ty) in types.iter().enumerate() {
                let Some(ty) = ty.as_str() else {
                    return fail(&format!("{path}.type[{idx}]"), "schema type must be a string");
                };
                parsed.push(SchemaType::parse(ty, path)?);
            }
            let null_count = parsed
                .iter()
                .filter(|ty| **ty == SchemaType::Null)
                .count();
            if null_count > 1 {
                return fail(path, "duplicate null type in schema union");
            }
            let nullable = null_count == 1;
            let mut non_null = parsed.iter().copied().filter(|ty| *ty != SchemaType::Null);
            let Some(ty) = non_null.next() else {
                return fail(path, "nullable schema must include a non-null type");
            };
            if non_null.next().is_some() {
                return fail(
                    path,
                    "unsupported multi-type schema; only T and T|null are supported",
                );
            }
            if !nullable && parsed.len() != 1 {
                return fail(
                    path,
                    "unsupported multi-type schema; only T and T|null are supported",
                );
            }
            Ok((ty, nullable))
        }
        Some(Value::Array(_)) => fail(path, "empty schema type union"),
        Some(_) => fail(path, "schema type must be a string or array of strings"),
    }
}

fn ts_string_literal(value: &str, path: &str) -> GenResult<String> {
    serde_json::to_string(value).map_err(|err| GenerationError {
        path: path.to_string(),
        message: format!("failed to encode string literal: {err}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        EdgeChange, EdgeDelta, EdgeKind, EditOp, Fidelity, FileDiff, Group, GroupArchetype,
        GroupCategory, GroupStats, NodeKind, RecommendedView, Resolution, SourceSpan,
        StructuralHunk, SymbolDelta, SymbolRole, SystemDelta, Visibility,
    };
    use std::collections::BTreeMap;

    #[test]
    fn generated_contract_matches_committed_golden() {
        let generated = generate_typescript().unwrap();
        let committed = include_str!("../../../packages/ui/src/generated/change-model.ts");
        assert_eq!(
            generated, committed,
            "commit the regenerated contract via `npm run contract:gen`"
        );
    }

    #[test]
    fn printer_covers_tagged_enums_tuples_maps_and_optional_fields() {
        let generated = generate_typescript().unwrap();
        assert!(generated.contains("export interface SystemDelta {"));
        assert!(generated.contains("  fidelity: Record<string, Fidelity>;"));
        assert!(generated.contains("  subkind?: string;"));
        assert!(generated.contains("  related_symbols?: RelatedSymbol[];"));
        assert!(generated.contains("export type SymbolSignal ="));
        assert!(generated.contains("export type AggregateSignal ="));
        assert!(generated.contains("export interface FileSummary {"));
        assert!(generated.contains("export interface CrossRef {"));
        assert!(!generated.contains("subkind?: string | null"));
        assert!(generated.contains("export type StructuralHunk ="));
        assert!(generated.contains("op: \"unchanged_block\";"));
        assert!(generated.contains("op: \"literal_diff\";"));
        assert!(generated.contains("before_lines: [number, number];"));
        assert!(generated.contains("context_diff?: string;"));
    }

    #[test]
    fn optional_fields_are_omitted_on_the_wire() {
        let delta = SystemDelta {
            base_ref: "HEAD".to_string(),
            head_ref: "working-tree".to_string(),
            fidelity: BTreeMap::from([("typescript".to_string(), Fidelity::Syntax)]),
            symbols: vec![SymbolDelta {
                handle: "n1".to_string(),
                id: "sym:src/a.ts:sync".to_string(),
                kind: NodeKind::Function,
                subkind: None,
                name: "sync".to_string(),
                qualified_name: "a.sync".to_string(),
                visibility: Visibility::Public,
                role: SymbolRole::Changed,
                ops: vec![EditOp::BodyEdited],
                signals: Vec::new(),
                related_symbols: Vec::new(),
                cross_refs: Vec::new(),
                preservation_ratio: Some(0.5),
                fragmentation: Some(0),
                recommended_view: RecommendedView::TextDiff,
                before_span: Some(SourceSpan {
                    file: "src/a.ts".to_string(),
                    start_line: 1,
                    end_line: 1,
                    start_byte: 0,
                    end_byte: 10,
                }),
                after_span: Some(SourceSpan {
                    file: "src/a.ts".to_string(),
                    start_line: 1,
                    end_line: 1,
                    start_byte: 0,
                    end_byte: 10,
                }),
                structural_hunks: None,
                text_diff: None,
            }],
            edges: vec![EdgeDelta {
                from: "sym:src/a.ts:sync".to_string(),
                to: "sym:src/b.ts:send".to_string(),
                kind: EdgeKind::Calls,
                change: EdgeChange::Added,
                resolution: Resolution::Exact,
            }],
            groups: vec![Group {
                id: "c1".to_string(),
                archetype: GroupArchetype::LogicUpdate,
                scope: "src/a.ts".to_string(),
                summary: None,
                category: GroupCategory::Logic,
                symbol_ids: vec!["sym:src/a.ts:sync".to_string()],
                stats: GroupStats::default(),
                signals: Vec::new(),
            }],
            file_summaries: Vec::new(),
            files: vec![FileDiff {
                file: "README.md".to_string(),
                reason: "unsupported".to_string(),
                added_lines: 1,
                removed_lines: 0,
                unified_diff: String::new(),
            }],
        };
        let value = serde_json::to_value(&delta).unwrap();
        let text = value.to_string();
        assert!(!text.contains("version"));
        assert!(!text.contains("before_content_hash"));
        assert!(!text.contains("after_content_hash"));
        assert!(!text.contains("title"));
        let symbol = value["symbols"].as_array().unwrap()[0].as_object().unwrap();
        assert!(!symbol.contains_key("subkind"));
        assert!(!symbol.contains_key("related_symbols"));
        assert!(!symbol.contains_key("signals"));
        assert!(!symbol.contains_key("cross_refs"));
        assert!(!symbol.contains_key("structural_hunks"));
        assert!(!symbol.contains_key("text_diff"));
        let group = value["groups"].as_array().unwrap()[0].as_object().unwrap();
        assert!(!group.contains_key("summary"));

        // Ensure the generated types can still describe the serialized tagged enum shape.
        let hunk = serde_json::to_value(StructuralHunk::Wrapper {
            wrapper_kind: "try".to_string(),
            outer_lines: (1, 5),
            preserved_before_lines: (2, 4),
            preserved_after_lines: (3, 5),
            preserved_line_count: 3,
        })
        .unwrap();
        assert_eq!(hunk["op"], "wrapper");
        assert_eq!(hunk["outer_lines"], serde_json::json!([1, 5]));
    }

    #[test]
    fn unknown_schema_construct_fails_with_schema_path() {
        let root: Schema = serde_json::json!({
            "type": "object",
            "title": "Bad",
            "patternProperties": {
                "^x": { "type": "string" }
            }
        })
        .try_into()
        .unwrap();
        let err = generate_typescript_from_root(&root).unwrap_err();
        assert_eq!(err.path, "$root");
        assert!(
            err.message.contains("unsupported object validation"),
            "{err}"
        );
    }
}
