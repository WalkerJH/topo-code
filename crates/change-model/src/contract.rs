use schemars::schema::{
    InstanceType, ObjectValidation, RootSchema, Schema, SchemaObject, SingleOrVec,
};
use serde_json::Value;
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

/// Generates the TypeScript contract for the change model from its schemars `RootSchema`.
pub fn generate_typescript() -> GenResult<String> {
    let root = crate::SystemDelta::json_schema();
    generate_typescript_from_root(&root)
}

fn generate_typescript_from_root(root: &RootSchema) -> GenResult<String> {
    Printer::new(root).generate(root)
}

struct Printer {
    definitions: BTreeSet<String>,
}

impl Printer {
    fn new(root: &RootSchema) -> Self {
        Self {
            definitions: root.definitions.keys().cloned().collect(),
        }
    }

    fn generate(&self, root: &RootSchema) -> GenResult<String> {
        let mut out = String::from(GENERATED_HEADER);
        let root_name = root
            .schema
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.title.as_deref())
            .unwrap_or("SystemDelta");
        self.validate_identifier(root_name, "$root")?;

        out.push_str(&self.render_declaration(
            root_name,
            &Schema::Object(root.schema.clone()),
            "$root",
        )?);

        for (name, schema) in &root.definitions {
            self.validate_identifier(name, &format!("#/definitions/{name}"))?;
            let path = format!("#/definitions/{name}");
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

    fn render_declaration(&self, name: &str, schema: &Schema, path: &str) -> GenResult<String> {
        let obj = self.expect_object(schema, path)?;

        if let Some(subschemas) = &obj.subschemas
            && let Some(one_of) = &subschemas.one_of
        {
            self.reject_unsupported_outer_keywords(obj, path)?;
            if subschemas.any_of.is_some()
                || subschemas.all_of.is_some()
                || subschemas.not.is_some()
            {
                return fail(path, "unsupported mixed oneOf subschemas");
            }
            let union = self.render_tagged_one_of(one_of, path, 0)?;
            return Ok(format!("export type {name} ={union};\n"));
        }

        if self.is_plain_struct_schema(obj, path)? {
            let ov = obj
                .object
                .as_ref()
                .expect("checked by is_plain_struct_schema");
            let props = self.object_properties(ov, path, 2)?;
            let mut out = format!("export interface {name} {{\n");
            for (field, optional, ty) in props {
                let question = if optional { "?" } else { "" };
                writeln!(out, "  {field}{question}: {ty};").expect("writing to string");
            }
            out.push_str("}\n");
            return Ok(out);
        }

        let ty = self.render_type(schema, path, 0)?;
        Ok(format!("export type {name} = {ty};\n"))
    }

    fn is_plain_struct_schema(&self, obj: &SchemaObject, path: &str) -> GenResult<bool> {
        if obj.reference.is_some()
            || obj.enum_values.is_some()
            || obj.const_value.is_some()
            || obj.subschemas.is_some()
        {
            return Ok(false);
        }
        let Some(ov) = &obj.object else {
            return Ok(false);
        };
        if !ov.properties.is_empty() {
            self.validate_struct_object(obj, ov, path)?;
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
        let obj = self.expect_object(schema, path)?;
        if let Some((key, _)) = obj.extensions.iter().next() {
            return fail(path, format!("unsupported schema extension '{key}'"));
        }

        if let Some(reference) = &obj.reference {
            if obj.instance_type.is_some()
                || obj.enum_values.is_some()
                || obj.const_value.is_some()
                || obj.subschemas.is_some()
                || obj.object.is_some()
                || obj.array.is_some()
                || obj.number.is_some()
                || obj.string.is_some()
            {
                return fail(path, "unsupported $ref combined with other schema keywords");
            }
            let reference_name = self.resolve_ref(reference, path)?;
            return Ok((reference_name, false));
        }

        if let Some(subschemas) = &obj.subschemas {
            if subschemas.all_of.is_some()
                || subschemas.not.is_some()
                || subschemas.if_schema.is_some()
                || subschemas.then_schema.is_some()
                || subschemas.else_schema.is_some()
            {
                return fail(path, "unsupported subschema keyword");
            }
            if subschemas.one_of.is_some() && subschemas.any_of.is_some() {
                return fail(path, "unsupported mixed oneOf/anyOf");
            }
            if let Some(any_of) = &subschemas.any_of {
                self.reject_unsupported_outer_keywords(obj, path)?;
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
                let (ty, _already_nullable) =
                    self.render_type_parts(&any_of[other_idx], &other_path, indent)?;
                return Ok((ty, true));
            }
            if let Some(one_of) = &subschemas.one_of {
                self.reject_unsupported_outer_keywords(obj, path)?;
                let union = self.render_tagged_one_of(one_of, path, indent)?;
                return Ok((union, false));
            }
        }

        if let Some(values) = &obj.enum_values {
            self.validate_no_structural_keywords(obj, path)?;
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

        if let Some(value) = &obj.const_value {
            self.validate_no_structural_keywords(obj, path)?;
            let Value::String(value) = value else {
                return fail(path, "only string const values are supported");
            };
            return Ok((ts_string_literal(value, path)?, false));
        }

        let (instance_type, nullable) = self.parse_instance_type(obj, path)?;
        match instance_type {
            InstanceType::String => {
                self.validate_no_structural_keywords(obj, path)?;
                if obj.string.is_some() || obj.number.is_some() {
                    return fail(path, "unsupported string validation keywords");
                }
                Ok(("string".to_string(), nullable))
            }
            InstanceType::Integer | InstanceType::Number => {
                self.validate_no_structural_keywords(obj, path)?;
                if obj.string.is_some() {
                    return fail(path, "unexpected string validation keywords on number");
                }
                Ok(("number".to_string(), nullable))
            }
            InstanceType::Boolean => {
                self.validate_no_structural_keywords(obj, path)?;
                if obj.number.is_some() || obj.string.is_some() {
                    return fail(path, "unexpected validation keywords on boolean");
                }
                Ok(("boolean".to_string(), nullable))
            }
            InstanceType::Null => Ok(("null".to_string(), nullable)),
            InstanceType::Array => {
                let ty = self.render_array_type(obj, path, indent)?;
                Ok((ty, nullable))
            }
            InstanceType::Object => {
                let ty = self.render_object_type(obj, path, indent)?;
                Ok((ty, nullable))
            }
        }
    }

    fn validate_no_structural_keywords(&self, obj: &SchemaObject, path: &str) -> GenResult<()> {
        if obj.object.is_some() || obj.array.is_some() {
            return fail(path, "unexpected validation keywords for primitive type");
        }
        Ok(())
    }

    fn reject_unsupported_outer_keywords(&self, obj: &SchemaObject, path: &str) -> GenResult<()> {
        if obj.instance_type.is_some()
            || obj.enum_values.is_some()
            || obj.const_value.is_some()
            || obj.object.is_some()
            || obj.array.is_some()
            || obj.number.is_some()
            || obj.string.is_some()
        {
            return fail(path, "unsupported schema keywords alongside subschemas");
        }
        Ok(())
    }

    fn expect_object<'a>(&self, schema: &'a Schema, path: &str) -> GenResult<&'a SchemaObject> {
        match schema {
            Schema::Object(obj) => Ok(obj),
            Schema::Bool(_) => fail(path, "boolean schemas are not supported"),
        }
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

    fn schema_is_only_null(&self, schema: &Schema, path: &str) -> GenResult<bool> {
        let obj = self.expect_object(schema, path)?;
        if obj.reference.is_some()
            || obj.enum_values.is_some()
            || obj.const_value.is_some()
            || obj.subschemas.is_some()
            || obj.object.is_some()
            || obj.array.is_some()
            || obj.number.is_some()
            || obj.string.is_some()
        {
            return Ok(false);
        }
        match &obj.instance_type {
            Some(SingleOrVec::Single(ty)) if **ty == InstanceType::Null => Ok(true),
            Some(SingleOrVec::Vec(types)) if types.len() == 1 && types[0] == InstanceType::Null => {
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn parse_instance_type(
        &self,
        obj: &SchemaObject,
        path: &str,
    ) -> GenResult<(InstanceType, bool)> {
        match &obj.instance_type {
            None => fail(path, "missing schema type"),
            Some(SingleOrVec::Single(ty)) => Ok((**ty, false)),
            Some(SingleOrVec::Vec(types)) if !types.is_empty() => {
                let null_count = types.iter().filter(|ty| **ty == InstanceType::Null).count();
                if null_count > 1 {
                    return fail(path, "duplicate null type in schema union");
                }
                let nullable = null_count == 1;
                let mut non_null = types.iter().copied().filter(|ty| *ty != InstanceType::Null);
                let Some(ty) = non_null.next() else {
                    return fail(path, "nullable schema must include a non-null type");
                };
                if non_null.next().is_some() {
                    return fail(
                        path,
                        "unsupported multi-type schema; only T and T|null are supported",
                    );
                }
                if !nullable && types.len() != 1 {
                    return fail(
                        path,
                        "unsupported multi-type schema; only T and T|null are supported",
                    );
                }
                Ok((ty, nullable))
            }
            Some(SingleOrVec::Vec(_)) => fail(path, "empty schema type union"),
        }
    }

    fn render_array_type(
        &self,
        obj: &SchemaObject,
        path: &str,
        indent: usize,
    ) -> GenResult<String> {
        if obj.object.is_some() || obj.number.is_some() || obj.string.is_some() {
            return fail(path, "unexpected validation keywords on array schema");
        }
        let Some(array) = &obj.array else {
            return fail(path, "array schema is missing array validation");
        };
        if array.additional_items.is_some()
            || array.contains.is_some()
            || array.unique_items.is_some()
        {
            return fail(path, "unsupported array validation keyword");
        }
        let Some(items) = &array.items else {
            return fail(path, "array schema is missing items");
        };
        match items {
            SingleOrVec::Single(item) => {
                if array.min_items.is_some() || array.max_items.is_some() {
                    return fail(path, "unsupported minItems/maxItems on homogeneous array");
                }
                let item_path = format!("{path}.items");
                let item_ty = self.render_type(item, &item_path, indent)?;
                if item_ty.contains(" | ") || item_ty.contains('\n') {
                    Ok(format!("Array<{item_ty}>"))
                } else {
                    Ok(format!("{item_ty}[]"))
                }
            }
            SingleOrVec::Vec(tuple_items) => {
                let len = tuple_items.len() as u32;
                if array.min_items != Some(len) || array.max_items != Some(len) {
                    return fail(
                        path,
                        "only fixed-size tuples with matching minItems/maxItems are supported",
                    );
                }
                let mut rendered = Vec::with_capacity(tuple_items.len());
                for (idx, item) in tuple_items.iter().enumerate() {
                    let item_path = format!("{path}.items[{idx}]");
                    rendered.push(self.render_type(item, &item_path, indent)?);
                }
                Ok(format!("[{}]", rendered.join(", ")))
            }
        }
    }

    fn render_object_type(
        &self,
        obj: &SchemaObject,
        path: &str,
        indent: usize,
    ) -> GenResult<String> {
        if obj.array.is_some() || obj.number.is_some() || obj.string.is_some() {
            return fail(path, "unexpected validation keywords on object schema");
        }
        let Some(ov) = &obj.object else {
            return fail(path, "object schema is missing object validation");
        };
        self.validate_object_keywords(ov, path)?;

        if !ov.properties.is_empty() {
            if ov.additional_properties.is_some() {
                return fail(
                    path,
                    "unsupported object with both properties and additionalProperties",
                );
            }
            self.validate_required_matches_properties(ov, path)?;
            return self.render_inline_object(ov, path, indent);
        }

        if let Some(additional) = &ov.additional_properties {
            if !ov.required.is_empty() {
                return fail(path, "unsupported map schema with required properties");
            }
            let value_path = format!("{path}.additionalProperties");
            let value_ty = self.render_type(additional, &value_path, indent)?;
            return Ok(format!("Record<string, {value_ty}>"));
        }

        fail(
            path,
            "unsupported object schema without properties or additionalProperties",
        )
    }

    fn validate_struct_object(
        &self,
        obj: &SchemaObject,
        ov: &ObjectValidation,
        path: &str,
    ) -> GenResult<()> {
        if obj.array.is_some() || obj.number.is_some() || obj.string.is_some() {
            return fail(path, "unexpected validation keywords on object schema");
        }
        if !matches!(
            &obj.instance_type,
            Some(SingleOrVec::Single(ty)) if **ty == InstanceType::Object
        ) {
            return fail(path, "unsupported object schema type");
        }
        self.validate_object_keywords(ov, path)?;
        if ov.additional_properties.is_some() {
            return fail(path, "unsupported additionalProperties on struct object");
        }
        self.validate_required_matches_properties(ov, path)
    }

    fn validate_object_keywords(&self, ov: &ObjectValidation, path: &str) -> GenResult<()> {
        if !ov.pattern_properties.is_empty()
            || ov.property_names.is_some()
            || ov.min_properties.is_some()
            || ov.max_properties.is_some()
        {
            return fail(path, "unsupported object validation keywords");
        }
        Ok(())
    }

    fn validate_required_matches_properties(
        &self,
        ov: &ObjectValidation,
        path: &str,
    ) -> GenResult<()> {
        for required in &ov.required {
            if !ov.properties.contains_key(required) {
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
        ov: &ObjectValidation,
        path: &str,
        indent: usize,
    ) -> GenResult<Vec<(String, bool, String)>> {
        self.validate_required_matches_properties(ov, path)?;
        let mut properties = Vec::with_capacity(ov.properties.len());
        for (name, schema) in &ov.properties {
            let prop_path = child_path(path, format!("properties.{name}"));
            let required = ov.required.contains(name);
            let ty = if required {
                self.render_type(schema, &prop_path, indent)?
            } else {
                self.render_optional_property_type(schema, &prop_path, indent)?
            };
            properties.push((name.clone(), !required, ty));
        }
        Ok(properties)
    }

    fn render_inline_object(
        &self,
        ov: &ObjectValidation,
        path: &str,
        close_indent: usize,
    ) -> GenResult<String> {
        let properties = self.object_properties(ov, path, close_indent + 2)?;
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
        variants: &[Schema],
        path: &str,
        indent: usize,
    ) -> GenResult<String> {
        if variants.is_empty() {
            return fail(path, "empty oneOf");
        }

        let mut variant_objects = Vec::with_capacity(variants.len());
        let mut common_tag_candidates: Option<BTreeSet<String>> = None;
        let mut tag_values: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

        for (idx, variant) in variants.iter().enumerate() {
            let variant_path = format!("{path}.oneOf[{idx}]");
            let obj = self.expect_object(variant, &variant_path)?;
            if let Some((key, _)) = obj.extensions.iter().next() {
                return fail(
                    &variant_path,
                    format!("unsupported schema extension '{key}'"),
                );
            }
            if obj.reference.is_some()
                || obj.enum_values.is_some()
                || obj.const_value.is_some()
                || obj.subschemas.is_some()
                || obj.array.is_some()
                || obj.number.is_some()
                || obj.string.is_some()
            {
                return fail(
                    &variant_path,
                    "tagged oneOf variants must be inline object schemas",
                );
            }
            if !matches!(
                &obj.instance_type,
                Some(SingleOrVec::Single(ty)) if **ty == InstanceType::Object
            ) {
                return fail(
                    &variant_path,
                    "tagged oneOf variants must be inline object schemas",
                );
            }
            let Some(ov) = &obj.object else {
                return fail(
                    &variant_path,
                    "tagged oneOf variants must be inline object schemas",
                );
            };
            self.validate_object_keywords(ov, &variant_path)?;
            if !ov.properties.is_empty() && ov.additional_properties.is_some() {
                return fail(
                    &variant_path,
                    "tagged oneOf variants cannot use additionalProperties",
                );
            }
            if ov.properties.is_empty() {
                return fail(&variant_path, "tagged oneOf variants must have properties");
            }
            self.validate_required_matches_properties(ov, &variant_path)?;

            let mut variant_candidates = BTreeSet::new();
            for (field, field_schema) in &ov.properties {
                if let Some(literal) = self.string_literal_value(field_schema) {
                    variant_candidates.insert(field.clone());
                    tag_values.entry(field.clone()).or_default().insert(literal);
                }
            }
            common_tag_candidates = match common_tag_candidates {
                None => Some(variant_candidates),
                Some(common) => Some(common.intersection(&variant_candidates).cloned().collect()),
            };

            variant_objects.push((variant_path, ov));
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
        for (variant_path, ov) in &variant_objects {
            if !ov.required.contains(tag) {
                return fail(
                    variant_path,
                    format!("tagged oneOf discriminator '{tag}' must be required"),
                );
            }
        }

        let mut union = String::new();
        for (variant_path, ov) in &variant_objects {
            let inline = self.render_inline_object(ov, variant_path, indent + 4)?;
            write!(union, "\n{}| {inline}", spaces(indent + 2)).expect("writing to string");
        }
        Ok(union)
    }

    fn string_literal_value(&self, schema: &Schema) -> Option<String> {
        let Schema::Object(obj) = schema else {
            return None;
        };
        if obj.reference.is_some()
            || obj.subschemas.is_some()
            || obj.object.is_some()
            || obj.array.is_some()
            || obj.number.is_some()
            || obj.string.is_some()
        {
            return None;
        }
        let type_ok = match &obj.instance_type {
            None => true,
            Some(SingleOrVec::Single(ty)) => **ty == InstanceType::String,
            Some(SingleOrVec::Vec(types)) => types.iter().all(|ty| *ty == InstanceType::String),
        };
        if !type_ok {
            return None;
        }
        if let Some(Value::String(value)) = &obj.const_value {
            return Some(value.clone());
        }
        if let Some(values) = &obj.enum_values
            && values.len() == 1
            && let Some(Value::String(value)) = values.first()
        {
            return Some(value.clone());
        }
        None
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
        Cluster, ClusterArchetype, ClusterCategory, ClusterStats, EdgeChange, EdgeDelta, EdgeKind,
        EditOp, Fidelity, NodeDelta, NodeKind, NodeRole, RawFileDiff, RecommendedView, Resolution,
        SourceSpan, StructuralHunk, SystemDelta, Visibility,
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
        assert!(generated.contains("export type NodeSignal ="));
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
            nodes: vec![NodeDelta {
                handle: "n1".to_string(),
                id: "sym:src/a.ts:sync".to_string(),
                kind: NodeKind::Function,
                subkind: None,
                name: "sync".to_string(),
                qualified_name: "a.sync".to_string(),
                visibility: Visibility::Public,
                role: NodeRole::Changed,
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
            clusters: vec![Cluster {
                id: "c1".to_string(),
                archetype: ClusterArchetype::LogicUpdate,
                scope: "src/a.ts".to_string(),
                summary: None,
                category: ClusterCategory::Logic,
                node_ids: vec!["sym:src/a.ts:sync".to_string()],
                stats: ClusterStats::default(),
                signals: Vec::new(),
            }],
            files: Vec::new(),
            unmapped_hunks: vec![RawFileDiff {
                file: "README.md".to_string(),
                reason: "unsupported".to_string(),
                added_lines: 1,
                removed_lines: 0,
                unified_diff: String::new(),
            }],
            diagnostics: Vec::new(),
        };
        let value = serde_json::to_value(&delta).unwrap();
        let text = value.to_string();
        assert!(!text.contains("version"));
        assert!(!text.contains("before_content_hash"));
        assert!(!text.contains("after_content_hash"));
        assert!(!text.contains("title"));
        let node = value["nodes"].as_array().unwrap()[0].as_object().unwrap();
        assert!(!node.contains_key("subkind"));
        assert!(!node.contains_key("related_symbols"));
        assert!(!node.contains_key("signals"));
        assert!(!node.contains_key("cross_refs"));
        assert!(!node.contains_key("structural_hunks"));
        assert!(!node.contains_key("text_diff"));
        let cluster = value["clusters"].as_array().unwrap()[0]
            .as_object()
            .unwrap();
        assert!(!cluster.contains_key("summary"));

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
        let root = RootSchema {
            schema: SchemaObject {
                instance_type: Some(SingleOrVec::Single(Box::new(InstanceType::Object))),
                object: Some(Box::new(ObjectValidation {
                    pattern_properties: BTreeMap::from([(
                        "^x".to_string(),
                        Schema::Object(SchemaObject {
                            instance_type: Some(SingleOrVec::Single(Box::new(
                                InstanceType::String,
                            ))),
                            ..Default::default()
                        }),
                    )]),
                    ..Default::default()
                })),
                metadata: Some(Box::new(schemars::schema::Metadata {
                    title: Some("Bad".to_string()),
                    ..Default::default()
                })),
                ..Default::default()
            },
            ..Default::default()
        };
        let err = generate_typescript_from_root(&root).unwrap_err();
        assert_eq!(err.path, "$root");
        assert!(
            err.message.contains("unsupported object validation"),
            "{err}"
        );
    }
}
