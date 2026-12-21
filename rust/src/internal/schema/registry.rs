use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::json::{FloatMode, StrictJsonObject, StrictJsonValue, parse_json_str};

use super::meta_schemas::DRAFT_2020_12_META_SCHEMAS;
use super::uri::{
    pointer_array_index, pointer_segments, resolve_uri, split_fragment, strip_trailing_hashes,
    unescape_pointer_segment,
};

pub(super) const DRAFT_2020_12_SCHEMA_URI: &str = "https://json-schema.org/draft/2020-12/schema";

const IN_VALUE: &[&str] = &[
    "additionalProperties",
    "contains",
    "contentSchema",
    "else",
    "if",
    "items",
    "not",
    "propertyNames",
    "then",
    "unevaluatedItems",
    "unevaluatedProperties",
];
const IN_SUBARRAY: &[&str] = &["allOf", "anyOf", "oneOf", "prefixItems"];
const IN_SUBVALUES: &[&str] = &[
    "$defs",
    "definitions",
    "dependentSchemas",
    "patternProperties",
    "properties",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DocId {
    Meta(usize),
    User,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PathStep {
    Key(String),
    Index(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NodeRef {
    doc: DocId,
    path: Vec<PathStep>,
}

#[derive(Clone, Debug)]
struct Anchor {
    node: NodeRef,
    is_dynamic: bool,
}

struct MetaSchemas {
    docs: Vec<StrictJsonValue>,
    resources: HashMap<String, NodeRef>,
    anchors: HashMap<String, HashMap<String, Anchor>>,
    root_node: NodeRef,
}

fn meta_schemas() -> Result<&'static MetaSchemas> {
    static META: OnceLock<Option<MetaSchemas>> = OnceLock::new();
    META.get_or_init(load_meta_schemas)
        .as_ref()
        .ok_or_else(|| CamlockError::new(ErrorCode::ValidationUnavailable))
}

fn load_meta_schemas() -> Option<MetaSchemas> {
    let mut docs = Vec::with_capacity(DRAFT_2020_12_META_SCHEMAS.len());
    let mut resources = HashMap::new();
    let mut anchors = HashMap::new();
    for (idx, (uri, text)) in DRAFT_2020_12_META_SCHEMAS.iter().enumerate() {
        let doc = parse_json_str(text, FloatMode::Finite).ok()?;
        register_into(
            &mut resources,
            &mut anchors,
            DocId::Meta(idx),
            &doc,
            (*uri).to_owned(),
        );
        docs.push(doc);
    }
    let root_node = resources.get(DRAFT_2020_12_SCHEMA_URI)?.clone();
    Some(MetaSchemas {
        docs,
        resources,
        anchors,
        root_node,
    })
}

pub(super) const fn invalid_schema() -> CamlockError {
    CamlockError::new(ErrorCode::InvalidSchema)
}

pub(super) fn subresources(object: &StrictJsonObject) -> Vec<&StrictJsonValue> {
    let mut children = Vec::new();
    for (key, value) in object.iter() {
        if IN_VALUE.contains(&key) {
            children.push(value);
        } else if IN_SUBARRAY.contains(&key)
            && let Some(items) = value.as_array()
        {
            children.extend(items.iter());
        } else if IN_SUBVALUES.contains(&key)
            && let Some(members) = value.as_object()
        {
            children.extend(members.iter().map(|(_, member)| member));
        }
    }
    children
}

fn subresources_with_steps(object: &StrictJsonObject) -> Vec<(&StrictJsonValue, Vec<PathStep>)> {
    let mut children = Vec::new();
    for (key, value) in object.iter() {
        if IN_VALUE.contains(&key) {
            children.push((value, vec![PathStep::Key(key.to_owned())]));
        } else if IN_SUBARRAY.contains(&key)
            && let Some(items) = value.as_array()
        {
            for (index, item) in items.iter().enumerate() {
                children.push((
                    item,
                    vec![PathStep::Key(key.to_owned()), PathStep::Index(index)],
                ));
            }
        } else if IN_SUBVALUES.contains(&key)
            && let Some(members) = value.as_object()
        {
            for (member_key, member) in members.iter() {
                children.push((
                    member,
                    vec![
                        PathStep::Key(key.to_owned()),
                        PathStep::Key(member_key.to_owned()),
                    ],
                ));
            }
        }
    }
    children
}

fn enters_subresource(steps: &[Option<String>]) -> bool {
    let mut index = 0;
    while let Some(step) = steps.get(index) {
        let Some(key) = step.as_deref() else {
            return false;
        };
        if IN_VALUE.contains(&key) {
            index += 1;
        } else if (IN_SUBARRAY.contains(&key) || IN_SUBVALUES.contains(&key))
            && index + 1 < steps.len()
        {
            index += 2;
        } else {
            return false;
        }
    }
    true
}

pub(super) fn schema_id(value: &StrictJsonValue) -> Option<&str> {
    value
        .as_object()
        .and_then(|object| object.get("$id"))
        .and_then(StrictJsonValue::as_str)
        .map(strip_trailing_hashes)
}

pub(super) fn subresource_base(value: &StrictJsonValue, base: &str) -> String {
    schema_id(value).map_or_else(|| base.to_owned(), |id| resolve_uri(id, base))
}

fn set_anchor(
    anchors: &mut HashMap<String, HashMap<String, Anchor>>,
    uri: String,
    name: String,
    anchor: Anchor,
) {
    anchors.entry(uri).or_default().insert(name, anchor);
}

fn register_into(
    resources: &mut HashMap<String, NodeRef>,
    anchors: &mut HashMap<String, HashMap<String, Anchor>>,
    doc: DocId,
    root: &StrictJsonValue,
    root_uri: String,
) {
    resources.insert(
        root_uri.clone(),
        NodeRef {
            doc,
            path: Vec::new(),
        },
    );
    let mut pending = vec![(root, root_uri, Vec::<PathStep>::new())];
    while let Some((value, uri, path)) = pending.pop() {
        let Some(object) = value.as_object() else {
            continue;
        };
        for (keyword, is_dynamic) in [("$anchor", false), ("$dynamicAnchor", true)] {
            if let Some(name) = object.get(keyword).and_then(StrictJsonValue::as_str) {
                set_anchor(
                    anchors,
                    uri.clone(),
                    name.to_owned(),
                    Anchor {
                        node: NodeRef {
                            doc,
                            path: path.clone(),
                        },
                        is_dynamic,
                    },
                );
            }
        }
        for (child, mut steps) in subresources_with_steps(object) {
            let mut child_path = path.clone();
            child_path.append(&mut steps);
            let id = schema_id(child);
            let base = id.map_or_else(|| uri.clone(), |raw_id| resolve_uri(raw_id, &uri));
            if id.is_some() {
                resources.insert(
                    base.clone(),
                    NodeRef {
                        doc,
                        path: child_path.clone(),
                    },
                );
            }
            pending.push((child, base, child_path));
        }
    }
}

pub(super) struct ResolvedSchema<'a> {
    pub(super) contents: &'a StrictJsonValue,
    pub(super) base: String,
    pub(super) scope: Vec<String>,
}

pub(super) struct SchemaRegistry {
    user_root: Option<Arc<StrictJsonValue>>,
    resources: HashMap<String, NodeRef>,
    anchors: HashMap<String, HashMap<String, Anchor>>,
    meta: &'static MetaSchemas,
}

impl SchemaRegistry {
    pub(super) fn meta_only() -> Result<Self> {
        let meta = meta_schemas()?;
        Ok(Self {
            user_root: None,
            resources: meta.resources.clone(),
            anchors: meta.anchors.clone(),
            meta,
        })
    }

    pub(super) fn with_user_schema(root: Arc<StrictJsonValue>, root_uri: &str) -> Result<Self> {
        let meta = meta_schemas()?;
        let mut resources = meta.resources.clone();
        let mut anchors = meta.anchors.clone();
        register_into(
            &mut resources,
            &mut anchors,
            DocId::User,
            &root,
            root_uri.to_owned(),
        );
        Ok(Self {
            user_root: Some(root),
            resources,
            anchors,
            meta,
        })
    }

    pub(super) fn meta_schema_value(&self) -> Result<&StrictJsonValue> {
        self.node_value(&self.meta.root_node)
            .ok_or_else(|| CamlockError::new(ErrorCode::ValidationUnavailable))
    }

    fn node_value(&self, node: &NodeRef) -> Option<&StrictJsonValue> {
        let mut current = match node.doc {
            DocId::Meta(index) => self.meta.docs.get(index)?,
            DocId::User => self.user_root.as_deref()?,
        };
        for step in &node.path {
            current = match step {
                PathStep::Key(key) => current.as_object()?.get(key)?,
                PathStep::Index(index) => current.as_array()?.get(*index)?,
            };
        }
        Some(current)
    }

    pub(super) fn lookup<'a>(
        &'a self,
        reference: &str,
        base: &str,
        scope: &[String],
        is_dynamic: bool,
    ) -> Result<ResolvedSchema<'a>> {
        let (uri, fragment) = reference.strip_prefix('#').map_or_else(
            || split_fragment(&resolve_uri(reference, base)),
            |rest| (base.to_owned(), rest.to_owned()),
        );
        let resource_ref = self.resources.get(&uri).ok_or_else(invalid_schema)?;
        let mut next_scope = scope.to_vec();
        if !next_scope.iter().any(|entry| entry == base) {
            next_scope.push(base.to_owned());
        }
        if fragment.starts_with('/') {
            return self.resolve_pointer(&fragment, resource_ref, &uri, next_scope);
        }
        if !fragment.is_empty() {
            return self.resolve_anchor(&fragment, &uri, next_scope, is_dynamic);
        }
        let contents = self.node_value(resource_ref).ok_or_else(invalid_schema)?;
        Ok(ResolvedSchema {
            contents,
            base: uri,
            scope: next_scope,
        })
    }

    fn resolve_pointer<'a>(
        &'a self,
        pointer: &str,
        resource_ref: &NodeRef,
        uri: &str,
        scope: Vec<String>,
    ) -> Result<ResolvedSchema<'a>> {
        let segments = pointer_segments(pointer).ok_or_else(invalid_schema)?;
        let mut contents = self.node_value(resource_ref).ok_or_else(invalid_schema)?;
        let mut base = uri.to_owned();
        let mut steps: Vec<Option<String>> = Vec::new();
        for segment in segments {
            match contents {
                StrictJsonValue::Array(items) => {
                    let index = pointer_array_index(&segment).ok_or_else(invalid_schema)?;
                    contents = items.get(index).ok_or_else(invalid_schema)?;
                    steps.push(None);
                }
                StrictJsonValue::Object(object) => {
                    let key = unescape_pointer_segment(&segment);
                    contents = object.get(&key).ok_or_else(invalid_schema)?;
                    steps.push(Some(key));
                }
                _ => return Err(invalid_schema()),
            }
            if enters_subresource(&steps)
                && let Some(id) = schema_id(contents)
            {
                base = resolve_uri(id, &base);
                steps.clear();
            }
        }
        Ok(ResolvedSchema {
            contents,
            base,
            scope,
        })
    }

    fn resolve_anchor<'a>(
        &'a self,
        name: &str,
        uri: &str,
        scope: Vec<String>,
        is_dynamic: bool,
    ) -> Result<ResolvedSchema<'a>> {
        let anchor = self
            .anchors
            .get(uri)
            .and_then(|names| names.get(name))
            .ok_or_else(invalid_schema)?;
        if is_dynamic && anchor.is_dynamic {
            for scope_base in &scope {
                if let Some(found) = self
                    .anchors
                    .get(scope_base)
                    .and_then(|names| names.get(name))
                    && found.is_dynamic
                {
                    let contents = self.node_value(&found.node).ok_or_else(invalid_schema)?;
                    return Ok(ResolvedSchema {
                        contents,
                        base: scope_base.clone(),
                        scope,
                    });
                }
            }
        }
        let contents = self.node_value(&anchor.node).ok_or_else(invalid_schema)?;
        Ok(ResolvedSchema {
            contents,
            base: uri.to_owned(),
            scope,
        })
    }
}
