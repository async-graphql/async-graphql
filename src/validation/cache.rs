use std::sync::{Arc, Weak};

use super::{ValidationMode, check_rules_inner, check_structure};
use crate::{
    ServerError, ValidationResult, Variables, extensions::Extensions,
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
/// invalidates its entries, even when the new schema has identical SDL.
#[derive(Clone)]
pub struct ValidationCacheEntry {
    pub(crate) schema: Weak<SchemaEnvInner>,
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
/// rebuilds/processes.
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
pub struct ValidationCache(pub(crate) Arc<dyn ValidationCacheStorage>);

impl ValidationCache {
    /// Wrap application-owned storage. This does not create an unbounded cache.
    pub fn new(storage: impl ValidationCacheStorage) -> Self {
        Self(Arc::new(storage))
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
        Weak::ptr_eq(&entry.schema, &schema)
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
