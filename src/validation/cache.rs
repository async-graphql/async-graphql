use std::sync::{Arc, Weak};

use super::{ValidationMode, check_rules_inner, check_structure};
use crate::{
    InputType, ServerError, ValidationResult, Variables, extensions::Extensions,
    parser::types::ExecutableDocument, registry::Registry, schema::SchemaEnvInner,
};

/// An engine-issued successful structural-validation proof.
///
/// Entries are process-local and bound to the exact immutable schema instance,
/// typed parsed-document structure and validation configuration. Source
/// positions follow the parser's position-insensitive equality; errors are
/// never cached. Literal/default predicates still run every time. Entries
/// cannot be constructed or deserialized by a cache. No variables, coercion
/// results or resolver data are retained. Rebuilding a schema deliberately
/// invalidates its entries unless explicitly opted into a versioned structural
/// identity with [`ValidationCache::with_schema_identity`].
#[derive(Clone)]
pub struct ValidationCacheEntry {
    pub(crate) schema: Weak<SchemaEnvInner>,
    identity: Option<Arc<str>>,
    shape: Option<Arc<SchemaShape>>,
    pub(crate) document: Arc<ExecutableDocument>,
    pub(crate) strict: bool,
    pub(crate) complexity_limit: Option<usize>,
    pub(crate) depth_limit: Option<usize>,
}

/// Application-owned storage for successful structural-validation proofs.
///
/// Implementations choose capacity, TTL, eviction and cache-failure policy.
/// Bound retention and do not block the executor. Keys contain the request
/// query text; do not log them as public metadata. The engine verifies entry
/// identity even when storage returns a proof for the wrong key/schema.
#[async_trait::async_trait]
pub trait ValidationCacheStorage: Send + Sync + 'static {
    /// Load a previously stored proof, or return `None` for a miss.
    async fn get(&self, key: &str) -> Option<ValidationCacheEntry>;

    /// Retain a proof after structural, argument/default and cost checks
    /// succeed. Operation selection and resolver input coercion still
    /// execute afterward.
    async fn insert(&self, key: String, entry: ValidationCacheEntry);
}

/// Opt-in structural-validation cache used by an extension.
///
/// Call [`crate::extensions::NextValidation::run_with_cache`] from the existing
/// validation hook. Request-dependent rules and validation metrics still run on
/// every request. Without that opt-in, validation behavior is unchanged.
///
/// Unlike ordinary validation, the opted-in path reports structural errors
/// before evaluating request-dependent rules. No custom scalar or cost
/// predicate is assumed pure. Cache entries are not portable across schema
/// processes. Rebuild reuse requires [`ValidationCache::with_schema_identity`].
///
/// ```
/// use std::sync::Arc;
///
/// use async_graphql::{
///     ServerError, ValidationCache, ValidationCacheStorage, ValidationResult,
///     extensions::{Extension, ExtensionContext, ExtensionFactory, NextValidation},
/// };
///
/// #[derive(Clone)]
/// struct CachedValidation(ValidationCache);
/// impl ExtensionFactory for CachedValidation {
///     fn create(&self) -> Arc<dyn Extension> {
///         Arc::new(self.clone())
///     }
/// }
/// #[async_trait::async_trait]
/// impl Extension for CachedValidation {
///     async fn validation(
///         &self,
///         ctx: &ExtensionContext<'_>,
///         next: NextValidation<'_>,
///     ) -> Result<ValidationResult, Vec<ServerError>> {
///         next.run_with_cache(ctx, self.0.clone()).await
///     }
/// }
/// // Implement bounded/TTL storage in the application, then attach this factory
/// // with the schema builder's `.extension(...)` method.
/// fn cached_validation(storage: impl ValidationCacheStorage) -> impl ExtensionFactory {
///     CachedValidation(ValidationCache::new(storage))
/// }
/// ```
#[derive(Clone)]
pub struct ValidationCache(pub(crate) Arc<dyn ValidationCacheStorage>, Option<Arc<str>>);

impl ValidationCache {
    /// Wrap application-owned storage. This does not create an unbounded cache.
    pub fn new(storage: impl ValidationCacheStorage) -> Self {
        Self(Arc::new(storage), None)
    }

    /// Opt into proof reuse across equivalent schema builds in this process.
    ///
    /// `identity` is the application's versioned structural-rule/extension
    /// contract, not an SDL hash. Change it whenever structural extension
    /// behavior or configuration changes. All structural extensions must be
    /// deterministic under this identity; request-dependent checks belong in
    /// the normal validation/execution hooks, which still run on every request.
    /// The engine additionally compares its complete structural-rule registry
    /// inputs, validation mode and limits. Scalar predicates, coercion and cost
    /// callbacks are never cached, even when their captured state changes.
    /// Without this explicit opt-in, proofs remain schema-instance-local.
    #[must_use]
    pub fn with_schema_identity(mut self, identity: impl Into<String>) -> Self {
        self.1 = Some(Arc::from(identity.into()));
        self
    }
}

// Exact owned inputs read by structural_rules and VisitorContext. This is not
// exported SDL: introspection fields, directive argument defaults and interface
// relationships must also participate. Runtime predicates stay on the live
// path.
type InputShape = (String, String, String, Option<String>);

#[derive(PartialEq, Eq)]
struct FieldShape {
    key: String,
    name: String,
    ty: String,
    arguments: Vec<InputShape>,
}

#[derive(PartialEq, Eq)]
struct TypeShape {
    key: String,
    name: String,
    kind: crate::registry::MetaTypeId,
    fields: Vec<FieldShape>,
    inputs: Vec<InputShape>,
    possible_types: Vec<String>,
    enum_values: Vec<(String, String)>,
    oneof: bool,
}

#[derive(PartialEq, Eq)]
struct DirectiveShape {
    key: String,
    name: String,
    arguments: Vec<InputShape>,
    locations: Vec<String>,
    repeatable: bool,
}

#[derive(PartialEq, Eq)]
struct SchemaShape {
    roots: (String, Option<String>, Option<String>),
    types: Vec<TypeShape>,
    directives: Vec<DirectiveShape>,
    implements: Vec<(String, Vec<String>)>,
}

fn input_shape(key: &str, input: &crate::registry::MetaInputValue) -> InputShape {
    (
        key.to_owned(),
        input.name.clone(),
        input.ty.clone(),
        input.default_value.clone(),
    )
}

impl SchemaShape {
    fn new(registry: &Registry) -> Self {
        use crate::registry::MetaType;
        let mut implements: Vec<_> = registry
            .implements
            .iter()
            .map(|(name, interfaces)| {
                let mut interfaces: Vec<_> = interfaces.iter().cloned().collect();
                interfaces.sort();
                (name.clone(), interfaces)
            })
            .collect();
        implements.sort();
        Self {
            roots: (
                registry.query_type.clone(),
                registry.mutation_type.clone(),
                registry.subscription_type.clone(),
            ),
            types: registry
                .types
                .iter()
                .map(|(key, ty)| TypeShape {
                    key: key.clone(),
                    name: ty.name().to_owned(),
                    kind: ty.type_id(),
                    fields: ty
                        .fields()
                        .into_iter()
                        .flatten()
                        .map(|(key, field)| FieldShape {
                            key: key.clone(),
                            name: field.name.clone(),
                            ty: field.ty.clone(),
                            arguments: field
                                .args
                                .iter()
                                .map(|(key, input)| input_shape(key, input))
                                .collect(),
                        })
                        .collect(),
                    inputs: match ty {
                        MetaType::InputObject { input_fields, .. } => input_fields
                            .iter()
                            .map(|(key, input)| input_shape(key, input))
                            .collect(),
                        _ => Vec::new(),
                    },
                    possible_types: ty.possible_types().into_iter().flatten().cloned().collect(),
                    enum_values: match ty {
                        MetaType::Enum { enum_values, .. } => enum_values
                            .iter()
                            .map(|(key, value)| (key.clone(), value.name.clone()))
                            .collect(),
                        _ => Vec::new(),
                    },
                    oneof: matches!(ty, MetaType::InputObject { oneof: true, .. }),
                })
                .collect(),
            directives: registry
                .directives
                .iter()
                .map(|(key, directive)| DirectiveShape {
                    key: key.clone(),
                    name: directive.name.clone(),
                    arguments: directive
                        .args
                        .iter()
                        .map(|(key, input)| input_shape(key, input))
                        .collect(),
                    locations: directive
                        .locations
                        .iter()
                        .map(|location| location.to_value().to_string())
                        .collect(),
                    repeatable: directive.is_repeatable,
                })
                .collect(),
            implements,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn check_cached_rules(
    extensions: &Extensions,
    cache: &ValidationCache,
    key: &str,
    registry: &Registry,
    document: &ExecutableDocument,
    variables: Option<&Variables>,
    operation_name: Option<&str>,
    mode: ValidationMode,
    complexity_limit: Option<usize>,
    depth_limit: Option<usize>,
) -> Result<ValidationResult, Vec<ServerError>> {
    let schema = Arc::downgrade(&extensions.schema_env().0);
    let strict = matches!(mode, ValidationMode::Strict);
    let hit = cache.0.get(key).await.is_some_and(|entry| {
        let same_schema = entry.identity == cache.1
            && (Weak::ptr_eq(&entry.schema, &schema)
                || (cache.1.is_some()
                    && entry.shape.as_deref() == Some(&SchemaShape::new(registry))));
        same_schema
            && entry.document.as_ref() == document
            && entry.strict == strict
            && entry.complexity_limit == complexity_limit
            && entry.depth_limit == depth_limit
    });
    if !hit {
        let structural_fut = async { check_structure(registry, document, mode) };
        futures_util::pin_mut!(structural_fut);
        extensions.validation_structure(&mut structural_fut).await?;
    }

    // Never reuse scalar predicates or cost callbacks: they may capture state.
    let result = check_rules_inner(
        registry,
        document,
        variables,
        operation_name,
        mode,
        complexity_limit,
        depth_limit,
        false,
    )?;
    if !hit {
        cache
            .0
            .insert(
                key.to_owned(),
                ValidationCacheEntry {
                    schema,
                    identity: cache.1.clone(),
                    shape: cache
                        .1
                        .as_ref()
                        .map(|_| Arc::new(SchemaShape::new(registry))),
                    document: Arc::new(document.clone()),
                    strict,
                    complexity_limit,
                    depth_limit,
                },
            )
            .await;
    }
    Ok(result)
}
